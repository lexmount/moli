use moli_input::InputModifiers;
use moli_layout::{LayoutError, LayoutPoint, LayoutTextControlCaret};
use unicode_segmentation::UnicodeSegmentation;

use super::{InputDocument, InputPosition, current_selection_state};
use crate::{
    document_runtime::DomHandle,
    dom::{forms::InputType, native::Node},
    native_bridge::{
        PageScriptHost,
        element::{
            is_disabled_form_control, text_control_set_selection_range_with_direction_internal,
            text_control_value,
        },
    },
    util::{utf16_scalar_boundary_at_or_after, utf16_units},
};

#[derive(Clone, Copy)]
pub(in crate::script_vm) struct TextControlMouseSelection {
    control: DomHandle,
    document: InputDocument,
    anchor: (u32, u32),
    granularity: SelectionGranularity,
    pending_collapse: Option<PendingControlCollapse>,
}

#[derive(Clone, Copy)]
struct PendingControlCollapse {
    point: LayoutPoint,
    revision: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelectionGranularity {
    Character,
    Word,
    Paragraph,
}

impl SelectionGranularity {
    fn at_point(self, value: &str, caret: LayoutTextControlCaret) -> (u32, u32) {
        let offset = caret.source_start as u32;
        match self {
            Self::Word => text_segment_at(value.split_word_bounds(), offset),
            Self::Paragraph => text_segment_at(value.split_inclusive('\n'), offset),
            Self::Character => (caret.offset as u32, caret.offset as u32),
        }
    }
}

fn text_segment_at<'a>(segments: impl Iterator<Item = &'a str>, offset: u32) -> (u32, u32) {
    let mut start = 0;
    for segment in segments {
        let end = start + segment.encode_utf16().count() as u32;
        if offset < end {
            return (start, end);
        }
        start = end;
    }
    (start, start)
}

impl TextControlMouseSelection {
    pub(super) fn begin(
        scope: &mut v8::PinScope<'_, '_>,
        host: *mut PageScriptHost,
        control: DomHandle,
        position: InputPosition,
        click_count: i32,
        modifiers: InputModifiers,
        revision_before_focus: Option<u64>,
    ) -> Result<Option<Self>, LayoutError> {
        let runtime = unsafe { &*host };
        if !is_active_text_editor(runtime, control) {
            return Ok(None);
        }
        let Some(document) = InputDocument::for_target(runtime, control) else {
            return Ok(None);
        };
        let Some((value, caret)) = caret_hit(runtime, control, document, position)? else {
            return Ok(None);
        };
        let (start, end, direction) = current_selection_state(runtime, control);
        let password = runtime
            .dom_host()
            .node(control)
            .and_then(Node::as_element)
            .is_some_and(|element| {
                element.is_html_input() && element.input_type() == InputType::Password
            });
        let granularity = match click_count {
            2 if !password => SelectionGranularity::Word,
            2.. => SelectionGranularity::Paragraph,
            _ => SelectionGranularity::Character,
        };
        let offset = caret.offset as u32;
        let extend = granularity == SelectionGranularity::Character
            && modifiers.contains(InputModifiers::SHIFT);
        let anchor_at_end = if cfg!(target_os = "macos") || direction == "none" {
            offset.saturating_sub(start) < end.saturating_sub(offset)
        } else {
            direction == "backward"
        };
        let anchor = match granularity {
            SelectionGranularity::Character => {
                let anchor = if !extend {
                    offset
                } else if anchor_at_end {
                    end
                } else {
                    start
                };
                (anchor, anchor)
            }
            SelectionGranularity::Word if start < end => (start, end),
            _ => granularity.at_point(&value, caret),
        };
        // Preserve ranges set during focus through both press and release.
        let plain_press = granularity == SelectionGranularity::Character && !extend;
        let Some(revision) = runtime.control_selection_revision(control) else {
            return Ok(None);
        };
        // Focus may claim even an unchanged range. Once pressed, only an
        // actual change (including direction) cancels the pending collapse.
        let selected_on_focus =
            plain_press && start < end && revision_before_focus != Some(revision);
        let pending_collapse =
            (plain_press && !selected_on_focus && start < end && (start..=end).contains(&offset))
                .then(|| PendingControlCollapse {
                    point: position.layout_point(),
                    revision,
                });
        if !selected_on_focus && pending_collapse.is_none() {
            let focus = if granularity == SelectionGranularity::Character {
                offset
            } else {
                anchor.1
            };
            set_mouse_selection(scope, host, control, anchor.0, focus);
        }
        Ok(Some(Self {
            control,
            document,
            anchor,
            granularity,
            pending_collapse,
        }))
    }

