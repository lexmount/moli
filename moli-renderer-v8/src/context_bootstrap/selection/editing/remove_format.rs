use super::block_selection::{is_inline_node, node_edges, ordered_selection, selection_overlap};
use super::bookmarks::{SelectionBookmark, restore_editing_selection};
use super::{
    boundary_at_ancestor_edge, boundary_order, is_inline_formatting, is_prohibited_paragraph_child,
    lift_editing_boundary, move_editing_nodes, unwrap_editing_element,
};
use crate::context_bootstrap::selection::selection_range;
use crate::context_bootstrap::selection_value_for_window;
use crate::custom_elements::with_custom_element_reaction_scope;
use crate::document_runtime::DomHandle;
use crate::dom::native::{ContentEditableState, DomHost, Node, NodeType};
use crate::native_bridge::element::{
    raw_inline_style_property_value, set_style_property_from_object, style_for_element_handle,
};
use crate::native_bridge::{
    PageScriptHost, SelectionBoundarySnapshot as Boundary, document::XHTML_NS,
};

mod inherited_style;
use inherited_style::{InheritedFormattingEdit, inherited_formatting};

pub(crate) fn remove_editable_selection_formatting(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<bool> {
    let runtime = unsafe { &*runtime_ptr };
    let [start, end] = ordered_selection(runtime, document)?;
    let dom = runtime.dom_host();
    let first = outward_boundary(dom, host, start, false);
    let last = outward_boundary(dom, host, end, true);
    if !boundary_order(dom, first, last)?.is_lt() {
        return Some(false);
    }

    let backward = runtime.document_selection_is_backward(document);
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let range = selection_range(scope, selection)?;
    let mut bookmarks = [
        SelectionBookmark::new(dom, start, false),
        SelectionBookmark::new(dom, end, true),
    ];
    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        let mut edit = RemoveFormatting {
            scope,
            runtime_ptr,
            document,
            bookmarks: &mut bookmarks,
        };
        let changed = edit.apply(host, &is_editable)?;
        if changed {
            restore_editing_selection(
                scope,
                unsafe { &*runtime_ptr }.dom_host(),
                selection,
                range,
                &bookmarks,
                backward,
            )?;
        }
        Some(changed)
    })
}

fn outward_boundary(dom: &DomHost, host: DomHandle, point: Boundary, end: bool) -> Boundary {
    // Include fully selected wrappers and exclude siblings that merely touch
    // the selection.
    let inward_edge = lift_editing_boundary(dom, host, point, !end);
    if inward_edge != point {
        inward_edge
    } else {
        lift_editing_boundary(dom, host, point, end)
    }
}

fn is_formatting_element(node: &Node) -> bool {
    is_inline_formatting(node)
        || node.as_element().is_some_and(|element| {
            element.namespace() == XHTML_NS
                && element.content_editable_state() == ContentEditableState::Inherit
                && !element.has_attribute("inert")
                && matches!(
                    element.local_name(),
                    "abbr"
                        | "acronym"
                        | "bdi"
                        | "bdo"
                        | "blink"
                        | "cite"
                        | "dfn"
                        | "ins"
                        | "kbd"
                        | "nobr"
                        | "q"
                        | "samp"
                        | "var"
                )
        })
}

fn specified_formatting(runtime: &PageScriptHost, element: DomHandle) -> Vec<&'static str> {
    if !runtime.dom_host().has_attribute_ns(element, None, "style") {
        return Vec::new();
    }
    [
        "font-weight",
        "font-family",
        "font-size",
        "color",
        "background-color",
        "font-style",
        "text-decoration-line",
        "vertical-align",
    ]
    .into_iter()
    .filter(|property| {
        let Some(value) = raw_inline_style_property_value(runtime, element, property) else {
            return false;
        };
        match *property {
            "background-color" => is_inline_node(runtime, element),
            "vertical-align" => matches!(value.as_str(), "sub" | "super"),
            _ => true,
        }
    })
    .collect()
}

struct RemoveFormatting<'a, 's, 'p> {
    scope: &'a mut v8::PinScope<'s, 'p>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    bookmarks: &'a mut [SelectionBookmark; 2],
}

