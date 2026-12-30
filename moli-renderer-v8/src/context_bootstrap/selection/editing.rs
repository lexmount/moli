use super::super::range::{self, RangeBoundarySide};
use super::super::range_algorithms::{
    range_delete_contents, range_extract_contents, range_insert_node_at_boundary,
};
use super::{selection_dispatch_change, selection_set_collapsed};
use crate::context_bootstrap::{live_ranges_character_data_edit, selection_value_for_window};
use crate::document_runtime::DomHandle;
use crate::dom::native::{ContentEditableState, DomHost, DomStringValue, Node, NodeType};
use crate::native_bridge::document::{DeletionSource, XHTML_NS};
use crate::native_bridge::{
    DocumentSelectionSnapshot, PageScriptHost, SelectionBoundarySnapshot,
    element::ComputedStyleRead,
};
use crate::style_engine::ComputedDisplayKind;
use crate::util::node_wrapper_from_handle;

mod alignment;
mod block_join;
mod block_selection;
mod bookmarks;
mod deletion;
mod format_block;
mod fragment_lists;
mod horizontal_rule;
mod image;
mod indentation;
mod inline_style;
mod line_break;
mod link;
mod list;
mod navigation;
pub(in crate::context_bootstrap) use navigation::{SelectionStep, selection_step_target};
#[cfg(feature = "devtools")]
pub(crate) use navigation::{empty_editing_caret, keyboard_editing_caret};
mod paragraph_break;
mod paragraphs;
mod preceding_lines;
mod remove_format;
mod whitespace;
pub(crate) use alignment::{
    EditingAlignment, EditingAlignmentState, align_editable_selection,
    editable_selection_alignment_state,
};
pub(crate) use deletion::{DeletionScope, delete_editable_selection};
pub(crate) use format_block::{
    FormatBlockState, editable_selection_format_block_state, format_block_host_allows_children,
    format_editable_selection,
};
pub(crate) use horizontal_rule::replace_editable_selection_horizontal_rule;
pub(crate) use image::replace_editable_selection_with_image;
pub(crate) use indentation::indent_editable_selection;
pub(crate) use inline_style::{
    EditingInlineProperty, EditingInlineStyle, EditingInlineStyleOverrides,
    EditingInlineStyleState, EditingInlineValueState, editable_selection_inline_style_state,
    editable_selection_inline_value_state, set_editable_selection_inline_value,
    toggle_editable_selection_inline_style,
};
use inline_style::{insert_text_with_editing_styles, typing_style_changes};
pub(crate) use line_break::replace_editable_selection_line_break;
pub(crate) use link::{link_editable_selection, unlink_editable_selection};
pub(crate) use list::{
    EditingListKind, EditingListState, editable_selection_list_state,
    toggle_editable_selection_list,
};
pub(crate) use paragraph_break::replace_editable_selection_paragraph;
use paragraphs::normalize_fragment_for_fixed_paragraph;
use preceding_lines::PrecedingLines;
pub(crate) use remove_format::remove_editable_selection_formatting;

// Native typing may leave an anchor at its edge. Script commands insert
// at the specified DOM boundary, including the end of linked text.
#[derive(Clone, Copy)]
pub(crate) enum TextInsertion {
    Typing(DomHandle),
    InsertText(DomHandle),
    InsertHtml,
}

impl TextInsertion {
    fn text_host(self) -> Option<DomHandle> {
        match self {
            Self::Typing(host) | Self::InsertText(host) => Some(host),
            Self::InsertHtml => None,
        }
    }

    // Ordinary character input into a text run must preserve the original
    // DOM whitespace around the caret, including a collapsed prefix on focus.
    pub(crate) fn needs_typing_rules(
        self,
        runtime: &PageScriptHost,
        document: DomHandle,
        selection: DocumentSelectionSnapshot,
        replacement: &str,
    ) -> bool {
        let Some(host) = self.text_host() else {
            return false;
        };
        let point = selection.start;
        if point != selection.end
            || replacement.contains([' ', '\u{a0}'])
            || inline_style::editing_styles_at_caret(runtime, document, host).is_some()
        {
            return true;
        }
        let Some(text) = runtime
            .dom_host()
            .node(point.container)
            .and_then(Node::as_text)
        else {
            return true;
        };
        // A non-breaking space keeping the previous line end visible can
        // become a regular space once text is inserted after it.
        let follows_nbsp = text.data().contains('\u{a0}')
            && point
                .offset
                .checked_sub(1)
                .is_some_and(|index| text.data().encode_utf16().nth(index as usize) == Some(0xa0));
        follows_nbsp
            || line_break::padding_newline(runtime, host, point).is_some()
            || (matches!(self, Self::Typing(_))
                && link::enclosing_link(runtime.dom_host(), host, point.container).is_some())
    }
}

