use super::{
    DomHandle, InputEventCoordinates, PageScriptHost,
    activation::hyperlink_download_initiator,
    contenteditable_editing_host, image_selected_source, is_text_control,
    is_text_control_user_editable,
    url_attributes::{parsed_hyperlink_url, parsed_url_attribute_value},
};
use crate::runtime::{RendererViewportContextMenu, RendererViewportMenuResource};

pub(crate) fn viewport_context_menu(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    target: DomHandle,
    point: InputEventCoordinates,
) -> Option<Box<RendererViewportContextMenu>> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    if !dom.is_connected(target) || runtime.has_pending_location_navigation() {
        return None;
    }

    let mut menu = RendererViewportContextMenu {
        backend_node_id: runtime.renderer_backend_node_id_for_live_handle(target),
        allows_downloads: runtime.document_allows_downloads_for_handle(target),
        image: image_selected_source(runtime, target)
            .and_then(|src| parsed_url_attribute_value(runtime, target, &src))
            .map(|url| RendererViewportMenuResource {
                url,
                suggested_filename: None,
                initiator: hyperlink_download_initiator(scope, runtime_ptr, target),
            }),
        ..Default::default()
    };
    let active = runtime.active_element_handle();
    let mut current = Some(target);
    while let Some(node) = current {
        if menu.link.is_none()
            && let Some(url) = parsed_hyperlink_url(runtime, node)
        {
            menu.link = Some(RendererViewportMenuResource {
                url,
                suggested_filename: super::element_attribute(runtime, node, "download")
                    .filter(|value| !value.is_empty()),
                initiator: hyperlink_download_initiator(scope, runtime_ptr, node),
            });
        }
        if Some(node) == active {
            if is_text_control_user_editable(runtime, node) {
                menu.editor_target = Some(node.index_u32());
            } else if is_text_control(runtime, node) {
                // Read-only controls have a selection but no writable editor.
                menu.selected_text =
                    crate::context_bootstrap::viewport_edit::selected_viewport_text(
                        scope,
                        runtime_ptr,
                    );
            } else if let Some(editor) = contenteditable_editing_host(runtime, node) {
                menu.editor_target = Some(editor.index_u32());
            }
        }
        current = dom.flat_tree_parent(node);
    }
    // A selection elsewhere in the document does not belong to this click.
    if menu.editor_target.is_none()
        && menu.selected_text.is_none()
        && let Some(selection) = crate::context_bootstrap::document_selection_drag_snapshot_at_point(
            scope,
            runtime_ptr,
            target,
            point.client_x,
            point.client_y,
        )
        && let Some(owner) = runtime.input_owner_for_document(selection.document)
    {
        menu.copy_target = crate::runtime::RendererViewportCopyTarget::document(owner);
        menu.selected_text = Some(selection.text);
    }
    Some(Box::new(menu))
}
