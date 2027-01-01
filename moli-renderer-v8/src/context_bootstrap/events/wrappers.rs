//! World-local Event wrappers over a private, V8-managed state object.
//!
//! The state is never passed to script. Keeping its JS values in the V8 heap
//! lets the collector trace cycles such as wrapper -> state -> detail -> wrapper.
//! Rust runs the dispatch algorithms; V8 owns the state and its lifetime.
//! The world cache contains weak wrappers, not persistent roots for that graph.

use super::*;
use crate::context_bootstrap::navigation_entry::wrappers as entry_wrappers;
use crate::context_bootstrap::{exposed_interfaces, world_wrappers};
pub(in crate::context_bootstrap) use moli_webapi::events::state::event_value_attribute_getter;

pub(crate) use moli_webapi::events::state::{
    event_attribute, event_bool_attribute, event_private_value, new_event_state,
    set_event_private_value,
};

const EVENT_ATTRIBUTE_GETTERS_SLOT: &str = "__moliEventAttributeGetters";

// The callback carries the original V8 key. Its projection is chosen once when
// the realm's getter is created, so reads never convert field names to Rust.
#[derive(Clone, Copy)]
enum AttributeProjection {
    Value,
    Target,
    PlatformObject,
    NavigationEntry,
    NavigationDestination,
}

impl AttributeProjection {
    fn for_property(property: &str) -> Self {
        match property {
            "target" | "srcElement" | "currentTarget" => Self::Target,
            "signal" | "formData" | "sourceElement" | "relatedTarget" | "submitter" | "source"
            | "view" => Self::PlatformObject,
            "from" => Self::NavigationEntry,
            "destination" => Self::NavigationDestination,
            // Arbitrary JS payloads have their own value access semantics;
            // they are separate from platform-object world projection.
            _ => Self::Value,
        }
    }

    fn project<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        wrapper: v8::Local<'s, v8::Object>,
        value: v8::Local<'s, v8::Value>,
    ) -> Option<v8::Local<'s, v8::Value>> {
        if matches!(self, Self::Value) {
            return Some(value);
        }
        let context = wrapper.get_creation_context(scope)?;
        match self {
            Self::Value => Some(value),
            Self::Target => Some(match v8::Local::<v8::Object>::try_from(value) {
                Ok(target) => crate::context_bootstrap::shared_event_targets::target_in_realm(
                    scope, target, context,
                )
                .into(),
                Err(_) => value,
            }),
            Self::PlatformObject => {
                crate::context_bootstrap::platform_object_worlds::in_realm(scope, value, context)
            }
            Self::NavigationEntry => Some(entry_wrappers::value_in_realm(scope, value, context)),
            Self::NavigationDestination => {
                let destination = v8::Local::<v8::Object>::try_from(value).ok()?;
                let scope = &mut v8::ContextScope::new(scope, context);
                crate::context_bootstrap::navigation_events::navigation_destination_for_realm(
                    scope,
                    destination,
                )
                .map(Into::into)
            }
        }
    }
}

/// Bind a fresh wrapper without invoking a public constructor or inspecting an
/// author's properties. The original constructor's `this` remains its wrapper.
pub(crate) fn initialize_event_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
    state: v8::Local<'s, v8::Object>,
    interface: &'static str,
) -> Option<()> {
    moli_webapi::events::state::attach_event_backing(scope, wrapper, state)?;
    // Both ProgressEvent factories store the payload in private slots. All
    // public fields except isTrusted are already on the intrinsic prototypes.
    if interface == crate::web_api_interfaces::ProgressEvent::NAME {
        super::base::define_event_is_trusted_accessor(scope, wrapper);
    } else {
        bind_event_attributes(scope, wrapper, state, interface)?;
    }
    if interface == "NavigateEvent" {
        super::subclasses::initialize_navigate_event_methods(scope, wrapper);
    }
    Some(())
}

fn bind_event_attributes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    wrapper: v8::Local<'s, v8::Object>,
    state: v8::Local<'s, v8::Object>,
    interface: &'static str,
) -> Option<()> {
    let mut cached_getters = None;
    let trusted_key = v8str(scope, "isTrusted");
    // Some native events and optional dictionary members have different own
    // fields. Preserve the actual state shape and descriptor order.
    let names = state.get_own_property_names(
        scope,
        v8::GetPropertyNamesArgs {
            property_filter: v8::PropertyFilter::ALL_PROPERTIES | v8::PropertyFilter::SKIP_SYMBOLS,
            ..Default::default()
        },
    )?;
    for index in 0..names.length() {
        let property = names.get_index(scope, index)?;
        if property.strict_equals(trusted_key.into()) {
            super::base::define_event_is_trusted_accessor(scope, wrapper);
        } else if !crate::context_bootstrap::event_template::event_has_prototype_attribute(
            interface,
            &property.to_rust_string_lossy(scope),
        ) {
            let attributes = state.get_property_attributes(scope, property)?;
            let getters = match cached_getters {
                Some(getters) => getters,
                None => *cached_getters.insert(attribute_getters(scope)?),
            };
            bind_attribute(scope, getters, wrapper, property, attributes)?;
        }
    }
    Some(())
}

