use super::shared::{STYLE_SHEETS_SLOT, object_bool_property};
use crate::{
    context_bootstrap::set_style_sheet_list_contents,
    document_runtime::DomHandle,
    dom::native::DomHost,
    native_bridge::wrapped_handle_value,
    util::{context_host_ptr_from_global_bridge, object_property_as_object},
};

pub(super) fn sync_document_style_sheets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<'s, v8::Object>,
    dom_host: &DomHost,
    handle: DomHandle,
) -> Option<v8::Local<'s, v8::Object>> {
    let list = object_property_as_object(scope, holder, STYLE_SHEETS_SLOT)?;
    let mut sheets = Vec::new();
    let runtime_ptr = context_host_ptr_from_global_bridge(scope)?;

    let candidates = dom_host.stylesheet_candidate_handles_for_tree_scope(handle);
    for sheet_handle in candidates.iter().copied() {
        let Some(node) = dom_host.node(sheet_handle) else {
            continue;
        };
        if let Some(element) = node.as_element() {
            if !crate::style_engine::stylesheet_owner_type_is_supported(element) {
                continue;
            }
        } else if node.xml_stylesheet_instruction().is_none() {
            continue;
        }
        // Adoption keeps the public wrapper, even when the document changes.
        let Some(wrapper) = wrapped_handle_value(scope, runtime_ptr, sheet_handle)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        else {
            continue;
        };
        if node
            .as_element()
            .is_some_and(|element| element.local_name() == "link")
            && object_bool_property(scope, wrapper, "disabled").unwrap_or(false)
        {
            continue;
        }
        let Some(sheet) = crate::native_bridge::element::style_sheet_for_element(scope, wrapper)
        else {
            continue;
        };
        if sheet.is_null_or_undefined() {
            continue;
        }
        sheets.push(sheet.into());
    }

    set_style_sheet_list_contents(scope, list, &sheets);
    Some(list)
}
