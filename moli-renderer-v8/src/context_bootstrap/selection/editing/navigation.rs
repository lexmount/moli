use super::deletion::{
    TextStep, adjacent_text_span, editing_block, is_editing_block_display, terminal_break,
};
use super::line_break::{collapses_white_space, white_space};
use super::{adjacent_child, boundary_of_node, editing_boundary_length, is_text};
use crate::context_bootstrap::selection::editing_caret::{
    adjacent_inline_content, is_replaced_element,
};
use crate::document_runtime::DomHandle;
use crate::dom::forms::InputType;
#[cfg(feature = "devtools")]
use crate::native_bridge::DocumentSelectionSnapshot;
use crate::native_bridge::element::ComputedStyleRead;
use crate::native_bridge::{PageScriptHost, SelectionBoundarySnapshot as Boundary};
use crate::style_engine::{ComputedDisplayKind, ComputedWhiteSpaceCollapseKind};
use crate::word_movement::WordRun;
use icu_segmenter::GraphemeClusterSegmenter;
use style::properties::generated::longhands::direction::computed_value::T as Direction;
use style::properties::generated::longhands::unicode_bidi::computed_value::T as UnicodeBidi;
use unicode_bidi::{Level, utf16::ParagraphBidiInfo};
use unicode_segmentation::UnicodeSegmentation;

// A hit on an empty editor descendant has no text fragment and therefore
// no UTF-16 offset. Its DOM caret is before the optional padding break.
#[cfg(feature = "devtools")]
pub(crate) fn empty_editing_caret(
    runtime: &PageScriptHost,
    container: DomHandle,
) -> Option<Boundary> {
    let dom = runtime.dom_host();
    let element = dom.element(container)?;
    if !super::line_break::allows_inline_editing_content(element)
        || is_replaced_element(element)
        || element.is_html_button()
        || element.hyperlink_href().is_some()
        || dom.is_inert_in_document(container)
        || dom.shadow_root_handle(container).is_some()
        || (dom.first_child(container).is_some()
            && super::lone_editor_break(dom, container).is_none())
    {
        return None;
    }
    Some(Boundary {
        container,
        offset: 0,
    })
}

#[cfg(feature = "devtools")]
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
    let movement = if line_edge { Walk::Edge } else { Walk::Step };
    let next = walk_line(runtime, host, focus, forward, movement)?;
    (next != focus || (!extend && selection.start != selection.end)).then_some(next)
}

pub(in crate::context_bootstrap) enum SelectionStep {
    Character,
    VisualCharacter,
    Word,
    HardLine,
    HardLineBoundary,
    VisualLineBoundary,
    ExtendToParagraphBoundary,
}

pub(in crate::context_bootstrap) fn selection_step_target(
    runtime: &PageScriptHost,
    root: DomHandle,
    point: Boundary,
    forward: bool,
    step: SelectionStep,
) -> Option<Boundary> {
    let movement = match step {
        SelectionStep::Character => Walk::Step,
        SelectionStep::VisualCharacter => {
            return visual_character(runtime, root, point, forward).filter(|&next| next != point);
        }
        SelectionStep::Word => Walk::Word,
        SelectionStep::HardLine => return adjacent_hard_line(runtime, root, point, forward),
        SelectionStep::HardLineBoundary => {
            return walk_line(runtime, root, point, forward, Walk::Edge);
        }
        SelectionStep::VisualLineBoundary => {
            return visual_line_boundary(runtime, root, point, forward);
        }
        SelectionStep::ExtendToParagraphBoundary => {
            return walk_line(
                runtime,
                root,
                point,
                forward,
                Walk::ExtendToParagraphBoundary,
            );
        }
    };
    let next = walk_line(runtime, root, point, forward, movement)?;
    (next != point).then_some(next)
}

#[derive(Default)]
struct BidiLine {
    text: Vec<u16>,
    // One UTF-16 index per visible grapheme or atomic inline.
    starts: Vec<usize>,
}

