//! Browser-owned Grid results projected from the numeric backend.

use std::sync::Arc;

use style::Atom;
use taffy::{
    DetailedGridInfo, GridContainerStyle, Line, Rect,
    style::{GenericGridTemplateComponent, GenericRepetition, TemplateLineNames},
};

use crate::{
    LAYOUT_SUBPIXELS_PER_CSS_PIXEL, LayoutResolvedGridTrackList, LayoutResolvedGridTracks,
};

/// The immutable Grid outputs needed when an unchanged box is published again.
/// Taffy uses the full track positions and names during the numeric pass.
#[derive(Debug)]
pub(crate) struct GridLayoutOutput {
    pub(crate) resolved_tracks: Option<Arc<LayoutResolvedGridTracks>>,
    /// Physical track edges including insets and alignment. The overflow
    /// projection supplies the current scrollport and its end padding.
    pub(crate) track_bounds: Rect<f32>,
}

impl GridLayoutOutput {
    pub(crate) fn new(
        style: &impl GridContainerStyle<CustomIdent = Atom>,
        detailed: &DetailedGridInfo<Atom>,
        expose_to_cssom: bool,
    ) -> Self {
        let columns = track_bounds(&detailed.columns.positions);
        let rows = track_bounds(&detailed.rows.positions);
        Self {
            resolved_tracks: expose_to_cssom
                .then(|| project_resolved_grid_tracks(style, detailed))
                .flatten()
                .map(Arc::new),
            track_bounds: Rect {
                left: columns.start,
                right: columns.end,
                top: rows.start,
                bottom: rows.end,
            },
        }
    }
}

fn track_bounds(positions: &[Line<f32>]) -> Line<f32> {
    // An empty axis contributes neither edge to the scrollport.
    let mut bounds = Line {
        start: f32::INFINITY,
        end: f32::NEG_INFINITY,
    };
    for position in positions {
        bounds.start = bounds.start.min(position.start);
        bounds.end = bounds.end.max(position.end);
    }
    bounds
}

fn project_resolved_grid_tracks(
    style: &impl GridContainerStyle<CustomIdent = Atom>,
    detailed: &DetailedGridInfo<Atom>,
) -> Option<LayoutResolvedGridTracks> {
    let row_line_names = expanded_line_names(
        style.grid_template_rows(),
        style.grid_template_row_names(),
        usize::from(detailed.rows.explicit_tracks),
        usize::from(detailed.rows.auto_repetitions),
    )?;
    let column_line_names = expanded_line_names(
        style.grid_template_columns(),
        style.grid_template_column_names(),
        usize::from(detailed.columns.explicit_tracks),
        usize::from(detailed.columns.auto_repetitions),
    )?;
    Some(LayoutResolvedGridTracks {
        rows: project_tracks(&detailed.rows, row_line_names)?,
        columns: project_tracks(&detailed.columns, column_line_names)?,
    })
}

fn project_tracks(
    tracks: &taffy::DetailedGridTracksInfo<Atom>,
    explicit_line_names: Vec<Vec<Atom>>,
) -> Option<LayoutResolvedGridTrackList> {
    let track_count = usize::from(tracks.negative_implicit_tracks)
        .checked_add(usize::from(tracks.explicit_tracks))?
        .checked_add(usize::from(tracks.positive_implicit_tracks))?;
    if tracks.positions.len() != track_count
        || explicit_line_names.len() != usize::from(tracks.explicit_tracks).saturating_add(1)
    {
        return None;
    }
    let used_track_sizes = tracks
        .positions
        .iter()
        .map(|position| to_blink_layout_unit(position.end - position.start))
        .collect::<Option<Vec<_>>>()?;
    Some(LayoutResolvedGridTrackList {
        negative_implicit_track_count: usize::from(tracks.negative_implicit_tracks),
        explicit_track_count: usize::from(tracks.explicit_tracks),
        positive_implicit_track_count: usize::from(tracks.positive_implicit_tracks),
        used_track_sizes,
        explicit_line_names,
    })
}

/// Blink performs Grid sizing in a 26.6 fixed-point `LayoutUnit`. Taffy uses
/// floats, so truncate finite non-negative used track sizes at this ownership
/// boundary before they become observable through CSSOM.
fn to_blink_layout_unit(value: f32) -> Option<f32> {
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let raw = (f64::from(value) * f64::from(LAYOUT_SUBPIXELS_PER_CSS_PIXEL))
        .trunc()
        .min(f64::from(i32::MAX));
    Some(raw as f32 / LAYOUT_SUBPIXELS_PER_CSS_PIXEL)
}

