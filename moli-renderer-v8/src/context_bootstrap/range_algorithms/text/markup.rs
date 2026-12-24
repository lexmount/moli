//! Native HTML for clipboard and drag selections. Clone into a detached DOM
//! so author callbacks and live DOM mutations cannot affect the source.
use super::{
    RangeTextBounds, SelectionTextState, UserSelect, selection_text_active_modal_dialog,
    selection_text_is_inert,
};
use crate::document_runtime::DomHandle;
use crate::dom::native::{DomHost, NativeDom, Node};
use crate::native_bridge::{
    DocumentSelectionSnapshot, PageScriptHost,
    element::{StyleObservation, selection_text_style, text_source_is_in_rendered_content},
};
use std::cmp::Ordering;

#[cfg(feature = "devtools")]
pub(crate) fn element_html(runtime: &PageScriptHost, source: DomHandle) -> Option<String> {
    let host = runtime.dom_host();
    let document = host.owner_document_handle(source)?;
    let base = runtime.document_base_url_for_handle(document);
    let mut scratch = DomHost::from_dom(NativeDom::new(base.clone()));
    let clone = scratch.import_foreign_node(scratch.document_handle(), host.dom(), source, true)?;
    resolve_markup_urls(&mut scratch, clone, &base);
    scratch.dom().outer_html(clone)
}

fn contains(host: &DomHost, ancestor: DomHandle, mut node: DomHandle) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        let Some(parent) = host.parent_node(node) else {
            return false;
        };
        node = parent;
    }
}

fn inline_container(host: &DomHost, node: DomHandle) -> bool {
    host.node(node)
        .and_then(Node::as_element)
        .is_some_and(|element| {
            !matches!(
                element.local_name(),
                "html"
                    | "head"
                    | "body"
                    | "div"
                    | "p"
                    | "section"
                    | "article"
                    | "main"
                    | "header"
                    | "footer"
                    | "nav"
                    | "aside"
                    | "blockquote"
                    | "pre"
                    | "ul"
                    | "ol"
                    | "li"
                    | "table"
                    | "thead"
                    | "tbody"
                    | "tfoot"
                    | "tr"
                    | "td"
                    | "th"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
            )
        })
}

fn table_part(host: &DomHost, node: DomHandle) -> bool {
    host.node(node)
        .and_then(Node::as_element)
        .is_some_and(|element| {
            matches!(element.local_name(), "thead" | "tbody" | "tfoot" | "tr")
                && element.namespace() == super::XHTML_NS
        })
}

pub(crate) fn selected_html(
    runtime: &PageScriptHost,
    document: DomHandle,
    selection: DocumentSelectionSnapshot,
) -> Option<String> {
    let host = runtime.dom_host();
    let (start, end) = selection.ordered_in_dom(host)?;
    let range = RangeTextBounds {
        start: start.container,
        start_offset: start.offset,
        end: end.container,
        end_offset: end.offset,
    };
    let mut root = range.start;
    while !contains(host, root, range.end) {
        root = host.parent_node(root)?;
    }
    // Keep surrounding inline semantics. A row or section also needs its
    // table context to survive parsing the fragment outside a table.
    let editor = host.dom().contenteditable_editing_host(root);
    while let Some(parent) = host.parent_node(root)
        && (table_part(host, root) || (Some(root) != editor && inline_container(host, parent)))
    {
        root = parent;
    }
    let base = runtime.document_base_url_for_handle(document);
    let mut markup = SelectionMarkup {
        runtime,
        styles: StyleObservation::new(runtime),
        range,
        state: SelectionTextState {
            active_modal_dialog: selection_text_active_modal_dialog(runtime, document),
            ..Default::default()
        },
        scratch: DomHost::from_dom(NativeDom::new(base.clone())),
    };
    let fragment = markup.scratch.create_document_fragment();
    let source = host.node(root)?;
    // An inline span editor contains the selection. Copy its contents
    // without duplicating the editor when pasting into the same text run.
    // Keep semantic wrappers such as links and emphasis.
    let span_editor = Some(root) == editor && host.is_html_element_named(root, "span");
    if (inline_container(host, root) && !span_editor)
        || source.is_text()
        || source.is_cdata_section()
        || source
            .as_element()
            .is_some_and(|el| el.is_html_element("table"))
    {
        markup.append(root, fragment)?;
    } else {
        for child in host.child_handles(root) {
            markup.append(child, fragment)?;
        }
    }
    resolve_markup_urls(&mut markup.scratch, fragment, &base);
    markup
        .scratch
        .inner_html(fragment)
        .filter(|html| !html.is_empty())
}