impl RemoveFormatting<'_, '_, '_> {
    fn apply(
        &mut self,
        host: DomHandle,
        is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    ) -> Option<bool> {
        let mut changed = self.split_endpoint(host, true, is_editable)?;
        changed |= self.split_endpoint(host, false, is_editable)?;

        let bounds = [self.endpoint(host, false)?, self.endpoint(host, true)?];
        let mut elements = Vec::new();
        let mut inherited_edits = Vec::new();
        let mut pending = self.dom().child_handles_reversed(host).collect::<Vec<_>>();
        while let Some(handle) = pending.pop() {
            let Some(cuts) = selection_overlap(self.dom(), handle, bounds)? else {
                continue;
            };
            if !is_editable(self.runtime(), handle) || !self.dom().node(handle)?.is_element() {
                continue;
            }
            pending.extend(self.dom().child_handles_reversed(handle));
            if cuts.iter().all(Option::is_none) {
                elements.push(handle);
            } else if let Some(edit) =
                InheritedFormattingEdit::plan(self.runtime(), handle, bounds, is_editable)?
            {
                inherited_edits.push(edit);
            }
        }
        for edit in inherited_edits {
            edit.apply(self)?;
            changed = true;
        }
        for handle in elements {
            if is_formatting_element(self.dom().node(handle)?) {
                unwrap_editing_element(self.scope, self.runtime_ptr, handle, self.bookmarks)?;
                changed = true;
            } else {
                let properties = specified_formatting(self.runtime(), handle);
                changed |= self.clear_style(handle, &properties)?;
            }
        }
        Some(changed)
    }

    fn endpoint(&self, host: DomHandle, end: bool) -> Option<Boundary> {
        let point = self.bookmarks[usize::from(end)].resolve(self.dom())?;
        Some(outward_boundary(self.dom(), host, point, end))
    }

    fn split_endpoint(
        &mut self,
        host: DomHandle,
        end: bool,
        is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    ) -> Option<bool> {
        let mut point = self.endpoint(host, end)?;
        let ancestor =
            std::iter::successors(Some(point.container), |&node| self.dom().parent_node(node))
                .take_while(|&node| {
                    node != host
                        && is_editable(self.runtime(), node)
                        && self.dom().node(node).is_some_and(|node| {
                            matches!(node.node_type(), NodeType::Text | NodeType::CDataSection)
                                || (node.namespace() == Some(XHTML_NS)
                                    && !is_prohibited_paragraph_child(node))
                        })
                })
                .filter(|&node| {
                    (self.dom().node(node).is_some_and(is_formatting_element)
                        || (!specified_formatting(self.runtime(), node).is_empty()
                            && is_inline_node(self.runtime(), node)))
                        && boundary_at_ancestor_edge(self.dom(), point, node).is_none()
                })
                .last();
        let is_text = matches!(
            self.dom().node(point.container)?.node_type(),
            NodeType::Text | NodeType::CDataSection
        );
        let split_text_for_inherited_formatting = ancestor.is_none()
            && is_text
            && std::iter::successors(self.dom().parent_node(point.container), |&node| {
                self.dom().parent_node(node)
            })
            .take_while(|&node| node != host && is_editable(self.runtime(), node))
            .any(|node| inherited_formatting(self.runtime(), node).is_some());
        if is_text && (ancestor.is_some() || split_text_for_inherited_formatting) {
            point = self.split_text(point, end)?;
        }
        let Some(ancestor) = ancestor else {
            return Some(split_text_for_inherited_formatting);
        };
        loop {
            let container = point.container;
            point = self.split_element(point)?;
            if container == ancestor {
                return Some(true);
            }
        }
    }

    fn split_text(&mut self, point: Boundary, end: bool) -> Option<Boundary> {
        let units = self.runtime().character_data_utf16_units(point.container)?;
        // Endpoints at text edges have already been lifted into the parent.
        let offset = point.offset as usize;
        let trailing = unsafe { &mut *self.runtime_ptr }.split_text(
            self.scope,
            self.runtime_ptr,
            point.container,
            offset,
            &units,
        )?;
        if !end {
            for bookmark in &mut *self.bookmarks {
                bookmark.follow_split_text(point.container, offset, trailing);
            }
        }
        Some(node_edges(self.dom(), trailing)?.0)
    }

    fn split_element(&mut self, point: Boundary) -> Option<Boundary> {
        let (before, after) = node_edges(self.dom(), point.container)?;
        if point.offset == 0 {
            return Some(before);
        }
        let children = self
            .dom()
            .child_handles(point.container)
            .skip(point.offset as usize)
            .collect::<Vec<_>>();
        if children.is_empty() {
            return Some(after);
        }
        let next = self.dom().next_sibling(point.container);
        let runtime = unsafe { &mut *self.runtime_ptr };
        let trailing = runtime.clone_node(self.scope, self.runtime_ptr, point.container, false)?;
        runtime
            .dom_host_mut()
            .remove_attribute_ns(trailing, None, "id");
        runtime
            .insert_before_appending_to_current_reaction_queue(
                self.scope,
                self.runtime_ptr,
                before.container,
                trailing,
                next,
            )
            .then_some(())?;
        move_editing_nodes(self.scope, self.runtime_ptr, children, trailing, None)?;
        for bookmark in &mut *self.bookmarks {
            bookmark.follow_split_element(point.container, trailing);
        }
        Some(after)
    }

    fn clear_style(&mut self, handle: DomHandle, properties: &[&str]) -> Option<bool> {
        if properties.is_empty() {
            return Some(false);
        }
        let style = style_for_element_handle(self.scope, self.runtime_ptr, handle)?;
        for &property in properties {
            set_style_property_from_object(self.scope, style, property, "", false);
        }
        if self
            .dom()
            .get_attribute_ns(handle, None, "style")
            .as_deref()
            == Some("")
        {
            unsafe { &mut *self.runtime_ptr }
                .remove_attribute_ns_appending_to_current_reaction_queue(
                    self.scope,
                    self.runtime_ptr,
                    handle,
                    None,
                    "style",
                );
        }
        Some(true)
    }

    fn runtime(&self) -> &PageScriptHost {
        unsafe { &*self.runtime_ptr }
    }

    fn dom(&self) -> &DomHost {
        self.runtime().dom_host()
    }
}