pub(crate) fn replace_editable_selection_text(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    insertion: TextInsertion,
    replacement: &str,
    insertion_point_is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<bool> {
    let runtime = unsafe { &*runtime_ptr };
    let snapshot = runtime.document_editing_selection(document)?;
    let typing_host = insertion.text_host();
    let (start, end) = (snapshot.start, snapshot.end);
    let dom = runtime.dom_host();
    let order = crate::range_boundary::point_order_in_dom(
        dom,
        start.container,
        start.offset,
        end.container,
        end.offset,
    )?;
    if order.is_eq() && replacement.is_empty() {
        return Some(false);
    }
    let [start, end] = if order.is_gt() {
        [end, start]
    } else {
        [start, end]
    };
    let [start, end] = if let Some(host) = typing_host.filter(|_| !replacement.is_empty()) {
        let ([start, end], preparation) = if order.is_eq() {
            let (point, preparation) =
                typing_point(runtime, host, start, &insertion_point_is_editable)?;
            let point = if matches!(insertion, TextInsertion::Typing(_)) {
                link::keyboard_typing_point(
                    scope,
                    runtime_ptr,
                    document,
                    host,
                    point,
                    &insertion_point_is_editable,
                )?
            } else {
                point
            };
            let runtime = unsafe { &*runtime_ptr };
            let bounds =
                line_break::padding_newline(runtime, host, point).unwrap_or([point, point]);
            (bounds, preparation)
        } else {
            ([start, end], whitespace::Preparation::Trim)
        };
        whitespace::prepare_boundaries(
            scope,
            runtime_ptr,
            document,
            host,
            [start, end],
            preparation,
            &insertion_point_is_editable,
        )?
        .0
    } else {
        [start, end]
    };

    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let replacement_data = DomStringValue::from(replacement);
    let units = replacement_data.utf16_units();
    let mut styles = (!units.is_empty() && order.is_eq())
        .then(|| typing_style_changes(runtime, document, start))
        .flatten();
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;

    // A range expanded over a padding newline already covers the entire
    // placeholder. Keep the preceding line break when inserting styled text.
    let replacing_newline = order.is_eq() && start != end;
    let at_placeholder = order.is_eq()
        && !replacing_newline
        && !units.is_empty()
        && typing_host.is_some_and(|host| typing_placeholder(runtime, host, start).is_some());
    let text_span = if styles.is_some() || at_placeholder {
        None
    } else if start.container == end.container && is_text(runtime, start.container) {
        Some((start.container, start.offset..end.offset))
    } else if !units.is_empty() && !order.is_eq() {
        let first = text_boundary(dom, start.container, start.offset, RangeBoundarySide::Start);
        let last = text_boundary(dom, end.container, end.offset, RangeBoundarySide::End);
        first.zip(last).and_then(|((first, from), (last, to))| {
            (first == last && from < to && insertion_point_is_editable(runtime, first))
                .then_some((first, from..to))
        })
    } else {
        None
    };
    let (caret, offset) = if let Some((text, offsets)) = text_span {
        replace_text_span(scope, runtime_ptr, text, offsets, &units)?
    } else {
        let range = if typing_host.is_some() && !order.is_eq() {
            delete_selection_for_typing(
                scope,
                runtime_ptr,
                document,
                insertion,
                [start, end],
                &insertion_point_is_editable,
            )?
        } else {
            let range = new_editing_range(scope, document, start, end)?;
            range_delete_contents(scope, range)?;
            range
        };
        let mut start = range::native_range_boundary_handles(scope, range)?.start;
        let runtime = unsafe { &*runtime_ptr };
        // Removing selected elements can run their disconnected callbacks.
        if !insertion_point_is_editable(runtime, start.container) {
            return None;
        }
        let dom = runtime.dom_host();
        let placeholder = if replacing_newline {
            None
        } else if let Some(host) = typing_host.filter(|_| !units.is_empty()) {
            typing_placeholder(
                runtime,
                host,
                SelectionBoundarySnapshot {
                    container: start.container,
                    offset: start.offset,
                },
            )
        } else if replacement.chars().any(|ch| !ch.is_ascii_whitespace()) {
            lone_editor_break_with(dom, start.container, |_| false).filter(|&node| {
                dom.child_index(start.container, node)
                    .is_some_and(|index| start.offset as usize <= index)
            })
        } else {
            None
        };
        if let Some(placeholder) = placeholder
            && let Some(parent) = dom.parent_node(placeholder)
            && insertion_point_is_editable(runtime, placeholder)
        {
            // An empty paragraph uses a lone break to hold its line open.
            // Once text fills the line, keeping the break adds a second line.
            unsafe { &mut *runtime_ptr }
                .remove_child(scope, runtime_ptr, parent, placeholder)
                .then_some(())?;
            start = range::native_range_boundary_handles(scope, range)?.start;
            if !insertion_point_is_editable(unsafe { &*runtime_ptr }, start.container) {
                return None;
            }
            if parent == start.container
                && let Some(styles) = styles.as_mut()
            {
                styles.reuse_placeholder_wrapper(scope, runtime_ptr, document, parent)?;
            }
        }
        let runtime = unsafe { &*runtime_ptr };
        if units.is_empty() {
            (start.container, start.offset)
        } else if let Some(styles) = styles {
            let text = insert_text_with_editing_styles(
                scope,
                runtime_ptr,
                document,
                range,
                SelectionBoundarySnapshot {
                    container: start.container,
                    offset: start.offset,
                },
                replacement_data.clone(),
                styles,
            )?;
            (text, units.len() as u32)
        } else if let Some((text, offset)) =
            adjacent_text_insertion_point(runtime, start.container, start.offset)
        {
            replace_text_span(scope, runtime_ptr, text, offset..offset, &units)?
        } else {
            let text = unsafe { &mut *runtime_ptr }
                .create_text_node_for_document(document, replacement_data.clone());
            let start_node = node_wrapper_from_handle(scope, start.container)?;
            let text_node = node_wrapper_from_handle(scope, text)?;
            range_insert_node_at_boundary(scope, range, start_node, start.offset, text_node)?;
            (text, units.len() as u32)
        }
    };
    if typing_host.is_some() && !units.is_empty() {
        whitespace::preserve_edited_text(
            scope,
            runtime_ptr,
            SelectionBoundarySnapshot {
                container: caret,
                offset,
            },
            &units,
            &insertion_point_is_editable,
        );
    }
    collapse_editing_selection(scope, selection, caret, offset)?;
    if let TextInsertion::Typing(host) = insertion
        && let Some(anchor) = link::enclosing_link(unsafe { &*runtime_ptr }.dom_host(), host, caret)
    {
        unsafe { &mut *runtime_ptr }.set_document_typing_link(document, anchor);
    }
    Some(true)
}

fn delete_selection_for_typing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    insertion: TextInsertion,
    bounds: [SelectionBoundarySnapshot; 2],
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let host = insertion.text_host()?;
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let [start, end] = line_break::table::selection_boundaries(runtime, bounds, is_editable)
        .or_else(|| line_break::table::spans_partial_table_edges(dom, bounds).then_some(bounds))?;
    if let Some(lines) = PrecedingLines::selected(runtime, host, [start, end]) {
        return lines.delete(scope, runtime_ptr, document, host, is_editable);
    }
    let start = typing_selection_start(runtime, host, start, end, is_editable);
    let link = link::exited_start_link(dom, host, start, end);
    let caret = line_break::delete_before_insertion(
        scope,
        runtime_ptr,
        document,
        host,
        [start, end],
        line_break::InsertionKind::Text,
        is_editable,
    )?;
    if let Some(link) = link {
        link::caret_after_link_replacement(
            scope,
            runtime_ptr,
            document,
            link,
            caret,
            matches!(insertion, TextInsertion::Typing(_)),
            is_editable,
        )
    } else {
        Some(caret)
    }
}