pub(crate) use moli_webapi::events::new_event_wrapper;

/// Project DOM and Window listeners through their existing world caches. The
/// Window resolver selects the target Window's Context in the listener's
/// world; Nodes retain their native ownerDocument checks. Dispatch state stays
/// shared and same-world identity stays intact.
pub(crate) fn event_callback_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Value>,
    event: v8::Local<'s, v8::Object>,
    context: v8::Local<'s, v8::Context>,
) -> Option<(v8::Local<'s, v8::Value>, v8::Local<'s, v8::Object>)> {
    let Ok(target) = v8::Local::<v8::Object>::try_from(receiver) else {
        return Some((receiver, event));
    };
    let Some(target) = super::super::shared_event_targets::window_target_in_realm(
        scope, target, context,
    )
    .or_else(|| super::super::shared_event_targets::node_target_in_realm(scope, target, context)) else {
        return Some((receiver, event));
    };
    // A Window view determines the target Realm. An adopted Node can keep
    // a wrapper from its old Window: node_target_in_realm already checked its
    // native ownerDocument against the listener Realm, so keep that Context.
    let context = if crate::web_api_interfaces::Node::is_instance(scope, target) {
        context
    } else {
        target.get_creation_context(scope)?
    };
    Some((target.into(), event_in_realm(scope, event, context)?))
}

pub(crate) fn node_event_callback_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Value>,
    event: v8::Local<'s, v8::Object>,
    target_context: v8::Local<'s, v8::Context>,
    listener_context: v8::Local<'s, v8::Context>,
) -> Option<(v8::Local<'s, v8::Value>, v8::Local<'s, v8::Object>)> {
    let context = match crate::native_bridge::window_context_in_wrapper_world(
        scope,
        target_context,
        listener_context,
    ) {
        Ok(context) => context?,
        Err(error) => {
            super::super::throw_error(
                scope,
                &format!("Node event world projection failed: {error}"),
            );
            return None;
        }
    };
    let target = v8::Local::<v8::Object>::try_from(receiver).ok()?;
    let receiver = super::super::shared_event_targets::target_in_realm(scope, target, context);
    Some((receiver.into(), event_in_realm(scope, event, context)?))
}

fn event_in_realm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    context: v8::Local<'s, v8::Context>,
) -> Option<v8::Local<'s, v8::Object>> {
    if world_wrappers::belongs_to_world(scope, event, context) {
        return Some(event);
    }
    event_view_in_world(scope, event, context)
}

/// A same-world event already carries its private state. Allocate weak
/// identities only when a dispatch actually needs a view in another world.
/// Navigation also passes internal state directly, which is never a view.
pub(in crate::context_bootstrap) fn event_view_in_world<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event: v8::Local<'s, v8::Object>,
    context: v8::Local<'s, v8::Context>,
) -> Option<v8::Local<'s, v8::Object>> {
    let backing = event_backing(scope, event);
    if !event.strict_equals(backing.into()) {
        if world_wrappers::belongs_to_world(scope, event, context) {
            return Some(event);
        }
        // A redispatch from the other world must find the original wrapper.
        world_wrappers::cache_initial_view(scope, backing, event);
    }
    if let Some(view) = world_wrappers::get(scope, backing, context) {
        return Some(view);
    }
    let scope = &mut v8::ContextScope::new(scope, context);
    let view = new_event_wrapper(scope, backing)?;
    world_wrappers::insert(scope, backing, view);
    Some(view)
}

fn attribute_getters<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    // Keep the cache on the existing intrinsic, in V8's heap. It contains only
    // field getters, never an instance/backing or a native persistent root.
    let constructor =
        exposed_interfaces::ensure_intrinsic_interface_constructor(scope, "Event").ok()?;
    let getters =
        crate::util::get_private_object(scope, constructor.into(), EVENT_ATTRIBUTE_GETTERS_SLOT)
            .unwrap_or_else(|| {
                let getters = crate::util::new_null_prototype_object(scope);
                set_private_value(
                    scope,
                    constructor.into(),
                    EVENT_ATTRIBUTE_GETTERS_SLOT,
                    getters.into(),
                );
                getters
            });
    Some(getters)
}

