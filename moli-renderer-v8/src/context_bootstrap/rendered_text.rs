use std::ops::Range;

use crate::document_runtime::DomHandle;
use crate::dom::native::{DomHost, NodeType};
use crate::dom_presentation::flat_children;
use crate::native_bridge::{
    PageScriptHost, SelectionBoundarySnapshot,
    element::{
        ElementRenderedStyle, StyleObservation, is_hidden_until_found,
        rendered_element_ignores_dom_children,
    },
};
use crate::style_engine::{ComputedDisplayKind, ComputedWhiteSpaceCollapseKind};

#[derive(Clone, Copy)]
pub(super) struct TextPosition {
    node: DomHandle,
    offset: u32,
    order: usize,
}

impl TextPosition {
    pub(super) fn boundary(self) -> SelectionBoundarySnapshot {
        SelectionBoundarySnapshot {
            container: self.node,
            offset: self.offset,
        }
    }

    pub(super) fn order(self) -> TextOffset {
        (self.order, self.offset)
    }
}

struct TextSpan {
    bytes: Range<usize>,
    start: TextPosition,
    end: TextPosition,
}

#[derive(Default)]
pub(super) struct TextBlock {
    pub(super) text: String,
    pub(super) end_order: usize,
    spans: Vec<TextSpan>,
    pending_space: Option<(TextPosition, TextPosition)>,
}

impl TextBlock {
    fn push(&mut self, text: &str, start: TextPosition, end: TextPosition) {
        let from = self.text.len();
        self.text.push_str(text);
        self.spans.push(TextSpan {
            bytes: from..self.text.len(),
            start,
            end,
        });
    }

    fn append(
        &mut self,
        mut text: &str,
        node: DomHandle,
        order: usize,
        whitespace: ComputedWhiteSpaceCollapseKind,
    ) {
        let collapses = |ch| match whitespace {
            ComputedWhiteSpaceCollapseKind::Preserve
            | ComputedWhiteSpaceCollapseKind::BreakSpaces => false,
            ComputedWhiteSpaceCollapseKind::PreserveBreaks => matches!(ch, ' ' | '\t' | '\u{c}'),
            _ => matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{c}'),
        };
        let mut start = TextPosition {
            node,
            order,
            offset: 0,
        };
        while let Some(first) = text.chars().next() {
            let space = collapses(first);
            let limit = text
                .char_indices()
                .find_map(|(offset, ch)| (collapses(ch) != space).then_some(offset))
                .unwrap_or(text.len());
            let (run, rest) = text.split_at(limit);
            let end = TextPosition {
                offset: start.offset + run.encode_utf16().count() as u32,
                ..start
            };
            if space {
                if !self.text.is_empty() {
                    let beginning = self.pending_space.map_or(start, |(beginning, _)| beginning);
                    self.pending_space = Some((beginning, end));
                }
            } else {
                if let Some((from, to)) = self.pending_space.take() {
                    self.push(" ", from, to);
                }
                self.push(run, start, end);
            }
            text = rest;
            start = end;
        }
    }

    fn finish(&mut self, blocks: &mut Vec<Self>, order: usize) {
        if !self.text.is_empty() {
            self.end_order = order;
            blocks.push(std::mem::take(self));
        }
    }

    pub(super) fn edge(&self, end: bool) -> Option<SelectionBoundarySnapshot> {
        if end {
            Some(self.spans.last()?.end.boundary())
        } else {
            Some(self.spans.first()?.start.boundary())
        }
    }

    // Map a DOM boundary to the rendered UTF-8 string. A collapsed space
    // can represent several UTF-16 units, even in different Text nodes.
    pub(super) fn byte_at(&self, point: TextOffset) -> usize {
        let index = self.spans.partition_point(|span| span.end.order() <= point);
        let Some(span) = self.spans.get(index) else {
            return self.text.len();
        };
        if point <= span.start.order() {
            return span.bytes.start;
        }
        if span.start.node != span.end.node {
            return span.bytes.end;
        }
        let mut remaining = point.1 - span.start.offset;
        let mut byte = span.bytes.start;
        for ch in self.text[span.bytes.clone()].chars() {
            let Some(rest) = remaining.checked_sub(ch.len_utf16() as u32) else {
                break;
            };
            remaining = rest;
            byte += ch.len_utf8();
        }
        byte
    }

