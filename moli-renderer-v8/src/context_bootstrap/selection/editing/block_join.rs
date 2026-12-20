mod first_line;

use super::bookmarks::move_children_preserving_ranges;
use super::deletion::{
    editing_block, is_editing_block_display, is_only_plain_div_line, prune_empty_boundary,
    trailing_break,
};
use super::inline_style::{
    block_decoration_for_join, create_block_style_wrapper, write_editing_style,
};
use super::line_break::{allows_inline_editing_content, create_break, table};
use super::{
    is_inline_formatting, is_paragraph_or_heading, is_prohibited_paragraph_child, is_text,
    move_editing_nodes,
};
use crate::custom_elements::with_custom_element_reaction_scope;
use crate::document_runtime::DomHandle;
use crate::dom::native::{DomHost, Node};
use crate::native_bridge::element::{
    ComputedStyleRead, StyleObservation, raw_inline_style_property_value,
};
use crate::native_bridge::{PageScriptHost, SelectionBoundarySnapshot};
pub(super) use first_line::{LineEnd, first_line_end};

#[derive(PartialEq, Eq)]
struct BlockStyle {
    property: &'static str,
    value: String,
    declaration: Option<String>,
}

const BLOCK_FORMATTING: [&str; 6] = [
    "color",
    "font-family",
    "font-size",
    "font-style",
    "font-weight",
    "text-decoration",
];

