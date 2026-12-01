// Both sources expose borrowed grid tracks. Taffy sees the same iterator
// types for CSS grids and for explicit grids built by the layout engine.

use std::{iter::Map, marker::PhantomData};

use taffy::{
    FlexboxContainerStyle, GridAutoFlow, GridContainerStyle, RepetitionCount,
    style::{GenericGridTemplateComponent, GenericRepetition, TemplateLineNames},
};

use super::*;

#[derive(Clone)]
pub enum GridIter<C, E> {
    Computed(C),
    Explicit(E),
}

impl<C, E> Iterator for GridIter<C, E>
where
    C: Iterator,
    E: Iterator<Item = C::Item>,
{
    type Item = C::Item;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Computed(iter) => iter.next(),
            Self::Explicit(iter) => iter.next(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Computed(iter) => iter.size_hint(),
            Self::Explicit(iter) => iter.size_hint(),
        }
    }
}

impl<C, E> ExactSizeIterator for GridIter<C, E>
where
    C: ExactSizeIterator,
    E: ExactSizeIterator<Item = C::Item>,
{
}

#[derive(Clone)]
pub struct GridLineNames<'a, C, E>(GridIter<C, E>, PhantomData<&'a ()>);

impl<'a, C, E> Iterator for GridLineNames<'a, C, E>
where
    C: TemplateLineNames<'a, Atom>,
    E: TemplateLineNames<'a, Atom>,
{
    type Item = GridIter<C::LineNameSet<'a>, E::LineNameSet<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.0 {
            GridIter::Computed(iter) => iter.next().map(GridIter::Computed),
            GridIter::Explicit(iter) => iter.next().map(GridIter::Explicit),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match &self.0 {
            GridIter::Computed(iter) => iter.size_hint(),
            GridIter::Explicit(iter) => iter.size_hint(),
        }
    }
}

impl<'a, C: TemplateLineNames<'a, Atom>, E: TemplateLineNames<'a, Atom>> ExactSizeIterator
    for GridLineNames<'a, C, E>
{
}

impl<'a, C: TemplateLineNames<'a, Atom>, E: TemplateLineNames<'a, Atom>> TemplateLineNames<'a, Atom>
    for GridLineNames<'a, C, E>
{
    type LineNameSet<'b>
        = GridIter<C::LineNameSet<'b>, E::LineNameSet<'b>>
    where
        Self: 'b;
}

type ComputedGrid<'a> = TaffyStyloStyle<&'a ComputedValues>;
type ExplicitGrid = Style<Atom>;
type ComputedRepeat<'a> = <ComputedGrid<'a> as GridContainerStyle>::Repetition<'a>;
type ExplicitRepeat<'a> = <ExplicitGrid as GridContainerStyle>::Repetition<'a>;

impl<C, E> GenericRepetition for GridIter<C, E>
where
    C: GenericRepetition<CustomIdent = Atom>,
    E: GenericRepetition<CustomIdent = Atom>,
{
    type CustomIdent = Atom;
    type RepetitionTrackList<'a>
        = GridIter<C::RepetitionTrackList<'a>, E::RepetitionTrackList<'a>>
    where
        Self: 'a;
    type TemplateLineNames<'a>
        = GridLineNames<'a, C::TemplateLineNames<'a>, E::TemplateLineNames<'a>>
    where
        Self: 'a;

    fn count(&self) -> RepetitionCount {
        match self {
            Self::Computed(repeat) => repeat.count(),
            Self::Explicit(repeat) => repeat.count(),
        }
    }

    fn tracks(&self) -> Self::RepetitionTrackList<'_> {
        match self {
            Self::Computed(repeat) => GridIter::Computed(repeat.tracks()),
            Self::Explicit(repeat) => GridIter::Explicit(repeat.tracks()),
        }
    }

    fn lines_names(&self) -> Self::TemplateLineNames<'_> {
        let names = match self {
            Self::Computed(repeat) => GridIter::Computed(repeat.lines_names()),
            Self::Explicit(repeat) => GridIter::Explicit(repeat.lines_names()),
        };
        GridLineNames(names, PhantomData)
    }
}

type GridTrack<R> = GenericGridTemplateComponent<Atom, R>;
type MixedRepeat<'a> = GridIter<ComputedRepeat<'a>, ExplicitRepeat<'a>>;
type MapTrack<'a, I, R> = Map<I, fn(GridTrack<R>) -> GridTrack<MixedRepeat<'a>>>;

