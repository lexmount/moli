// SPDX-License-Identifier: MIT OR Apache-2.0

use std::{borrow::Cow, fmt::Debug, hash::Hash, ops::Range, sync::Arc};

use taffy::Size;
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    LayoutAnonymousReason, LayoutAnonymousStyleContext, LayoutBoxKind, LayoutElementCategory,
    LayoutElementSemantics, LayoutError, LayoutFormControlKind, LayoutInputControlKind,
    LayoutStyleResolver, LayoutTextSelection, LayoutWorld, ResolvedLayoutStyle, TextTransform,
    TextTransformState, replaced::ReplacedContext,
};

/// What a range input, a `<progress>` or a `<meter>` shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LayoutGauge {
    /// Where the value lies between the smallest and the largest one. A
    /// progress bar without a value has none.
    pub position: Option<LayoutGaugePosition>,
    pub region: LayoutGaugeRegion,
}

impl LayoutGauge {
    pub(crate) fn fraction(self) -> f32 {
        self.position
            .map_or(0.0, |LayoutGaugePosition(bits)| f32::from_bits(bits))
    }
}

/// How good the value of a `<meter>` is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LayoutGaugeRegion {
    #[default]
    Optimum,
    Suboptimum,
    EvenLessGood,
}

/// A fraction between 0 and 1 that can be compared to find changed controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayoutGaugePosition(u32);

impl LayoutGaugePosition {
    pub fn new(fraction: f64) -> Self {
        // Limits that are too far apart can give a value that is not a number.
        let fraction = if fraction.is_nan() {
            0.0
        } else {
            fraction.clamp(0.0, 1.0)
        };
        Self((fraction as f32).to_bits())
    }
}

pub(crate) fn prepare_form_controls<N, R>(
    world: &mut LayoutWorld<N>,
    styles: &mut R,
) -> Result<(), LayoutError>
where
    N: Copy + Debug + Eq + Hash,
    R: LayoutStyleResolver<N>,
{
    world.password_offsets.clear();
    // Only visit source boxes. The editor and placeholder created below never
    // produce controls of their own.
    for index in 0..world.boxes.len() {
        let control = world.boxes.id_at(index);
        let item = &world.boxes[control];
        let Some(owner) = item.source else { continue };
        let Some(semantics) = &item.element_semantics else {
            continue;
        };
        let LayoutElementCategory::FormControl(kind) = semantics.category else {
            continue;
        };
        if !semantics.is_replaced() || semantics.is_select_listbox() {
            continue;
        }
        let data = semantics.metadata.form_control.as_ref();
        let mut offsets = PasswordOffsetMap::default();
        let (text, placeholder, selection) = form_control_text_with_selection(
            kind,
            data.map_or("", |data| &data.value),
            data.map_or("", |data| &data.placeholder),
            item.style.text_transform(),
            item.text_selection,
            Some(&mut offsets),
        );
        if text.is_empty() && selection.is_none() {
            continue;
        }
        if !offsets.0.is_empty() {
            world.password_offsets.insert(owner, offsets);
        }
        let owner_label = item.source_label.clone();
        // The placeholder precedes the empty editor. The editor keeps its
        // own font metrics, selection and caret outside the hint's effects.
        let contents = std::iter::once((Arc::<str>::from(text), placeholder))
            .chain(placeholder.then(|| (Arc::from(""), false)));
        for (row, (text, is_placeholder)) in contents.enumerate() {
            let reason = match (kind.is_text_field(), is_placeholder) {
                (true, true) => LayoutAnonymousReason::TextFieldPlaceholder,
                (true, false) => LayoutAnonymousReason::TextFieldEditor,
                (false, true) => LayoutAnonymousReason::TextAreaPlaceholder,
                (false, false) => LayoutAnonymousReason::FormControlContent,
            };
            let wrapper_style =
                LayoutAnonymousStyleContext::new(owner, &world.boxes[control].style)
                    .block_style(styles, Some(reason))?;
            let text_style = ResolvedLayoutStyle::text_leaf_from(&wrapper_style);
            let selection = if is_placeholder { None } else { selection };
            let mut wrapper = LayoutWorld::new_box(
                None,
                Some(owner),
                None,
                format!("form-content({owner_label})[{row}]"),
                Some(owner_label.clone()),
                None,
                Some(reason),
                LayoutBoxKind::AnonymousBlock,
                wrapper_style,
                None,
            );
            wrapper.inline_formatting_context = true;
            wrapper.text_selection = selection;
            let wrapper_id = world.allocate(wrapper);
            let text_id = world.allocate(LayoutWorld::new_box(
                None,
                Some(owner),
                None,
                format!("form-content({owner_label})[{row}]::text"),
                Some(owner_label.clone()),
                None,
                Some(LayoutAnonymousReason::FormControlContent),
                LayoutBoxKind::Text,
                text_style,
                Some(text),
            ));
            world.boxes[text_id].text_selection = selection;
            world.append_synthesized_child(wrapper_id, text_id)?;
            world.append_synthesized_child(control, wrapper_id)?;
        }
    }
    Ok(())
}