fn declared_block_style(
    runtime: &PageScriptHost,
    block: DomHandle,
    property: &'static str,
) -> Option<BlockStyle> {
    let (value, declaration) = if property == "text-decoration" {
        block_decoration_for_join(runtime, block)
    } else {
        raw_inline_style_property_value(runtime, block, property).map(|value| (value, None))
    }?;
    Some(BlockStyle {
        property,
        value,
        declaration,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BlockStylePolicy {
    KeepOnBlock,
    MoveToContent,
}

pub(super) enum BlockJoin {
    All(BlockStylePolicy),
    FirstLine(LineEnd),
}

pub(super) fn preserve_sibling_block_formatting(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    left: DomHandle,
    right: DomHandle,
    policy: BlockStylePolicy,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    if [left, right]
        .into_iter()
        .all(|block| dom.get_attribute_ns(block, None, "style").is_none())
    {
        return Some(());
    }
    // A keyboard join keeps the original block's attributes. Restore the
    // incoming text's inherited values on that text instead.
    let can_transfer_left_style = policy == BlockStylePolicy::MoveToContent
        && block_style_can_follow_content(runtime, left, is_editable);
    let mut left_styles = Vec::new();
    let mut right_styles = Vec::new();
    for property in BLOCK_FORMATTING {
        let decoration = property == "text-decoration";
        let left_declared = declared_block_style(runtime, left, property);
        let right_declared = declared_block_style(runtime, right, property);
        if left_declared.is_none() && right_declared.is_none() {
            continue;
        }
        let computed = |block| {
            if decoration {
                String::new()
            } else {
                ComputedStyleRead::new(runtime, block).property(property)
            }
        };
        let left_value = computed(left);
        let right_value = computed(right);
        if (!left_value.is_empty() && left_value == right_value)
            || (decoration && left_declared == right_declared)
        {
            continue;
        }
        // Removing the source block must not extend its neighbor's explicit
        // formatting over the joined text. Decorations cannot be canceled
        // by a declaration on a descendant.
        let transfer_left = left_declared.is_some() && (right_declared.is_none() || decoration);
        if let Some(mut style) = left_declared
            && transfer_left
            && can_transfer_left_style
        {
            if !left_value.is_empty() {
                style.value = left_value;
            }
            left_styles.push(style);
        }
        if let Some(mut style) = right_declared {
            if !right_value.is_empty() {
                style.value = right_value;
            }
            right_styles.push(style);
        } else if transfer_left
            && !can_transfer_left_style
            && !decoration
            && !right_value.is_empty()
        {
            right_styles.push(BlockStyle {
                property,
                value: right_value,
                declaration: None,
            });
        }
    }
    if left_styles.is_empty() && right_styles.is_empty() {
        return Some(());
    }
    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        for style in left_styles {
            wrap_block_style(scope, runtime_ptr, document, left, &style, &[], is_editable)?;
            write_editing_style(scope, runtime_ptr, left, style.property, "", false)?;
        }
        for style in right_styles {
            wrap_block_style(
                scope,
                runtime_ptr,
                document,
                right,
                &style,
                &[],
                is_editable,
            )?;
        }
        Some(())
    })
}

// Joining inline siblings into a descendant paragraph crosses every block
// between the paragraph and their common parent. Leave the parent intact.
fn move_branch_formatting_to_content(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    [left, right]: [DomHandle; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let branch: Vec<_> = std::iter::successors(Some(left), |&node| dom.parent_node(node))
        .take_while(|&node| node != right)
        .filter(|&node| dom.get_attribute_ns(node, None, "style").is_some())
        .collect();
    let Some(&outer) = branch.last() else {
        return Some(());
    };
    if !block_style_can_follow_content(runtime, outer, is_editable) {
        return Some(());
    }
    for property in BLOCK_FORMATTING {
        let runtime = unsafe { &*runtime_ptr };
        let mut declarations: Vec<_> = branch
            .iter()
            .filter_map(|&node| {
                declared_block_style(runtime, node, property).map(|style| (node, style))
            })
            .collect();
        // Decorations accumulate. An inherited property needs one walk from
        // the outermost declaration, including any overrides along the path.
        if property == "text-decoration" {
            for (node, style) in declarations {
                wrap_block_style(
                    scope,
                    runtime_ptr,
                    document,
                    node,
                    &style,
                    &[node],
                    is_editable,
                )?;
            }
            continue;
        }
        let Some((block, mut style)) = declarations.pop() else {
            continue;
        };
        let computed = |node| ComputedStyleRead::new(runtime, node).property(property);
        if computed(left) == computed(right) {
            continue;
        }
        let outer_value = computed(block);
        if !outer_value.is_empty() {
            style.value = outer_value;
        }
        let mut clear = vec![block];
        clear.extend(declarations.into_iter().map(|(node, _)| node));
        wrap_block_style(
            scope,
            runtime_ptr,
            document,
            block,
            &style,
            &clear,
            is_editable,
        )?;
    }
    Some(())
}

fn block_style_can_follow_content(
    runtime: &PageScriptHost,
    block: DomHandle,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> bool {
    let dom = runtime.dom_host();
    let mut containers = vec![block];
    while let Some(container) = containers.pop() {
        if !is_editable(runtime, container) {
            return false;
        }
        containers.extend(dom.child_handles(container).filter(|&child| {
            dom.node(child).is_some_and(|node| {
                node.is_element() && !can_wrap_inline_style(runtime, child, node)
            })
        }));
    }
    true
}

fn can_wrap_inline_style(runtime: &PageScriptHost, handle: DomHandle, node: &Node) -> bool {
    !is_prohibited_paragraph_child(node) && is_inline(runtime, handle)
}

fn wrap_block_style(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    block: DomHandle,
    style: &BlockStyle,
    clear: &[DomHandle],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let mut pending = vec![block];
    let mut contents = Vec::new();
    while let Some(parent) = pending.pop() {
        let runtime = unsafe { &*runtime_ptr };
        let dom = runtime.dom_host();
        if !is_editable(runtime, parent) {
            continue;
        }
        let mut runs = Vec::new();
        let mut run = Vec::new();
        for child in dom.child_handles(parent) {
            let node = dom.node(child)?;
            if can_wrap_inline_style(runtime, child, node) {
                run.push(child);
            } else {
                if node.is_element() {
                    pending.push(child);
                }
                if !run.is_empty() {
                    runs.push(std::mem::take(&mut run));
                }
            }
        }
        if !run.is_empty() {
            runs.push(run);
        }
        if !runs.is_empty() {
            let nested_value = (parent != block && style.property != "text-decoration")
                .then(|| ComputedStyleRead::new(runtime, parent).property(style.property));
            contents.push((parent, runs, nested_value));
        }
    }
    // Read all inherited values before clearing the branch. A paragraph
    // with an independent override can then keep its children untouched.
    for &node in clear {
        write_editing_style(scope, runtime_ptr, node, style.property, "", false)?;
    }
    for (parent, runs, nested_value) in contents {
        let value = nested_value
            .as_deref()
            .filter(|value| !value.is_empty())
            .unwrap_or(&style.value);
        let runtime = unsafe { &*runtime_ptr };
        if !clear.is_empty()
            && style.property != "text-decoration"
            && ComputedStyleRead::new(runtime, parent).property(style.property) == value
        {
            continue;
        }
        for run in runs {
            let runtime = unsafe { &mut *runtime_ptr };
            let dom = runtime.dom_host();
            if !run.iter().copied().any(|node| {
                !dom.is_html_element_named(node, "br")
                    && dom.node(node).is_some_and(|data| {
                        super::block_selection::visible_content(runtime, node, data)
                    })
            }) {
                continue;
            }
            let wrapper = create_block_style_wrapper(
                runtime,
                document,
                style.property,
                value,
                style.declaration.as_deref(),
            );
            wrap_inline_run(scope, runtime_ptr, parent, wrapper, &run)?;
        }
    }
    Some(())
}

fn wrap_inline_run(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    parent: DomHandle,
    wrapper: DomHandle,
    run: &[DomHandle],
) -> Option<()> {
    let runtime = unsafe { &mut *runtime_ptr };
    runtime
        .insert_before_appending_to_current_reaction_queue(
            scope,
            runtime_ptr,
            parent,
            wrapper,
            run.first().copied(),
        )
        .then_some(())?;
    PageScriptHost::preserve_ranges_when_moving_editing_children(
        scope,
        runtime_ptr,
        parent,
        (wrapper, None),
        run,
        false,
        |scope| move_editing_nodes(scope, runtime_ptr, run.iter().copied(), wrapper, None),
    )
}

// A PRE's built-in white-space applies to the block itself. Only an
// author override should travel with text that leaves the block.
fn joined_white_space(runtime: &PageScriptHost, block: DomHandle) -> String {
    let style = ComputedStyleRead::new(runtime, block);
    let value = style.property("white-space");
    if value == "pre"
        && runtime.dom_host().is_html_element_named(block, "pre")
        && style
            .computed_values()
            .is_some_and(|values| !runtime.has_author_white_space(&values))
    {
        return "normal".to_owned();
    }
    value
}

// Freeze inherited white-space before moving a line. Keep an existing
// inline declaration, and give bare text a span without restyling either
// paragraph or changing the text nodes referenced by live ranges.
pub(super) fn preserve_joined_white_space(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    [left, right]: [DomHandle; 2],
    children: &mut Vec<DomHandle>,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let value = joined_white_space(runtime, right);
    let destination = joined_white_space(runtime, left);
    if value.is_empty() || destination.is_empty() {
        return Some(());
    }

    // Moving a styled child can invalidate its selector even when the two
    // blocks agree. In that case preserve its own author rule, without
    // copying a PRE's default white-space onto unstyled descendants.
    for &node in children.iter() {
        let runtime = unsafe { &*runtime_ptr };
        let dom = runtime.dom_host();
        if !dom.node(node).is_some_and(is_inline_formatting)
            || dom.parent_node(node) != Some(right)
            || !is_editable(runtime, node)
            || raw_inline_style_property_value(runtime, node, "white-space").is_some()
        {
            continue;
        }
        let style = ComputedStyleRead::new(runtime, node);
        let own = style.property("white-space");
        if !own.is_empty()
            && own != destination
            && (value != destination
                || style
                    .computed_values()
                    .is_some_and(|values| runtime.has_author_white_space(&values)))
        {
            write_editing_style(scope, runtime_ptr, node, "white-space", &own, false)?;
        }
    }
    if value == destination {
        return Some(());
    }

    let mut moved = Vec::with_capacity(children.len());
    let mut remaining = children.as_slice();
    while let Some(&node) = remaining.first() {
        let runtime = unsafe { &*runtime_ptr };
        let count = remaining
            .iter()
            .take_while(|&&child| is_text(runtime, child))
            .count()
            .max(1);
        let run = &remaining[..count];
        remaining = &remaining[count..];
        let dom = runtime.dom_host();
        if !is_text(runtime, node)
            || dom.parent_node(node) != Some(right)
            || !is_editable(runtime, node)
        {
            moved.extend_from_slice(run);
            continue;
        }
        let wrapper = create_block_style_wrapper(
            unsafe { &mut *runtime_ptr },
            document,
            "white-space",
            &value,
            None,
        );
        wrap_inline_run(scope, runtime_ptr, right, wrapper, run)?;
        moved.push(wrapper);
    }
    *children = moved;
    Some(())
}

// Text under display:contents can form an anonymous flex or grid item.
// Join at its DOM wrapper so the text stays in that item. A wrapper with
// child elements can span several items and cannot be moved as a single run.
fn text_item_wrapper(
    runtime: &PageScriptHost,
    block: DomHandle,
    endpoint: DomHandle,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    let wrapper = if is_text(runtime, endpoint) {
        dom.parent_node(endpoint)?
    } else {
        endpoint
    };
    let node = dom.node(wrapper)?;
    if wrapper == block
        || !node.has_child_nodes()
        || !(node.is_html_element_named("span") || node.is_html_element_named("div"))
    {
        return None;
    }
    let mut styles = StyleObservation::new(runtime);
    let mut ancestor = wrapper;
    let mut display = styles.read(ancestor).computed_values()?.clone_display();
    while ancestor != block && display.is_contents() {
        ancestor = dom.parent_node(ancestor)?;
        display = styles.read(ancestor).computed_values()?.clone_display();
    }
    (ancestor != wrapper
        && display.is_item_container()
        && node.first_element_child(dom.dom()).is_none())
    .then_some(wrapper)
}

pub(super) fn blocks_to_join(
    runtime: &PageScriptHost,
    host: DomHandle,
    [start, end]: [SelectionBoundarySnapshot; 2],
) -> Option<[DomHandle; 2]> {
    let dom = runtime.dom_host();
    if table::enclosing_cell(dom, start.container) != table::enclosing_cell(dom, end.container) {
        return None;
    }
    let left = editing_block(runtime, host, start.container);
    let right = editing_block(runtime, host, end.container);
    if left == right {
        return None;
    }
    let blocks = [
        text_item_wrapper(runtime, left, start.container).unwrap_or(left),
        text_item_wrapper(runtime, right, end.container).unwrap_or(right),
    ];
    blocks
        .into_iter()
        .all(|block| can_join(dom, block))
        .then_some(blocks)
}

fn remove_trailing_break(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    left: DomHandle,
    reference: Option<DomHandle>,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &mut *runtime_ptr };
    if let Some(line_break) = trailing_break(runtime.dom_host(), left, reference) {
        let parent = runtime.dom_host().parent_node(line_break)?;
        if !is_editable(runtime, parent) {
            return None;
        }
        runtime
            .remove_child_appending_to_current_reaction_queue(
                scope,
                runtime_ptr,
                parent,
                line_break,
            )
            .then_some(())?;
        prune_empty_boundary(scope, runtime_ptr, left, parent, is_editable);
    }
    Some(())
}

pub(super) fn join_blocks(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    [left, right]: [DomHandle; 2],
    join: BlockJoin,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    if !is_editable(runtime, left) || !is_editable(runtime, right) {
        return Some(());
    }
    // When the line before BODY joins its first paragraph, move that
    // line into the document. Pulling the paragraph out can empty and
    // remove BODY, along with its attributes and event listeners.
    let prepend = dom.is_html_element_named(host, "html")
        && dom.parent_node(left) == Some(host)
        && dom
            .document_body_handle_for_document(document)
            .is_some_and(|body| {
                body != left
                    && dom.is_html_element_named(body, "body")
                    && dom.dom().contains(body, right)
            });
    let reference = child_within(dom, left, right);
    let source_branch = child_within(dom, right, left);
    let nested = reference.is_some() || source_branch.is_some();
    with_custom_element_reaction_scope(scope, runtime_ptr, |scope| {
        if prepend {
            let runtime = unsafe { &*runtime_ptr };
            let dom = runtime.dom_host();
            if dom
                .child_handles(left)
                .any(|child| !is_inline(runtime, child))
            {
                return Some(());
            }
            if dom.first_child(right).is_some() {
                remove_trailing_break(scope, runtime_ptr, left, None, is_editable)?;
            }
            let mut children = unsafe { &*runtime_ptr }
                .dom_host()
                .child_handles(left)
                .collect::<Vec<_>>();
            preserve_joined_white_space(
                scope,
                runtime_ptr,
                document,
                [right, left],
                &mut children,
                is_editable,
            )?;
            let first = unsafe { &*runtime_ptr }.dom_host().first_child(right);
            move_children_preserving_ranges(
                scope,
                runtime_ptr,
                left,
                (right, first),
                &children,
                true,
            )?;
            return unsafe { &mut *runtime_ptr }
                .remove_child_appending_to_current_reaction_queue(scope, runtime_ptr, host, left)
                .then_some(());
        }
        let stop = match join {
            BlockJoin::FirstLine(end) => Some(end.split(scope, runtime_ptr, right)?),
            BlockJoin::All(_) => None,
        };
        let runtime = unsafe { &*runtime_ptr };
        let dom = runtime.dom_host();
        let first = if let Some(branch) = source_branch {
            dom.next_sibling(branch)
        } else {
            dom.first_child(right)
        };
        let left_accepts_blocks = !dom.node(left).is_some_and(is_paragraph_or_heading);
        let mut separator = None;
        let mut children = Vec::new();
        for child in std::iter::successors(first, |&node| dom.next_sibling(node)) {
            if Some(child) == stop {
                break;
            }
            if nested && dom.is_html_element_named(child, "br") {
                separator = Some(child);
                break;
            }
            if (nested && !is_inline(runtime, child))
                || (!left_accepts_blocks
                    && dom.node(child).is_some_and(is_prohibited_paragraph_child))
            {
                break;
            }
            children.push(child);
        }

        // A command can discard a plain outer DIV once its two lines
        // become one. A remaining line or a neighboring block still needs
        // that separator. Check attributes before moving any inline styles.
        let outer = if reference == Some(right) {
            Some(left)
        } else if source_branch == Some(left) {
            Some(right)
        } else {
            None
        };
        let redundant = outer.filter(|&block| {
            matches!(join, BlockJoin::All(BlockStylePolicy::MoveToContent))
                && dom.parent_node(block) == Some(host)
                && is_only_plain_div_line(dom, host, block)
                && children
                    .last()
                    .is_some_and(|&last| dom.next_sibling(last).is_none())
        });
        if !children.is_empty() {
            remove_trailing_break(scope, runtime_ptr, left, reference, is_editable)?;
            if source_branch.is_some()
                && matches!(join, BlockJoin::All(BlockStylePolicy::MoveToContent))
            {
                move_branch_formatting_to_content(
                    scope,
                    runtime_ptr,
                    document,
                    [left, right],
                    is_editable,
                )?;
            }
            if !matches!(join, BlockJoin::All(BlockStylePolicy::MoveToContent)) {
                preserve_joined_white_space(
                    scope,
                    runtime_ptr,
                    document,
                    [left, right],
                    &mut children,
                    is_editable,
                )?;
            }
            let runtime = unsafe { &mut *runtime_ptr };
            let wrapper = inherited_color_wrapper(runtime, document, left, right);
            if let Some(wrapper) = wrapper {
                runtime
                    .insert_before_appending_to_current_reaction_queue(
                        scope,
                        runtime_ptr,
                        left,
                        wrapper,
                        reference,
                    )
                    .then_some(())?;
            }
            let destination = wrapper.unwrap_or(left);
            let reference = reference.filter(|_| wrapper.is_none());
            for child in children {
                let runtime = unsafe { &mut *runtime_ptr };
                if runtime.dom_host().parent_node(child) != Some(right)
                    || !is_editable(runtime, destination)
                {
                    return None;
                }
                runtime
                    .move_before_preserving_state_appending_to_current_reaction_queue(
                        scope,
                        runtime_ptr,
                        destination,
                        child,
                        reference,
                    )
                    .then_some(())?;
            }
        }
        if let Some(separator) = separator {
            let runtime = unsafe { &mut *runtime_ptr };
            if runtime.dom_host().parent_node(separator) == Some(right)
                && is_editable(runtime, right)
            {
                runtime
                    .remove_child_appending_to_current_reaction_queue(
                        scope,
                        runtime_ptr,
                        right,
                        separator,
                    )
                    .then_some(())?;
            }
        }
        // A retained outer block still separates the next line. If the entire
        // branch is gone, preserve that separation before following inline text.
        let mut empty = right;
        while empty != host && empty != left && source_branch.is_none() {
            let runtime = unsafe { &mut *runtime_ptr };
            let dom = runtime.dom_host();
            if dom.first_child(empty).is_some()
                || (dom.is_html_element_named(empty, "body")
                    && dom.document_body_handle_for_document(document) == Some(empty))
                || !can_remove_empty_block(dom, empty)
                || !is_editable(runtime, empty)
            {
                break;
            }
            let parent = dom.parent_node(empty)?;
            let next = dom.next_sibling(empty);
            let followed_by_inline =
                Some(empty) == reference && next.is_some_and(|node| is_inline(runtime, node));
            if followed_by_inline && super::EditingListKind::at(dom, empty).is_some() {
                // The last item joined the surrounding inline text. Trim
                // invisible spaces while the list still marks both line edges.
                let edges = [
                    super::boundary_of_node(dom, empty, false)?,
                    super::boundary_of_node(dom, empty, true)?,
                ];
                for edge in edges {
                    super::whitespace::trim_for_line_break(
                        scope,
                        runtime_ptr,
                        host,
                        edge,
                        is_editable,
                    );
                }
            } else if followed_by_inline {
                let line_break = create_break(runtime, document);
                runtime
                    .insert_before_appending_to_current_reaction_queue(
                        scope,
                        runtime_ptr,
                        parent,
                        line_break,
                        Some(empty),
                    )
                    .then_some(())?;
            }
            unsafe { &mut *runtime_ptr }
                .remove_child_appending_to_current_reaction_queue(scope, runtime_ptr, parent, empty)
                .then_some(())?;
            empty = parent;
        }
        if let Some(block) = redundant {
            super::unwrap_editing_element(scope, runtime_ptr, block, &mut [])?;
        }
        Some(())
    })
}

fn can_join(dom: &DomHost, node: DomHandle) -> bool {
    dom.node(node)
        .and_then(Node::as_element)
        .is_some_and(|element| {
            allows_inline_editing_content(element)
                && !matches!(element.local_name(), "td" | "th" | "caption")
        })
}

fn can_remove_empty_block(dom: &DomHost, node: DomHandle) -> bool {
    can_join(dom, node)
        || ["ol", "ul", "dl"]
            .into_iter()
            .any(|name| dom.is_html_element_named(node, name))
}

pub(super) fn child_within(
    dom: &DomHost,
    ancestor: DomHandle,
    node: DomHandle,
) -> Option<DomHandle> {
    std::iter::successors(Some(node), |&node| dom.parent_node(node))
        .find(|&node| dom.parent_node(node) == Some(ancestor))
}

pub(super) fn is_inline(runtime: &PageScriptHost, node: DomHandle) -> bool {
    !runtime.dom_host().node(node).is_some_and(Node::is_element)
        || ComputedStyleRead::new(runtime, node)
            .rendered_style_facts()
            .is_some_and(|style| !is_editing_block_display(style.display))
}

fn inherited_color_wrapper(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    target: DomHandle,
    source: DomHandle,
) -> Option<DomHandle> {
    let color = ComputedStyleRead::new(runtime, source).property("color");
    if color.is_empty() || color == ComputedStyleRead::new(runtime, target).property("color") {
        return None;
    }
    Some(create_block_style_wrapper(
        runtime, document, "color", &color, None,
    ))
}
