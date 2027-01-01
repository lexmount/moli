use crate::{document_runtime::DomHandle, dom::native::DomHost, native_bridge::PageScriptHost};

pub(crate) fn is_shadow_including_rooted_in_document(host: &DomHost, handle: DomHandle) -> bool {
    shadow_including_root_document_handle(host, handle).is_some()
}

pub(super) fn shadow_including_root_document_handle(
    host: &DomHost,
    handle: DomHandle,
) -> Option<DomHandle> {
    let dom = host.dom();
    let mut current = dom.node_ref(handle)?;
    loop {
        if current.value().is_document() {
            return Some(current.id());
        }
        current = match current.parent() {
            Some(parent) => parent,
            None => dom.node_ref(host.shadow_root_host(current.id())?)?,
        };
    }
}

pub(crate) fn is_shadow_including_rooted_in_browsing_context_document(
    host: &PageScriptHost,
    handle: DomHandle,
) -> bool {
    let Some(document_handle) = shadow_including_root_document_handle(host.dom_host(), handle)
    else {
        return false;
    };
    document_handle == host.dom_host().document_handle()
        || host
            .child_browsing_context_host_for_document_handle(document_handle)
            .is_some()
        || host.lightweight_popup_document_is_open(document_handle)
}
