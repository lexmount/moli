//! Resolve object-backed EventTarget identities independently of realm projection.
//! Shared wrappers retain one listener list and one dispatch state, while each
//! wrapper keeps its own EventHandler properties and callback realms.
//! A fixed dispatch target belongs to the native receiver, independently of
//! its listener owner. Sharing a registry never inherits another receiver's
//! fixed target.

use super::{history_runtime::native, media_queries};
use crate::context_bootstrap::navigation_entry::wrappers as entry_wrappers;
use crate::util::{get_private_value, set_private_value};
use crate::web_api_interfaces;
use moli_v8_util::{CachedPrivateSlot, callback_data_index_value, callback_data_item};
use moli_webapi_declare::WebApiFunctionTemplate;

struct ListenerOwner;
impl CachedPrivateSlot for ListenerOwner {
    const NAME: &'static str = "__moliSharedEventTargetOwner";
}

struct DispatchTarget;
impl CachedPrivateSlot for DispatchTarget {
    const NAME: &'static str = "__moliEventTargetDispatchTarget";
}

const WRAPPERS: &str = "__moliSharedEventTargetWrappers";
const HANDLERS: [(&str, &str); 5] = [
    ("onnavigate", "navigate"),
    ("onnavigatesuccess", "navigatesuccess"),
    ("onnavigateerror", "navigateerror"),
    ("oncurrententrychange", "currententrychange"),
    ("ondispose", "dispose"),
];

#[derive(Clone, Copy)]
pub(crate) struct ResolvedEventTarget<'s> {
    shared_owner: Option<v8::Local<'s, v8::Object>>,
    // EventHandler values belong to the native receiver's wrapper, even when
    // its listener registry is shared with wrappers from other worlds.
    pub(super) handler_owner: v8::Local<'s, v8::Object>,
    fixed_target: Option<v8::Local<'s, v8::Object>>,
}

impl<'s> ResolvedEventTarget<'s> {
    pub(crate) fn listener_owner(self) -> v8::Local<'s, v8::Object> {
        self.shared_owner.unwrap_or(self.handler_owner)
    }

    pub(super) fn dispatch_target(self) -> v8::Local<'s, v8::Object> {
        self.fixed_target.unwrap_or(self.handler_owner)
    }

    // A canonical owner can point to itself and still have wrappers in
    // other worlds. Preserve the distinction between that and an absent slot.
    pub(super) fn has_override(self) -> bool {
        self.shared_owner.is_some() || self.fixed_target.is_some()
    }
}

// The only writers are bind_shared_target and bind_dispatch_target below.
// Before the first write to a given slot in this isolate, there cannot be
// an override. A miss on one receiver must never cache its ownership.
#[inline]
fn target_override<'s, K: CachedPrivateSlot>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let key = K::cached_key(scope)?;
    v8::Local::<v8::Object>::try_from(receiver.get_private(scope, key)?).ok()
}

pub(crate) fn resolve_event_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<ResolvedEventTarget<'s>> {
    if receiver.is_proxy() {
        return None;
    }
    Some(ResolvedEventTarget {
        shared_owner: target_override::<ListenerOwner>(scope, receiver),
        handler_owner: receiver,
        fixed_target: target_override::<DispatchTarget>(scope, receiver),
    })
}

/// Set this native receiver's logical dispatch target. Shared wrappers keep
/// their own policy, regardless of the order of this and `bind_shared_target`.
/// Bind each receiver explicitly if several wrappers need the same fixed target.
pub(crate) fn bind_dispatch_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    dispatch_target: v8::Local<'s, v8::Object>,
) {
    assert!(!target.is_proxy(), "native event target binding");
    DispatchTarget::set(scope, target, dispatch_target.into());
}

fn shared_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if receiver.is_proxy() {
        return None;
    }
    target_override::<ListenerOwner>(scope, receiver)
}

pub(super) fn is_shared_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> bool {
    shared_owner(scope, target).is_some()
}

/// Listener registration and removal only need the registry owner. Read the
/// fixed dispatch target separately when an event is actually dispatched.
pub(crate) fn shared_target_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    shared_owner(scope, target).unwrap_or(target)
}

/// Share listener storage and register the wrapper for realm projection.
/// This does not copy or inherit the owner's fixed dispatch target or handlers.
pub(crate) fn bind_shared_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
    owner: v8::Local<'s, v8::Object>,
) {
    let owner = shared_target_owner(scope, owner);
    ListenerOwner::set(scope, wrapper, owner.into());
    if native::entry(scope, wrapper).is_none()
        && moli_webapi_declare::WebApiInstance::resolve_any(
            scope,
            wrapper,
            &[
                crate::web_api_interfaces::AbortSignal::DESCRIPTOR,
                crate::web_api_interfaces::Animation::DESCRIPTOR,
            ],
        )
        .is_none()
    {
        let context = wrapper
            .get_creation_context(scope)
            .expect("Navigation realm");
        let global = context.global(scope);
        let wrappers = get_private_value(scope, global, WRAPPERS)
            .and_then(|value| v8::Local::<v8::Map>::try_from(value).ok())
            .unwrap_or_else(|| {
                let map = v8::Map::new(scope);
                set_private_value(scope, global, WRAPPERS, map.into());
                map
            });
        let _ = wrappers.set(scope, owner.into(), wrapper.into());
    }
}