fn expanded_line_names<'a, R: GenericRepetition<CustomIdent = Atom>>(
    template: Option<impl ExactSizeIterator<Item = GenericGridTemplateComponent<Atom, R>>>,
    template_line_names: Option<impl TemplateLineNames<'a, Atom>>,
    explicit_track_count: usize,
    auto_repetitions: usize,
) -> Option<Vec<Vec<Atom>>> {
    let Some(template) = template.filter(|tracks| tracks.len() != 0) else {
        return template_line_names
            .is_none_or(|names| names.len() == 0)
            .then(|| vec![Vec::new(); explicit_track_count.saturating_add(1)]);
    };
    let mut template_line_names = template_line_names?;
    if template_line_names.len() != template.len().saturating_add(1) {
        return None;
    }

    let mut lines = vec![Vec::new()];
    let mut expanded_track_count = 0usize;
    let mut saw_auto_repeat = false;
    for component in template {
        lines
            .last_mut()?
            .extend(template_line_names.next()?.cloned());
        match component {
            GenericGridTemplateComponent::Single(_) => {
                expanded_track_count = expanded_track_count.checked_add(1)?;
                lines.push(Vec::new());
            }
            GenericGridTemplateComponent::Repeat(repeat) => {
                let track_count = repeat.tracks().len();
                let names = repeat.lines_names();
                if track_count == 0 || names.len() != track_count.saturating_add(1) {
                    return None;
                }
                let repeat_count = match repeat.count() {
                    taffy::RepetitionCount::Count(count) => usize::from(count),
                    taffy::RepetitionCount::AutoFill | taffy::RepetitionCount::AutoFit => {
                        if saw_auto_repeat {
                            return None;
                        }
                        saw_auto_repeat = true;
                        auto_repetitions
                    }
                };
                for _ in 0..repeat_count {
                    let mut names = names.clone();
                    lines.last_mut()?.extend(names.next()?.cloned());
                    for names in names {
                        expanded_track_count = expanded_track_count.checked_add(1)?;
                        lines.push(names.cloned().collect());
                    }
                }
            }
        }
    }
    if !saw_auto_repeat && auto_repetitions != 0 {
        return None;
    }
    lines
        .last_mut()?
        .extend(template_line_names.next()?.cloned());
    if expanded_track_count > explicit_track_count {
        return None;
    }

    // The area template can add explicit tracks without authored line names.
    lines.resize_with(explicit_track_count.saturating_add(1), Vec::new);
    Some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use taffy::style_helpers::TaffyAuto;

    fn expand_explicit_line_names(
        tracks: &[taffy::GridTemplateComponent<Atom>],
        names: &[Vec<Atom>],
        explicit_track_count: usize,
        auto_repetitions: usize,
    ) -> Option<Vec<Vec<Atom>>> {
        let style = taffy::Style {
            grid_template_rows: tracks.to_vec(),
            grid_template_row_names: names.to_vec(),
            ..taffy::Style::default()
        };
        expanded_line_names(
            style.grid_template_rows(),
            style.grid_template_row_names(),
            explicit_track_count,
            auto_repetitions,
        )
    }

    fn names(values: &[&str]) -> Vec<Atom> {
        values.iter().map(|value| Atom::from(*value)).collect()
    }

    fn track() -> taffy::TrackSizingFunction {
        taffy::TrackSizingFunction::AUTO
    }

    #[test]
    fn fixed_repeat_merges_names_at_each_expanded_boundary() {
        let template = vec![
            taffy::GridTemplateComponent::Single(track()),
            taffy::GridTemplateComponent::Repeat(taffy::GridTemplateRepetition {
                count: taffy::RepetitionCount::Count(2),
                tracks: vec![track(), track()],
                line_names: vec![names(&["c"]), names(&["d"]), names(&["e"])],
            }),
            taffy::GridTemplateComponent::Single(track()),
        ];
        let line_names = vec![names(&["a"]), names(&["b"]), names(&["f"]), names(&["g"])];

        assert_eq!(
            expand_explicit_line_names(&template, &line_names, 6, 0),
            Some(vec![
                vec!["a".into()],
                vec!["b".into(), "c".into()],
                vec!["d".into()],
                vec!["e".into(), "c".into()],
                vec!["d".into()],
                vec!["e".into(), "f".into()],
                vec!["g".into()],
            ]),
        );
    }

    #[test]
    fn auto_repeat_uses_the_layout_result_count() {
        let template = vec![
            taffy::GridTemplateComponent::Single(track()),
            taffy::GridTemplateComponent::Repeat(taffy::GridTemplateRepetition {
                count: taffy::RepetitionCount::AutoFill,
                tracks: vec![track(), track()],
                line_names: vec![names(&["c"]), names(&["d"]), names(&["e"])],
            }),
            taffy::GridTemplateComponent::Single(track()),
        ];
        let line_names = vec![names(&["a"]), names(&["b"]), names(&["f"]), names(&["g"])];
        let expanded =
            expand_explicit_line_names(&template, &line_names, 12, 5).expect("valid expansion");

        assert_eq!(expanded.len(), 13);
        assert_eq!(expanded[1], names(&["b", "c"]));
        assert_eq!(expanded[3], names(&["e", "c"]));
        assert_eq!(expanded[11], names(&["e", "f"]));
        assert_eq!(expanded[12], names(&["g"]));
    }

    #[test]
    fn area_expanded_explicit_grid_does_not_change_auto_repeat_count() {
        let template = vec![taffy::GridTemplateComponent::Repeat(
            taffy::GridTemplateRepetition {
                count: taffy::RepetitionCount::AutoFill,
                tracks: vec![track()],
                line_names: vec![names(&["a"]), names(&["b"])],
            },
        )];
        let line_names = vec![Vec::new(), Vec::new()];

        let expanded = expand_explicit_line_names(&template, &line_names, 8, 5)
            .expect("grid-template-areas may extend the explicit grid after auto-repeat");

        assert_eq!(expanded.len(), 9);
        assert_eq!(expanded[0], names(&["a"]));
        assert_eq!(expanded[4], names(&["b", "a"]));
        assert_eq!(expanded[5], names(&["b"]));
        assert!(expanded[6..].iter().all(Vec::is_empty));
    }

    #[test]
    fn used_track_sizes_are_truncated_to_blink_layout_units() {
        assert_eq!(to_blink_layout_unit(100.0 / 3.0), Some(33.328_125));
        assert_eq!(to_blink_layout_unit(0.015_625), Some(0.015_625));
        assert_eq!(to_blink_layout_unit(-1.0), None);
        assert_eq!(to_blink_layout_unit(f32::NAN), None);
    }
}