fn typing_selection_start(
    runtime: &PageScriptHost,
    host: DomHandle,
    start: SelectionBoundarySnapshot,
    end: SelectionBoundarySnapshot,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> SelectionBoundarySnapshot {
    let dom = runtime.dom_host();
    let length = dom.node(start.container).map_or(0, |node| {
        editing_boundary_length(dom, node, start.container)
    });
    let edge = lift_editing_boundary(dom, host, start, true);
    // Only change equivalent positions. Stepping past an empty element
    // would remove that element from the deletion range.
    let Some(point) = (length != 0)
        .then(|| text_boundary(dom, start.container, start.offset, RangeBoundarySide::Start))
        .flatten()
        .map(|(container, offset)| SelectionBoundarySnapshot { container, offset })
        .filter(|&point| {
            is_editable(runtime, point.container)
                && boundary_order(dom, point, end).is_some_and(|order| order.is_lt())
                && lift_editing_boundary(dom, edge.container, point, false) == edge
        })
    else {
        return start;
    };
    // Keep formatting at the start, while allowing fully selected, bare
    // spans to be deleted from the surrounding element.
    let formatted = std::iter::successors(dom.parent_node(point.container), |&node| {
        dom.parent_node(node)
    })
    .take_while(|&node| node != edge.container)
    .any(|node| {
        dom.node(node).is_some_and(|node| {
            is_inline_formatting(node)
                && node.as_element().is_some_and(|element| {
                    !element.is_html_element("span") || !element.attributes().is_empty()
                })
        })
    });
    if point == start || formatted {
        return point;
    }
    if is_text(runtime, start.container) && start.offset as usize == length {
        return boundary_of_node(dom, start.container, true).unwrap_or(start);
    }
    start
}

fn outside_void_element(
    runtime: &PageScriptHost,
    host: DomHandle,
    point: SelectionBoundarySnapshot,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<SelectionBoundarySnapshot> {
    let dom = runtime.dom_host();
    if !dom
        .node(point.container)?
        .as_element()
        .is_some_and(|element| element.is_html_void_element())
    {
        return Some(point);
    }
    // A DOM caret can be inside a void element. Insert before it so edits
    // neither create invisible children nor split the element itself.
    let before = boundary_of_node(dom, point.container, false)?;
    (point.container != host && is_editable(runtime, before.container)).then_some(before)
}

// A word break opportunity and an embed with no resource or type
// provide no content to keep a line open. They stay in the DOM.
fn is_empty_inline_marker(node: &Node) -> bool {
    node.is_html_element_named("wbr")
        || node.as_element().is_some_and(|element| {
            element.is_html_element("embed")
                && element.attribute("src").is_none()
                && element.attribute("type").is_none()
        })
}

fn typing_point(
    runtime: &PageScriptHost,
    host: DomHandle,
    point: SelectionBoundarySnapshot,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<(SelectionBoundarySnapshot, whitespace::Preparation)> {
    let before = outside_void_element(runtime, host, point, is_editable)?;
    if before == point {
        let caret = typing_point_after_break(runtime, host, point, is_editable).unwrap_or(point);
        return Some((caret, whitespace::Preparation::Trim));
    }

    let dom = runtime.dom_host();
    let element = point.container;
    let target = dom.node(element)?;
    let marker = is_empty_inline_marker(target);
    let trailing_marker =
        marker && !super::editing_caret::adjacent_inline_content(runtime, element, true);
    let preparation = whitespace::Preparation::BeforeVoid { trailing_marker };
    // A block separator has its own boundary. Never insert into the
    // formatting of a previous paragraph just because it ends in text.
    if is_prohibited_paragraph_child(target)
        || ComputedStyleRead::new(runtime, element)
            .rendered_style_facts()
            .is_some_and(|style| deletion::is_editing_block_display(style.display))
    {
        return Some((before, preparation));
    }

    let upstream = marker || target.is_html_element_named("img");
    let skip_spaces = target.is_html_element_named("br")
        || trailing_marker
        || (upstream && line_break::starts_line(runtime, host, element));
    let unboxed = |handle| {
        let style = ComputedStyleRead::new(runtime, handle);
        dom.node(handle).is_some_and(is_inline_formatting)
            && style.rendered_style_facts().is_some_and(|facts| {
                facts.visibility_visible
                    && !facts.hides_contents
                    && line_break::inline_has_no_box_content(style, facts.display)
            })
    };

    // Walk equivalent inline positions backwards. A space before an image
    // or input can separate visible content. At a line end it collapses.
    let mut parent = before.container;
    let mut previous = target.prev_sibling();
    let mut fallback = before;
    loop {
        let edge = if let Some(child) = previous {
            let node = dom.node(child)?;
            if !is_editable(runtime, child) {
                break;
            }
            if is_text(runtime, child) {
                let data = node.character_data_value()?;
                if !data.is_empty()
                    && (!skip_spaces || !whitespace::is_collapsed_whitespace(runtime, parent, node))
                {
                    let point = SelectionBoundarySnapshot {
                        container: child,
                        offset: data.utf16_units().len() as u32,
                    };
                    return Some((point, preparation));
                }
            } else if unboxed(child) {
                parent = child;
                previous = dom.last_child(child);
                continue;
            } else {
                break;
            }
            child
        } else if parent != host && unboxed(parent) {
            let wrapper = parent;
            parent = dom.parent_node(wrapper)?;
            wrapper
        } else {
            break;
        };
        // At the beginning of a run an image or empty inline marker has
        // an upstream caret even if there is no Text node to reuse.
        if parent == before.container && upstream {
            fallback.offset -= 1;
        }
        previous = dom.node(edge)?.prev_sibling();
    }
    Some((fallback, preparation))
}

fn typing_point_after_break(
    runtime: &PageScriptHost,
    host: DomHandle,
    point: SelectionBoundarySnapshot,
    is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<SelectionBoundarySnapshot> {
    if point.offset > 0 && is_text(runtime, point.container) {
        return None;
    }
    let dom = runtime.dom_host();
    let block = deletion::editing_block(runtime, host, point.container);
    let line_break = adjacent_plain_break(dom, block, point, false)?;
    match line_break::after_typing_break(runtime, block, line_break)? {
        line_break::AfterTypingBreak::Block(next) => {
            deletion::block_edge_boundary(runtime, next, true, is_editable)
        }
        line_break::AfterTypingBreak::End => {
            let edge = boundary_of_node(dom, line_break, true)?;
            (edge != point).then_some(edge)
        }
    }
}

fn adjacent_plain_break(
    dom: &DomHost,
    block: DomHandle,
    point: SelectionBoundarySnapshot,
    forward: bool,
) -> Option<DomHandle> {
    let edge = lift_editing_boundary(dom, block, point, forward);
    let node = adjacent_child(dom, edge, forward)?;
    let element = dom.node(node)?.as_element()?;
    (element.is_html_element("br") && element.attributes().is_empty()).then_some(node)
}

fn typing_placeholder(
    runtime: &PageScriptHost,
    host: DomHandle,
    point: SelectionBoundarySnapshot,
) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    let block = deletion::editing_block(runtime, host, point.container);
    // At the end of a line, a terminal BR can be on either side of the
    // caret. Prefer the following placeholder if the previous BR opens
    // the line where the caret actually sits.
    [true, false]
        .into_iter()
        .find_map(|forward| {
            let node = adjacent_plain_break(dom, block, point, forward)?;
            // A BR following visible content can be an author marker.
            // Only consume it from the front when it holds an empty line.
            if forward {
                return (line_break::starts_line(runtime, block, node)
                    && line_break::after_typing_break(runtime, block, node).is_some())
                .then_some(node);
            }
            (deletion::terminal_break(runtime, host, node)
                || matches!(
                    line_break::after_typing_break(runtime, block, node),
                    Some(line_break::AfterTypingBreak::End)
                ))
            .then_some(node)
        })
        .or_else(|| lone_editor_break_with(dom, point.container, |_| false))
        .or_else(|| {
            let parent = if is_text(runtime, point.container) {
                dom.parent_node(point.container)?
            } else {
                point.container
            };
            line_break::preserves_newlines(runtime, parent)
                .then(|| lone_preformatted_break(runtime, block))
                .flatten()
        })
}

fn lone_preformatted_break(runtime: &PageScriptHost, block: DomHandle) -> Option<DomHandle> {
    let dom = runtime.dom_host();
    lone_editor_placeholder(
        dom,
        block,
        |handle, node| {
            is_inline_formatting(node)
                && ComputedStyleRead::new(runtime, handle)
                    .rendered_style_facts()
                    .is_some_and(|style| {
                        matches!(
                            style.display,
                            ComputedDisplayKind::Inline | ComputedDisplayKind::Contents
                        )
                    })
        },
        |handle, node| {
            matches!(node.node_type(), NodeType::Text | NodeType::CDataSection)
                && node.character_data_value().is_some_and(|data| {
                    matches!(data.utf16_units().as_ref(), [0x0a | 0x0d] | [0x0d, 0x0a])
                })
                && dom
                    .parent_node(handle)
                    .is_some_and(|parent| line_break::preserves_newlines(runtime, parent))
        },
    )
}

pub(crate) fn replace_editable_selection_fragment(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    fragment: DomHandle,
    rich_editing_host: Option<DomHandle>,
    insertion_point_is_editable: impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<()> {
    let runtime = unsafe { &*runtime_ptr };
    let snapshot = runtime.document_editing_selection(document)?;
    let dom = runtime.dom_host();
    let order = crate::range_boundary::point_order_in_dom(
        dom,
        snapshot.start.container,
        snapshot.start.offset,
        snapshot.end.container,
        snapshot.end.offset,
    )?;
    let (mut start, mut end) = if order.is_gt() {
        (snapshot.end, snapshot.start)
    } else {
        (snapshot.start, snapshot.end)
    };
    let mut block_content = false;
    if let Some(host) = rich_editing_host {
        normalize_fragment_for_fixed_paragraph(
            unsafe { &mut *runtime_ptr },
            document,
            start.container,
            host,
            fragment,
        )?;
        block_content =
            fragment_has_prohibited_children(unsafe { &*runtime_ptr }.dom_host(), fragment);
        if block_content {
            fragment_lists::adjust_selection(
                unsafe { &mut *runtime_ptr },
                fragment,
                host,
                &mut start,
                &mut end,
            )?;
        }
    }
    let dom = unsafe { &*runtime_ptr }.dom_host();
    let last_child = dom.child_handles_reversed(fragment).next();
    let single = last_child.filter(|&node| dom.first_child(fragment) == Some(node));
    if let Some(host) = rich_editing_host
        && !order.is_eq()
    {
        // A single text node can replace the label of a link in place.
        // Pasting markup or clearing the selection also replaces the anchor.
        let plain_text = single.is_some_and(|node| dom.node(node).is_some_and(Node::is_text));
        let is_wrapper = |node: &Node| {
            is_inline_formatting(node)
                || (!plain_text && link::is_editing_link(node))
                || disallows_fragment(dom, fragment, node, block_content)
        };
        start = expand_rich_replacement_boundary(
            dom,
            start,
            host,
            RangeBoundarySide::Start,
            is_wrapper,
        );
        end = expand_rich_replacement_boundary(dom, end, host, RangeBoundarySide::End, is_wrapper);
    }
    let image_fragment = single.is_some_and(|node| dom.is_html_element_named(node, "img"));
    let inserted_break = single.filter(|&node| dom.is_html_element_named(node, "br"));
    if order.is_eq() && last_child.is_none() {
        return Some(());
    }
    if let Some(host) = rich_editing_host
        && order.is_eq()
        && !block_content
        && dom.child_handles(fragment).any(|child| {
            dom.node(child).is_some_and(|node| {
                node.as_text()
                    .is_some_and(|text| text.data().chars().any(|ch| !ch.is_ascii_whitespace()))
            })
        })
    {
        // Discard spaces that collapse against a preserved line break before
        // inserting text makes them visible. Keep spaces in preformatted text.
        [start, end] = whitespace::prepare_boundaries(
            scope,
            runtime_ptr,
            document,
            host,
            [start, end],
            whitespace::Preparation::Normalize,
            &insertion_point_is_editable,
        )?
        .0;
    }
    let window = scope.get_current_context().global(scope);
    let selection = selection_value_for_window(scope, window)?;
    let range = new_editing_range(scope, document, start, end)?;
    range_delete_contents(scope, range)?;
    if let Some(host) = rich_editing_host
        && image_fragment
    {
        whitespace::prepare_for_image(
            scope,
            runtime_ptr,
            host,
            range,
            &insertion_point_is_editable,
        )?;
    }
    let start = range::native_range_boundary_handles(scope, range)?.start;
    if !insertion_point_is_editable(unsafe { &*runtime_ptr }, start.container) {
        return None;
    }

    let (caret, offset, styles) = if let Some(last) = last_child {
        let mut start = SelectionBoundarySnapshot {
            container: start.container,
            offset: start.offset,
        };
        if let Some(host) = rich_editing_host
            && !block_content
            && let Some((placeholder, insertion)) = placeholder_for_fragment(
                unsafe { &*runtime_ptr },
                host,
                start,
                fragment,
                inserted_break.is_some(),
            )
        {
            if let Some(placeholder) = placeholder {
                unsafe { &mut *runtime_ptr }
                    .remove_child(scope, runtime_ptr, insertion.container, placeholder)
                    .then_some(())?;
            }
            start = insertion;
        }
        let (last, list_split) = if let Some(host) = rich_editing_host
            && block_content
        {
            fragment_lists::prepare_insertion(
                unsafe { &mut *runtime_ptr },
                document,
                fragment,
                last,
                start.container,
                host,
            )?
        } else {
            (last, None)
        };
        let runtime = unsafe { &*runtime_ptr };
        let split_ancestor = list_split.or_else(|| {
            rich_editing_host.and_then(|host| {
                rich_fragment_split_ancestor(runtime.dom_host(), fragment, start.container, host)
            })
        });
        let (insertion_node, offset) = if let Some(ancestor) = split_ancestor {
            // A sibling list item starts a new formatting context. Only
            // restore styles when lifting blocks out of phrasing content.
            if block_content
                && list_split.is_none()
                && let Some(host) = rich_editing_host
            {
                inline_style::preserve_lifted_block_styles(
                    unsafe { &mut *runtime_ptr },
                    document,
                    host,
                    fragment,
                    start.container,
                    ancestor,
                )?;
            }
            split_editing_ancestor(
                scope,
                runtime_ptr,
                document,
                range,
                start,
                ancestor,
                &insertion_point_is_editable,
            )?
        } else {
            fragment_insertion_point(runtime, start.container, start.offset)
        };
        if !insertion_point_is_editable(unsafe { &*runtime_ptr }, insertion_node) {
            return None;
        }
        let container = node_wrapper_from_handle(scope, insertion_node)?;
        let fragment_node = node_wrapper_from_handle(scope, fragment)?;
        range_insert_node_at_boundary(scope, range, container, offset, fragment_node)?;
        let runtime = unsafe { &*runtime_ptr };
        let dom = runtime.dom_host();
        let parent = dom.parent_node(last)?;
        let styles = rich_editing_host.and_then(|host| {
            EditingInlineStyleOverrides::for_inserted_inline(runtime, document, host, last)
        });
        (parent, dom.child_index(parent, last)? as u32 + 1, styles)
    } else {
        (start.container, start.offset, None)
    };
    if !insertion_point_is_editable(unsafe { &*runtime_ptr }, caret) {
        return None;
    }
    if let Some(host) = rich_editing_host
        && last_child.is_some()
        && !block_content
        && needs_fragment_padding(unsafe { &*runtime_ptr }, host, caret, inserted_break)
    {
        let runtime = unsafe { &mut *runtime_ptr };
        let padding = line_break::create_break(runtime, document);
        runtime
            .append_child(scope, runtime_ptr, caret, padding)
            .then_some(())?;
    }
    collapse_editing_selection(scope, selection, caret, offset)?;
    if let Some(styles) = styles {
        styles.restore_at_caret(
            unsafe { &mut *runtime_ptr },
            document,
            SelectionBoundarySnapshot {
                container: caret,
                offset,
            },
        );
    }
    Some(())
}

fn only_collapsed_content(
    runtime: &PageScriptHost,
    parent: DomHandle,
    contents: DomHandle,
) -> bool {
    let dom = runtime.dom_host();
    dom.child_handles(contents).all(|child| {
        dom.node(child).is_some_and(|node| {
            node.node_type() == NodeType::Comment
                || (node.as_text().is_some()
                    && node.character_data_value().is_some_and(|text| {
                        let units = text.utf16_units();
                        line_break::collapsed_prefix(runtime, parent, &units) == units.len()
                    }))
        })
    })
}

fn needs_fragment_padding(
    runtime: &PageScriptHost,
    host: DomHandle,
    caret: DomHandle,
    inserted_break: Option<DomHandle>,
) -> bool {
    // A single BR is the requested line break. At the end of the block
    // the caret needs another line after it, just as for insertLineBreak.
    // Longer fragments can already include their own trailing placeholder.
    if let Some(br) = inserted_break {
        let block = deletion::editing_block(runtime, host, caret);
        return matches!(
            line_break::after_typing_break(runtime, block, br),
            Some(line_break::AfterTypingBreak::End)
        );
    }
    // An inserted comment or collapsible space cannot hold an otherwise
    // empty paragraph open. Preserve it and keep the caret before the break.
    only_collapsed_content(runtime, caret, caret)
        && ComputedStyleRead::new(runtime, caret)
            .rendered_style_facts()
            .is_some_and(|style| deletion::is_editing_block_display(style.display))
}

fn placeholder_for_fragment(
    runtime: &PageScriptHost,
    host: DomHandle,
    start: SelectionBoundarySnapshot,
    fragment: DomHandle,
    inserts_break: bool,
) -> Option<(Option<DomHandle>, SelectionBoundarySnapshot)> {
    let dom = runtime.dom_host();
    let block = deletion::editing_block(runtime, host, start.container);
    let line_break =
        lone_editor_break(dom, block).or_else(|| lone_preformatted_break(runtime, block))?;
    let branch = std::iter::successors(Some(line_break), |&node| dom.parent_node(node))
        .find(|&node| dom.parent_node(node) == Some(block))?;
    let branch_index = dom.child_index(block, branch)? as u32;
    if start.container == block && start.offset <= branch_index && branch != line_break {
        // Inserting before an empty wrapper replaces it as a unit.
        return Some((Some(branch), start));
    }
    let insertion = if start.container == block && start.offset <= branch_index {
        start
    } else {
        boundary_of_node(dom, line_break, false)?
    };
    // A caret after an invisible break belongs before it. Keep the break
    // when the inserted content still needs a placeholder on this line.
    let keep_padding = inserts_break && dom.is_html_element_named(line_break, "br");
    let remove = !keep_padding && !only_collapsed_content(runtime, insertion.container, fragment);
    Some((remove.then_some(line_break), insertion))
}

fn lone_editor_break(dom: &DomHost, block: DomHandle) -> Option<DomHandle> {
    lone_editor_break_with(dom, block, |node| {
        node.as_element()
            .is_some_and(|element| element.is_html_element("span"))
    })
}

fn lone_editor_break_with(
    dom: &DomHost,
    block: DomHandle,
    is_wrapper: impl Fn(&Node) -> bool,
) -> Option<DomHandle> {
    let attribute_free = |node: &Node| {
        node.as_element()
            .is_some_and(|element| element.attributes().is_empty())
    };
    lone_editor_placeholder(
        dom,
        block,
        |_, node| attribute_free(node) && is_wrapper(node),
        |_, node| attribute_free(node) && node.is_html_element_named("br"),
    )
}

fn lone_editor_placeholder(
    dom: &DomHost,
    block: DomHandle,
    is_wrapper: impl Fn(DomHandle, &Node) -> bool,
    is_placeholder: impl Fn(DomHandle, &Node) -> bool,
) -> Option<DomHandle> {
    let mut placeholder = None;
    let mut pending = dom.child_handles(block).collect::<Vec<_>>();
    while let Some(child) = pending.pop() {
        let node = dom.node(child)?;
        if node.node_type() == NodeType::Comment
            || node.as_text().is_some_and(|text| text.data().is_empty())
        {
            continue;
        }
        if is_placeholder(child, node) {
            if placeholder.replace(child).is_some() {
                return None;
            }
        } else if is_wrapper(child, node) {
            pending.extend(dom.child_handles(child));
        } else {
            return None;
        }
    }
    placeholder
}

fn create_editing_element(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    tag: &str,
) -> DomHandle {
    runtime
        .dom_host_mut()
        .create_element_without_attributes_for_document(
            document,
            tag.to_owned(),
            XHTML_NS.to_owned(),
            None,
        )
}

fn copy_editing_element(
    runtime: &mut PageScriptHost,
    document: DomHandle,
    source: DomHandle,
    tag: &str,
    drop_id: bool,
) -> Option<DomHandle> {
    let element = runtime.dom_host().node(source)?.as_element()?;
    let attributes = element
        .attributes()
        .iter()
        .filter(|attr| !drop_id || attr.local_name() != "id" || !attr.namespace().is_empty())
        .map(|attr| {
            (
                attr.clone(),
                element.attribute_value_utf16_units(attr).map(<[_]>::to_vec),
            )
        })
        .collect::<Vec<_>>();
    let node = create_editing_element(runtime, document, tag);
    let dom = runtime.dom_host_mut();
    for (attr, units) in attributes {
        if let Some(units) = units {
            dom.set_attribute_ns_utf16_units_mutation_outcome(
                node,
                Some(attr.namespace()),
                attr.prefix(),
                attr.local_name(),
                attr.value(),
                units,
            );
        } else {
            dom.set_attribute_ns(
                node,
                Some(attr.namespace()),
                attr.prefix(),
                attr.local_name(),
                attr.value(),
            );
        }
    }
    Some(node)
}

fn move_editing_nodes(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    nodes: impl IntoIterator<Item = DomHandle>,
    parent: DomHandle,
    reference: Option<DomHandle>,
) -> Option<()> {
    for node in nodes {
        unsafe { &mut *runtime_ptr }
            .move_before_preserving_state_appending_to_current_reaction_queue(
                scope,
                runtime_ptr,
                parent,
                node,
                reference,
            )
            .then_some(())?;
    }
    Some(())
}

fn unwrap_editing_element(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    element: DomHandle,
    bookmarks: &mut [bookmarks::SelectionBookmark],
) -> Option<()> {
    replace_editing_element(scope, runtime_ptr, element, None, bookmarks)
}

// Move the children into a new formatting wrapper, or directly into the
// parent when the old wrapper has no formatting left to preserve.
fn replace_editing_element(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    element: DomHandle,
    replacement: Option<DomHandle>,
    bookmarks: &mut [bookmarks::SelectionBookmark],
) -> Option<()> {
    let dom = unsafe { &*runtime_ptr }.dom_host();
    let (destination, _) = block_selection::node_edges(dom, element)?;
    let parent = destination.container;
    let children = dom.child_handles(element).collect::<Vec<_>>();
    let target = if let Some(wrapper) = replacement {
        unsafe { &mut *runtime_ptr }
            .insert_before_appending_to_current_reaction_queue(
                scope,
                runtime_ptr,
                parent,
                wrapper,
                Some(element),
            )
            .then_some(())?;
        (wrapper, None)
    } else {
        (parent, Some(element))
    };
    bookmarks::move_children_preserving_ranges(
        scope,
        runtime_ptr,
        element,
        target,
        &children,
        true,
    )?;
    unsafe { &mut *runtime_ptr }
        .remove_child_appending_to_current_reaction_queue(scope, runtime_ptr, parent, element)
        .then_some(())?;
    let dom = unsafe { &*runtime_ptr }.dom_host();
    for (bookmark, after) in bookmarks.iter_mut().zip([false, true]) {
        if let Some(wrapper) = replacement {
            bookmark.follow_replaced_node(element, wrapper);
        } else {
            bookmark.follow_removed_container(
                dom,
                element,
                destination,
                children.len() as u32,
                after,
            );
        }
    }
    Some(())
}

fn boundary_order(
    dom: &DomHost,
    left: SelectionBoundarySnapshot,
    right: SelectionBoundarySnapshot,
) -> Option<std::cmp::Ordering> {
    crate::range_boundary::point_order_in_dom(
        dom,
        left.container,
        left.offset,
        right.container,
        right.offset,
    )
}

fn adjacent_child(
    dom: &DomHost,
    point: SelectionBoundarySnapshot,
    forward: bool,
) -> Option<DomHandle> {
    let index = if forward {
        point.offset
    } else {
        point.offset.checked_sub(1)?
    };
    dom.child_handles(point.container).nth(index as usize)
}

fn boundary_of_node(
    dom: &DomHost,
    node: DomHandle,
    after: bool,
) -> Option<SelectionBoundarySnapshot> {
    let container = dom.parent_node(node)?;
    let offset = dom.child_index(container, node)? as u32 + u32::from(after);
    Some(SelectionBoundarySnapshot { container, offset })
}

fn lift_editing_boundary(
    dom: &DomHost,
    limit: DomHandle,
    mut point: SelectionBoundarySnapshot,
    after: bool,
) -> SelectionBoundarySnapshot {
    while point.container != limit {
        let Some(node) = dom.node(point.container) else {
            break;
        };
        let edge = if after {
            editing_boundary_length(dom, node, point.container)
        } else {
            0
        };
        if point.offset as usize != edge {
            break;
        }
        let Some(parent) = dom.parent_node(point.container) else {
            break;
        };
        let Some(index) = dom.child_index(parent, point.container) else {
            break;
        };
        point = SelectionBoundarySnapshot {
            container: parent,
            offset: index as u32 + u32::from(after),
        };
    }
    point
}

fn is_replacement_wrapper(node: &Node) -> bool {
    is_inline_formatting(node) || link::is_editing_link(node)
}

fn expand_rich_replacement_boundary(
    dom: &DomHost,
    mut boundary: SelectionBoundarySnapshot,
    host: DomHandle,
    side: RangeBoundarySide,
    is_wrapper: impl Fn(&Node) -> bool,
) -> SelectionBoundarySnapshot {
    let after = matches!(side, RangeBoundarySide::End);
    let mut expanded = boundary;
    while boundary.container != host {
        let Some(node) = dom.node(boundary.container) else {
            break;
        };
        let wrapper = is_wrapper(node);
        if !wrapper && !matches!(node.node_type(), NodeType::Text | NodeType::CDataSection) {
            break;
        }
        let edge = if after {
            editing_boundary_length(dom, node, boundary.container)
        } else {
            0
        };
        if boundary.offset as usize != edge {
            break;
        }
        let Some(parent) = node.parent_node_id() else {
            break;
        };
        let Some(index) = dom.child_index(parent, boundary.container) else {
            break;
        };
        boundary = SelectionBoundarySnapshot {
            container: parent,
            offset: index as u32 + u32::from(after),
        };
        // Endpoints at the edges of a formatting wrapper describe the same
        // edit from outside it. Range deletion can then remove a fully
        // selected wrapper together with its contents.
        if wrapper {
            expanded = boundary;
        }
    }
    expanded
}

fn is_paragraph_or_heading(node: &Node) -> bool {
    node.namespace() == Some(XHTML_NS)
        && matches!(
            node.local_name(),
            Some("p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
        )
}

fn fragment_has_prohibited_children(dom: &DomHost, fragment: DomHandle) -> bool {
    dom.child_handles(fragment)
        .any(|child| dom.node(child).is_some_and(is_prohibited_paragraph_child))
}

fn disallows_fragment(dom: &DomHost, fragment: DomHandle, parent: &Node, block: bool) -> bool {
    if block && horizontal_rule::requires_phrasing_content(parent) {
        return true;
    }
    // Both anchors and nobr must be split when an element of the same
    // kind would otherwise be inserted inside them.
    matches!((parent.namespace(), parent.local_name()), (Some(XHTML_NS), Some(name @ ("a" | "nobr")))
        if dom.child_handles(fragment).any(|child| dom.is_html_element_named(child, name)))
}

fn rich_fragment_split_ancestor(
    dom: &DomHost,
    fragment: DomHandle,
    container: DomHandle,
    host: DomHandle,
) -> Option<DomHandle> {
    if !dom
        .child_handles(fragment)
        .any(|child| dom.node(child).is_some_and(Node::is_element))
    {
        return None;
    }
    let has_block_content = fragment_has_prohibited_children(dom, fragment);
    let mut current = Some(container);
    let mut split = None;
    while let Some(handle) = current.filter(|handle| *handle != host) {
        let node = dom.node(handle)?;
        // An explicitly formatted inline paste carries its own styles.
        let inline_formatting = is_inline_formatting(node);
        let carries_inline_style = inline_formatting
            && (node.local_name() != Some("span")
                || node
                    .as_element()
                    .is_some_and(|element| element.has_attribute("style")));
        if carries_inline_style || disallows_fragment(dom, fragment, node, has_block_content) {
            split = Some(handle);
        }
        current = node.parent_node_id();
    }
    split
}

fn is_prohibited_paragraph_child(node: &Node) -> bool {
    node.namespace() == Some(XHTML_NS)
        && matches!(
            node.local_name(),
            Some(
                "address"
                    | "article"
                    | "aside"
                    | "blockquote"
                    | "caption"
                    | "center"
                    | "col"
                    | "colgroup"
                    | "dd"
                    | "details"
                    | "dir"
                    | "div"
                    | "dl"
                    | "dt"
                    | "fieldset"
                    | "figcaption"
                    | "figure"
                    | "footer"
                    | "form"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "header"
                    | "hgroup"
                    | "hr"
                    | "li"
                    | "listing"
                    | "menu"
                    | "nav"
                    | "ol"
                    | "p"
                    | "plaintext"
                    | "pre"
                    | "search"
                    | "section"
                    | "summary"
                    | "table"
                    | "tbody"
                    | "td"
                    | "tfoot"
                    | "th"
                    | "thead"
                    | "tr"
                    | "ul"
                    | "xmp"
            )
        )
}

fn split_editing_ancestor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: DomHandle,
    range: v8::Local<'s, v8::Object>,
    start: SelectionBoundarySnapshot,
    ancestor: DomHandle,
    insertion_point_is_editable: &impl Fn(&PageScriptHost, DomHandle) -> bool,
) -> Option<(DomHandle, u32)> {
    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    let parent = dom.parent_node(ancestor)?;
    let index = dom.child_index(parent, ancestor)? as u32;
    if let Some(after) = boundary_at_ancestor_edge(dom, start, ancestor) {
        return Some((parent, index + u32::from(after)));
    }

    let end = SelectionBoundarySnapshot {
        container: ancestor,
        offset: dom.child_handles(ancestor).count() as u32,
    };
    let trailing_range = new_editing_range(scope, document, start, end)?;
    let runtime = unsafe { &mut *runtime_ptr };
    let continuation = runtime.clone_node(scope, runtime_ptr, ancestor, false)?;
    runtime.dom_host_mut().remove_attribute(continuation, "id");
    // Keep IDs on the leading originals and on fully moved descendants.
    let tail =
        super::super::range_algorithms::range_extract_contents_for_editing(scope, trailing_range)?;

    let runtime = unsafe { &*runtime_ptr };
    let dom = runtime.dom_host();
    if dom.parent_node(ancestor) != Some(parent) || !insertion_point_is_editable(runtime, parent) {
        // A disconnected callback can move the original paragraph during
        // extraction. Return the unselected tail before aborting the paste.
        let offset = dom.child_handles(ancestor).count() as u32;
        let original = node_wrapper_from_handle(scope, ancestor)?;
        range_insert_node_at_boundary(scope, trailing_range, original, offset, tail)?;
        return None;
    }
    let offset = dom.child_index(parent, ancestor)? as u32 + 1;
    let continuation_node = node_wrapper_from_handle(scope, continuation)?;
    range_insert_node_at_boundary(scope, trailing_range, continuation_node, 0, tail)?;
    let parent_node = node_wrapper_from_handle(scope, parent)?;
    range_insert_node_at_boundary(scope, range, parent_node, offset, continuation_node)?;
    let dom = unsafe { &*runtime_ptr }.dom_host();
    Some((parent, dom.child_index(parent, continuation)? as u32))
}

fn boundary_at_ancestor_edge(
    dom: &DomHost,
    mut boundary: SelectionBoundarySnapshot,
    ancestor: DomHandle,
) -> Option<bool> {
    loop {
        let node = dom.node(boundary.container)?;
        let length = editing_boundary_length(dom, node, boundary.container);
        let after = boundary.offset != 0;
        if after && boundary.offset as usize != length {
            return None;
        }
        if boundary.container == ancestor {
            return Some(after);
        }
        let parent = node.parent_node_id()?;
        let index = dom.child_index(parent, boundary.container)? as u32;
        boundary = SelectionBoundarySnapshot {
            container: parent,
            offset: index + u32::from(after),
        };
    }
}

fn editing_boundary_length(dom: &DomHost, node: &Node, handle: DomHandle) -> usize {
    node.character_data_value().map_or_else(
        || dom.child_handles(handle).count(),
        |data| data.utf16_units().len(),
    )
}

/// Compute the prospective edit before the first beforeinput listener. The
/// default action reads the live selection again after event dispatch.
pub(in crate::context_bootstrap) fn beforeinput_target_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: &PageScriptHost,
    host: DomHandle,
    input_type: crate::native_bridge::element::TextEditInputType,
) -> Option<v8::Local<'s, v8::Object>> {
    use crate::native_bridge::element::TextEditInputType;
    if matches!(
        input_type,
        TextEditInputType::HistoryUndo | TextEditInputType::HistoryRedo
    ) || runtime.text_control_has_selection_editor(host)
    {
        return None;
    }
    let dom = runtime.dom_host();
    let document = dom.owner_document_handle(host)?;
    let selection = runtime.document_editing_selection(document)?;
    let hosts = DeletionScope::for_input(
        runtime,
        document,
        host,
        input_type,
        DeletionSource::Keyboard,
    );
    let host = hosts.root;
    let is_editable = |runtime: &PageScriptHost, node| {
        runtime
            .dom_host()
            .dom()
            .contenteditable_editing_host(node)
            .is_some_and(|host| hosts.contains(host))
    };
    let (a, b) = (selection.start, selection.end);
    if !is_editable(runtime, a.container) || !is_editable(runtime, b.container) {
        return None;
    }
    let order = boundary_order(dom, a, b)?;
    let [mut start, mut end] = if order.is_gt() { [b, a] } else { [a, b] };
    if let Some(forward) = input_type.deletion_direction()
        && !input_type.deletes_word()
        && let Some(lines) =
            PrecedingLines::for_deletion(runtime, host, [start, end], forward, &is_editable)
    {
        let [from, to] = lines.bounds;
        return new_editing_range(scope, document, from, to);
    }
    if input_type.deletion_direction().is_some()
        && let Some(list) = deletion::selected_list_deletion(
            runtime,
            host,
            [start, end],
            DeletionSource::Keyboard,
            &is_editable,
        )
    {
        let [from, to] = list.bounds;
        return new_editing_range(scope, document, from, to);
    }
    if let Some(forward) = input_type.deletion_direction()
        && let Some(bounds) = deletion::deletion_target_range(
            runtime,
            host,
            [start, end],
            forward,
            input_type.deletes_word(),
            &is_editable,
        )
    {
        [start, end] = bounds;
    }
    if order.is_eq()
        && matches!(input_type, TextEditInputType::InsertText)
        && let Some((container, offset)) =
            adjacent_text_insertion_point(runtime, start.container, start.offset)
    {
        // A caret between children may insert into an adjacent text node.
        start = SelectionBoundarySnapshot { container, offset };
        end = start;
    } else if start != end {
        // Express selected text using its own UTF-16 boundaries. At a
        // paragraph join the affected text is outside the block boundary.
        let normalize = |point: SelectionBoundarySnapshot, side| {
            if is_text(runtime, point.container) {
                return point;
            }
            text_boundary(dom, point.container, point.offset, side)
                .filter(|&(node, _)| is_editable(runtime, node))
                .map_or(point, |(container, offset)| SelectionBoundarySnapshot {
                    container,
                    offset,
                })
        };
        let (first, last) = if order.is_eq() && start.container != end.container {
            (RangeBoundarySide::End, RangeBoundarySide::Start)
        } else {
            (RangeBoundarySide::Start, RangeBoundarySide::End)
        };
        // A join reports the original text position for Delete and the
        // boundary before the removed break for Backspace.
        let from = if order.is_eq()
            && !input_type.deletes_word()
            && let Some(forward) = input_type.deletion_direction()
            && let Some(edge) =
                deletion::join_start(runtime, host, [start, end], forward, &is_editable)
        {
            if forward {
                normalize(edge, first)
            } else {
                edge
            }
        } else if order.is_eq()
            && matches!(input_type, TextEditInputType::DeleteContentForward)
            && let Some(edge) =
                deletion::nested_join_break_start(runtime, host, [start, end], &is_editable)
        {
            edge
        } else {
            normalize(start, first)
        };
        let to = if order.is_eq()
            && matches!(input_type, TextEditInputType::DeleteContentBackward)
            && !dom.is_html_element_named(end.container, "li")
            && let Some(edge) =
                deletion::joined_padding_end(runtime, host, [start, end], &is_editable)
        {
            edge
        } else {
            normalize(end, last)
        };
        if boundary_order(dom, from, to).is_some_and(|order| order.is_lt()) {
            [start, end] = [from, to];
        }
        if input_type.deletion_direction().is_some()
            || matches!(input_type, TextEditInputType::InsertText)
        {
            [start, end] = whitespace::range_including_trimmed_spaces(
                runtime,
                host,
                [start, end],
                order.is_eq().then_some(input_type),
                &is_editable,
            );
            if order.is_eq()
                && !input_type.deletes_word()
                && let Some(forward) = input_type.deletion_direction()
                && let Some(bounds) = deletion::pruned_inline_target(
                    runtime,
                    host,
                    [start, end],
                    a,
                    forward,
                    &is_editable,
                )
            {
                [start, end] = bounds;
            }
        }
    }
    new_editing_range(scope, document, start, end)
}

fn new_editing_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: DomHandle,
    start: SelectionBoundarySnapshot,
    end: SelectionBoundarySnapshot,
) -> Option<v8::Local<'s, v8::Object>> {
    let document = node_wrapper_from_handle(scope, document)?;
    let start_node = node_wrapper_from_handle(scope, start.container)?;
    let end_node = node_wrapper_from_handle(scope, end.container)?;
    let range = range::new_range_for_document(scope, document)?;
    range::set_range_boundary(
        scope,
        range,
        RangeBoundarySide::Start,
        start_node,
        start.offset,
    );
    range::set_range_boundary(scope, range, RangeBoundarySide::End, end_node, end.offset);
    Some(range)
}

