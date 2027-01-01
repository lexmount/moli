use super::*;
use moli_dom::native::NodeRef;

// Web IDL already validated the receiver.
// Resolve its owner once. A detached object without a native record keeps
// using the detached-document implementation in the caller.
pub(super) fn read_character_data<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    read: impl FnOnce(&PageScriptHost, &v8::PinScope<'s, '_>, NodeRef<'_>) -> R,
) -> Option<R> {
    PageScriptHost::read_node_target(scope, receiver.target(), |host, scope, node, _| {
        read(host, scope, node)
    })
    .ok()?
    .1
}