// Plaintext resolves each hard line from its own first strong character.
fn line_base_level(runtime: &PageScriptHost, host: DomHandle, point: Boundary) -> Option<Level> {
    let block = editing_block(runtime, host, point.container);
    let style = ComputedStyleRead::new(runtime, block).computed_values()?;
    if style.clone_unicode_bidi() == UnicodeBidi::Plaintext {
        return None;
    }
    Some(match style.clone_direction() {
        Direction::Ltr => Level::ltr(),
        Direction::Rtl => Level::rtl(),
    })
}

fn visual_line_boundary(
    runtime: &PageScriptHost,
    host: DomHandle,
    point: Boundary,
    right: bool,
) -> Option<Boundary> {
    if let Some(base) = line_base_level(runtime, host, point) {
        return walk_line(runtime, host, point, right != base.is_rtl(), Walk::Edge);
    }
    let start = walk_line(runtime, host, point, false, Walk::Edge)?;
    let mut line = BidiLine::default();
    let end = walk_line(runtime, host, start, true, Walk::Bidi(&mut line))?;
    let rtl =
        unicode_bidi::get_base_direction(line.text.as_slice()) == unicode_bidi::Direction::Rtl;
    Some(if right != rtl { end } else { start })
}

fn visual_character(
    runtime: &PageScriptHost,
    host: DomHandle,
    point: Boundary,
    right: bool,
) -> Option<Boundary> {
    let mut column = 0;
    let start = walk_line(runtime, host, point, false, Walk::Measure(&mut column))?;
    let mut line = BidiLine::default();
    walk_line(runtime, host, start, true, Walk::Bidi(&mut line))?;
    let base = line_base_level(runtime, host, point);
    let bidi = ParagraphBidiInfo::new(&line.text, base);
    if !bidi.has_rtl() || line.starts.is_empty() {
        return walk_line(runtime, host, point, right, Walk::Step);
    }

    // Reorder caret stops, not UTF-16 units. At a run boundary the primary
    // caret belongs to the less deeply embedded run. Both outer stops follow
    // the outermost resolved run, including a whole line opposite to its block.
    let levels = bidi.reordered_levels(0..line.text.len());
    let outer = *levels.iter().min()?;
    let mut stops = Vec::with_capacity(line.starts.len() + 1);
    stops.push(outer);
    for pair in line.starts.windows(2) {
        stops.push(levels[pair[0]].min(levels[pair[1]]));
    }
    stops.push(outer);
    let order = ParagraphBidiInfo::reorder_visual(&stops);
    let position = order.iter().position(|&stop| stop == column)?;
    let target = position
        .checked_add_signed(if right { 1 } else { -1 })
        .and_then(|i| order.get(i));
    let Some(&target) = target else {
        // Let the normal character walk cross a hard break.
        return walk_line(runtime, host, point, right != outer.is_rtl(), Walk::Step);
    };
    if target.abs_diff(column) == 1 {
        return walk_line(runtime, host, point, target > column, Walk::Step);
    }
    if target == 0 {
        return Some(start);
    }
    walk_line(runtime, host, start, true, Walk::ToColumn(target))
}

// A line can span several text nodes or contain only a placeholder BR.
// Count grapheme clusters up to the caret, then walk the adjacent hard
// line from its start. Soft wrapping requires layout information.
fn adjacent_hard_line(
    runtime: &PageScriptHost,
    host: DomHandle,
    point: Boundary,
    forward: bool,
) -> Option<Boundary> {
    let mut column = 0;
    let start = walk_line(runtime, host, point, false, Walk::Measure(&mut column))?;
    let edge = if forward {
        walk_line(runtime, host, point, true, Walk::Edge)?
    } else {
        start
    };
    let next = walk_line(runtime, host, edge, forward, Walk::Step)?;
    if next == edge {
        return Some(edge);
    }
    // A forward step can land before collapsed indentation. Resolve the
    // visible start from the far edge, just as when moving backward.
    let end = if forward {
        walk_line(runtime, host, next, true, Walk::Edge)?
    } else {
        next
    };
    let target = walk_line(runtime, host, end, false, Walk::Edge)?;
    if column == 0 {
        return Some(target);
    }
    walk_line(runtime, host, target, true, Walk::ToColumn(column))
}

