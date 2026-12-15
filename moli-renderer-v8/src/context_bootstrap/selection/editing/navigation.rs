use super::deletion::{
    TextStep, adjacent_text_span, editing_block, is_editing_block_display, terminal_break,
};
use super::line_break::{collapses_white_space, preserves_newlines, white_space};
use super::{adjacent_child, boundary_of_node, editing_boundary_length, is_text};
use crate::context_bootstrap::selection::editing_caret::is_replaced_element;
use crate::document_runtime::DomHandle;
use crate::dom::forms::InputType;
use crate::native_bridge::element::ComputedStyleRead;
use crate::native_bridge::{
    DocumentSelectionSnapshot, PageScriptHost, SelectionBoundarySnapshot as Boundary,
};
use crate::style_engine::ComputedDisplayKind;

pub(crate) fn keyboard_editing_caret(
    runtime: &PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    selection: DocumentSelectionSnapshot,
    key: &str,
    extend: bool,
) -> Option<Boundary> {
    let dom = runtime.dom_host();
    let editable = |node| dom.dom().contenteditable_editing_host(node) == Some(host);
    if !dom.is_connected(host)
        || !editable(selection.start.container)
        || !editable(selection.end.container)
        || runtime
            .document_focused_area(document)
            .is_some_and(|node| !editable(node))
    {
        return None;
    }
    let forward = matches!(key, "arrowright" | "right" | "end");
    let line_edge = matches!(key, "home" | "end");
    // An unmodified arrow collapses the range without consuming another
    // character, regardless of which endpoint the user selected first.
    if !extend && !line_edge && selection.start != selection.end {
        return Some(if forward {
            selection.end
        } else {
            selection.start
        });
    }
    let focus = if runtime.document_selection_is_backward(document) {
        selection.start
    } else {
        selection.end
    };
    let next = walk_line(runtime, host, focus, forward, line_edge)?;
    (next != focus || (!extend && selection.start != selection.end)).then_some(next)
}

// Walk DOM caret positions, stopping at hard line boundaries for Home/End.
// Crossing a line consumes an arrow step, so the first character on the
// other side must not be consumed as well.
fn walk_line(
    runtime: &PageScriptHost,
    host: DomHandle,
    mut point: Boundary,
    forward: bool,
    line_edge: bool,
) -> Option<Boundary> {
    let dom = runtime.dom_host();
    let block = editing_block(runtime, host, point.container);
    let mut result = point;
    let mut crossed_line = false;
    loop {
        let node = point.container;
        if is_text(runtime, node) {
            let parent = dom.parent_node(node)?;
            let units = dom.node(node)?.character_data_value()?.utf16_units();
            if line_edge {
                let (offset, hard_break) =
                    text_line_edge(runtime, parent, &units, point.offset, forward);
                if offset != point.offset || hard_break {
                    result = Boundary {
                        container: node,
                        offset,
                    };
                }
                if hard_break {
                    break;
                }
            } else if let Some((from, to)) = adjacent_text_span(
                runtime,
                node,
                parent,
                &units,
                point.offset,
                if forward {
                    TextStep::Forward
                } else {
                    TextStep::Backward
                },
            ) {
                let offset = if forward != crossed_line { to } else { from };
                return Some(Boundary {
                    container: node,
                    offset,
                });
            }
        } else if let Some(child) = adjacent_child(dom, point, forward) {
            let candidate = dom.node(child)?;
            let exit = boundary_of_node(dom, child, forward)?;
            let entry = Boundary {
                container: child,
                offset: if forward {
                    0
                } else {
                    editing_boundary_length(dom, candidate, child) as u32
                },
            };
            let Some(element) = candidate.as_element() else {
                point = if is_text(runtime, child) { entry } else { exit };
                continue;
            };
            let style = ComputedStyleRead::new(runtime, child).rendered_style_facts()?;
            if style.display == ComputedDisplayKind::None
                || style.hides_contents
                || !style.visibility_visible
                || (element.is_html_input() && element.input_type() == InputType::Hidden)
            {
                point = exit;
                continue;
            }
            if element.is_html_element("wbr") {
                // A soft break opportunity takes no arrow step, but belongs
                // to the line when moving all the way to its DOM edge.
                if line_edge {
                    result = exit;
                }
                point = exit;
                continue;
            }
            if element.is_html_element("br") {
                if line_edge {
                    break;
                }
                if crossed_line {
                    return Some(if forward { point } else { exit });
                }
                if forward && terminal_break(runtime, host, child) {
                    point = exit;
                    continue;
                }
                crossed_line = true;
                result = exit;
                point = exit;
                continue;
            }
            if is_replaced_element(element)
                || element.has_attribute("inert")
                || dom.dom().contenteditable_editing_host(child) != Some(host)
            {
                if crossed_line {
                    return Some(point);
                }
                if !line_edge {
                    // Prefer a text boundary on the far side of the island.
                    if let Some(text) =
                        adjacent_child(dom, exit, forward).filter(|&n| is_text(runtime, n))
                    {
                        return Some(Boundary {
                            container: text,
                            offset: if forward {
                                0
                            } else {
                                editing_boundary_length(dom, dom.node(text)?, text) as u32
                            },
                        });
                    }
                    return Some(exit);
                }
                result = exit;
                point = exit;
                continue;
            }
            if is_editing_block_display(style.display) {
                if line_edge {
                    break;
                }
                crossed_line = true;
                result = entry;
            }
            point = entry;
            continue;
        }
        if node == host {
            break;
        }
        if node == block {
            if line_edge {
                break;
            }
            crossed_line = true;
        }
        point = boundary_of_node(dom, node, forward)?;
    }
    Some(result)
}

fn text_line_edge(
    runtime: &PageScriptHost,
    parent: DomHandle,
    units: &[u16],
    offset: u32,
    forward: bool,
) -> (u32, bool) {
    let at = (offset as usize).min(units.len());
    let collapse = white_space(runtime, parent);
    let visible = |&unit: &u16| !collapses_white_space(collapse, unit);
    let newline = |&unit: &u16| matches!(unit, 0x0a | 0x0d);
    let (from, to) = if forward { (at, units.len()) } else { (0, at) };
    let text = &units[from..to];
    if preserves_newlines(runtime, parent) {
        let hard_break = if forward {
            text.iter().position(newline).map(|i| from + i)
        } else {
            text.iter().rposition(newline).map(|i| i + 1)
        };
        if let Some(index) = hard_break {
            return (index as u32, true);
        }
    }
    let edge = if forward {
        text.iter().rposition(visible).map(|i| from + i + 1)
    } else {
        text.iter().position(visible)
    };
    (edge.map_or(offset, |index| index as u32), false)
}
