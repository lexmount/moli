mod worlds;

use super::super::*;
use super::FOREIGN_IDENTITY_LIVE_HANDLE_SLOT;
use super::js_values::{bound_node_type, js_child_node_objects, js_node_type};
use crate::{
    dom::native::NodeType,
    dom_parser::{ForeignNodeKey, map_live_value_to_foreign},
    native_bridge::document::{DetachedLiveDelegate, canonical_detached_node_object},
    util::set_private_value,
};
use moli_v8_util::CachedPrivateSlot;

#[derive(Clone, Copy, PartialEq)]
enum Pairing {
    Native,
    Snapshot,
    Identity,
}

pub(super) fn pair_adopted_native_node(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    foreign: v8::Local<'_, v8::Object>,
    live_handle: DomHandle,
) -> Option<()> {
    pair_foreign_node_with_live_handle_inner(
        scope,
        runtime_ptr,
        foreign,
        live_handle,
        Pairing::Native,
    )
}

pub(super) fn pair_foreign_node_with_live_handle(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    foreign: v8::Local<'_, v8::Object>,
    live_handle: DomHandle,
) -> Option<()> {
    pair_foreign_node_with_live_handle_inner(
        scope,
        runtime_ptr,
        foreign,
        live_handle,
        Pairing::Snapshot,
    )
}

pub(super) fn pair_foreign_node_with_live_handle_for_identity(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    foreign: v8::Local<'_, v8::Object>,
    live_handle: DomHandle,
) -> Option<()> {
    pair_foreign_node_with_live_handle_inner(
        scope,
        runtime_ptr,
        foreign,
        live_handle,
        Pairing::Identity,
    )
}