/// Visible text and placeholder selection shared by resource discovery and
/// control rendering. Password values use `text_transform` before masking.
pub fn form_control_text(
    kind: LayoutFormControlKind,
    value: &str,
    placeholder_text: &str,
    text_transform: TextTransform,
) -> (String, bool) {
    let (text, placeholder, _) =
        form_control_text_with_selection(kind, value, placeholder_text, text_transform, None, None);
    (text, placeholder)
}

fn form_control_text_with_selection(
    kind: LayoutFormControlKind,
    value: &str,
    placeholder_text: &str,
    text_transform: TextTransform,
    selection: Option<LayoutTextSelection>,
    password_offsets: Option<&mut PasswordOffsetMap>,
) -> (String, bool, Option<LayoutTextSelection>) {
    if kind == LayoutFormControlKind::Input(LayoutInputControlKind::Password) && !value.is_empty() {
        let (text, offsets) = mask_password(
            value,
            text_transform,
            password_offsets.is_some() || selection.is_some(),
        );
        let selection = selection.and_then(|selection| offsets.project_selection(selection));
        if let Some(password_offsets) = password_offsets {
            *password_offsets = offsets;
        }
        return (text, false, selection);
    }
    if kind.is_text_field() {
        let placeholder = value.is_empty() && !placeholder_text.is_empty();
        // Strip CR/LF from the rendered hint. Preserve one UTF-16 unit for
        // each mandatory break in a value so caret offsets still match.
        let source = if placeholder { placeholder_text } else { value };
        let text = source
            .chars()
            .filter_map(|c| match c {
                '\r' | '\n' if placeholder => None,
                '\r' | '\n' | '\u{c}' => Some('\u{200b}'),
                '\u{2028}' | '\u{2029}' => Some(' '),
                _ => Some(c),
            })
            .collect();
        return (text, placeholder, selection);
    }
    let text = match kind {
        LayoutFormControlKind::Input(input) => match input {
            LayoutInputControlKind::Button => value.to_string(),
            LayoutInputControlKind::Reset => {
                if value.is_empty() {
                    "Reset".to_owned()
                } else {
                    value.to_string()
                }
            }
            LayoutInputControlKind::Submit => {
                if value.is_empty() {
                    "Submit".to_owned()
                } else {
                    value.to_string()
                }
            }
            LayoutInputControlKind::File => {
                if value.is_empty() {
                    "Choose File".to_owned()
                } else {
                    value.to_string()
                }
            }
            LayoutInputControlKind::Checkbox
            | LayoutInputControlKind::Color
            | LayoutInputControlKind::Hidden
            | LayoutInputControlKind::Image
            | LayoutInputControlKind::Radio
            | LayoutInputControlKind::Range => String::new(),
            LayoutInputControlKind::Date
            | LayoutInputControlKind::DateTimeLocal
            | LayoutInputControlKind::Email
            | LayoutInputControlKind::Month
            | LayoutInputControlKind::Number
            | LayoutInputControlKind::Password
            | LayoutInputControlKind::Search
            | LayoutInputControlKind::Telephone
            | LayoutInputControlKind::Text
            | LayoutInputControlKind::Time
            | LayoutInputControlKind::Url
            | LayoutInputControlKind::Week => {
                if value.is_empty() {
                    placeholder_text.to_string()
                } else {
                    value.to_string()
                }
            }
        },
        LayoutFormControlKind::TextArea | LayoutFormControlKind::Select => {
            if value.is_empty() {
                placeholder_text.to_string()
            } else {
                value.to_string()
            }
        }
        LayoutFormControlKind::Button
        | LayoutFormControlKind::Option
        | LayoutFormControlKind::OptionGroup
        | LayoutFormControlKind::FieldSet
        | LayoutFormControlKind::Legend
        | LayoutFormControlKind::Output
        | LayoutFormControlKind::Progress
        | LayoutFormControlKind::Meter => String::new(),
    };
    let placeholder =
        kind == LayoutFormControlKind::TextArea && value.is_empty() && !text.is_empty();
    (text, placeholder, selection)
}

