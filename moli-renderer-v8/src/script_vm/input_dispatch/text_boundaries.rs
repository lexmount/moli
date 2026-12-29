use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WordMovement {
    StopAtEnd,
    SkipTrailingSpaces,
}

pub(super) fn grapheme_boundary(value: &str, offset: u32, forward: bool) -> u32 {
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

pub(super) fn word_boundary(
    value: &str,
    offset: u32,
    forward: bool,
    movement: WordMovement,
) -> u32 {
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
            // A Windows word step skips horizontal space but stops before
            // the line break. A subsequent step can cross the break itself.
            if forward
                && movement == WordMovement::SkipTrailingSpaces
                && start > offset
                && segment.starts_with(['\r', '\n'])
            {
                return start;
            }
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
            let boundary = if movement == WordMovement::SkipTrailingSpaces {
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

/// Keep a grapheme column through short lines, but return DOM offsets in UTF-16.
pub(super) fn adjacent_line_position(
    value: &[u16],
    offset: u32,
    forward: bool,
    preferred_column: Option<usize>,
) -> (u32, usize) {
    let offset = (offset as usize).min(value.len());
    let start_of_line = |end: usize| {
        value[..end]
            .iter()
            .rposition(|&unit| unit == 0x0a)
            .map_or(0, |i| i + 1)
    };
    let end_of_line = |start: usize| {
        value[start..]
            .iter()
            .position(|&unit| unit == 0x0a)
            .map_or(value.len(), |i| start + i)
    };
    let start = start_of_line(offset);
    let column = preferred_column.unwrap_or_else(|| {
        String::from_utf16_lossy(&value[start..offset])
            .graphemes(true)
            .count()
    });
    let (left, right) = if forward {
        let end = end_of_line(offset);
        if end == value.len() {
            return (end as u32, column);
        }
        (end + 1, end_of_line(end + 1))
    } else {
        if start == 0 {
            return (0, column);
        }
        (start_of_line(start - 1), start - 1)
    };
    let advance = String::from_utf16_lossy(&value[left..right])
        .graphemes(true)
        .take(column)
        .map(|g| g.encode_utf16().count())
        .sum::<usize>();
    ((left + advance) as u32, column)
}

pub(super) fn line_boundary(value: &str, offset: u32, forward: bool) -> u32 {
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

#[cfg(test)]
mod tests {
    use super::{WordMovement::*, word_boundary};

    #[test]
    fn windows_word_movement_stops_before_line_breaks() {
        for (value, offset, expected) in [
            ("foo\nbar", 1, 3),
            ("foo\rbar", 1, 3),
            ("foo\r\nbar", 1, 3),
            ("foo \t\nbar", 1, 5),
            ("foo\nbar", 3, 4),
            ("foo\r\nbar", 3, 5),
            ("foo\n\nbar", 3, 4),
            ("foo\n", 1, 3),
        ] {
            assert_eq!(
                word_boundary(value, offset, true, SkipTrailingSpaces),
                expected,
                "{value:?} at {offset}"
            );
        }
    }

    #[test]
    fn word_movement_uses_platform_spacing_for_words_and_symbols() {
        for (value, end, next) in [("foo  bar", 3, 5), ("😂!?  bar", 4, 6), ("1.25 bar", 4, 5)] {
            assert_eq!(word_boundary(value, 0, true, StopAtEnd), end);
            assert_eq!(word_boundary(value, 0, true, SkipTrailingSpaces), next);
            for mode in [StopAtEnd, SkipTrailingSpaces] {
                assert_eq!(word_boundary(value, next, false, mode), 0);
            }
        }
    }
}
