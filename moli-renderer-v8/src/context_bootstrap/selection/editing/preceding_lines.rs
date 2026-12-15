use super::block_join::blocks_to_join;
use super::deletion::{editing_block, prune_empty_boundary};
use super::line_break::preserves_newlines;
use super::{
    adjacent_child, boundary_at_ancestor_edge, boundary_of_node, editing_boundary_length,
    is_inline_formatting, is_text, lift_editing_boundary, new_editing_range, range_delete_contents,
};
use crate::document_runtime::DomHandle;
use crate::native_bridge::{PageScriptHost, SelectionBoundarySnapshot as Boundary};

/// Removing complete lines immediately before a child block leaves its first
/// line in place. The deletion can stop outside the child even though the next
/// insertion belongs inside it.
pub(super) struct PrecedingLines {
    pub bounds: [Boundary; 2],
    caret: Boundary,
}

impl PrecedingLines {
    pub fn selected(
        runtime: &PageScriptHost,
        host: DomHandle,
        [start, end]: [Boundary; 2],
    ) -> Option<Self> {
        if start.container == end.container {
            return None;
        }
        let dom = runtime.dom_host();
        let [parent, child] = blocks_to_join(runtime, host, [start, end])?;
        let before = boundary_of_node(dom, child, false)?;
        if before.container != parent
            || lift_editing_boundary(dom, parent, start, true) == before
            || !starts_line(runtime, parent, start)
            || dom.first_child(child).is_none()
        {
            return None;
        }
        let until = match boundary_at_ancestor_edge(dom, end, child) {
            Some(true) => return None,
            Some(false) => before,
            None => end,
        };
        Some(Self {
            bounds: [start, until],
            caret: end,
        })
    }

    pub fn for_deletion(
        runtime: &PageScriptHost,
        host: DomHandle,
        [start, end]: [Boundary; 2],
        forward: bool,
        is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    ) -> Option<Self> {
        if start != end {
            // A range from just before a child block to its first caret
            // selects only the boundary. Both directions remove the empty
            // line before the block, as Backspace does from inside it.
            if end.offset == 0
                && let Some(child) = adjacent_child(runtime.dom_host(), start, true)
                && child == editing_block(runtime, host, end.container)
            {
                return Self::at_caret(runtime, host, end, false, is_editable);
            }
            return Self::selected(runtime, host, [start, end]);
        }
        Self::at_caret(runtime, host, start, forward, is_editable)
    }

    fn at_caret(
        runtime: &PageScriptHost,
        host: DomHandle,
        caret: Boundary,
        forward: bool,
        is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    ) -> Option<Self> {
        let dom = runtime.dom_host();
        let block = editing_block(runtime, host, caret.container);
        let child = if forward {
            let after = Boundary {
                offset: caret.offset.checked_add(1)?,
                ..caret
            };
            let edge = lift_editing_boundary(dom, block, after, true);
            let next = adjacent_child(dom, edge, true)?;
            if edge.container != block || editing_block(runtime, host, next) != next {
                return None;
            }
            next
        } else {
            if block == host || boundary_at_ancestor_edge(dom, caret, block) != Some(false) {
                return None;
            }
            block
        };
        let before = boundary_of_node(dom, child, false)?;
        let parent = before.container;
        let [mut start, mut end] = break_before(runtime, parent, before)?;
        if (forward && start != caret)
            || !starts_line(runtime, parent, start)
            || !is_editable(runtime, child)
            || !is_editable(runtime, start.container)
            || adjacent_child(dom, start, true).is_some_and(|node| !is_editable(runtime, node))
        {
            return None;
        }
        let point = Boundary {
            container: child,
            offset: 0,
        };
        if blocks_to_join(runtime, host, [start, point])? != [parent, child] {
            return None;
        }
        // Include inline wrappers that contain nothing but the empty line.
        while start.container != parent && start.offset == 0 {
            let node = dom.node(start.container)?;
            if !is_inline_formatting(node) && !is_text(runtime, start.container)
                || end.offset as usize != editing_boundary_length(dom, node, start.container)
            {
                break;
            }
            start = boundary_of_node(dom, start.container, false)?;
            end = boundary_of_node(dom, end.container, true)?;
        }
        Some(Self {
            bounds: [start, end],
            caret: point,
        })
    }

    pub fn delete<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        runtime_ptr: *mut PageScriptHost,
        document: DomHandle,
        host: DomHandle,
        is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let [start, end] = self.bounds;
        let caret = new_editing_range(scope, document, self.caret, self.caret)?;
        let range = new_editing_range(scope, document, start, end)?;
        range_delete_contents(scope, range)?;
        prune_empty_boundary(scope, runtime_ptr, host, start.container, is_editable);
        Some(caret)
    }
}

fn starts_line(runtime: &PageScriptHost, block: DomHandle, point: Boundary) -> bool {
    let edge = lift_editing_boundary(runtime.dom_host(), block, point, false);
    (edge.container == block && edge.offset == 0) || break_before(runtime, block, edge).is_some()
}

fn break_before(
    runtime: &PageScriptHost,
    block: DomHandle,
    point: Boundary,
) -> Option<[Boundary; 2]> {
    let dom = runtime.dom_host();
    let mut end = lift_editing_boundary(dom, block, point, false);
    loop {
        let start = Boundary {
            offset: end.offset.checked_sub(1)?,
            ..end
        };
        if is_text(runtime, end.container) {
            let text = dom.node(end.container)?.character_data_value()?;
            return (matches!(
                text.utf16_units().get(start.offset as usize),
                Some(0x0a | 0x0d)
            ) && preserves_newlines(runtime, dom.parent_node(end.container)?))
            .then_some([start, end]);
        }
        let node = adjacent_child(dom, end, false)?;
        if dom.is_html_element_named(node, "br") {
            return Some([start, end]);
        }
        let data = dom.node(node)?;
        if !is_text(runtime, node) && !is_inline_formatting(data) {
            return None;
        }
        end = Boundary {
            container: node,
            offset: editing_boundary_length(dom, data, node) as u32,
        };
    }
}