struct SelectionMarkup<'a> {
    runtime: &'a PageScriptHost,
    styles: StyleObservation<'a>,
    range: RangeTextBounds,
    state: SelectionTextState,
    scratch: DomHost,
}

impl SelectionMarkup<'_> {
    fn append(&mut self, node: DomHandle, destination: DomHandle) -> Option<()> {
        let host = self.runtime.dom_host();
        let parent = host.parent_node(node)?;
        let index = u32::try_from(host.child_index(parent, node)?).ok()?;
        let range = self.range;
        let order = |container, offset, other| {
            crate::range_boundary::point_order_in_dom(host, container, offset, parent, other)
        };
        if order(range.end, range.end_offset, index)? != Ordering::Greater
            || order(range.start, range.start_offset, index + 1)? != Ordering::Less
        {
            return Some(());
        }
        let source = host.node(node)?;
        if selection_text_is_inert(self.runtime, node, self.state) {
            return Some(());
        }
        let clone = if source.is_text() || source.is_cdata_section() {
            if !self
                .styles
                .allows_text_selection(host.flat_tree_parent(node), UserSelect::Auto)
                || !text_source_is_in_rendered_content(&mut self.styles, node)
            {
                return Some(());
            }
            let units = self.runtime.character_data_utf16_units(node)?;
            let start = if node == range.start {
                range.start_offset as usize
            } else {
                0
            };
            let end = if node == range.end {
                range.end_offset as usize
            } else {
                units.len()
            };
            if start >= end {
                return Some(());
            }
            self.scratch
                .create_text_node(String::from_utf16_lossy(units.get(start..end)?))
        } else if let Some(element) = source.as_element() {
            if selection_text_style(&mut self.styles, node).is_none()
                || element.is_html_element("script")
                || element.is_inline_style_element()
            {
                return Some(());
            }
            let clone = self.scratch.import_foreign_node(
                self.scratch.document_handle(),
                host.dom(),
                node,
                false,
            )?;
            for child in host.child_handles(node) {
                self.append(child, clone)?;
            }
            // Intersecting an ancestor at an edge (e.g. row, 0) need not
            // include any of its contents. Do keep fully selected empty cells.
            if self.scratch.child_handles(clone).next().is_none()
                && (order(range.start, range.start_offset, index)? == Ordering::Greater
                    || order(range.end, range.end_offset, index + 1)? == Ordering::Less)
            {
                return Some(());
            }
            if element.has_attribute("style")
                && let Some(style) = self.runtime.element_inline_style_declaration_state(node)
                && style.block.property_is_declared("opacity")
            {
                let mut block = style.block.clone();
                block.remove_property("opacity");
                let css = block.css_text();
                if css.is_empty() {
                    self.scratch.remove_attribute(clone, "style");
                } else {
                    self.scratch.set_attribute(clone, "style", &css);
                }
            }
            clone
        } else {
            return Some(());
        };
        self.scratch.append_child(destination, clone).then_some(())
    }
}

fn resolve_markup_urls(scratch: &mut DomHost, root: DomHandle, base: &url::Url) {
    let updates: Vec<_> = scratch
        .node(root)
        .and_then(Node::as_element)
        .map(|element| {
            element
                .attributes()
                .iter()
                .filter(|attribute| {
                    attribute.namespace().is_empty()
                        && matches!(
                            attribute.local_name(),
                            "href" | "src" | "action" | "formaction" | "poster" | "cite"
                        )
                })
                .filter_map(|attribute| {
                    base.join(attribute.value())
                        .ok()
                        .map(|url| (attribute.local_name().to_owned(), url.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    for (name, value) in updates {
        scratch.set_attribute(root, &name, &value);
    }
    for child in scratch.child_nodes(root).unwrap_or_default() {
        resolve_markup_urls(scratch, child, base);
    }
}
