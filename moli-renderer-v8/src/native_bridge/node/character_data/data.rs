use super::*;
use moli_dom::native::NodeRef;

// Web IDL already validated the receiver and unwrapped registered proxies.
// Resolve its owner once. A detached object without a native record keeps
// using the detached-document implementation in the caller.
pub(super) fn read_character_data<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
    read: impl FnOnce(&PageScriptHost, &v8::PinScope<'s, '_>, NodeRef<'_>) -> R,
) -> Option<R> {
    PageScriptHost::read_node_target(
        scope,
        receiver.target(),
        NodeAccess::General,
        |host, scope, node, _| read(host, scope, node),
    )
    .ok()?
    .1
}