pub(crate) fn restore_editing_selection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    snapshot: DocumentSelectionSnapshot,
    backward: bool,
) {
    let dom = unsafe { &*runtime }.dom_host();
    let clamp_point = |point: SelectionBoundarySnapshot| {
        let node = dom.node(point.container)?;
        std::iter::successors(Some(point.container), |&node| dom.parent_node(node))
            .any(|node| node == host)
            .then(|| SelectionBoundarySnapshot {
                offset: point
                    .offset
                    .min(editing_boundary_length(dom, node, point.container) as u32),
                ..point
            })
    };
    let Some((start, end)) = clamp_point(snapshot.start).zip(clamp_point(snapshot.end)) else {
        return;
    };
    let window = scope.get_current_context().global(scope);
    let Some(selection) = selection_value_for_window(scope, window) else {
        return;
    };
    let Some(document) = node_wrapper_from_handle(scope, document) else {
        return;
    };
    let (anchor, focus) = if backward { (end, start) } else { (start, end) };
    if let Some((anchor_node, focus_node)) = node_wrapper_from_handle(scope, anchor.container)
        .zip(node_wrapper_from_handle(scope, focus.container))
    {
        super::super::selection_callbacks::set_selection_boundaries(
            scope,
            selection,
            document,
            (anchor_node, anchor.offset),
            (focus_node, focus.offset),
        );
    }
}

