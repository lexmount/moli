// Both sources expose borrowed grid tracks. Taffy sees the same iterator
// types for CSS grids and for explicit grids built by the layout engine.

use std::marker::PhantomData;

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

type ComputedTracks<'a> = <ComputedGrid<'a> as GridContainerStyle>::TemplateTrackList<'a>;
type ExplicitTracks<'a> = <ExplicitGrid as GridContainerStyle>::TemplateTrackList<'a>;

#[derive(Clone)]
pub enum TemplateTracks<'a> {
    Computed(ComputedTracks<'a>),
    Explicit(ExplicitTracks<'a>),
    Resolved(std::slice::Iter<'a, f32>),
}

impl<'a> Iterator for TemplateTracks<'a> {
    type Item = GridTrack<MixedRepeat<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Computed(tracks) => tracks.next().map(computed_track),
            Self::Explicit(tracks) => tracks.next().map(explicit_track),
            Self::Resolved(tracks) => tracks
                .next()
                .map(|&px| GridTrack::Single(taffy::style_helpers::length(px))),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Computed(tracks) => tracks.size_hint(),
            Self::Explicit(tracks) => tracks.size_hint(),
            Self::Resolved(tracks) => tracks.size_hint(),
        }
    }
}

impl ExactSizeIterator for TemplateTracks<'_> {}

impl GridTracks {
    fn template(&self) -> TemplateTracks<'_> {
        match &self.template {
            GridTrackList::Inherited { sizes, .. } | GridTrackList::Fixed(sizes) => {
                TemplateTracks::Resolved(sizes.iter())
            }
            GridTrackList::AutoFit(template) => TemplateTracks::Explicit(
                template
                    .iter()
                    .map(taffy::GridTemplateComponent::as_component_ref),
            ),
        }
    }

    fn inherited_gap(&self) -> Option<LengthPercentage> {
        match self.template {
            GridTrackList::Inherited { gap, .. } => Some(LengthPercentage::length(gap)),
            _ => None,
        }
    }

    fn line_names(&self) -> <ExplicitGrid as GridContainerStyle>::TemplateLineNames<'_> {
        self.names.iter().map(|names| names.iter())
    }
}

impl GridContainerStyle for LayoutStyleView<'_> {
    type Repetition<'a>
        = MixedRepeat<'a>
    where
        Self: 'a;
    type TemplateTrackList<'a>
        = TemplateTracks<'a>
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
        if let Some(rows) = self.grid_rows() {
            return Some(rows.template());
        }
        if let Some(computed) = &self.computed {
            computed.grid_template_rows().map(TemplateTracks::Computed)
        } else {
            self.fallback
                .and_then(GridContainerStyle::grid_template_rows)
                .map(TemplateTracks::Explicit)
        }
    }

    fn grid_template_columns(&self) -> Option<Self::TemplateTrackList<'_>> {
        if let Some(columns) = self.grid_columns() {
            return Some(columns.template());
        }
        if let Some(computed) = &self.computed {
            computed
                .grid_template_columns()
                .map(TemplateTracks::Computed)
        } else {
            self.fallback
                .and_then(GridContainerStyle::grid_template_columns)
                .map(TemplateTracks::Explicit)
        }
    }

    fn grid_auto_rows(&self) -> Self::AutoTrackList<'_> {
        if let Some(rows) = self.grid_rows() {
            return GridIter::Explicit(rows.implicit.iter().copied());
        }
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
        if let Some(columns) = self.grid_columns() {
            return GridIter::Explicit(columns.implicit.iter().copied());
        }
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
        // Area names still resolve on a shared axis, but the area template
        // cannot extend the inherited explicit grid.
        if self.inherited_axes().height {
            return 0;
        }
        self.computed.as_ref().map_or_else(
            || {
                self.fallback
                    .map_or(0, GridContainerStyle::grid_template_area_row_count)
            },
            GridContainerStyle::grid_template_area_row_count,
        )
    }

    fn grid_template_area_column_count(&self) -> u16 {
        if self.inherited_axes().width {
            return 0;
        }
        self.computed.as_ref().map_or_else(
            || {
                self.fallback
                    .map_or(0, GridContainerStyle::grid_template_area_column_count)
            },
            GridContainerStyle::grid_template_area_column_count,
        )
    }

    fn grid_template_column_names(&self) -> Option<Self::TemplateLineNames<'_>> {
        let names = if let Some(columns) = self.grid_columns() {
            Some(GridIter::Explicit(columns.line_names()))
        } else if let Some(computed) = &self.computed {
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
        let names = if let Some(rows) = self.grid_rows() {
            Some(GridIter::Explicit(rows.line_names()))
        } else if let Some(computed) = &self.computed {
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
        let gap = FlexboxContainerStyle::gap(self);
        Size {
            width: self
                .grid_columns()
                .and_then(GridTracks::inherited_gap)
                .unwrap_or(gap.width),
            height: self
                .grid_rows()
                .and_then(GridTracks::inherited_gap)
                .unwrap_or(gap.height),
        }
    }
    fn align_content(&self) -> AlignContent {
        if self.inherited_axes().height {
            AlignContent::START
        } else {
            self.align_content()
        }
    }
    fn justify_content(&self) -> JustifyContent {
        if self.inherited_axes().width {
            JustifyContent::START
        } else {
            self.justify_content()
        }
    }
    fn align_items(&self) -> AlignItems {
        self.align_items()
    }
    fn justify_items(&self) -> AlignItems {
        self.justify_items()
    }
}
