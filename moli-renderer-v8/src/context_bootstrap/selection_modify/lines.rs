use crate::{
    document_runtime::DomHandle,
    native_bridge::{
        PageScriptHost,
        element::{ComputedStyleRead, contenteditable_editing_host},
    },
    style_engine::{ComputedDisplayKind as Display, ComputedWhiteSpaceCollapseKind as WhiteSpace},
};
use unicode_segmentation::UnicodeSegmentation;

type Point = (DomHandle, u32);

#[derive(Default)]
struct Line {
    // One point at each grapheme boundary, never within a surrogate pair.
    points: Vec<Point>,
    pending_space: Option<Point>,
}

impl Line {
    fn push_text(&mut self, node: DomHandle, text: &str, start: u32, collapse: bool) {
        let mut offset = start;
        for cluster in text.graphemes(true) {
            let from = offset;
            offset += cluster.encode_utf16().count() as u32;
            if collapse
                && cluster
                    .chars()
                    .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
            {
                if !self.points.is_empty() {
                    self.pending_space = Some((node, offset));
                }
                continue;
            }
            if let Some(space) = self.pending_space.take() {
                self.points.push(space);
            }
            if self.points.is_empty() {
                self.points.push((node, from));
            }
            self.points.push((node, offset));
        }
    }
}

/// A block or BR ends a hard line. Do not treat every inline text node as
/// another line or use the byte/character offset as the visual column.
pub(super) fn adjacent_line(
    runtime: &PageScriptHost,
    host: DomHandle,
    node: DomHandle,
    offset: u32,
    forward: bool,
) -> Option<Point> {
    let dom = runtime.dom_host();
    let mut pending = vec![(host, host, WhiteSpace::Collapse)];
    let mut current_block = host;
    let mut lines = Vec::new();
    let mut line = Line::default();
    let mut from = None;
    while let Some((id, block, collapse)) = pending.pop() {
        let data = dom.node(id)?;
        if data.as_text().is_some() || data.is_html_element_named("br") {
            if block != current_block && !line.points.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            current_block = block;
            if data.is_html_element_named("br") {
                let parent = dom.parent_node(id)?;
                let index = dom.child_index(parent, id)? as u32;
                if line.points.is_empty() {
                    line.points.push((parent, index));
                }
                if parent == node && offset == index {
                    from = Some((lines.len(), line.points.len() - 1));
                }
                lines.push(std::mem::take(&mut line));
            } else {
                let units = runtime.character_data_utf16_units(id)?;
                let text = String::from_utf16_lossy(&units);
                let mut start = 0u32;
                let preserve_newlines = matches!(
                    collapse,
                    WhiteSpace::Preserve | WhiteSpace::BreakSpaces | WhiteSpace::PreserveBreaks
                );
                let collapse_spaces =
                    !matches!(collapse, WhiteSpace::Preserve | WhiteSpace::BreakSpaces);
                for part in text.split_inclusive(|c| preserve_newlines && c == '\n') {
                    let run = if preserve_newlines {
                        part.trim_end_matches('\n')
                    } else {
                        part
                    };
                    let end = start + run.encode_utf16().count() as u32;
                    let column = line.points.len().saturating_sub(1);
                    line.push_text(id, run, start, collapse_spaces);
                    if id == node && (start..=end).contains(&offset) {
                        let pos = line.points[column..]
                            .iter()
                            .rposition(|&(h, o)| h == id && o <= offset)
                            .unwrap_or(0);
                        from = Some((lines.len(), column + pos));
                    }
                    if run.len() != part.len() {
                        if line.points.is_empty() {
                            line.points.push((id, start));
                        }
                        lines.push(std::mem::take(&mut line));
                    }
                    start = end + 1;
                }
            }
            if let Some((i, _)) = from
                && (!forward || lines.len() > i + 1)
            {
                break;
            }
        } else if data.is_element() && contenteditable_editing_host(runtime, id) == Some(host) {
            let Some(facts) = ComputedStyleRead::new(runtime, id).rendered_style_facts() else {
                continue;
            };
            if facts.display == Display::None || facts.hides_contents || !facts.visibility_visible {
                continue;
            }
            let owner = if matches!(facts.display, Display::Inline | Display::Contents) {
                block
            } else {
                id
            };
            pending.extend(
                dom.child_handles_reversed(id)
                    .map(|child| (child, owner, facts.white_space_collapse)),
            );
        }
    }
    if !line.points.is_empty() {
        lines.push(line);
    }
    let (i, column) = from?;
    let target = if forward {
        i.checked_add(1)
    } else {
        i.checked_sub(1)
    };
    if let Some(dest) = target.and_then(|k| lines.get(k)) {
        dest.points
            .get(column)
            .or_else(|| dest.points.last())
            .copied()
    } else if forward {
        lines.get(i)?.points.last().copied()
    } else {
        lines.get(i)?.points.first().copied()
    }
}