fn collapse_editing_selection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    selection: v8::Local<'s, v8::Object>,
    container: DomHandle,
    offset: u32,
) -> Option<()> {
    let caret = node_wrapper_from_handle(scope, container)?;
    preserve_editing_style_overrides(scope, container, |scope| {
        selection_set_collapsed(scope, selection, caret, offset)
    })
    .then_some(())?;
    selection_dispatch_change(scope);
    Some(())
}

fn preserve_editing_style_overrides<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    container: DomHandle,
    update: impl FnOnce(&mut v8::PinScope<'s, '_>) -> R,
) -> R {
    let saved = crate::util::context_host_ptr_from_global_bridge(scope).and_then(|runtime_ptr| {
        let runtime = unsafe { &*runtime_ptr };
        let document = runtime.dom_host().owner_document_handle(container)?;
        let styles = runtime.document_editing_style_overrides(document)?;
        crate::native_bridge::document::node_has_rich_editing_host(
            runtime,
            document,
            styles.host,
            container,
        )
        .then_some((runtime_ptr, document, styles))
    });
    let result = update(scope);
    if let Some((runtime_ptr, document, styles)) = saved {
        let runtime = unsafe { &mut *runtime_ptr };
        if runtime
            .document_editing_selection(document)
            .is_some_and(|selection| {
                selection.start == selection.end && selection.start.container == container
            })
        {
            runtime.set_document_editing_style_overrides(document, styles);
        }
    }
    result
}

