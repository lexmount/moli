//! Native default drag data. DOM reads and markup cloning stay below the JS
//! wrapper layer, including when authors replace Selection/Range methods.

use crate::context_bootstrap::selection_markup::{element_html, selected_html};
use crate::document_runtime::DomHandle;
use crate::dom::native::Node;
use crate::native_bridge::PageScriptHost;
use crate::runtime::{RendererDragData, RendererDragDataItem};

fn empty_data() -> RendererDragData {
    RendererDragData {
        items: Vec::new(),
        files: Vec::new(),
        directories: Vec::new(),
        drag_operations_mask: 19,
    }
}

fn string_item(mime_type: &str, data: String) -> RendererDragDataItem {
    RendererDragDataItem {
        mime_type: mime_type.to_owned(),
        data,
        title: None,
        base_url: None,
    }
}

pub(super) fn selection_drag_data_at_point(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    handle: DomHandle,
    x: f64,
    y: f64,
) -> Option<RendererDragData> {
    let selection = crate::context_bootstrap::document_selection_drag_snapshot_at_point(
        scope,
        runtime_ptr,
        handle,
        x,
        y,
    )?;
    let runtime = unsafe { &*runtime_ptr };
    let mut data = empty_data();
    if let Some(markup) = selected_html(runtime, selection.document, selection.range) {
        let mut html = string_item("text/html", markup);
        html.base_url = Some(
            runtime
                .document_url_for_handle(selection.document)
                .to_string(),
        );
        data.items.push(html);
    }
    // Blink's WriteSelection exports rendered text and replaces NBSP without
    // changing the selected HTML's whitespace or formatting.
    data.items.push(string_item(
        "text/plain",
        selection.text.replace('\u{00a0}', " "),
    ));
    Some(data)
}

pub(super) fn element_drag_data(runtime: &PageScriptHost, source: DomHandle) -> RendererDragData {
    let mut data = empty_data();
    let host = runtime.dom_host();
    let Some(element) = host.node(source).and_then(Node::as_element) else {
        return data;
    };
    if element.is_html_element("img") {
        let Some(document) = host.owner_document_handle(source) else {
            return data;
        };
        let Some(image_url) = crate::native_bridge::element::image_selected_source(runtime, source)
            .and_then(|selected| {
                runtime
                    .document_base_url_for_handle(document)
                    .join(&selected)
                    .ok()
            })
        else {
            return data;
        };
        let mut ancestor = host.parent_node(source);
        let mut link_url = None;
        while let Some(handle) = ancestor {
            if host
                .node(handle)
                .and_then(Node::as_element)
                .is_some_and(|element| element.is_html_element("a"))
                && let Some(url) = resolved_attribute_url(runtime, handle, "href")
            {
                link_url = Some(url);
                break;
            }
            ancestor = host
                .parent_node(handle)
                .or_else(|| host.shadow_root_host(handle));
        }
        let mut uri = string_item(
            "text/uri-list",
            link_url.as_ref().unwrap_or(&image_url).to_string(),
        );
        uri.title = Some(element.attribute("alt").unwrap_or_default().to_owned());
        data.items.push(uri);
        if let Some(html) = element_html(runtime, source) {
            data.items.push(string_item("text/html", html));
        }
        // The ready image resource retains decoded pixels/SVG, not the source
        // response's encoded bytes, content type and download filename. Until
        // those are available together, preserve URL/HTML without inventing a
        // filesystem path or claiming an original image File.
    } else if element.is_html_element("a")
        && let Some(url) = resolved_attribute_url(runtime, source, "href")
    {
        let mut uri = string_item("text/uri-list", url.to_string());
        uri.title = Some(
            host.text_content(source)
                .unwrap_or_default()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        );
        data.items.push(uri);
        data.items.push(string_item("text/plain", url.to_string()));
        if let Some(html) = element_html(runtime, source) {
            let mut item = string_item("text/html", html);
            item.base_url = Some(url.to_string());
            data.items.push(item);
        }
    }
    data
}

fn resolved_attribute_url(
    runtime: &PageScriptHost,
    source: DomHandle,
    attribute: &str,
) -> Option<url::Url> {
    let host = runtime.dom_host();
    let value = host.node(source)?.as_element()?.attribute(attribute)?;
    let document = host.owner_document_handle(source)?;
    runtime
        .document_base_url_for_handle(document)
        .join(value)
        .ok()
}