fn computed_track(track: GridTrack<ComputedRepeat<'_>>) -> GridTrack<MixedRepeat<'_>> {
    match track {
        GridTrack::Single(size) => GridTrack::Single(size),
        GridTrack::Repeat(repeat) => GridTrack::Repeat(GridIter::Computed(repeat)),
    }
}

fn explicit_track(track: GridTrack<ExplicitRepeat<'_>>) -> GridTrack<MixedRepeat<'_>> {
    match track {
        GridTrack::Single(size) => GridTrack::Single(size),
        GridTrack::Repeat(repeat) => GridTrack::Repeat(GridIter::Explicit(repeat)),
    }
}

impl GridContainerStyle for LayoutStyleView<'_> {
    type Repetition<'a>
        = MixedRepeat<'a>
    where
        Self: 'a;
    type TemplateTrackList<'a>
        = GridIter<
        MapTrack<
            'a,
            <ComputedGrid<'a> as GridContainerStyle>::TemplateTrackList<'a>,
            ComputedRepeat<'a>,
        >,
        MapTrack<
            'a,
            <ExplicitGrid as GridContainerStyle>::TemplateTrackList<'a>,
            ExplicitRepeat<'a>,
        >,
    >
    where
        Self: 'a;
    type AutoTrackList<'a>
        = GridIter<
        <ComputedGrid<'a> as GridContainerStyle>::AutoTrackList<'a>,
        <ExplicitGrid as GridContainerStyle>::AutoTrackList<'a>,
    >
    where
        Self: 'a;
    type TemplateLineNames<'a>
        = GridLineNames<
        'a,
        <ComputedGrid<'a> as GridContainerStyle>::TemplateLineNames<'a>,
        <ExplicitGrid as GridContainerStyle>::TemplateLineNames<'a>,
    >
    where
        Self: 'a;
    type GridTemplateAreas<'a>
        = GridIter<
        <ComputedGrid<'a> as GridContainerStyle>::GridTemplateAreas<'a>,
        <ExplicitGrid as GridContainerStyle>::GridTemplateAreas<'a>,
    >
    where
        Self: 'a;

    fn grid_template_rows(&self) -> Option<Self::TemplateTrackList<'_>> {
        if let Some(computed) = &self.computed {
            computed
                .grid_template_rows()
                .map(|tracks| GridIter::Computed(tracks.map(computed_track as fn(_) -> _)))
        } else {
            self.fallback
                .and_then(GridContainerStyle::grid_template_rows)
                .map(|tracks| GridIter::Explicit(tracks.map(explicit_track as fn(_) -> _)))
        }
    }

    fn grid_template_columns(&self) -> Option<Self::TemplateTrackList<'_>> {
        if let Some(computed) = &self.computed {
            computed
                .grid_template_columns()
                .map(|tracks| GridIter::Computed(tracks.map(computed_track as fn(_) -> _)))
        } else {
            self.fallback
                .and_then(GridContainerStyle::grid_template_columns)
                .map(|tracks| GridIter::Explicit(tracks.map(explicit_track as fn(_) -> _)))
        }
    }

    fn grid_auto_rows(&self) -> Self::AutoTrackList<'_> {
        if let Some(computed) = &self.computed {
            GridIter::Computed(computed.grid_auto_rows())
        } else {
            GridIter::Explicit(
                self.fallback
                    .map_or_else(|| [].iter().copied(), GridContainerStyle::grid_auto_rows),
            )
        }
    }

    fn grid_auto_columns(&self) -> Self::AutoTrackList<'_> {
        if let Some(computed) = &self.computed {
            GridIter::Computed(computed.grid_auto_columns())
        } else {
            GridIter::Explicit(
                self.fallback
                    .map_or_else(|| [].iter().copied(), GridContainerStyle::grid_auto_columns),
            )
        }
    }

    fn grid_template_areas(&self) -> Option<Self::GridTemplateAreas<'_>> {
        if let Some(computed) = &self.computed {
            computed.grid_template_areas().map(GridIter::Computed)
        } else {
            self.fallback
                .and_then(GridContainerStyle::grid_template_areas)
                .map(GridIter::Explicit)
        }
    }

    fn grid_template_area_row_count(&self) -> u16 {
        self.computed.as_ref().map_or_else(
            || {
                self.fallback
                    .map_or(0, GridContainerStyle::grid_template_area_row_count)
            },
            GridContainerStyle::grid_template_area_row_count,
        )
    }

    fn grid_template_area_column_count(&self) -> u16 {
        self.computed.as_ref().map_or_else(
            || {
                self.fallback
                    .map_or(0, GridContainerStyle::grid_template_area_column_count)
            },
            GridContainerStyle::grid_template_area_column_count,
        )
    }

    fn grid_template_column_names(&self) -> Option<Self::TemplateLineNames<'_>> {
        let names = if let Some(computed) = &self.computed {
            computed
                .grid_template_column_names()
                .map(GridIter::Computed)
        } else {
            self.fallback
                .and_then(GridContainerStyle::grid_template_column_names)
                .map(GridIter::Explicit)
        };
        names.map(|names| GridLineNames(names, PhantomData))
    }

    fn grid_template_row_names(&self) -> Option<Self::TemplateLineNames<'_>> {
        let names = if let Some(computed) = &self.computed {
            computed.grid_template_row_names().map(GridIter::Computed)
        } else {
            self.fallback
                .and_then(GridContainerStyle::grid_template_row_names)
                .map(GridIter::Explicit)
        };
        names.map(|names| GridLineNames(names, PhantomData))
    }

    fn grid_auto_flow(&self) -> GridAutoFlow {
        self.computed.as_ref().map_or(
            fallback!(self, grid_auto_flow),
            GridContainerStyle::grid_auto_flow,
        )
    }

    fn gap(&self) -> Size<LengthPercentage> {
        FlexboxContainerStyle::gap(self)
    }
    fn align_content(&self) -> AlignContent {
        self.align_content()
    }
    fn justify_content(&self) -> JustifyContent {
        self.justify_content()
    }
    fn align_items(&self) -> AlignItems {
        self.align_items()
    }
    fn justify_items(&self) -> AlignItems {
        self.justify_items()
    }
}