enum Walk<'a> {
    Step,
    Word,
    Edge,
    ExtendToParagraphBoundary,
    Measure(&'a mut usize),
    Bidi(&'a mut BidiLine),
    ToColumn(usize),
}

impl Walk<'_> {
    fn tracks_columns(&self) -> bool {
        matches!(self, Self::Measure(_) | Self::ToColumn(_) | Self::Bidi(_))
    }

    // All offsets returned to the DOM are UTF-16 offsets.
    fn text_column(
        &mut self,
        units: &[u16],
        from: u32,
        to: u32,
        collapse: ComputedWhiteSpaceCollapseKind,
    ) -> Option<u32> {
        if !self.tracks_columns() {
            return None;
        }
        let start = from.min(to) as usize;
        let end = from.max(to) as usize;
        let text = &units[start..end];
        let mut previous_space = false;
        let mut previous = 0;
        for offset in GraphemeClusterSegmenter::new().segment_utf16(text).skip(1) {
            let from = previous;
            previous = offset;
            let space = collapses_white_space(collapse, text[offset - 1]);
            let visible = !space || !previous_space;
            previous_space = space;
            if !visible {
                continue;
            }
            match self {
                Self::Measure(count) => **count += 1,
                Self::Bidi(line) => {
                    line.starts.push(line.text.len());
                    if space {
                        line.text.push(b' ' as u16);
                    } else {
                        line.text.extend_from_slice(&text[from..offset]);
                    }
                }
                Self::ToColumn(left) => {
                    *left -= 1;
                    if *left == 0 {
                        return Some((start + offset) as u32);
                    }
                }
                _ => {}
            }
        }
        None
    }
}

