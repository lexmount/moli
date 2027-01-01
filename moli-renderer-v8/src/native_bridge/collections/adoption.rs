//! A cross-Page adoption replaces native nodes. The public list keeps its
//! realm, prototype and expandos. Its private backend belongs to the new
//! owner and resolves all members in the corresponding destination world.
use super::*;
use crate::native_bridge::{identity::LiveViewForTransfer, node::node_collection_context};

struct TransferKeys {
    backend: v8::Global<v8::Private>,
    identity: v8::Global<v8::Private>,
}

fn keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> (v8::Local<'s, v8::Private>, v8::Local<'s, v8::Private>) {
    if let Some(keys) = scope.get_slot::<TransferKeys>() {
        return (
            v8::Local::new(scope, &keys.backend),
            v8::Local::new(scope, &keys.identity),
        );
    }
    let backend = v8::Private::new(scope, None);
    let identity = v8::Private::new(scope, None);
    let keys = TransferKeys {
        backend: v8::Global::new(scope, backend),
        identity: v8::Global::new(scope, identity),
    };
    scope.set_slot(keys);
    (backend, identity)
}

pub(super) fn live_view_backend<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let key = v8::Local::new(scope, &scope.get_slot::<TransferKeys>()?.backend);
    v8::Local::<v8::Object>::try_from(object.get_private(scope, key)?).ok()
}

pub(super) fn live_view_identity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'_, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let key = v8::Local::new(scope, &scope.get_slot::<TransferKeys>()?.identity);
    v8::Local::<v8::Object>::try_from(object.get_private(scope, key)?).ok()
}

pub(in crate::native_bridge) fn transfer_live_views<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: *mut PageScriptHost,
    root: DomHandle,
    receiver: v8::Local<'s, v8::Object>,
    views: Vec<LiveViewForTransfer<'s>>,
) -> Option<()> {
    let (backend, identity) = keys(scope);
    for view in views {
        let prior = view.wrapper;
        let descriptor = view.descriptor;
        let public = live_view_identity(scope, prior).unwrap_or(prior);
        // The target receives a new descriptor and query cache. Handles,
        // document mode and version numbers never cross hosts.
        let target = if view.cached {
            let target = build_live_collection_for_receiver(
                scope,
                receiver,
                (runtime, root),
                descriptor.collection_kind,
                descriptor.query_kind,
                descriptor.query,
                descriptor.include_root,
            )?;
            live_view_backend(scope, target).unwrap_or(target)
        } else {
            // A fresh named result must not replace the cached form property
            // or another result's reverse link when the form moves again.
            let owner = node_collection_context(scope, runtime, receiver)?.owner;
            let scope = &mut v8::ContextScope::new(scope, owner);
            builders::new_live_collection_wrapper(
                scope,
                runtime,
                LiveCollectionDescriptor { root, ..descriptor },
            )
        };
        // Preserve only one hop in either direction on repeated transfers.
        // The keys are isolate-local, but these two edges belong to JS.
        if prior != public && prior != target {
            prior.delete_private(scope, identity)?.then_some(())?;
        }
        if target == public {
            public.delete_private(scope, backend)?.then_some(())?;
        } else {
            public
                .set_private(scope, backend, target.into())?
                .then_some(())?;
            target
                .set_private(scope, identity, public.into())?
                .then_some(())?;
        }
    }
    Some(())
}
