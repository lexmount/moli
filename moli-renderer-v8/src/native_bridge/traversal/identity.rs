use super::{NodeIteratorSnapshot, TreeWalkerSnapshot};
use crate::native_bridge::{PageScriptHost, bridge::host_at};
use moli_webapi_declare::{WebApiInstance, WebApiPayload};

pub(super) const TRAVERSAL_FIELDS: WebApiPayload = WebApiPayload::new(2);
pub(super) const STATE_ID: usize = 0;
pub(super) const HOST: usize = 1;

pub(super) struct TraversalSnapshot<S> {
    pub(super) runtime_ptr: *mut PageScriptHost,
    pub(super) id: u32,
    pub(super) state: S,
}

pub(super) fn node_iterator_snapshot_from_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
) -> Option<TraversalSnapshot<NodeIteratorSnapshot>> {
    let (runtime_ptr, id) = traversal_identity(scope, receiver)?;
    let state = unsafe { &mut *runtime_ptr }
        .native_bridge_mut()
        .node_iterator_snapshot(scope, id)?;
    Some(TraversalSnapshot {
        runtime_ptr,
        id,
        state,
    })
}

pub(super) fn tree_walker_snapshot_from_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
) -> Option<TraversalSnapshot<TreeWalkerSnapshot>> {
    let (runtime_ptr, id) = traversal_identity(scope, receiver)?;
    let state = unsafe { &mut *runtime_ptr }
        .native_bridge_mut()
        .tree_walker_snapshot(scope, id)?;
    Some(TraversalSnapshot {
        runtime_ptr,
        id,
        state,
    })
}

pub(super) fn traversal_identity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: WebApiInstance<'s>,
) -> Option<(*mut PageScriptHost, u32)> {
    // The binding already authenticated the iterator or walker. Always
    // take the ID and its owning page from the same checked receiver.
    let object = receiver.target();
    let offset = TRAVERSAL_FIELDS.offset(object)?;
    let runtime_ptr = host_at(scope, object, offset + HOST).ok()?;
    let value = object.get_internal_field(scope, offset + STATE_ID)?;
    let id = v8::Local::<v8::Uint32>::try_from(value).ok()?.value();
    (id != 0).then_some((runtime_ptr, id))
}