// Walk DOM caret positions, stopping at hard line boundaries for Home/End.
// Crossing a line consumes an arrow step, so the first character on the
// other side must not be consumed as well.
fn walk_line(
    runtime: &PageScriptHost,
    host: DomHandle,
    mut point: Boundary,
    forward: bool,
    mut movement: Walk<'_>,
) -> Option<Boundary> {
    let line_edge = !matches!(movement, Walk::Step | Walk::Word);
    let mut word = WordRun::default();
    let dom = runtime.dom_host();
    let editing_host = dom.dom().contenteditable_editing_host(host);
    let block = editing_block(runtime, host, point.container);
    let mut result = point;
    let mut crossed_line = false;
    loop {
        let node = point.container;
        if is_text(runtime, node) {
            let parent = dom.parent_node(node)?;
            let data = dom.node(node)?.character_data_value()?;
            if line_edge {
                let units = data.utf16_units();
                let collapse = white_space(runtime, parent);
                let (mut offset, hard_break) =
                    text_line_edge(collapse, &units, point.offset, forward);
                // A space at a text node's edge can still occupy a column
                // between words split across inline elements.
                let edge = if forward { units.len() as u32 } else { 0 };
                if !hard_break
                    && offset != edge
                    && movement.tracks_columns()
                    && adjacent_inline_content(runtime, node, forward)
                {
                    offset = edge;
                }
                if offset != point.offset
                    && let Some(offset) =
                        movement.text_column(&units, point.offset, offset, collapse)
                {
                    return Some(Boundary {
                        container: node,
                        offset,
                    });
                }
                if offset != point.offset || hard_break {
                    result = Boundary {
                        container: node,
                        offset,
                    };
                }
                if hard_break {
                    break;
                }
            } else if matches!(movement, Walk::Word) && !crossed_line {
                // Continue a word across inline wrappers. After crossing a hard
                // break, land at the next visible caret just as a character step does.
                let (offset, stop) = word_edge(
                    data.as_str_lossy(),
                    point.offset,
                    forward,
                    white_space(runtime, parent),
                    &mut word,
                );
                if offset != point.offset {
                    result = Boundary {
                        container: node,
                        offset,
                    };
                }
                if stop {
                    break;
                }
            } else if let Some((from, to)) = adjacent_text_span(
                runtime,
                node,
                parent,
                &data.utf16_units(),
                point.offset,
                if forward {
                    TextStep::CaretForward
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
                if line_edge || word.started() {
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
            let editing_boundary = element.has_attribute("inert")
                || dom.dom().contenteditable_editing_host(child) != editing_host;
            if is_replaced_element(element) || editing_boundary {
                if word.started() {
                    break;
                }
                if crossed_line {
                    return Some(point);
                }
                // A caret can move across an editing boundary. Extending to
                // the paragraph edge stops on the anchor's side instead.
                let stop_here =
                    editing_boundary && matches!(movement, Walk::ExtendToParagraphBoundary);
                if !line_edge || stop_here {
                    let (edge, side) = if stop_here {
                        (point, !forward)
                    } else {
                        (exit, forward)
                    };
                    if let Some(text) =
                        adjacent_child(dom, edge, side).filter(|&n| is_text(runtime, n))
                    {
                        return Some(Boundary {
                            container: text,
                            offset: if side {
                                0
                            } else {
                                editing_boundary_length(dom, dom.node(text)?, text) as u32
                            },
                        });
                    }
                    return Some(edge);
                }
                match &mut movement {
                    Walk::Measure(count) => **count += 1,
                    Walk::Bidi(line) => {
                        line.starts.push(line.text.len());
                        line.text.push(0xfffc);
                    }
                    Walk::ToColumn(left) => {
                        *left -= 1;
                        if *left == 0 {
                            return Some(exit);
                        }
                    }
                    _ => {}
                }
                result = exit;
                point = exit;
                continue;
            }
            if is_editing_block_display(style.display) {
                if line_edge || word.started() {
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
            if line_edge || word.started() {
                break;
            }
            crossed_line = true;
        }
        point = boundary_of_node(dom, node, forward)?;
    }
    Some(result)
}

// Return the end of the word in this run and whether the step is complete.
// A whitespace-only run before the word contributes no stop of its own.
// Scan whole graphemes, keeping the DOM offsets in UTF-16. The lossy
// string view uses one replacement character per unpaired surrogate.
fn word_edge(
    text: &str,
    offset: u32,
    forward: bool,
    collapse: ComputedWhiteSpaceCollapseKind,
    word: &mut WordRun,
) -> (u32, bool) {
    let mut clusters = text.graphemes(true);
    let mut at = if forward {
        0
    } else {
        text.encode_utf16().count() as u32
    };
    let mut edge = offset;
    while let Some(cluster) = if forward {
        clusters.next()
    } else {
        clusters.next_back()
    } {
        let len = cluster.encode_utf16().count() as u32;
        at = if forward { at + len } else { at - len };
        if (forward && at <= offset) || (!forward && at >= offset) {
            continue;
        }
        let base = cluster.chars().next().expect("a grapheme is non-empty");
        if base.is_whitespace() {
            if word.started() {
                return (edge, true);
            }
            if matches!(base, '\r' | '\n') && !collapses_white_space(collapse, base as u16) {
                return (at, true);
            }
        } else if word.push(base) {
            edge = at;
        } else {
            return (edge, true);
        }
    }
    (edge, false)
}

fn text_line_edge(
    collapse: ComputedWhiteSpaceCollapseKind,
    units: &[u16],
    offset: u32,
    forward: bool,
) -> (u32, bool) {
    let at = (offset as usize).min(units.len());
    let visible = |&unit: &u16| !collapses_white_space(collapse, unit);
    let newline = |&unit: &u16| matches!(unit, 0x0a | 0x0d);
    let (from, to) = if forward { (at, units.len()) } else { (0, at) };
    let text = &units[from..to];
    if !collapses_white_space(collapse, 0x0a) {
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
