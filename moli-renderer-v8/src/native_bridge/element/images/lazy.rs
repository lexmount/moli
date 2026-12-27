//! Sampled lazy-image request admission.
//!
//! Lazy loading is a resource decision, not observable geometry. It must not
//! force layout or retain a layout world. The renderer instead inspects its
//! one latest owned [`FrozenLayoutTree`] and combines that sampled geometry
//! with live scroll offsets. A later fresh screenshot or screencast frame
//! naturally replaces the sample.

use super::super::lazy_loading::LazyLoadTarget;
pub(super) use super::super::lazy_loading::is_lazy_loading_attribute;
use super::src::image_selected_request_key;
use crate::{document_runtime::DomHandle, dom::native::Node, native_bridge::PageScriptHost};
use moli_layout::FrozenLayoutTree;

pub(super) fn image_uses_lazy_loading(runtime: &PageScriptHost, node: &Node) -> bool {
    LazyLoadTarget::Image.uses_lazy_loading(runtime, node)
}

pub(super) fn image_load_is_deferred(runtime: &PageScriptHost, handle: DomHandle) -> bool {
    let Some(node) = runtime.dom_host().node(handle) else {
        return false;
    };
    if !image_uses_lazy_loading(runtime, node) {
        return false;
    }
    if !node.is_connected() {
        return true;
    }

    // A pending exact request proves that this source was already admitted.
    // Keep terminal error events deliverable as well as successful decodes;
    // readiness alone cannot represent a failed admitted request.
    if runtime.pending_image_load_event(handle).is_some() {
        return false;
    }
    if let Some(document) = runtime.dom_host().owner_document_handle(handle)
        && image_selected_request_key(runtime, handle)
            .is_some_and(|request_key| runtime.has_ready_image_request(document, &request_key))
    {
        return false;
    }
    true
}

pub(super) fn revealed_lazy_image_handles(
    runtime: &PageScriptHost,
    document: DomHandle,
    output: &FrozenLayoutTree<DomHandle>,
) -> Vec<DomHandle> {
    let mut candidates = runtime
        .dom_host()
        .html_elements_by_local_name_in_shadow_including_subtree(document, "img");
    candidates.retain(|&handle| {
        lazy_image_admission(runtime, document, handle).is_some()
            && LazyLoadTarget::is_near_live_viewport(runtime, document, output, handle)
    });
    // The tag index is unordered. Keep the arena order used for request admission.
    candidates.sort_unstable_by_key(|handle| handle.index());
    candidates
}

pub(super) fn lazy_image_is_revealed(
    runtime: &PageScriptHost,
    document: DomHandle,
    handle: DomHandle,
) -> bool {
    lazy_image_admission(runtime, document, handle).is_some()
        && runtime
            .with_latest_layout_tree_for_document(document, |tree| {
                LazyLoadTarget::is_near_live_viewport(runtime, document, tree, handle)
            })
            .unwrap_or(false)
}

pub(super) enum LazyImageAdmission {
    Start,
    Reload,
    Density(f64),
}

pub(super) fn lazy_image_admission(
    runtime: &PageScriptHost,
    document: DomHandle,
    handle: DomHandle,
) -> Option<LazyImageAdmission> {
    let dom = runtime.dom_host();
    let node = dom.node(handle)?;
    if !node.is_connected()
        || dom.owner_document_handle(handle) != Some(document)
        || !image_uses_lazy_loading(runtime, node)
        || dom.is_svg_use_instance_member(handle)
    {
        return None;
    }
    if !node.as_element()?.image_load_dispatched()
        && runtime.pending_image_load_event(handle).is_none()
    {
        return Some(LazyImageAdmission::Start);
    }
    super::src::auto_source_change(runtime, document, handle)
}