fn fragment_insertion_point(
    runtime: &PageScriptHost,
    container: DomHandle,
    offset: u32,
) -> (DomHandle, u32) {
    // At the edge of a text node, insert beside it instead of splitting off
    // an empty text node.
    let dom = runtime.dom_host();
    if is_text(runtime, container)
        && let Some(data) = dom.node(container).and_then(Node::character_data_value)
        && (offset == 0 || offset as usize == data.utf16_units().len())
        && let Some(parent) = dom.parent_node(container)
        && let Some(index) = dom.child_index(parent, container)
    {
        return (parent, index as u32 + u32::from(offset != 0));
    }
    (container, offset)
}

fn is_text(runtime: &PageScriptHost, node: DomHandle) -> bool {
    runtime
        .dom_host()
        .node(node)
        .is_some_and(|node| matches!(node.node_type(), NodeType::Text | NodeType::CDataSection))
}

fn adjacent_text_insertion_point(
    runtime: &PageScriptHost,
    container: DomHandle,
    offset: u32,
) -> Option<(DomHandle, u32)> {
    if is_text(runtime, container) {
        return Some((container, offset));
    }
    let dom = runtime.dom_host();
    let mut children = dom.child_handles(container);
    let previous = offset
        .checked_sub(1)
        .and_then(|index| children.nth(index as usize));
    if let Some(next) = children.next().filter(|child| is_text(runtime, *child)) {
        return Some((next, 0));
    }
    let previous = previous.filter(|child| is_text(runtime, *child))?;
    let length = dom
        .node(previous)?
        .character_data_value()?
        .utf16_units()
        .len();
    Some((previous, length as u32))
}