fn nested_names_equal<'a, 'b>(
    left: impl TemplateLineNames<'a, Atom>,
    right: impl TemplateLineNames<'b, Atom>,
) -> bool {
    left.len() == right.len() && left.zip(right).all(|(a, b)| a.eq(b))
}

fn optional_names_equal<'a, 'b>(
    left: Option<impl TemplateLineNames<'a, Atom>>,
    right: Option<impl TemplateLineNames<'b, Atom>>,
) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => nested_names_equal(left, right),
        (Some(names), None) => names.len() == 0,
        (None, Some(names)) => names.len() == 0,
        (None, None) => true,
    }
}

fn tracks_equal<'a, 'b>(
    left: Option<impl ExactSizeIterator<Item = GridTrack<MixedRepeat<'a>>>>,
    right: Option<impl ExactSizeIterator<Item = GridTrack<MixedRepeat<'b>>>>,
) -> bool {
    let len = left.as_ref().map_or(0, ExactSizeIterator::len);
    if len != right.as_ref().map_or(0, ExactSizeIterator::len) {
        return false;
    }
    left.into_iter()
        .flatten()
        .zip(right.into_iter().flatten())
        .all(|(a, b)| match (a, b) {
            (GridTrack::Single(a), GridTrack::Single(b)) => a == b,
            (GridTrack::Repeat(a), GridTrack::Repeat(b)) => {
                a.count() == b.count()
                    && a.tracks().eq(b.tracks())
                    && nested_names_equal(a.lines_names(), b.lines_names())
            }
            _ => false,
        })
}

pub(super) fn same_grid_values(left: &LayoutStyleView<'_>, right: &LayoutStyleView<'_>) -> bool {
    tracks_equal(left.grid_template_rows(), right.grid_template_rows())
        && tracks_equal(left.grid_template_columns(), right.grid_template_columns())
        && optional_names_equal(
            left.grid_template_row_names(),
            right.grid_template_row_names(),
        )
        && optional_names_equal(
            left.grid_template_column_names(),
            right.grid_template_column_names(),
        )
        && left.grid_auto_rows().eq(right.grid_auto_rows())
        && left.grid_auto_columns().eq(right.grid_auto_columns())
        && left.grid_template_area_row_count() == right.grid_template_area_row_count()
        && left.grid_template_area_column_count() == right.grid_template_area_column_count()
        && match (left.grid_template_areas(), right.grid_template_areas()) {
            (Some(left), Some(right)) => left.into_iter().eq(right),
            (None, None) => true,
            _ => false,
        }
}
