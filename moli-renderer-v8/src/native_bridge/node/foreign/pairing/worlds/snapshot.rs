//! A static list may be the only reference to an old node in a world
//! that did not initiate an adoption. Never copy a wrapper from the world
//! that moved the tree. Its private pairing identifies the destination
//! node; the reader gets the canonical wrapper of its own world.
use super::*;

impl PageScriptHost {
    pub(in crate::native_bridge) fn adopted_snapshot_member<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        runtime: *mut Self,
        node: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        DetachedLiveDelegate::cached_key(scope)?;
        let reader = scope.get_current_context();
        if context_host_ptr_from_context_slot(reader)? != runtime {
            return None;
        }
        let candidates = {
            // SAFETY: The holder's live Context owns this host. Copy
            // Locals only. No host borrow crosses projection or bootstrap.
            let bridge = unsafe { &*runtime }.native_bridge();
            if let Some(wrapper) = bridge.cached_handle_wrapper(scope, node) {
                // The old wrapper either forwards directly or carries a
                // private alias installed by a previous world projection.
                // The inspector needs the same current node as item().
                let public = canonical_detached_node_object(scope, wrapper)?;
                return (public != wrapper || live_delegate(scope, wrapper).is_some())
                    .then_some(public);
            }
            bridge.cached_handle_wrappers_in_worlds(scope, node)
        };
        candidates
            .into_iter()
            .find_map(|witness| project_member(scope, reader, node, witness))
    }
}

fn project_member<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Context>,
    node: DomHandle,
    witness: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let source = witness.get_creation_context(scope)?;
    if !witness.is_api_wrapper() || world(source) == world(reader) {
        return None;
    }
    let public = canonical_detached_node_object(scope, witness)?;
    let delegate = live_delegate(scope, public)?;
    let target = delegate.get_creation_context(scope)?;
    let original = public.get_creation_context(scope)?;
    let host = active_host(reader)?;
    let destination = active_host(target)?;
    let source_id = current(source)?;
    let reader_id = current(reader)?;
    let target_id = current(target)?;
    let original_id = current(original)?;
    if !public.is_api_wrapper()
        || !delegate.is_api_wrapper()
        || receiver_has_detached_state(scope, public)
        || active_host(source)? != host
        || source_id.owner() != reader_id.owner()
        || source_id.dispatch_scope() != reader_id.dispatch_scope()
        || world(original) != world(source)
        || world(target) != world(source)
    {
        return None;
    }
    let (runtime, id) = node_runtime_and_handle_from_object(scope, delegate).ok()?;
    if runtime != destination || (host, node) == (destination, id) {
        return None;
    }
    // The initiating world supplies only evidence of a *current*, two-way
    // adoption, never authority over the receiving world's document.
    let valid = move |scope: &mut v8::PinScope<'s, '_>| {
        current(reader) == Some(reader_id)
            && current(source) == Some(source_id)
            && current(original) == Some(original_id)
            && current(target) == Some(target_id)
            && mutually_accessible(scope, reader, source)
            && mutually_accessible(scope, reader, original)
            && mutually_accessible(scope, reader, target)
            && mutually_accessible(scope, source, target)
            && mutually_accessible(scope, original, target)
            && canonical_detached_node_object(scope, witness) == Some(public)
            && live_delegate(scope, public) == Some(delegate)
            && canonical_detached_node_object(scope, delegate) == Some(public)
            && node_runtime_and_handle_from_object(scope, delegate).ok() == Some((destination, id))
    };
    valid(scope).then_some(())?;
    let projected = window_context_in_wrapper_world(scope, target, reader).ok()??;
    let projected_id = current(projected)?;
    let permitted = move |scope: &mut v8::PinScope<'s, '_>| {
        active_host(projected) == Some(destination)
            && current(projected) == Some(projected_id)
            && projected_id.owner() == target_id.owner()
            && projected_id.dispatch_scope() == target_id.dispatch_scope()
            && world(projected) == world(reader)
            && mutually_accessible(scope, reader, projected)
            && mutually_accessible(scope, original, projected)
            && valid(scope)
    };
    permitted(scope).then_some(())?;
    let member = {
        let scope = &mut v8::ContextScope::new(scope, projected);
        // SAFETY: The delegate Local keeps the destination node alive.
        // Its exact current realm has just been checked above.
        unsafe { &mut *destination }
            .native_bridge_mut()
            .wrap_handle(scope, destination, id)?
    };
    if !permitted(scope)
        || !member.is_api_wrapper()
        || member.get_creation_context(scope)? != projected
        || canonical_detached_node_object(scope, member)? != member
        || node_runtime_and_handle_from_object(scope, member).ok()? != (destination, id)
    {
        return None;
    }
    // Projection can bootstrap a realm or reenter. Never replace a wrapper
    // that was observable before the lookup or was published meanwhile.
    if unsafe { &*host }
        .native_bridge()
        .cached_handle_wrapper(scope, node)
        .is_some()
    {
        return None;
    }
    // SAFETY: The original list roots the old node. The reader is active
    // and belongs to this host. No host borrow spans the next validation.
    let prior = unsafe { &mut *host }
        .native_bridge_mut()
        .wrap_handle(scope, host, node)?;
    if !permitted(scope)
        || prior.get_creation_context(scope)? != reader
        || !prior.is_api_wrapper()
        || canonical_detached_node_object(scope, prior)? != prior
        || node_runtime_and_handle_from_object(scope, prior).ok()? != (host, node)
        || canonical_detached_node_object(scope, member)? != member
        || node_runtime_and_handle_from_object(scope, member).ok()? != (destination, id)
    {
        return None;
    }
    // The obsolete backing reaches this world's public wrapper. The
    // reverse edge would retain the old graph after the last list dies.
    set_live_wrapper_foreign_wrapper(scope, prior, member)?;
    Some(member)
}