    pub(super) fn extend(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host: *mut PageScriptHost,
        position: InputPosition,
    ) -> Result<bool, LayoutError> {
        let runtime = unsafe { &*host };
        if !self.is_active(runtime) {
            return Ok(false);
        }
        let Some((value, caret)) = caret_hit(runtime, self.control, self.document, position)?
        else {
            return Ok(false);
        };
        // A mousemove handler may have replaced the value. Revalidate both
        // ends of the press range before choosing the drag direction.
        let Some(anchor) = normalized_anchor(&value, self.anchor) else {
            return Ok(false);
        };
        self.anchor = anchor;
        let range = self.granularity.at_point(&value, caret);
        let (anchor, focus) = if range.0 < self.anchor.0 {
            (self.anchor.1, range.0)
        } else {
            (self.anchor.0, self.anchor.1.max(range.1))
        };
        if self.pending_collapse.is_none() || focus != anchor {
            self.pending_collapse = None;
            set_mouse_selection(scope, host, self.control, anchor, focus);
        }
        Ok(true)
    }

    pub(super) fn release(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        host: *mut PageScriptHost,
        position: InputPosition,
    ) -> Result<(), LayoutError> {
        let Some(press) = self.pending_collapse else {
            return Ok(());
        };
        let runtime = unsafe { &*host };
        let point = position.layout_point();
        if point.x.floor() != press.point.x.floor()
            || point.y.floor() != press.point.y.floor()
            || !self.is_active(runtime)
        {
            return Ok(());
        }
        // As in contenteditable, mouseup may move the selection or reflow
        // the text under the pointer. The press anchor is only for dragging.
        if runtime.control_selection_revision(self.control) == Some(press.revision)
            && let Some((_, caret)) = caret_hit(runtime, self.control, self.document, position)?
        {
            let offset = caret.offset as u32;
            set_mouse_selection(scope, host, self.control, offset, offset);
        }
        Ok(())
    }

    fn is_active(self, host: &PageScriptHost) -> bool {
        self.document.contains(host, self.control) && is_active_text_editor(host, self.control)
    }
}

fn normalized_anchor(value: &str, (start, end): (u32, u32)) -> Option<(u32, u32)> {
    let edge = |offset: u32| {
        moli_layout::text_caret_offset(value, offset as usize, false).map(|offset| offset as u32)
    };
    let anchor = edge(start)?;
    Some((anchor, if start == end { anchor } else { edge(end)? }))
}

fn is_active_text_editor(host: &PageScriptHost, control: DomHandle) -> bool {
    host.active_element_handle() == Some(control)
        && host
            .dom_host()
            .node(control)
            .and_then(Node::as_element)
            .is_some_and(|element| {
                element.is_html_textarea()
                    || (element.is_html_input()
                        && (element.input_type().supports_variable_length_selection()
                            || matches!(
                                element.input_type(),
                                InputType::Email | InputType::Number
                            )))
            })
        && !is_disabled_form_control(host, control)
}

fn caret_hit(
    host: &PageScriptHost,
    control: DomHandle,
    document: InputDocument,
    position: InputPosition,
) -> Result<Option<(String, LayoutTextControlCaret)>, LayoutError> {
    if !host.layout_policy().uses_real_layout() {
        return Ok(None);
    }
    let value = text_control_value(host, control);
    if value.is_empty() {
        return Ok(Some((
            value,
            LayoutTextControlCaret {
                offset: 0,
                source_start: 0,
            },
        )));
    }
    host.ensure_observable_layout()?;
    let Some(transform) = host.input_frame_transform(document.handle, None) else {
        return Ok(None);
    };
    let point = transform.map_point(position.layout_point());
    Ok(host
        .with_latest_layout_tree_for_document(document.handle, |tree| {
            tree.text_control_caret(control, point, &value)
        })
        .flatten()
        .map(|caret| (value, caret)))
}