pub(super) fn target_in_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    context: v8::Local<'s, v8::Context>,
) -> v8::Local<'s, v8::Object> {
    if let Some(window) = window_target_in_realm(scope, target, context) {
        return window;
    }
    if crate::web_api_interfaces::Node::is_instance(scope, target) {
        return super::platform_object_worlds::in_realm(scope, target.into(), context)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
            .unwrap_or(target);
    }
    let Some(owner) = shared_owner(scope, target) else {
        return target;
    };
    if crate::web_api_interfaces::Animation::is_instance(scope, target) {
        return super::animation_runtime::animation_target_in_realm(scope, target, context)
            .unwrap_or(target);
    }
    if crate::web_api_interfaces::AbortSignal::is_instance(scope, owner) {
        return super::platform_object_worlds::in_realm(scope, owner.into(), context)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
            .unwrap_or(target);
    }
    if native::entry(scope, target).is_some() {
        let window = super::navigation_window::runtime_window_owner(scope, owner);
        let navigation = super::navigation_window::window_navigation_for_holder(scope, window);
        let context = navigation
            .map(|navigation| target_in_realm(scope, navigation, context))
            .and_then(|navigation| navigation.get_creation_context(scope))
            .unwrap_or(context);
        return entry_wrappers::in_realm(scope, owner, context);
    }
    let global = context.global(scope);
    get_private_value(scope, global, WRAPPERS)
        .and_then(|value| v8::Local::<v8::Map>::try_from(value).ok())
        .and_then(|map| map.get(scope, owner.into()))
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .unwrap_or(target)
}

/// A Window's view belongs to the target Window in the accessing world. A
/// borrowed child callback must never replace a parent with the child global.
pub(super) fn window_target_in_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    context: v8::Local<'s, v8::Context>,
) -> Option<v8::Local<'s, v8::Object>> {
    match crate::native_bridge::window_in_wrapper_world(scope, target, context) {
        Ok(window) => window,
        Err(error) => {
            super::throw_error(scope, &format!("Window world projection failed: {error}"));
            None
        }
    }
}

/// Select the listener world's wrapper only for a Node owned by this live
/// Window. A wrapper's creation Context is not its native ownerDocument:
/// adoption and borrowed callbacks can make those belong to different Windows.
pub(super) fn node_target_in_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    context: v8::Local<'s, v8::Context>,
) -> Option<v8::Local<'s, v8::Object>> {
    if !crate::web_api_interfaces::Node::is_instance(scope, target) {
        return None;
    }
    let (host_ptr, handle) =
        crate::native_bridge::node_runtime_and_handle_from_object_or_detached(scope, target)
            .ok()?;
    if crate::util::context_host_ptr_from_context_slot(context) != Some(host_ptr) {
        return None;
    }
    let host = unsafe { &*host_ptr };
    let identity = host.window_execution_context_identity_for_access_check(context)?;
    let owner_scope = host.owner_dispatch_scope_for_node(handle)?;
    if identity.dispatch_scope() != owner_scope
        || !host.window_execution_context_identity_is_current(identity)
    {
        return None;
    }
    super::platform_object_worlds::in_realm(scope, target.into(), context)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

// The listener list can be shared between worlds. EventHandler values always
// belong to the individual wrapper accepted by the declaring interface.
#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::Navigation, signature, enumerable)]
pub(super) struct NavigationHandlers {
    #[webapi(
        accessor_property,
        getter = handler_getter,
        setter = handler_setter,
        data = callback_data_index_value(scope, 0)
    )]
    onnavigate: (),

    #[webapi(
        accessor_property,
        getter = handler_getter,
        setter = handler_setter,
        data = callback_data_index_value(scope, 1)
    )]
    onnavigatesuccess: (),

    #[webapi(
        accessor_property,
        getter = handler_getter,
        setter = handler_setter,
        data = callback_data_index_value(scope, 2)
    )]
    onnavigateerror: (),

    #[webapi(
        accessor_property,
        getter = handler_getter,
        setter = handler_setter,
        data = callback_data_index_value(scope, 3)
    )]
    oncurrententrychange: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::NavigationHistoryEntry, signature, enumerable)]
pub(super) struct NavigationHistoryEntryHandlers {
    #[webapi(
        accessor_property,
        getter = handler_getter,
        setter = handler_setter,
        data = callback_data_index_value(scope, 4)
    )]
    ondispose: (),
}

fn handler_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some((slot, _)) =
        callback_data_item(scope, &args, &HANDLERS, "Navigation event handlers")
    {
        rv.set(
            get_private_value(scope, args.this(), slot).unwrap_or_else(|| v8::null(scope).into()),
        );
    }
}

fn handler_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some((slot, event_type)) =
        callback_data_item(scope, &args, &HANDLERS, "Navigation event handlers")
    {
        media_queries::simple_object_event_set_handler(
            scope,
            args.this(),
            event_type,
            slot,
            args.get(0),
        );
    }
}
