// SPDX-License-Identifier: MIT OR Apache-2.0

use super::{InlineStyleTable, ResolvedLayoutStyle, append_resolved_inline_run};
use crate::text::ParleyDocumentServices;
use std::ops::Range;
use style::values::generics::length::LengthOrNumber;

/// A single-line editor has a known line origin before wrapping. Measure its
/// actual clusters (including fallback fonts) to advance tabs to CSS tab stops.
/// One space per tab keeps byte and UTF-16 offsets stable even for length stops.
pub(super) fn resolve_single_line_tabs(
    text: &mut String,
    style: &ResolvedLayoutStyle,
    table: &mut InlineStyleTable,
    runs: &mut Vec<(Range<usize>, usize)>,
    parley: &mut ParleyDocumentServices,
) {
    let spaces = text.replace('\t', " ");
    let mut builder =
        parley
            .layout_context
            .style_run_builder(&mut parley.font_context, &spaces, 1.0, true);
    InlineStyleTable::push_runs(&table.styles, &mut builder, runs);
    let mut layout = builder.build(&spaces);
    layout.break_all_lines(None);
    // Tab stops advance in logical order even across bidi runs.
    let mut shaped = layout
        .lines()
        .flat_map(|line| line.runs())
        .collect::<Vec<_>>();
    shaped.sort_unstable_by_key(|run| run.text_range().start);
    let size = style
        .stylo_computed_values()
        .map(|values| values.clone_tab_size());
    let mut position = 0.0_f32;
    let mut stops = Vec::new();
    for cluster in shaped.iter().flat_map(|run| run.clusters()) {
        let start = cluster.text_range().start;
        let width = cluster.advance();
        if text.as_bytes()[start] != b'\t' {
            position += width;
            continue;
        }
        let step = match size {
            Some(LengthOrNumber::Number(n)) => width * n.0,
            Some(LengthOrNumber::Length(l)) => l.0.px(),
            None => width * 8.0,
        };
        let mut advance = 0.0;
        if step > 0.0 {
            advance = step - position.rem_euclid(step);
            if advance < width * 0.5 {
                advance += step;
            }
        }
        stops.push((start, advance - width));
        position += advance;
    }

    let mut stops = stops.into_iter().peekable();
    for (mut range, slot) in std::mem::take(runs) {
        while let Some((offset, extra)) = stops.next_if(|(i, _)| *i < range.end) {
            if range.start < offset {
                append_resolved_inline_run(runs, range.start..offset, slot);
            }
            let mut style = table.styles[slot].clone();
            style.word_spacing += extra;
            let tab = table.intern(style, table.parents[slot], Some(' '));
            append_resolved_inline_run(runs, offset..offset + 1, tab);
            range.start = offset + 1;
        }
        if !range.is_empty() {
            append_resolved_inline_run(runs, range, slot);
        }
    }
    *text = spaces;
}
