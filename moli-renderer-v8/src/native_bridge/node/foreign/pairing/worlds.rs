//! A Page transfer replaces the native nodes in every wrapper world.
//! Only follow existing native aliases. Never replay a JS child walk,
//! invoke a setter or move event listeners a second time in another world.
use super::*;
use crate::native_bridge::{
    context_host::WindowExecutionContextIdentity, isolated_window_world_for_context as world,
    window_context_in_wrapper_world, window_contexts_allow_access,
};
use crate::util::active_document_host_from_context_slot as active_host;

mod snapshot;

fn current(context: v8::Local<'_, v8::Context>) -> Option<WindowExecutionContextIdentity> {
    let host = active_host(context)?;
    // SAFETY: The active Context retains this exact host. No V8 entry
    // occurs before the host borrow ends.
    let host = unsafe { &*host };
    let identity = host.window_execution_context_identity_for_access_check(context)?;
    host.window_execution_context_identity_is_current(identity)
        .then_some(identity)
}

fn mutually_accessible<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    left: v8::Local<'s, v8::Context>,
    right: v8::Local<'s, v8::Context>,
) -> bool {
    window_contexts_allow_access(scope, left, right)
        && window_contexts_allow_access(scope, right, left)
}

pub(super) struct Alias<'s> {
    prior: v8::Local<'s, v8::Object>,
    root: DomHandle,
}

pub(super) fn existing_wrappers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Context>,
    root: DomHandle,
    receiver: v8::Local<'s, v8::Object>,
) -> Vec<Alias<'s>> {
    let Some(host) = active_host(owner) else {
        return Vec::new();
    };
    if !receiver.is_api_wrapper() || receiver_has_detached_state(scope, receiver) {
        return Vec::new();
    }
    // SAFETY: owner is the active context of the current source. Collect
    // Locals only. No borrow may span projection into another Window.
    let wrappers = unsafe { &*host }
        .native_bridge()
        .cached_handle_wrappers_in_worlds(scope, root);
    wrappers
        .into_iter()
        .filter_map(|prior| {
            let context = prior.get_creation_context(scope)?;
            (prior.is_api_wrapper()
                && active_host(context) == Some(host)
                && world(context) != world(owner))
            .then_some(Alias { prior, root })
        })
        .collect()
}

impl<'s> Alias<'s> {
    pub(super) fn transfer(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        initiator: v8::Local<'s, v8::Object>,
        primary: v8::Local<'s, v8::Object>,
        root: DomHandle,
    ) -> Option<()> {
        let source = self.prior.get_creation_context(scope)?;
        let target = primary.get_creation_context(scope)?;
        let requested = initiator.get_creation_context(scope)?;
        let public = canonical_detached_node_object(scope, self.prior)?;
        let original = public.get_creation_context(scope)?;
        let source_host = active_host(source)?;
        let destination = active_host(target)?;
        let source_identity = current(source)?;
        let original_identity = current(original)?;
        let target_identity = current(target)?;
        let requested_identity = current(requested)?;
        if !public.is_api_wrapper()
            || public == initiator
            || receiver_has_detached_state(scope, public)
            || source_host == destination
            || world(source) != world(original)
            || world(source) == world(target)
            || world(requested) != world(target)
        {
            return None;
        }

        // A Context or an alias may have changed during the first pairing,
        // Window bootstrap, or wrapper allocation. Recheck identities and
        // permissions both before projection and immediately before linking.
        let valid = move |scope: &mut v8::PinScope<'s, '_>| {
            current(source) == Some(source_identity)
                && current(original) == Some(original_identity)
                && current(target) == Some(target_identity)
                && current(requested) == Some(requested_identity)
                && mutually_accessible(scope, original, source)
                && mutually_accessible(scope, source, target)
                && mutually_accessible(scope, original, target)
                && live_delegate(scope, initiator) == Some(primary)
                && live_delegate(scope, self.prior).is_none()
                && node_runtime_and_handle_from_object(scope, public).ok()
                    == Some((source_host, self.root))
                && node_runtime_and_handle_from_object(scope, primary).ok()
                    == Some((destination, root))
        };
        valid(scope).then_some(())?;
        let projected = window_context_in_wrapper_world(scope, target, source).ok()??;
        let identity = current(projected)?;
        let permitted = move |scope: &mut v8::PinScope<'s, '_>| {
            active_host(projected) == Some(destination)
                && current(projected) == Some(identity)
                && identity.owner() == target_identity.owner()
                && identity.dispatch_scope() == target_identity.dispatch_scope()
                && world(projected) == world(source)
                && mutually_accessible(scope, source, projected)
                && mutually_accessible(scope, original, projected)
                && valid(scope)
        };
        permitted(scope).then_some(())?;
        let scope = &mut v8::ContextScope::new(scope, projected);
        // SAFETY: The exact target owner is active in this wrapper world.
        // The primary Local keeps the native destination rooted.
        let delegate = unsafe { &mut *destination }
            .native_bridge_mut()
            .wrap_handle(scope, destination, root)?;
        if delegate.get_creation_context(scope) != Some(projected)
            || !delegate.is_api_wrapper()
            || delegate == public
            || canonical_detached_node_object(scope, delegate)? != delegate
            || node_runtime_and_handle_from_object(scope, delegate).ok()
                != Some((destination, root))
            || !permitted(scope)
        {
            return None;
        }
        let views =
            crate::native_bridge::identity::live_views_for_transfer(scope, source, self.root);
        set_detached_live_delegate(scope, public, delegate)?;
        set_live_wrapper_foreign_wrapper(scope, delegate, public)?;
        if !views.is_empty() {
            crate::native_bridge::collections::transfer_live_views(
                scope,
                destination,
                root,
                public,
                views,
            )?;
        }
        Some(())
    }
}