// A boundary just outside inline formatting can select the same text as
// a boundary within it. Reuse the text node when both boundaries select a
// single span so replacing that text preserves its inline formatting.
fn text_boundary(
    dom: &DomHost,
    mut node: DomHandle,
    mut offset: u32,
    side: RangeBoundarySide,
) -> Option<(DomHandle, u32)> {
    let forward = matches!(side, RangeBoundarySide::Start);
    loop {
        let current = dom.node(node)?;
        if matches!(current.node_type(), NodeType::Text | NodeType::CDataSection) {
            let length = current.character_data_value()?.utf16_units().len() as u32;
            if (forward && offset < length) || (!forward && offset != 0) {
                return Some((node, offset));
            }
        } else {
            let index = if forward {
                Some(offset)
            } else {
                offset.checked_sub(1)
            };
            if let Some(child) = index.and_then(|index| dom.child_handles(node).nth(index as usize))
            {
                let candidate = dom.node(child)?;
                if !is_inline_formatting(candidate)
                    && !matches!(
                        candidate.node_type(),
                        NodeType::Text | NodeType::CDataSection
                    )
                {
                    return None;
                }
                node = child;
                offset = if forward {
                    0
                } else if let Some(data) = candidate.character_data_value() {
                    data.utf16_units().len() as u32
                } else {
                    dom.child_handles(node).count() as u32
                };
                continue;
            }
            if !is_inline_formatting(current) {
                return None;
            }
        }
        let parent = current.parent_node_id()?;
        let index = dom.child_index(parent, node)? as u32;
        node = parent;
        offset = index + u32::from(forward);
    }
}

