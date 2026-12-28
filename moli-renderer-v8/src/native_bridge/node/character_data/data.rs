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
    let object = receiver.target();
    let (runtime_ptr, handle) =
        node_runtime_and_handle_from_target_or_detached(scope, object).ok()?;
    let host = unsafe { &*runtime_ptr };
    host.with_receiver(scope, object, handle, |node, scope, _| {
        read(host, scope, node)
    })
}
