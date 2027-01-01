use super::*;
use moli_v8_util::CachedPrivateSlot;

struct AttrState;
impl CachedPrivateSlot for AttrState {
    const NAME: &'static str = ATTR_STATE_SLOT;
}

// Used after a Node or Attr binding has already authenticated the receiver.
pub(super) fn from_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    AttrState::get_object(scope, target)
}

pub(in crate::native_bridge::document) fn attr_state_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    attr: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    // Tree insertion probes ordinary nodes here as well. It needs to know
    // whether the argument is an Attr, never which concrete element it is.
    if !crate::web_api_interfaces::Attr::is_instance(scope, attr) {
        return None;
    }
    from_target(scope, attr)
}