fn is_inline_formatting(node: &Node) -> bool {
    node.as_element().is_some_and(|element| {
        element.namespace() == XHTML_NS
            && element.content_editable_state() == ContentEditableState::Inherit
            && !element.has_attribute("inert")
            && matches!(
                element.local_name(),
                "b" | "big"
                    | "code"
                    | "em"
                    | "font"
                    | "i"
                    | "mark"
                    | "s"
                    | "small"
                    | "span"
                    | "strike"
                    | "strong"
                    | "sub"
                    | "sup"
                    | "tt"
                    | "u"
            )
    })
}

fn replace_text_span(
    scope: &mut v8::PinScope<'_, '_>,
    runtime_ptr: *mut PageScriptHost,
    node: DomHandle,
    offsets: std::ops::Range<u32>,
    replacement: &[u16],
) -> Option<(DomHandle, u32)> {
    let runtime = unsafe { &mut *runtime_ptr };
    let mut units = runtime.character_data_utf16_units(node)?;
    if offsets.end as usize > units.len() {
        return None;
    }
    units.splice(
        offsets.start as usize..offsets.end as usize,
        replacement.iter().copied(),
    );
    // An identical replacement still moves the live ranges and the caret
    // even when the data setter reports no observable mutation.
    runtime.set_character_data_utf16_units_for_edit(scope, runtime_ptr, node, &units);
    let inserted = replacement.len() as u32;
    live_ranges_character_data_edit(
        scope,
        node,
        offsets.start,
        offsets.end - offsets.start,
        inserted,
    );
    Some((node, offsets.start.saturating_add(inserted)))
}