/// The original UTF-16 range covered by each displayed bullet. Case
/// expansion can associate several bullets with one source character.
#[derive(Debug, Default)]
pub(crate) struct PasswordOffsetMap(Vec<Range<usize>>);

impl PasswordOffsetMap {
    pub(crate) fn source_offset(&self, display_offset: usize) -> usize {
        display_offset
            .min(self.0.len())
            .checked_sub(1)
            .map_or(0, |index| self.0[index].end)
    }

    fn project_selection(&self, selection: LayoutTextSelection) -> Option<LayoutTextSelection> {
        let display_offset = |offset| self.0.partition_point(|range| range.start < offset);
        let masked = LayoutTextSelection::new(
            display_offset(selection.start),
            display_offset(selection.end),
        );
        (selection.is_caret() || !masked.is_caret()).then_some(masked)
    }
}

fn mask_password(
    value: &str,
    text_transform: TextTransform,
    with_offsets: bool,
) -> (String, PasswordOffsetMap) {
    // Record where each source character ends during case conversion.
    let mut character_ends = Vec::new();
    let display = if text_transform == TextTransform::None {
        Cow::Borrowed(value)
    } else {
        let mut transform = TextTransformState::default();
        let mut transformed = String::with_capacity(value.len());
        let mut source_end = 0;
        for character in value.chars() {
            transformed.extend(transform.transform(character, text_transform));
            if with_offsets {
                source_end += character.len_utf16();
                character_ends.push((transformed.len(), source_end));
            }
        }
        Cow::Owned(transformed)
    };

    let mut text = String::with_capacity(display.len());
    let mut offsets = PasswordOffsetMap::default();
    let mut character = 0;
    let mut source_end = 0;
    for (start, grapheme) in display.grapheme_indices(true) {
        text.push('\u{2022}');
        if !with_offsets {
            continue;
        }
        let source_start = if character_ends.is_empty() {
            let start = source_end;
            source_end += grapheme.encode_utf16().count();
            start
        } else {
            while character_ends[character].0 <= start {
                character += 1;
            }
            let source_start = character
                .checked_sub(1)
                .map_or(0, |index| character_ends[index].1);
            let end = start + grapheme.len();
            while character_ends[character].0 < end {
                character += 1;
            }
            source_end = character_ends[character].1;
            source_start
        };
        offsets.0.push(source_start..source_end);
    }
    (text, offsets)
}

