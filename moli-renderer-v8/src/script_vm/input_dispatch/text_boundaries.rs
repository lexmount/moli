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

pub(super) fn platform_word_boundary(value: &str, offset: u32, forward: bool) -> u32 {
    let movement = if cfg!(target_os = "windows") {
        WordMovement::SkipTrailingSpaces
    } else {
        WordMovement::StopAtEnd
    };
    word_boundary(value, offset, forward, movement)
}

/// Like a word step, but the deletion does not go past a line break. It removes one
/// only right beside `offset`, forward together with an indented word behind it.
pub(super) fn word_deletion_boundary(value: &str, offset: u32, forward: bool) -> u32 {
    let word = platform_word_boundary(value, offset, forward);
    let line = line_boundary(value, offset, forward);
    if !forward {
        return if word < line {
            line.min(offset - 1)
        } else {
            word
        };
    }

    // A step on Windows already stops there, and it takes the spaces behind the
    // line break along.
    if cfg!(target_os = "windows") || word <= line {
        return word;
    }
    if offset < line {
        return line;
    }

    let next_line = line + 1;
    let is_indented = value
        .encode_utf16()
        .nth(next_line as usize)
        .is_some_and(|unit| unit == u16::from(b' ') || unit == u16::from(b'\t'));
    if is_indented {
        word_deletion_boundary(value, next_line, true)
    } else {
        next_line
    }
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
    use super::{WordMovement::*, word_boundary, word_deletion_boundary};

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

    /// The offsets were measured in Chromium on Linux.
    #[test]
    fn word_deletion_removes_only_a_line_break_beside_it() {
        for (value, offset, expected) in [
            ("foo\n  bar", 9, 6),
            ("foo\n  bar", 6, 4),
            ("foo\n  bar", 5, 4),
            ("foo\n  bar", 4, 3),
            ("foo\n\tbar", 5, 4),
            ("foo\n  ", 6, 4),
            ("foo\n\nbar", 5, 4),
            ("foo\n\n  bar", 7, 5),
            ("foo  \nbar", 6, 5),
            ("  bar", 2, 0),
        ] {
            let boundary = word_deletion_boundary(value, offset, false);
            assert_eq!(boundary, expected, "backward from {offset} in {value:?}");
        }

        if cfg!(target_os = "windows") {
            return;
        }
        for (value, offset, expected) in [
            ("foo\n  bar", 3, 9),
            ("foo\n  bar", 4, 9),
            ("foo  \nbar", 3, 5),
            ("foo  \nbar", 4, 5),
            ("foo \n bar", 3, 4),
            ("foo\nbar", 3, 4),
            ("foo\n\nbar", 3, 4),
            ("foo\n  ", 3, 6),
            ("foo  ", 3, 5),
        ] {
            let boundary = word_deletion_boundary(value, offset, true);
            assert_eq!(boundary, expected, "forward from {offset} in {value:?}");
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
