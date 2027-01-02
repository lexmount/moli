use super::*;
use crate::context_bootstrap::shared_event_targets::{
    ResolvedEventTarget, resolve_event_target, shared_target_owner,
};
use crate::util::new_null_prototype_object;
use moli_v8_util::CachedPrivateSlot;

struct Listeners;
impl CachedPrivateSlot for Listeners {
    const NAME: &'static str = SIMPLE_EVENT_TARGET_LISTENERS_SLOT;
}

// A call-local view, not an event-type array snapshot. Listener arrays can be
// replaced by removals or reentrant callbacks while the registry stays shared.
#[derive(Clone, Copy)]
pub(crate) struct SimpleEventListenerRegistry<'s>(
    pub(super) v8::Local<'s, v8::Object>,
    pub(super) v8::Local<'s, v8::Object>,
);

impl<'s> SimpleEventListenerRegistry<'s> {
    pub(crate) fn from_owner(
        scope: &mut v8::PinScope<'s, '_>,
        owner: v8::Local<'s, v8::Object>,
    ) -> Option<Self> {
        // Read only the owner's own state; prototypes cannot supply a registry.
        let key = Listeners::key(scope)?;
        let registry = v8::Local::<v8::Object>::try_from(owner.get_private(scope, key)?).ok()?;
        Some(Self(registry, owner))
    }

    pub(crate) fn has_listeners_for(
        scope: &mut v8::PinScope<'s, '_>,
        target: v8::Local<'s, v8::Object>,
        event_type: &str,
    ) -> bool {
        let Some(registry) = simple_object_event_listener_registry(scope, target) else {
            return false;
        };
        super::listeners::simple_object_event_listener_array(scope, registry, event_type, false)
            .is_some_and(|listeners| listeners.length() != 0)
    }

    pub(crate) fn add_event_listener(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        args: &v8::FunctionCallbackArguments<'s>,
    ) {
        simple_object_event_target_add_listener_for_target(scope, args, self.1, self);
    }

    pub(crate) fn remove_event_listener(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        args: &v8::FunctionCallbackArguments<'s>,
    ) {
        simple_object_event_target_remove_listener_in_registry(scope, args, self);
    }
}

pub(crate) struct ResolvedSimpleEventTarget<'s> {
    pub(super) identity: ResolvedEventTarget<'s>,
    pub(super) registry: SimpleEventListenerRegistry<'s>,
}

impl<'s> ResolvedSimpleEventTarget<'s> {
    pub(crate) fn from_identity(
        scope: &mut v8::PinScope<'s, '_>,
        identity: ResolvedEventTarget<'s>,
    ) -> Option<Self> {
        let registry = SimpleEventListenerRegistry::from_owner(scope, identity.listener_owner())?;
        Some(Self { identity, registry })
    }

    pub(crate) fn dispatch_event(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        args: &v8::FunctionCallbackArguments<'s>,
        rv: &mut v8::ReturnValue<'s, v8::Value>,
    ) {
        simple_object_event_target_dispatch(scope, args, self, rv);
    }
}

pub(crate) fn initialize_simple_event_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) {
    let target = shared_target_owner(scope, target);
    if Listeners::get_object(scope, target).is_none() {
        initialize_fresh_event_target(scope, target);
    }
}

/// Only the native constructor and the validated empty owner above use this.
pub(crate) fn initialize_fresh_event_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) {
    let registry = new_null_prototype_object(scope);
    Listeners::set(scope, target, registry.into());
}

pub(super) fn resolve_simple_event_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> Option<ResolvedSimpleEventTarget<'s>> {
    let identity = resolve_event_target(scope, target)?;
    ResolvedSimpleEventTarget::from_identity(scope, identity)
}

pub(super) fn simple_object_event_listener_registry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> Option<SimpleEventListenerRegistry<'s>> {
    let target = shared_target_owner(scope, target);
    SimpleEventListenerRegistry::from_owner(scope, target)
}