fn bind_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    getters: v8::Local<'s, v8::Object>,
    wrapper: v8::Local<'s, v8::Object>,
    property: v8::Local<'s, v8::Value>,
    attributes: v8::PropertyAttribute,
) -> Option<()> {
    let name = v8::Local::<v8::Name>::try_from(property).ok()?;
    let getter = if let Some(getter) = getters
        .get(scope, property)
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
    {
        getter
    } else {
        let field = property.to_rust_string_lossy(scope);
        let getter = match AttributeProjection::for_property(&field) {
            AttributeProjection::Value => v8::Function::builder(event_attribute_getter::<0>)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .data(property)
                .build(scope),
            AttributeProjection::Target => v8::Function::builder(event_attribute_getter::<1>)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .data(property)
                .build(scope),
            AttributeProjection::PlatformObject => {
                v8::Function::builder(event_attribute_getter::<2>)
                    .constructor_behavior(v8::ConstructorBehavior::Throw)
                    .data(property)
                    .build(scope)
            }
            AttributeProjection::NavigationEntry => {
                v8::Function::builder(event_attribute_getter::<3>)
                    .constructor_behavior(v8::ConstructorBehavior::Throw)
                    .data(property)
                    .build(scope)
            }
            AttributeProjection::NavigationDestination => {
                v8::Function::builder(event_attribute_getter::<4>)
                    .constructor_behavior(v8::ConstructorBehavior::Throw)
                    .data(property)
                    .build(scope)
            }
        }?;
        getter.set_name(v8_string(scope, &format!("get {field}"))?);
        getters
            .create_data_property(scope, name, getter.into())?
            .then_some(())?;
        getter
    };
    let mut accessor_attributes = v8::PropertyAttribute::NONE;
    if attributes.is_dont_enum() {
        accessor_attributes = accessor_attributes | v8::PropertyAttribute::DONT_ENUM;
    }
    if attributes.is_dont_delete() {
        accessor_attributes = accessor_attributes | v8::PropertyAttribute::DONT_DELETE;
    }
    crate::definitions::define_get_set_property(
        scope,
        wrapper,
        name,
        getter.into(),
        v8::undefined(scope).into(),
        accessor_attributes,
        "Event attribute",
    )
    .ok()
}

fn event_attribute_getter<'s, const PROJECTION: u8>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(state) = moli_webapi::events::state::EventState::for_accessor(scope, args.this())
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let Some(value) = state.backing().get(scope, args.data()) else {
        return;
    };
    let projection = match PROJECTION {
        0 => AttributeProjection::Value,
        1 => AttributeProjection::Target,
        2 => AttributeProjection::PlatformObject,
        3 => AttributeProjection::NavigationEntry,
        4 => AttributeProjection::NavigationDestination,
        _ => unreachable!("Event getter projection"),
    };
    if let Some(value) = projection.project(scope, args.this(), value) {
        rv.set(value);
    }
}

pub(in crate::context_bootstrap) fn event_platform_attribute_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    event_attribute_getter::<2>(scope, args, rv);
}

pub(super) fn event_attribute_in_wrapper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: moli_webapi::events::state::EventState<'s>,
    property: &'static str,
) -> Option<v8::Local<'s, v8::Value>> {
    let value = state.get(scope, property)?;
    AttributeProjection::for_property(property).project(scope, state.event, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_attribute_binding_rejects_failed_getter_cache_writes() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        v8::tc_scope!(let scope, scope);
        for scenario in ["extensible", "frozen", "readonly"] {
            let getters = v8::Object::new(scope);
            let wrapper = v8::Object::new(scope);
            let property = v8str(scope, "detail");
            match scenario {
                "frozen" => assert_eq!(
                    getters.set_integrity_level(scope, v8::IntegrityLevel::Frozen),
                    Some(true)
                ),
                "readonly" => assert_eq!(
                    getters.define_own_property(
                        scope,
                        property.into(),
                        v8::Integer::new(scope, 1).into(),
                        v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_DELETE,
                    ),
                    Some(true)
                ),
                _ => {}
            }
            let expected = scenario == "extensible";
            assert_eq!(
                bind_attribute(
                    scope,
                    getters,
                    wrapper,
                    property.into(),
                    v8::PropertyAttribute::NONE,
                ),
                expected.then_some(()),
                "{scenario}: rejected cache writes must stop attribute binding"
            );
            assert_eq!(
                wrapper.has_own_property(scope, property.into()),
                Some(expected),
                "{scenario}: only successful cache writes may publish an accessor"
            );
            assert!(
                !scope.has_caught(),
                "V8 rejection need not throw an exception"
            );
        }
    }
}