    pub(super) fn position(&self, byte: usize, end: bool) -> Option<TextPosition> {
        let index = self.spans.partition_point(|span| {
            if end {
                span.bytes.end < byte
            } else {
                span.bytes.end <= byte
            }
        });
        let span = self.spans.get(index)?;
        if byte == span.bytes.end {
            return Some(span.end);
        }
        Some(TextPosition {
            offset: span.start.offset
                + self.text[span.bytes.start..byte].encode_utf16().count() as u32,
            ..span.start
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WalkEdge {
    Enter,
    Leave,
}

// Find searches the composed tree, including content that a match can
// reveal. A live Range is ordered within one DOM tree and cannot use
// positions from another tree, even when a slot renders them together.
#[derive(Clone, Copy)]
pub(super) enum TextScope {
    Find(DomHandle),
    Range(DomHandle),
}

impl TextScope {
    fn can_reveal(self, runtime: &PageScriptHost, node: DomHandle) -> bool {
        matches!(self, Self::Find(_)) && is_hidden_until_found(runtime, node)
    }
}

pub(super) fn separates_text(display: ComputedDisplayKind) -> bool {
    !matches!(
        display,
        ComputedDisplayKind::Inline | ComputedDisplayKind::Contents
    )
}

pub(super) type TextOffset = (usize, u32);

fn boundary_marker(
    dom: &DomHost,
    scope: TextScope,
    point: SelectionBoundarySnapshot,
) -> Option<(DomHandle, WalkEdge, u32)> {
    if dom.node(point.container)?.character_data_value().is_some() {
        return Some((point.container, WalkEdge::Enter, point.offset));
    }
    if let Some(child) = dom
        .child_handles(point.container)
        .nth(point.offset as usize)
    {
        return Some((child, WalkEdge::Enter, 0));
    }
    let container = match scope {
        TextScope::Find(_) => dom
            .shadow_root_host(point.container)
            .unwrap_or(point.container),
        TextScope::Range(_) => point.container,
    };
    Some((container, WalkEdge::Leave, 0))
}

enum Walk {
    Enter(DomHandle, bool, ComputedWhiteSpaceCollapseKind),
    Leave(DomHandle, bool),
}

pub(super) fn rendered_text<const N: usize>(
    runtime: &PageScriptHost,
    scope: TextScope,
    points: [Option<SelectionBoundarySnapshot>; N],
) -> (Vec<TextBlock>, [Option<TextOffset>; N]) {
    let dom = runtime.dom_host();
    let root = match scope {
        TextScope::Find(document) => dom
            .active_modal_dialog_for_document(document)
            .unwrap_or(document),
        TextScope::Range(root) => root,
    };
    let markers = points.map(|point| point.and_then(|p| boundary_marker(dom, scope, p)));
    let mut cursors = [None; N];
    let mut style = StyleObservation::new(runtime);
    for parent in std::iter::successors(dom.flat_tree_parent(root), |parent| {
        dom.flat_tree_parent(*parent)
    }) {
        if dom.element(parent).is_some() && hides_text_subtree(&mut style, scope, parent) {
            return (Vec::new(), cursors);
        }
    }

    let mut blocks = Vec::new();
    let mut buffer = TextBlock::default();
    let mut stack = vec![Walk::Enter(
        root,
        true,
        ComputedWhiteSpaceCollapseKind::Collapse,
    )];
    let mut order = 0;
    while let Some(visit) = stack.pop() {
        order += 1;
        let (node, edge) = match visit {
            Walk::Enter(node, ..) => (node, WalkEdge::Enter),
            Walk::Leave(node, _) => (node, WalkEdge::Leave),
        };
        for (marker, cursor) in markers.iter().zip(&mut cursors) {
            if let Some((target, target_edge, offset)) = *marker
                && (node, edge) == (target, target_edge)
            {
                *cursor = Some((order, offset));
            }
        }
        let Walk::Enter(_, mut visible, mut whitespace) = visit else {
            if matches!(visit, Walk::Leave(_, true)) {
                buffer.finish(&mut blocks, order);
            }
            continue;
        };
        let Some(native) = dom.node(node) else {
            continue;
        };
        if matches!(native.node_type(), NodeType::Text | NodeType::CDataSection) {
            if visible && let Some(data) = native.character_data_value() {
                buffer.append(data.as_str_lossy(), node, order, whitespace);
            }
            continue;
        }

        let mut separate = false;
        if let Some(element) = native.as_element() {
            if dom.is_inert_in_document(node)
                || rendered_element_ignores_dom_children(element)
                || element.is_html_select()
                || element.is_html_element("script")
                || element.is_inline_style_element()
            {
                buffer.finish(&mut blocks, order);
                continue;
            }
            let computed = ElementRenderedStyle::read_in_scope(&mut style, node);
            if computed.display == ComputedDisplayKind::None
                || (computed.hides_contents && !scope.can_reveal(runtime, node))
            {
                continue;
            }
            visible = computed.visibility_visible;
            whitespace = computed.white_space_collapse;
            let barrier = element.is_html_element("br")
                || (matches!(scope, TextScope::Range(_)) && dom.shadow_root_handle(node).is_some());
            separate = barrier || separates_text(computed.display);
            if separate {
                // A caret before a line break belongs to the preceding line.
                // At a block's opening edge it belongs to the new block.
                buffer.finish(&mut blocks, if barrier { order } else { order - 1 });
            }
        }
        stack.push(Walk::Leave(node, separate));
        let children = match scope {
            // Find can reveal closed details, but only after a match.
            TextScope::Find(_) if native.is_html_element_named("details") => {
                dom.child_handles(node).collect()
            }
            TextScope::Find(document) => flat_children(dom, document, node),
            TextScope::Range(_) => dom
                .child_handles(node)
                .filter(|&child| dom.composed_parent(child).is_some())
                .collect(),
        };
        stack.extend(
            children
                .into_iter()
                .rev()
                .map(|child| Walk::Enter(child, visible, whitespace)),
        );
    }
    buffer.finish(&mut blocks, order);
    (blocks, cursors)
}

fn hides_text_subtree(style: &mut StyleObservation<'_>, scope: TextScope, node: DomHandle) -> bool {
    let computed = ElementRenderedStyle::read_in_scope(style, node);
    computed.display == ComputedDisplayKind::None
        || (computed.hides_contents && !scope.can_reveal(style.runtime(), node))
}