fn pair_foreign_node_with_live_handle_inner(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    foreign: v8::Local<'_, v8::Object>,
    live_handle: DomHandle,
    mode: Pairing,
) -> Option<()> {
    let attach_live_delegate = mode != Pairing::Identity;
    let foreign = v8::Local::new(scope, foreign);
    let foreign = canonical_detached_node_object(scope, foreign)?;
    let live_wrapper = {
        let runtime = unsafe { &mut *runtime_ptr };
        runtime
            .native_bridge_mut()
            .wrap_handle(scope, runtime_ptr, live_handle)?
    };
    // The delegate Local protects the destination until the private edge
    // is installed. A native factory facade keeps the delegate on its
    // backing. Its original numeric slot belongs to the source.
    // Identity-only aliases still publish an untraced destination number.
    let traced = attach_live_delegate
        && web_api_interfaces::Node::is_instance(scope, foreign)
        && unsafe { &*runtime_ptr }
            .native_bridge()
            .identity
            .traces_adoption_delegate(scope, live_handle, live_wrapper);
    if !traced {
        unsafe { &mut *runtime_ptr }
            .native_bridge_mut()
            .identity
            .retain_snapshot_nodes(&[live_handle]);
    }
    let foreign_children = (mode != Pairing::Native).then(|| js_child_node_objects(scope, foreign));
    // Read before installing the delegate, or the comparison could end up
    // comparing the destination against itself. Unbound foreign objects
    // keep their original script-visible fallback and evaluation order.
    let source_type = bound_node_type(scope, foreign);
    let mut views = Vec::new();
    let mut other_worlds = Vec::new();
    if attach_live_delegate {
        // Resolve the previous host before the wrapper starts forwarding to
        // the new node. Identity-only lookups and importNode leave it alone.
        let previous = node_runtime_and_handle_from_object_or_detached(scope, foreign).ok();
        if let Some((source, node)) = previous
            && source != runtime_ptr
            && let Some(context) = super::super::node_collection_context(scope, source, foreign)
        {
            views =
                crate::native_bridge::identity::live_views_for_transfer(scope, context.owner, node);
            other_worlds = worlds::existing_wrappers(scope, context.owner, node, foreign);
        }
        set_detached_live_delegate(scope, foreign, live_wrapper)?;
        if let Some((source, node)) = previous
            && source != runtime_ptr
        {
            unsafe { &mut *runtime_ptr }.adopt_node_listeners(
                scope,
                unsafe { &mut *source },
                node,
                live_handle,
                live_wrapper,
            );
        }
    }
    if foreign_node_type_matches_live_node(scope, runtime_ptr, foreign, source_type, live_handle) {
        set_live_wrapper_foreign_wrapper(scope, live_wrapper, foreign)?;
        if !views.is_empty() {
            crate::native_bridge::collections::transfer_live_views(
                scope,
                runtime_ptr,
                live_handle,
                foreign,
                views,
            )?;
        }
        for alias in other_worlds {
            // A world can retire during a cross-Page transfer. Its removal
            // must not abort adoption in the initiating world.
            let _ = alias.transfer(scope, foreign, live_wrapper, live_handle);
        }
        if !attach_live_delegate {
            set_foreign_identity_live_handle(scope, foreign, live_handle);
        }
    }

    // Each native child is paired independently by its original handle.
    // Native accessors already resolve the delegate. Writing to the public
    // object here could invoke arbitrary setters during the transfer.
    let Some(foreign_children) = foreign_children else {
        return Some(());
    };
    let live_children = {
        let runtime = unsafe { &*runtime_ptr };
        runtime
            .dom_host()
            .node(live_handle)
            .map(|node| node.child_ids(runtime.dom_host().dom()).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    for (foreign_child, live_child) in foreign_children.into_iter().zip(live_children) {
        pair_foreign_node_with_live_handle_inner(
            scope,
            runtime_ptr,
            foreign_child,
            live_child,
            mode,
        )?;
    }
    if attach_live_delegate {
        sync_foreign_node_core_from_live_delegate(scope, foreign, live_wrapper);
    }
    Some(())
}

fn foreign_node_type_matches_live_node(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    foreign: v8::Local<'_, v8::Object>,
    source_type: Option<i32>,
    live_handle: DomHandle,
) -> bool {
    let Some(foreign_type) = source_type.or_else(|| js_node_type(scope, foreign)) else {
        return false;
    };
    let Some(live_type) = unsafe { &*runtime_ptr }
        .dom_host()
        .node(live_handle)
        .map(|node| node.node_type())
    else {
        return false;
    };
    matches!(
        (foreign_type, live_type),
        (1, NodeType::Element)
            | (3, NodeType::Text)
            | (4, NodeType::CDataSection)
            | (7, NodeType::ProcessingInstruction)
            | (8, NodeType::Comment)
            | (9, NodeType::Document)
            | (10, NodeType::DocumentType)
            | (11, NodeType::DocumentFragment)
    )
}

fn sync_foreign_node_core_from_live_delegate(
    scope: &mut v8::PinScope<'_, '_>,
    foreign: v8::Local<'_, v8::Object>,
    live_wrapper: v8::Local<'_, v8::Object>,
) {
    for key in [
        "ownerDocument",
        "parentNode",
        "parentElement",
        "firstChild",
        "lastChild",
        "previousSibling",
        "nextSibling",
        "isConnected",
    ] {
        if let Some(value) = live_wrapper.get(scope, v8str(scope, key).into()) {
            let value = map_live_value_to_foreign(scope, value);
            let _ = foreign.set(scope, v8str(scope, key).into(), value);
        }
    }
}

// This private key only exists after the first foreign backing is paired.
// Store the symbol on the isolate so all realms (including retained ones)
// agree on forwarding. A delegate never becomes an isolate root.
#[inline]
pub(in crate::native_bridge) fn live_delegate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    backing: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    DetachedLiveDelegate::get_object(scope, backing)
}

fn set_detached_live_delegate(
    scope: &mut v8::PinScope<'_, '_>,
    foreign: v8::Local<'_, v8::Object>,
    live_wrapper: v8::Local<'_, v8::Object>,
) -> Option<()> {
    let foreign = v8::Local::new(scope, foreign);
    let foreign = node_backing_object(foreign)?;
    let live_wrapper = v8::Local::new(scope, live_wrapper);
    // Rebinding to the backing itself restores its own runtime/handle. Clear
    // any previous delegate rather than leaving it stale or creating a cycle.
    let delegate = if foreign == live_wrapper {
        v8::undefined(scope).into()
    } else {
        live_wrapper.into()
    };
    let key = DetachedLiveDelegate::key(scope)?;
    foreign.set_private(scope, key, delegate)?.then_some(())
}

fn set_live_wrapper_foreign_wrapper(
    scope: &mut v8::PinScope<'_, '_>,
    live_wrapper: v8::Local<'_, v8::Object>,
    foreign: v8::Local<'_, v8::Object>,
) -> Option<()> {
    ForeignNodeKey::set(scope, live_wrapper, foreign.into());
    Some(())
}

fn set_foreign_identity_live_handle(
    scope: &mut v8::PinScope<'_, '_>,
    foreign: v8::Local<'_, v8::Object>,
    live_handle: DomHandle,
) {
    let foreign = v8::Local::new(scope, foreign);
    let Some(foreign) = node_backing_object(foreign) else {
        return;
    };
    let value = v8::BigInt::new_from_u64(scope, live_handle.index() as u64);
    set_private_value(
        scope,
        foreign,
        FOREIGN_IDENTITY_LIVE_HANDLE_SLOT,
        value.into(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_bridge::document::DETACHED_LIVE_DELEGATE_SLOT;
    use std::pin::pin;

    #[test]
    fn live_delegate_rejects_proxies_and_clears_self_rebinding() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(v8::CreateParams::default());
        let scope = pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let backing = moli_webapi_declare::web_api_object(scope);
        crate::web_api_interfaces::Node::DESCRIPTOR
            .initialize(scope, backing)
            .unwrap();
        let handler = crate::util::new_null_prototype_object(scope);
        let proxy = v8::Proxy::new(scope, backing, handler).unwrap();
        let delegate = v8::Object::new(scope);

        assert!(live_delegate(scope, backing).is_none());
        assert_eq!(DetachedLiveDelegate::get_object(scope, backing), None);
        assert!(DetachedLiveDelegate::cached_key(scope).is_none());
        assert!(set_detached_live_delegate(scope, proxy.into(), delegate).is_none());
        assert_eq!(DetachedLiveDelegate::get_object(scope, backing), None);
        set_detached_live_delegate(scope, backing, delegate).unwrap();
        assert_eq!(live_delegate(scope, backing), Some(delegate));
        // Borrowing a binding from another realm must not hide the delegate.
        {
            let other = v8::Context::new(scope, Default::default());
            let scope = &mut v8::ContextScope::new(scope, other);
            assert_eq!(live_delegate(scope, backing), Some(delegate));
        }
        assert_eq!(
            DetachedLiveDelegate::get_object(scope, backing),
            Some(delegate)
        );
        assert_eq!(
            crate::util::get_private_object(scope, backing, DETACHED_LIVE_DELEGATE_SLOT),
            Some(delegate)
        );
        assert!(
            crate::util::get_private_value(scope, proxy.into(), DETACHED_LIVE_DELEGATE_SLOT)
                .is_none()
        );

        assert!(set_detached_live_delegate(scope, proxy.into(), backing).is_none());
        assert_eq!(
            DetachedLiveDelegate::get_object(scope, backing),
            Some(delegate)
        );
        set_detached_live_delegate(scope, backing, backing).unwrap();
        assert!(live_delegate(scope, backing).is_none());
        assert_eq!(DetachedLiveDelegate::get_object(scope, backing), None);
        assert!(
            crate::util::get_private_object(scope, backing, DETACHED_LIVE_DELEGATE_SLOT).is_none(),
            "returning to the original backing must neither keep the old delegate nor delegate to itself"
        );
        assert!(
            crate::util::get_private_value(scope, proxy.into(), DETACHED_LIVE_DELEGATE_SLOT)
                .is_none()
        );
    }
}