pub(crate) fn form_control_context(
    semantics: &LayoutElementSemantics,
    font_size: f32,
    line_height: f32,
) -> Option<ReplacedContext> {
    let LayoutElementCategory::FormControl(kind) = semantics.category else {
        return None;
    };
    let data = semantics
        .metadata
        .form_control
        .as_ref()
        .cloned()
        .unwrap_or_default();
    let character_width = (font_size * 0.6).max(1.0);
    let single_line_height = line_height.max(font_size);
    let text_width = |characters: usize| characters as f32 * character_width;
    let size = match kind {
        LayoutFormControlKind::Input(input) => match input {
            LayoutInputControlKind::Checkbox | LayoutInputControlKind::Radio => Size {
                width: 13.0,
                height: 13.0,
            },
            LayoutInputControlKind::Color => Size {
                width: 44.0,
                height: 23.0,
            },
            LayoutInputControlKind::Range => Size {
                width: 129.0,
                height: 16.0,
            },
            LayoutInputControlKind::Button
            | LayoutInputControlKind::Reset
            | LayoutInputControlKind::Submit => {
                let default_label = match input {
                    LayoutInputControlKind::Reset => "Reset",
                    LayoutInputControlKind::Submit => "Submit",
                    LayoutInputControlKind::Button => "",
                    _ => unreachable!(),
                };
                Size {
                    width: text_width(data.value.chars().count().max(default_label.len()))
                        .max(40.0),
                    height: single_line_height,
                }
            }
            LayoutInputControlKind::Image => Size {
                width: 300.0,
                height: 150.0,
            },
            LayoutInputControlKind::Hidden => Size::ZERO,
            LayoutInputControlKind::Date
            | LayoutInputControlKind::DateTimeLocal
            | LayoutInputControlKind::Month
            | LayoutInputControlKind::Time
            | LayoutInputControlKind::Week => Size {
                width: text_width(data.size.unwrap_or(14) as usize),
                height: single_line_height,
            },
            LayoutInputControlKind::File => Size {
                width: text_width(data.size.unwrap_or(20) as usize) + 72.0,
                height: single_line_height,
            },
            LayoutInputControlKind::Number => Size {
                width: text_width(data.size.unwrap_or(20) as usize) + 16.0,
                height: single_line_height,
            },
            LayoutInputControlKind::Email
            | LayoutInputControlKind::Password
            | LayoutInputControlKind::Search
            | LayoutInputControlKind::Telephone
            | LayoutInputControlKind::Text
            | LayoutInputControlKind::Url => Size {
                width: text_width(data.size.unwrap_or(20) as usize),
                height: single_line_height,
            },
        },
        LayoutFormControlKind::TextArea => Size {
            // Blink includes this allowance in the default textarea's
            // intrinsic width, including when its scrollbars are hidden.
            width: text_width(usize::from(data.columns)) + 15.0,
            height: f32::from(data.rows) * line_height.max(font_size),
        },
        LayoutFormControlKind::Select => {
            let characters = data
                .maximum_option_characters
                .max(u16::try_from(data.value.chars().count()).unwrap_or(u16::MAX))
                .max(1);
            Size {
                width: text_width(usize::from(characters)) + 18.0,
                height: single_line_height,
            }
        }
        LayoutFormControlKind::Progress | LayoutFormControlKind::Meter => Size {
            width: 160.0,
            height: 16.0,
        },
        // These controls retain normal-flow children and are not replaced
        // leaves. Returning a context is harmless for callers that ask but
        // construction will not route them through replaced measurement.
        LayoutFormControlKind::Button
        | LayoutFormControlKind::Option
        | LayoutFormControlKind::OptionGroup
        | LayoutFormControlKind::FieldSet
        | LayoutFormControlKind::Legend
        | LayoutFormControlKind::Output => Size {
            width: text_width(data.value.chars().count()).max(40.0),
            height: single_line_height,
        },
    };
    Some(ReplacedContext::form_control(size))
}