fn set_mouse_selection(
    scope: &mut v8::PinScope<'_, '_>,
    host: *mut PageScriptHost,
    control: DomHandle,
    anchor: u32,
    focus: u32,
) {
    let direction = if cfg!(target_os = "macos") || focus == anchor {
        "none"
    } else if focus < anchor {
        "backward"
    } else {
        "forward"
    };
    text_control_set_selection_range_with_direction_internal(
        scope,
        host,
        control,
        anchor.min(focus),
        anchor.max(focus),
        direction,
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyboardMovementUnit {
    Grapheme,
    Word,
    Line,
    Value,
}

pub(super) fn move_text_control_selection(
    scope: &mut v8::PinScope<'_, '_>,
    host: *mut PageScriptHost,
    control: DomHandle,
    key: &str,
    modifiers: InputModifiers,
) {
    let mac = cfg!(target_os = "macos");
    let control_key = modifiers.contains(InputModifiers::CONTROL);
    let command = mac && modifiers.contains(InputModifiers::META);
    let word = modifiers.contains(if mac {
        InputModifiers::ALT
    } else {
        InputModifiers::CONTROL
    });
    let horizontal_unit = if command {
        KeyboardMovementUnit::Line
    } else if word {
        KeyboardMovementUnit::Word
    } else {
        KeyboardMovementUnit::Grapheme
    };
    let edge_unit = if control_key && !mac {
        KeyboardMovementUnit::Value
    } else {
        KeyboardMovementUnit::Line
    };
    let (forward, unit) = match key {
        "arrowleft" | "left" => (false, horizontal_unit),
        "arrowright" | "right" => (true, horizontal_unit),
        "home" => (false, edge_unit),
        "end" => (true, edge_unit),
        "arrowup" | "up" if command => (false, KeyboardMovementUnit::Value),
        "arrowdown" | "down" if command => (true, KeyboardMovementUnit::Value),
        _ => return,
    };
    let runtime = unsafe { &*host };
    let value = text_control_value(runtime, control);
    let value_units = utf16_units(&value);
    let (start, end, direction) = current_selection_state(runtime, control);
    // Script selection APIs accept UTF-16 code unit offsets. Normalize both
    // endpoints before one can become the anchor or a collapsed selection.
    let start = utf16_scalar_boundary_at_or_after(&value_units, start as usize) as u32;
    let end = utf16_scalar_boundary_at_or_after(&value_units, end as usize) as u32;
    let shift = modifiers.contains(InputModifiers::SHIFT);
    let (anchor, focus) = if shift {
        if direction == "backward" || (direction == "none" && !forward) {
            (end, start)
        } else {
            (start, end)
        }
    } else {
        let edge = if forward { end } else { start };
        (edge, edge)
    };
    let collapse_range = !shift && start != end && unit == KeyboardMovementUnit::Grapheme;
    let next = if collapse_range {
        focus
    } else {
        match unit {
            KeyboardMovementUnit::Grapheme => grapheme_boundary(&value, focus, forward),
            KeyboardMovementUnit::Word => word_boundary(&value, focus, forward),
            KeyboardMovementUnit::Line => line_boundary(&value, focus, forward),
            KeyboardMovementUnit::Value if forward => value_units.len() as u32,
            KeyboardMovementUnit::Value => 0,
        }
    };
    if unit == KeyboardMovementUnit::Grapheme && !collapse_range && next == focus {
        return;
    }
    let crosses_anchor = (focus < anchor && next > anchor) || (focus > anchor && next < anchor);
    // Reversing a word extension on macOS first returns to the original caret.
    let next = if mac && shift && unit == KeyboardMovementUnit::Word && crosses_anchor {
        anchor
    } else {
        next
    };
    let anchor = if shift { anchor } else { next };
    let direction = match next.cmp(&anchor) {
        std::cmp::Ordering::Less => "backward",
        std::cmp::Ordering::Equal => "none",
        std::cmp::Ordering::Greater => "forward",
    };
    text_control_set_selection_range_with_direction_internal(
        scope,
        host,
        control,
        anchor.min(next),
        anchor.max(next),
        direction,
    );
}

fn grapheme_boundary(value: &str, offset: u32, forward: bool) -> u32 {
    let mut end = 0;
    for grapheme in value.graphemes(true) {
        let start = end;
        end += grapheme.encode_utf16().count() as u32;
        if forward && end > offset {
            return end;
        }
        if !forward && end >= offset {
            return start;
        }
    }
    end
}

fn keyboard_word_segments(value: &str) -> impl Iterator<Item = &str> {
    let mut words = value.split_word_bounds();
    let mut rest = "";
    std::iter::from_fn(move || {
        if rest.is_empty() {
            rest = words.next()?;
        }
        // Unicode word breaks keep "abc.def" and "a:b" together. Browser
        // navigation stops at these separators but preserves decimal numbers.
        let end = match rest
            .match_indices(['.', ':'])
            .find(|&(i, _)| !rest[..i].ends_with(char::is_numeric))
        {
            Some((0, _)) => rest.graphemes(true).next()?.len(),
            Some((i, _)) => i,
            None => rest.len(),
        };
        let (segment, remaining) = rest.split_at(end);
        rest = remaining;
        Some(segment)
    })
}

fn word_boundary(value: &str, offset: u32, forward: bool) -> u32 {
    let is_symbol = |s: &str| !s.chars().any(|c| c.is_alphanumeric() || c.is_whitespace());
    let mut end = 0;
    let mut previous_word = 0;
    let mut segments = keyboard_word_segments(value).peekable();
    while let Some(segment) = segments.next() {
        let start = end;
        end += segment.encode_utf16().count() as u32;
        if !forward && start >= offset {
            break;
        }
        if segment.trim().is_empty() {
            continue;
        }
        // Adjacent punctuation and emoji form one stop. A space separates
        // two such runs even on platforms that advance past trailing spaces.
        if is_symbol(segment) {
            while let Some(next) = segments.next_if(|next| is_symbol(next)) {
                end += next.encode_utf16().count() as u32;
            }
        }
        if forward {
            let boundary = if cfg!(target_os = "windows") {
                start
            } else {
                end
            };
            if boundary > offset {
                return boundary;
            }
        } else {
            previous_word = start;
        }
    }
    if forward { end } else { previous_word }
}

fn line_boundary(value: &str, offset: u32, forward: bool) -> u32 {
    let mut start = 0;
    for line in value.split('\n') {
        let end = start + line.encode_utf16().count() as u32;
        if offset <= end {
            return if forward { end } else { start };
        }
        start = end + 1;
    }
    start.saturating_sub(1)
}
