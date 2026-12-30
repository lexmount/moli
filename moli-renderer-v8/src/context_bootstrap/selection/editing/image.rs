use super::block_join::{BlockJoin, BlockStylePolicy, blocks_to_join, join_blocks};
use super::deletion::{editing_block, prune_empty_boundary};
use super::line_break::{allows_inline_editing_content, table};
use super::{
    boundary_order, collapse_editing_selection, create_editing_element,
    expand_rich_replacement_boundary, fragment_insertion_point, is_inline_formatting,
    is_replacement_wrapper, link, lone_editor_break_with, new_editing_range, range,
    range_insert_node_at_boundary, split_editing_ancestor,
};
use crate::context_bootstrap::range::RangeBoundarySide;
use crate::context_bootstrap::selection_value_for_window;
use crate::document_runtime::DomHandle;
use crate::dom::native::{DomHost, DomStringValue, NodeType};
use crate::native_bridge::{PageScriptHost, SelectionBoundarySnapshot as Boundary};
use crate::util::node_wrapper_from_handle;

pub(crate) fn replace_editable_selection_with_image(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    source: &DomStringValue,
    is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let snapshot = runtime.document_editing_selection(document)?;
    let order = boundary_order(dom, snapshot.start, snapshot.end)?;
    let [start, end] = if order.is_gt() {
        [snapshot.end, snapshot.start]
    } else {
        [snapshot.start, snapshot.end]
    };
    let (from, to, blocks) = if order.is_eq() {
        (start, end, None)
    } else {
        let [start, end] = table::selection_boundaries(runtime, [start, end], &is_editable)?;
        let blocks = blocks_to_join(runtime, host, [start, end]);
        let from = expand_rich_replacement_boundary(
            dom,
            start,
            host,
            RangeBoundarySide::Start,
            is_replacement_wrapper,
        );
        let to = expand_rich_replacement_boundary(
            dom,
            end,
            host,
            RangeBoundarySide::End,
            is_replacement_wrapper,
        );
        (from, to, blocks)
    };
    // Validate the insertion point before deleting the selected contents.
    let point = link::replacement_caret(dom, host, from, to)?;
    if !image_parent_allows_content(dom, point.container) {
        return None;
    }
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let caret = new_editing_range(scope, document, point, point)?;
    if !order.is_eq() {
        let deletion = new_editing_range(scope, document, from, to)?;
        table::delete_contents(
            scope,
            runtime_ptr,
            document,
            deletion,
            [from, to],
            false,
            &is_editable,
        )?;
        for point in [from, to] {
            prune_empty_boundary(scope, runtime_ptr, host, point.container, &is_editable);
        }
        if let Some(blocks) = blocks {
            join_blocks(
                scope,
                runtime_ptr,
                document,
                host,
                blocks,
                BlockJoin::All(BlockStylePolicy::KeepOnBlock),
                &is_editable,
            )?;
        }
    }

    super::whitespace::prepare_for_image(scope, runtime_ptr, host, caret, &is_editable)?;
    let current = range::native_range_boundary_handles(scope, caret)?.start;
    let runtime = unsafe { &*runtime_ptr };
    if !is_editable(runtime, current.container) {
        return None;
    }
    let block = editing_block(runtime, host, current.container);
    let dom = runtime.dom_host();
    if let Some(line_break) = lone_editor_break_with(dom, block, is_inline_formatting)
        && let Some(parent) = dom.parent_node(line_break)
        && is_editable(runtime, parent)
    {
        unsafe { &mut *runtime_ptr }
            .remove_child(scope, runtime_ptr, parent, line_break)
            .then_some(())?;
        prune_empty_boundary(scope, runtime_ptr, block, parent, &is_editable);
    }

    let start = range::native_range_boundary_handles(scope, caret)?.start;
    let runtime = unsafe { &*runtime_ptr };
    if !is_editable(runtime, start.container) {
        return None;
    }
    let dom = runtime.dom_host();
    let wrapper = std::iter::successors(Some(start.container), |&node| dom.parent_node(node))
        .take_while(|&node| node != block && node != host)
        .filter(|&handle| dom.node(handle).is_some_and(is_inline_formatting))
        .last()
        .filter(|&wrapper| {
            dom.parent_node(wrapper)
                .is_some_and(|parent| image_parent_allows_content(dom, parent))
        });
    let (parent, offset) = if let Some(wrapper) = wrapper {
        split_editing_ancestor(
            scope,
            runtime_ptr,
            document,
            caret,
            Boundary {
                container: start.container,
                offset: start.offset,
            },
            wrapper,
            &is_editable,
        )?
    } else {
        fragment_insertion_point(runtime, start.container, start.offset)
    };
    let runtime = unsafe { &mut *runtime_ptr };
    if !is_editable(runtime, parent) || !image_parent_allows_content(runtime.dom_host(), parent) {
        return None;
    }
    let image = create_editing_element(runtime, document, "img");
    let dom = runtime.dom_host_mut();
    if let Some(source) = source.as_str() {
        dom.set_attribute(image, "src", source);
    } else {
        dom.set_attribute_utf16_units(
            image,
            "src",
            source.as_str_lossy(),
            source.utf16_units().into_owned(),
        );
    }
    let parent = node_wrapper_from_handle(scope, parent)?;
    let node = node_wrapper_from_handle(scope, image)?;
    range_insert_node_at_boundary(scope, caret, parent, offset, node)?;
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let parent = dom.parent_node(image)?;
    if !is_editable(runtime, parent) {
        return None;
    }
    collapse_editing_selection(
        scope,
        selection,
        parent,
        dom.child_index(parent, image)? as u32 + 1,
    )
}

fn image_parent_allows_content(dom: &DomHost, container: DomHandle) -> bool {
    let Some(node) = dom.node(container) else {
        return false;
    };
    let parent = match node.node_type() {
        NodeType::Element => Some(node),
        NodeType::Text | NodeType::CDataSection => dom
            .parent_node(container)
            .and_then(|parent| dom.node(parent)),
        _ => None,
    };
    parent
        .and_then(|node| node.as_element())
        .is_some_and(allows_inline_editing_content)
}
