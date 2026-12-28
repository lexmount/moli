// Numeric box adjustments and the borrowed style consumed by Taffy.

use std::{cell::OnceCell, rc::Rc};

use style::{Atom, properties::ComputedValues, servo_arc::Arc as ServoArc};
use stylo_taffy::{TaffyStyloStyle, convert};
use taffy::{
    AlignContent, AlignItems, AlignSelf, BlockContainerStyle, BlockItemStyle, BoxGenerationMode,
    BoxSizing, Clear, Contain, CoreStyle, Dimension, Direction, Display, FlexDirection, FlexWrap,
    FlexboxContainerStyle, FlexboxItemStyle, Float, GridItemStyle, GridPlacement, JustifyContent,
    LengthPercentage, LengthPercentageAuto, Line, OofItemStyle, Overflow, Point, Position, Rect,
    Size, Style, TextAlign,
};

use super::{taffy_max_size_dimension, taffy_min_size_dimension, usable_aspect_ratio};
use crate::inline::ComparisonLengths;

// Borrow the promoted default. Reading a field from an owned const can
// materialize and drop the entire Style, including its Grid collections.
const INITIAL_STYLE: &Style<Atom> = &Style::DEFAULT;

macro_rules! fallback {
    ($view:expr, $field:ident) => {
        $view
            .fallback
            .map_or(INITIAL_STYLE.$field, |style| style.$field)
    };
}

mod grid;

pub(super) fn same_grid_tracks(old: &ComputedValues, new: &ComputedValues) -> bool {
    let old = old.get_position();
    let new = new.get_position();
    std::ptr::eq(old, new)
        || (old.grid_template_rows == new.grid_template_rows
            && old.grid_template_columns == new.grid_template_columns
            && old.grid_template_areas == new.grid_template_areas
            && old.grid_auto_rows == new.grid_auto_rows
            && old.grid_auto_columns == new.grid_auto_columns)
}

#[derive(Clone, Default, PartialEq)]
struct BoxOverrides {
    remembered_size: Size<Option<f32>>,
    size: Option<Size<Dimension>>,
    box_sizing: Option<BoxSizing>,
    min_size: Option<Size<LengthPercentageAuto>>,
    max_size: Option<Size<LengthPercentageAuto>>,
    padding: Option<Rect<LengthPercentage>>,
    grid_area: Size<Option<(i16, u16)>>,
    margin: Option<Rect<LengthPercentageAuto>>,
    grid_tracks: Size<Option<Rc<GridTracks>>>,
    border: Option<Rect<LengthPercentage>>,
    flex_direction: Option<FlexDirection>,
    float_clear: Option<(Float, Clear)>,
    align_content: Option<AlignContent>,
}

/// Used values for one grid axis, scoped to a numeric layout pass.
#[derive(PartialEq)]
pub(crate) struct GridTracks {
    pub(crate) template: GridTrackList,
    pub(crate) implicit: Vec<taffy::TrackSizingFunction>,
    pub(crate) names: Vec<Vec<Atom>>,
}

#[derive(PartialEq)]
pub(crate) enum GridTrackList {
    Inherited { sizes: Vec<f32>, gap: f32 },
    Fixed(Vec<f32>),
    AutoFit(Vec<taffy::GridTemplateComponent<Atom>>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct BoxAdjustments {
    pub(super) display: Display,
    pub(super) overflow: Point<Overflow>,
    pub(super) position: Position,
    flags: u8,
}

impl BoxAdjustments {
    const CLEAR_INSETS: u8 = 1 << 0;
    const MEASURE_TABLE_HEIGHT: u8 = 1 << 1;
    const TABLE: u8 = 1 << 2;
    const REPLACED: u8 = 1 << 3;
    const COMPRESSIBLE_REPLACED: u8 = 1 << 4;
    const ASPECT_RATIO: u8 = 1 << 5;
    const ZERO_TOP_MARGIN: u8 = 1 << 6;
    const ZERO_BOTTOM_MARGIN: u8 = 1 << 7;

    fn initial(display: Display, is_table: bool) -> Self {
        let mut adjustments = Self::explicit(INITIAL_STYLE);
        adjustments.display = display;
        adjustments.set_table(is_table);
        adjustments
    }

    fn computed(computed: &ComputedValues) -> Self {
        let position = convert::position(computed.clone_position());
        let mut adjustments = Self {
            display: convert::display(computed.clone_display()),
            overflow: Point {
                x: convert::overflow(computed.clone_overflow_x()),
                y: convert::overflow(computed.clone_overflow_y()),
            },
            position,
            flags: 0,
        };
        // The leaf algorithm may transfer the ratio before replaced measurement.
        adjustments.set(
            Self::ASPECT_RATIO,
            usable_aspect_ratio(convert::aspect_ratio(computed.get_position().aspect_ratio))
                .is_some(),
        );
        // Sticky thresholds are applied after normal-flow layout.
        if matches!(position, Position::Static | Position::Sticky) {
            adjustments.clear_insets();
        }
        adjustments
    }

    fn explicit(style: &Style<Atom>) -> Self {
        let mut adjustments = Self {
            display: style.display,
            overflow: style.overflow,
            position: style.position,
            flags: 0,
        };
        adjustments.set_table(style.item_is_table);
        adjustments.set(Self::REPLACED, style.item_is_replaced);
        adjustments.set(
            Self::COMPRESSIBLE_REPLACED,
            style.item_is_compressible_replaced,
        );
        adjustments.set(Self::ASPECT_RATIO, style.aspect_ratio.is_some());
        adjustments
    }

    fn has(self, flag: u8) -> bool {
        self.flags & flag != 0
    }

    fn set(&mut self, flag: u8, value: bool) {
        if value {
            self.flags |= flag;
        } else {
            self.flags &= !flag;
        }
    }

    pub(super) fn clear_insets(&mut self) {
        self.flags |= Self::CLEAR_INSETS;
    }

    pub(super) fn set_table(&mut self, is_table: bool) {
        self.set(Self::TABLE, is_table);
    }

    pub(super) fn clear_replaced(&mut self) {
        self.set(Self::REPLACED, false);
        self.set(Self::COMPRESSIBLE_REPLACED, false);
    }

    pub(super) fn mark_replaced(&mut self, is_form_control: bool) {
        self.set(Self::REPLACED, !is_form_control);
        self.set(Self::COMPRESSIBLE_REPLACED, is_form_control);
    }
}

#[derive(Clone)]
struct BoxStyle {
    adjustments: BoxAdjustments,
    comparison_lengths: OnceCell<ComparisonLengths>,
}

impl BoxStyle {
    fn new(adjustments: BoxAdjustments) -> Self {
        Self {
            adjustments,
            comparison_lengths: OnceCell::new(),
        }
    }
}

#[derive(Clone)]
enum StyleSource {
    Computed(ServoArc<ComputedValues>, BoxStyle),
    Initial(Option<ServoArc<ComputedValues>>, BoxStyle),
    Explicit(Rc<Style<Atom>>, BoxStyle),
}

impl StyleSource {
    fn box_style(&self) -> &BoxStyle {
        match self {
            Self::Computed(_, style) | Self::Initial(_, style) | Self::Explicit(_, style) => style,
        }
    }

    fn box_style_mut(&mut self) -> &mut BoxStyle {
        match self {
            Self::Computed(_, style) | Self::Initial(_, style) | Self::Explicit(_, style) => style,
        }
    }

    fn same_source(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Computed(a, _), Self::Computed(b, _)) => ServoArc::ptr_eq(a, b),
            (Self::Explicit(a, _), Self::Explicit(b, _)) => Rc::ptr_eq(a, b),
            (Self::Initial(_, _), Self::Initial(_, _)) => true,
            _ => false,
        }
    }
}

#[derive(Clone)]
struct OverriddenStyle {
    source: StyleSource,
    overrides: BoxOverrides,
}

#[derive(Clone)]
enum StyleStorage {
    Plain(StyleSource),
    Overridden(Rc<OverriddenStyle>),
}

/// Owns the calc() backing used by the borrowed layout view. Plain authored
/// boxes and text leaves stay inline. Only additional box-local values need
/// copy-on-write storage, which measured snapshots can share with their box.
#[derive(Clone)]
pub(crate) struct NumericStyle(StyleStorage);

impl std::fmt::Debug for NumericStyle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let adjustments = self.source().box_style().adjustments;
        f.debug_struct("NumericStyle")
            .field("display", &adjustments.display)
            .field("position", &adjustments.position)
            .finish_non_exhaustive()
    }
}

impl NumericStyle {
    /// Rows and cells retain track assignments, alignment and collapsed border
    /// widths computed by the table algorithm. Only carry them across a change
    /// to paint with identical authored numeric inputs.
    pub(super) fn retain_table_geometry(&mut self, previous: &Self) {
        let Some(old) = previous.computed_values() else {
            return;
        };
        if !self
            .view()
            .same_scalar_values(&Self::from_computed(old.clone()).view())
        {
            return;
        }
        *self.adjustments_mut() = previous.source().box_style().adjustments;
        if let Some(overrides) = previous.overrides() {
            *self.overrides_mut() = overrides.clone();
        }
    }

    pub(super) fn from_computed(computed: ServoArc<ComputedValues>) -> Self {
        let style = BoxStyle::new(BoxAdjustments::computed(&computed));
        Self(StyleStorage::Plain(StyleSource::Computed(computed, style)))
    }

    pub(crate) fn initial(
        inherited: Option<ServoArc<ComputedValues>>,
        display: Display,
        is_table: bool,
    ) -> Self {
        let style = BoxStyle::new(BoxAdjustments::initial(display, is_table));
        Self(StyleStorage::Plain(StyleSource::Initial(inherited, style)))
    }

    pub(crate) fn explicit(style: Style<Atom>) -> Self {
        let mut adjustments = BoxAdjustments::explicit(&style);
        adjustments.set(
            BoxAdjustments::ASPECT_RATIO,
            style.aspect_ratio.is_some_and(|ratio| ratio > 0.0),
        );
        Self(StyleStorage::Plain(StyleSource::Explicit(
            Rc::new(style),
            BoxStyle::new(adjustments),
        )))
    }

    fn source(&self) -> &StyleSource {
        match &self.0 {
            StyleStorage::Plain(source) => source,
            StyleStorage::Overridden(style) => &style.source,
        }
    }

    fn overrides(&self) -> Option<&BoxOverrides> {
        match &self.0 {
            StyleStorage::Plain(_) => None,
            StyleStorage::Overridden(style) => Some(&style.overrides),
        }
    }

    pub(super) fn computed_values(&self) -> Option<&ServoArc<ComputedValues>> {
        match self.source() {
            StyleSource::Computed(computed, _) => Some(computed),
            StyleSource::Initial(inherited, _) => inherited.as_ref(),
            StyleSource::Explicit(_, _) => None,
        }
    }

    pub(crate) fn view(&self) -> LayoutStyleView<'_> {
        let source = self.source();
        let (computed, fallback) = match source {
            StyleSource::Computed(computed, _) => (Some(TaffyStyloStyle::from(&**computed)), None),
            StyleSource::Initial(_, _) => (None, None),
            StyleSource::Explicit(style, _) => (None, Some(&**style)),
        };
        LayoutStyleView {
            computed,
            fallback,
            adjustments: source.box_style().adjustments,
            overrides: self.overrides(),
            fit_auto_width: false,
        }
    }

    pub(crate) fn comparison_lengths(&self) -> ComparisonLengths {
        *self
            .source()
            .box_style()
            .comparison_lengths
            .get_or_init(|| ComparisonLengths::for_style(&self.view()))
    }

    fn box_style_mut(&mut self) -> &mut BoxStyle {
        let source = match &mut self.0 {
            StyleStorage::Plain(source) => source,
            StyleStorage::Overridden(style) => &mut Rc::make_mut(style).source,
        };
        source.box_style_mut()
    }

    pub(super) fn adjustments_mut(&mut self) -> &mut BoxAdjustments {
        &mut self.box_style_mut().adjustments
    }

    pub(crate) fn trim_vertical_margin(&mut self, top: bool) {
        let flag = if top {
            BoxAdjustments::ZERO_TOP_MARGIN
        } else {
            BoxAdjustments::ZERO_BOTTOM_MARGIN
        };
        let style = self.box_style_mut();
        style.adjustments.set(flag, true);
        style.comparison_lengths.take();
    }

    fn overrides_mut(&mut self) -> &mut BoxOverrides {
        if let StyleStorage::Plain(source) = &self.0 {
            self.0 = StyleStorage::Overridden(Rc::new(OverriddenStyle {
                source: source.clone(),
                overrides: BoxOverrides::default(),
            }));
        }
        let StyleStorage::Overridden(style) = &mut self.0 else {
            unreachable!();
        };
        let style = Rc::make_mut(style);
        style.source.box_style_mut().comparison_lengths.take();
        &mut style.overrides
    }

    pub(crate) fn set_size(&mut self, size: Size<Dimension>) {
        self.overrides_mut().size = Some(size);
    }

    pub(super) fn set_remembered_size(&mut self, size: Size<Option<f32>>) {
        self.overrides_mut().remembered_size = size;
    }

    pub(crate) fn remembered_size(&self) -> Size<Option<f32>> {
        self.overrides().map_or(Size::NONE, |o| o.remembered_size)
    }

    pub(super) fn set_box_sizing(&mut self, box_sizing: BoxSizing) {
        self.overrides_mut().box_sizing = Some(box_sizing);
    }

    pub(crate) fn set_min_size(&mut self, min_size: Size<LengthPercentageAuto>) {
        self.overrides_mut().min_size = Some(min_size);
    }

    pub(crate) fn set_max_size(&mut self, max_size: Size<LengthPercentageAuto>) {
        self.overrides_mut().max_size = Some(max_size);
    }

    pub(crate) fn set_table_cell_tracks(&mut self, rows: (i16, u16), columns: (i16, u16)) {
        self.set_grid_area(Size {
            width: Some(columns),
            height: Some(rows),
        });
        self.set_margin(Rect::ZERO.map(taffy::style_helpers::length));
    }

    pub(crate) fn set_grid_area(&mut self, placement: Size<Option<(i16, u16)>>) {
        self.overrides_mut().grid_area = placement;
    }

    pub(crate) fn set_grid_placement(&mut self, axis: taffy::AbsoluteAxis, placement: (i16, u16)) {
        let area = &mut self.overrides_mut().grid_area;
        match axis {
            taffy::AbsoluteAxis::Horizontal => area.width = Some(placement),
            taffy::AbsoluteAxis::Vertical => area.height = Some(placement),
        }
    }

    pub(crate) fn set_margin(&mut self, margin: Rect<LengthPercentageAuto>) {
        self.overrides_mut().margin = Some(margin);
    }

    pub(crate) fn set_grid_tracks(&mut self, axis: taffy::AbsoluteAxis, tracks: GridTracks) {
        use taffy::AbsoluteAxis::{Horizontal, Vertical};

        // An inherited axis fills its entire grid area. A parent with
        // resolved tracks still uses its own authored size and alignment.
        if matches!(tracks.template, GridTrackList::Inherited { .. }) {
            let view = self.view();
            let mut size = view.size();
            let mut min = view.min_size();
            let mut max = view.max_size();
            let mut margin = view.margin();
            let zero_auto = |value: &mut LengthPercentageAuto| {
                if value.is_auto() {
                    *value = LengthPercentageAuto::length(0.0);
                }
            };
            match axis {
                Horizontal => {
                    size.width = Dimension::auto();
                    min.width = LengthPercentageAuto::auto();
                    max.width = LengthPercentageAuto::auto();
                    zero_auto(&mut margin.left);
                    zero_auto(&mut margin.right);
                }
                Vertical => {
                    size.height = Dimension::auto();
                    min.height = LengthPercentageAuto::auto();
                    max.height = LengthPercentageAuto::auto();
                    zero_auto(&mut margin.top);
                    zero_auto(&mut margin.bottom);
                }
            }
            self.set_size(size);
            self.set_min_size(min);
            self.set_max_size(max);
            self.set_margin(margin);
        }
        let current = &mut self.overrides_mut().grid_tracks;
        match axis {
            Horizontal => current.width = Some(Rc::new(tracks)),
            Vertical => current.height = Some(Rc::new(tracks)),
        }
    }

    pub(crate) fn set_table_cell_rows(&mut self, rows: (i16, u16)) {
        self.overrides_mut().grid_area.height = Some(rows);
    }

    pub(crate) fn apply_table_cell_sizing(&mut self, writing_mode: taffy::WritingMode) {
        let (size, min_size, max_size) = if writing_mode.is_horizontal() {
            (Size::auto(), Size::auto(), Size::auto())
        } else {
            let view = self.view();
            (
                view.size().map_height(|_| Dimension::auto()),
                view.min_size().map_height(|_| LengthPercentageAuto::auto()),
                view.max_size().map_height(|_| LengthPercentageAuto::auto()),
            )
        };
        let overrides = self.overrides_mut();
        overrides.size = Some(size);
        overrides.min_size = Some(min_size);
        overrides.max_size = Some(max_size);
    }

    pub(crate) fn set_padding(&mut self, padding: Rect<LengthPercentage>) {
        self.overrides_mut().padding = Some(padding);
    }

    pub(super) fn set_flex_direction(&mut self, direction: FlexDirection) {
        self.overrides_mut().flex_direction = Some(direction);
    }

    pub(super) fn set_float_clear(&mut self, float: Float, clear: Clear) {
        self.overrides_mut().float_clear = Some((float, clear));
    }

    pub(crate) fn set_align_content(&mut self, align_content: AlignContent) {
        self.overrides_mut().align_content = Some(align_content);
    }

    pub(crate) fn suppress_aspect_ratio(&mut self) {
        if self
            .source()
            .box_style()
            .adjustments
            .has(BoxAdjustments::ASPECT_RATIO)
        {
            self.adjustments_mut()
                .set(BoxAdjustments::ASPECT_RATIO, false);
        }
    }

    pub(crate) fn set_border(&mut self, border: Rect<LengthPercentage>) {
        self.overrides_mut().border = Some(border);
    }

    pub(super) fn set_numeric_overflow(&mut self, overflow: Point<Overflow>) {
        if self.source().box_style().adjustments.overflow != overflow {
            self.adjustments_mut().overflow = overflow;
        }
    }

    pub(super) fn zero_box(&mut self) {
        let overrides = self.overrides_mut();
        overrides.size = Some(Size::ZERO.map(taffy::style_helpers::length));
        overrides.min_size = Some(Size::ZERO.map(taffy::style_helpers::length));
        overrides.max_size = Some(Size::ZERO.map(taffy::style_helpers::length));
        overrides.padding = Some(Rect::ZERO.map(taffy::style_helpers::length));
        overrides.border = Some(Rect::ZERO.map(taffy::style_helpers::length));
        self.suppress_aspect_ratio();
    }

    /// Retained measurements keep the exact CSS source and effective inputs.
    pub(crate) fn same_snapshot(&self, other: &Self) -> bool {
        if let (StyleStorage::Overridden(a), StyleStorage::Overridden(b)) = (&self.0, &other.0)
            && Rc::ptr_eq(a, b)
        {
            return true;
        }
        let source = self.source();
        let other_source = other.source();
        source.box_style().adjustments == other_source.box_style().adjustments
            && source.same_source(other_source)
            && self.overrides() == other.overrides()
    }
}

/// Taffy reads this view while it runs an algorithm. Physical axes match
/// Moli's numeric tree, which passes writing modes to Taffy separately.
pub struct LayoutStyleView<'a> {
    computed: Option<TaffyStyloStyle<&'a ComputedValues>>,
    fallback: Option<&'a Style<Atom>>,
    adjustments: BoxAdjustments,
    overrides: Option<&'a BoxOverrides>,
    fit_auto_width: bool,
}

impl<'a> LayoutStyleView<'a> {
    pub(crate) fn explicit(style: &'a Style<Atom>) -> Self {
        Self {
            computed: None,
            fallback: Some(style),
            adjustments: BoxAdjustments::explicit(style),
            overrides: None,
            fit_auto_width: false,
        }
    }

    /// Only the block parent's sizing algorithm sees this adjustment. The
    /// child still measures its contents with its authored auto block size.
    pub(crate) fn fit_auto_width(mut self) -> Self {
        self.fit_auto_width = true;
        self
    }

    fn css(&self) -> Option<&ComputedValues> {
        self.computed.as_ref().map(|style| style.style)
    }

    #[inline]
    fn css_or<T>(
        &self,
        read_css: impl FnOnce(&TaffyStyloStyle<&'a ComputedValues>) -> T,
        read_explicit: impl FnOnce(&Style<Atom>) -> T,
    ) -> T {
        match &self.computed {
            Some(style) => read_css(style),
            None => read_explicit(self.fallback.unwrap_or(INITIAL_STYLE)),
        }
    }

    /// Border widths before layout applies numeric overrides such as collapsed edges.
    pub(crate) fn source_border(&self) -> Rect<LengthPercentage> {
        self.css_or(CoreStyle::border, |style| style.border)
    }

    fn grid_rows(&self) -> Option<&GridTracks> {
        self.overrides?.grid_tracks.height.as_deref()
    }

    fn grid_columns(&self) -> Option<&GridTracks> {
        self.overrides?.grid_tracks.width.as_deref()
    }

    pub(crate) fn inherited_track_counts(&self) -> Size<Option<u16>> {
        Size {
            width: self.grid_columns(),
            height: self.grid_rows(),
        }
        .map(|tracks| match &tracks?.template {
            GridTrackList::Inherited { sizes, .. } => Some(sizes.len() as u16),
            _ => None,
        })
    }

    pub(crate) fn inherited_axes(&self) -> Size<bool> {
        self.inherited_track_counts().map(|count| count.is_some())
    }

    pub(crate) fn display(&self) -> Display {
        self.adjustments.display
    }

    pub(crate) fn align_content(&self) -> AlignContent {
        self.overrides
            .and_then(|style| style.align_content)
            .unwrap_or_else(|| {
                self.css_or(FlexboxContainerStyle::align_content, |style| {
                    style.align_content
                })
            })
    }

    pub(crate) fn justify_content(&self) -> JustifyContent {
        self.css_or(FlexboxContainerStyle::justify_content, |style| {
            style.justify_content
        })
    }

    pub(crate) fn align_items(&self) -> AlignItems {
        self.css_or(FlexboxContainerStyle::align_items, |style| {
            style.align_items
        })
    }

    pub(crate) fn align_self(&self) -> Option<AlignSelf> {
        self.css().map_or(fallback!(self, align_self), |style| {
            convert::item_alignment(style.get_position().align_self.0, false)
        })
    }

    fn justify_items(&self) -> AlignItems {
        self.css_or(taffy::GridContainerStyle::justify_items, |style| {
            style.justify_items
        })
    }

    fn justify_self(&self) -> Option<AlignSelf> {
        self.css().map_or(fallback!(self, justify_self), |style| {
            convert::item_alignment(
                style.get_position().justify_self.0,
                style.clone_direction() == style::computed_values::direction::T::Rtl,
            )
        })
    }

    pub(crate) fn is_table(&self) -> bool {
        self.adjustments.has(BoxAdjustments::TABLE)
    }

    pub(crate) fn measure_table_height(&mut self) {
        self.adjustments
            .set(BoxAdjustments::MEASURE_TABLE_HEIGHT, true);
    }

    pub(super) fn same_scalar_values(&self, other: &Self) -> bool {
        let left = self;
        let right = other;
        left.display() == right.display()
            && left.position() == right.position()
            && left.direction() == right.direction()
            && left.box_sizing() == right.box_sizing()
            && left.overflow() == right.overflow()
            && left.contain() == right.contain()
            && left.is_table() == right.is_table()
            && left.is_replaced() == right.is_replaced()
            && left.compressible_replaced_flag() == right.compressible_replaced_flag()
            && left.float() == right.float()
            && left.clear() == right.clear()
            && left.same_dimensions_and_insets(right)
            && left.margin() == right.margin()
            && left.padding() == right.padding()
            && left.border() == right.border()
            && left.aspect_ratio() == right.aspect_ratio()
            && left.align_content() == right.align_content()
            && left.align_items() == right.align_items()
            && left.align_self() == right.align_self()
            && left.justify_content() == right.justify_content()
            && left.justify_items() == right.justify_items()
            && left.justify_self() == right.justify_self()
            && FlexboxContainerStyle::gap(left) == FlexboxContainerStyle::gap(right)
            && FlexboxContainerStyle::flex_direction(left)
                == FlexboxContainerStyle::flex_direction(right)
            && FlexboxContainerStyle::flex_wrap(left) == FlexboxContainerStyle::flex_wrap(right)
            && FlexboxContainerStyle::flex_line_count(left)
                == FlexboxContainerStyle::flex_line_count(right)
            && FlexboxItemStyle::flex_basis(left) == FlexboxItemStyle::flex_basis(right)
            && FlexboxItemStyle::flex_grow(left) == FlexboxItemStyle::flex_grow(right)
            && FlexboxItemStyle::flex_shrink(left) == FlexboxItemStyle::flex_shrink(right)
            && BlockContainerStyle::text_align(left) == BlockContainerStyle::text_align(right)
            && taffy::GridContainerStyle::grid_auto_flow(left)
                == taffy::GridContainerStyle::grid_auto_flow(right)
            && GridItemStyle::grid_row(left) == GridItemStyle::grid_row(right)
            && GridItemStyle::grid_column(left) == GridItemStyle::grid_column(right)
    }

    fn same_dimensions_and_insets(&self, other: &Self) -> bool {
        if self.size() == other.size()
            && self.min_size() == other.min_size()
            && self.max_size() == other.max_size()
            && self.inset() == other.inset()
        {
            return true;
        }
        // Taffy borrows calc() via CompactLength pointers. Re-parsing
        // identical style declarations can allocate new expressions.
        // Compare their owning CSS values only under the same adjustments.
        let Some((a, b)) = self.css().zip(other.css()) else {
            return false;
        };
        if self.adjustments != other.adjustments
            || self.overrides != other.overrides
            || a.writing_mode != b.writing_mode
            || a.get_box().position != b.get_box().position
        {
            return false;
        }
        let a = a.get_position();
        let b = b.get_position();
        a.width == b.width
            && a.height == b.height
            && a.min_width == b.min_width
            && a.min_height == b.min_height
            && a.max_width == b.max_width
            && a.max_height == b.max_height
            && a.top == b.top
            && a.right == b.right
            && a.bottom == b.bottom
            && a.left == b.left
    }

    fn compressible_replaced_flag(&self) -> bool {
        self.adjustments.has(BoxAdjustments::COMPRESSIBLE_REPLACED)
    }
}

impl CoreStyle for LayoutStyleView<'_> {
    type CustomIdent = Atom;

    fn box_generation_mode(&self) -> BoxGenerationMode {
        if self.display() == Display::None {
            BoxGenerationMode::None
        } else {
            BoxGenerationMode::Normal
        }
    }

    fn uses_block_layout(&self) -> bool {
        matches!(self.display(), Display::Block | Display::FlowRoot)
    }

    fn is_block(&self) -> bool {
        self.display() == Display::Block
    }

    fn is_replaced(&self) -> bool {
        self.adjustments.has(BoxAdjustments::REPLACED)
    }

    fn is_compressible_replaced(&self) -> bool {
        self.adjustments
            .has(BoxAdjustments::REPLACED | BoxAdjustments::COMPRESSIBLE_REPLACED)
    }

    fn box_sizing(&self) -> BoxSizing {
        self.overrides
            .and_then(|overrides| overrides.box_sizing)
            .unwrap_or_else(|| self.css_or(CoreStyle::box_sizing, |style| style.box_sizing))
    }

    fn direction(&self) -> Direction {
        self.css_or(CoreStyle::direction, |style| style.direction)
    }

    fn overflow(&self) -> Point<Overflow> {
        self.adjustments.overflow
    }

    fn contain(&self) -> Contain {
        self.css_or(CoreStyle::contain, |style| style.contain)
    }

    fn position(&self) -> Position {
        self.adjustments.position
    }

    fn inset(&self) -> Rect<LengthPercentageAuto> {
        if self.adjustments.has(BoxAdjustments::CLEAR_INSETS) {
            Rect::auto()
        } else {
            self.css_or(CoreStyle::inset, |style| style.inset)
        }
    }

    fn size(&self) -> Size<Dimension> {
        let mut size = self
            .overrides
            .and_then(|edges| edges.size)
            .unwrap_or_else(|| self.css_or(CoreStyle::size, |style| style.size));
        if self.adjustments.has(BoxAdjustments::MEASURE_TABLE_HEIGHT) {
            size.height = Dimension::auto();
        }
        if self.fit_auto_width && size.width.is_auto() {
            size.width = Dimension::fit_content();
        }
        size
    }

    fn min_size(&self) -> Size<LengthPercentageAuto> {
        self.overrides
            .and_then(|edges| edges.min_size)
            .unwrap_or_else(|| {
                self.css().map_or(fallback!(self, min_size), |style| {
                    let position = style.get_position();
                    Size {
                        width: taffy_min_size_dimension(&position.min_width),
                        height: taffy_min_size_dimension(&position.min_height),
                    }
                })
            })
    }

    fn max_size(&self) -> Size<LengthPercentageAuto> {
        self.overrides
            .and_then(|edges| edges.max_size)
            .unwrap_or_else(|| {
                self.css().map_or(fallback!(self, max_size), |style| {
                    let position = style.get_position();
                    Size {
                        width: taffy_max_size_dimension(&position.max_width),
                        height: taffy_max_size_dimension(&position.max_height),
                    }
                })
            })
    }

    fn aspect_ratio(&self) -> Option<f32> {
        if !self.adjustments.has(BoxAdjustments::ASPECT_RATIO) {
            return None;
        }
        match self.css() {
            Some(style) => convert::aspect_ratio(style.get_position().aspect_ratio),
            None => fallback!(self, aspect_ratio),
        }
    }

    fn margin(&self) -> Rect<LengthPercentageAuto> {
        if let Some(margin) = self.overrides.and_then(|style| style.margin) {
            return margin;
        }
        let mut margin = self.css_or(CoreStyle::margin, |style| style.margin);
        if self.adjustments.has(BoxAdjustments::ZERO_TOP_MARGIN) {
            margin.top = LengthPercentageAuto::length(0.0);
        }
        if self.adjustments.has(BoxAdjustments::ZERO_BOTTOM_MARGIN) {
            margin.bottom = LengthPercentageAuto::length(0.0);
        }
        margin
    }

    fn padding(&self) -> Rect<LengthPercentage> {
        self.overrides
            .and_then(|edges| edges.padding)
            .unwrap_or_else(|| self.css_or(CoreStyle::padding, |style| style.padding))
    }

    fn border(&self) -> Rect<LengthPercentage> {
        self.overrides
            .and_then(|edges| edges.border)
            .unwrap_or_else(|| self.source_border())
    }
}

impl BlockContainerStyle for LayoutStyleView<'_> {
    fn text_align(&self) -> TextAlign {
        self.css_or(BlockContainerStyle::text_align, |style| style.text_align)
    }

    fn align_content(&self) -> AlignContent {
        self.align_content()
    }

    fn justify_items(&self) -> AlignItems {
        self.justify_items()
    }
}

impl BlockItemStyle for LayoutStyleView<'_> {
    fn is_table(&self) -> bool {
        self.is_table()
    }
    fn align_self(&self) -> Option<AlignSelf> {
        self.align_self()
    }
    fn justify_self(&self) -> Option<AlignSelf> {
        self.justify_self()
    }
    fn align_content(&self) -> AlignContent {
        self.align_content()
    }

    fn float(&self) -> Float {
        self.overrides
            .and_then(|style| style.float_clear)
            .map_or_else(
                || {
                    self.css().map_or(fallback!(self, float), |style| {
                        convert::float(style.clone_float())
                    })
                },
                |(float, _)| float,
            )
    }

    fn clear(&self) -> Clear {
        self.overrides
            .and_then(|style| style.float_clear)
            .map_or_else(
                || {
                    self.css().map_or(fallback!(self, clear), |style| {
                        convert::clear(style.clone_clear())
                    })
                },
                |(_, clear)| clear,
            )
    }
}

impl FlexboxContainerStyle for LayoutStyleView<'_> {
    fn flex_direction(&self) -> FlexDirection {
        self.overrides
            .and_then(|style| style.flex_direction)
            .unwrap_or_else(|| {
                self.css_or(FlexboxContainerStyle::flex_direction, |style| {
                    style.flex_direction
                })
            })
    }

    fn flex_wrap(&self) -> FlexWrap {
        self.css_or(FlexboxContainerStyle::flex_wrap, |style| style.flex_wrap)
    }

    fn flex_line_count(&self) -> u16 {
        self.css_or(FlexboxContainerStyle::flex_line_count, |style| {
            style.flex_line_count
        })
    }

    fn gap(&self) -> Size<LengthPercentage> {
        self.css_or(FlexboxContainerStyle::gap, |style| style.gap)
    }

    fn align_content(&self) -> AlignContent {
        self.align_content()
    }
    fn align_items(&self) -> AlignItems {
        self.align_items()
    }
    fn justify_content(&self) -> JustifyContent {
        self.justify_content()
    }
}

impl FlexboxItemStyle for LayoutStyleView<'_> {
    fn flex_basis(&self) -> Dimension {
        self.css_or(FlexboxItemStyle::flex_basis, |style| style.flex_basis)
    }

    fn flex_grow(&self) -> f32 {
        self.css_or(FlexboxItemStyle::flex_grow, |style| style.flex_grow)
    }

    fn flex_shrink(&self) -> f32 {
        self.css_or(FlexboxItemStyle::flex_shrink, |style| style.flex_shrink)
    }

    fn align_self(&self) -> Option<AlignSelf> {
        self.align_self()
    }
}

impl GridItemStyle for LayoutStyleView<'_> {
    fn grid_row(&self) -> Line<GridPlacement<Atom>> {
        if let Some(rows) = self.overrides.and_then(|style| style.grid_area.height) {
            return grid_track_placement(rows);
        }
        self.computed.as_ref().map_or_else(
            || self.fallback.unwrap_or(INITIAL_STYLE).grid_row.clone(),
            GridItemStyle::grid_row,
        )
    }

    fn grid_column(&self) -> Line<GridPlacement<Atom>> {
        if let Some(columns) = self.overrides.and_then(|style| style.grid_area.width) {
            return grid_track_placement(columns);
        }
        self.computed.as_ref().map_or_else(
            || self.fallback.unwrap_or(INITIAL_STYLE).grid_column.clone(),
            GridItemStyle::grid_column,
        )
    }

    fn align_self(&self) -> Option<AlignSelf> {
        if self.inherited_axes().height {
            Some(AlignSelf::STRETCH)
        } else {
            self.align_self()
        }
    }
    fn justify_self(&self) -> Option<AlignSelf> {
        if self.inherited_axes().width {
            Some(AlignSelf::STRETCH)
        } else {
            self.justify_self()
        }
    }
}

impl OofItemStyle for LayoutStyleView<'_> {
    fn align_self(&self) -> Option<AlignSelf> {
        self.align_self()
    }
    fn justify_self(&self) -> Option<AlignSelf> {
        self.justify_self()
    }
    fn is_table(&self) -> bool {
        self.is_table()
    }
    fn grid_row(&self) -> Line<GridPlacement<Atom>> {
        GridItemStyle::grid_row(self)
    }
    fn grid_column(&self) -> Line<GridPlacement<Atom>> {
        GridItemStyle::grid_column(self)
    }
}

fn grid_track_placement((start, span): (i16, u16)) -> Line<GridPlacement<Atom>> {
    Line {
        // Line zero denotes an automatic start in Taffy's grid coordinates.
        start: if start == 0 {
            GridPlacement::Auto
        } else {
            taffy::style_helpers::line(start)
        },
        end: taffy::style_helpers::span(span),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ResolvedLayoutStyle;
    use style::{
        logical_geometry::WritingMode,
        properties::style_structs::Font,
        values::{
            computed::{CSSPixelLength, Display as CssDisplay, LengthPercentage as CssLength},
            generics::NonNegative,
        },
    };

    #[test]
    fn stylo_view_reads_physical_edges_and_preserves_intrinsic_sizing() {
        let initial = ComputedValues::initial_values_with_font_override(Font::initial_values());
        let mut computed = (*initial).clone();
        computed.writing_mode = WritingMode::VERTICAL | WritingMode::VERTICAL_LR;
        computed.mutate_box().set_display(CssDisplay::Block);
        computed
            .mutate_padding()
            .set_padding_left(NonNegative(CssLength::new_length(CSSPixelLength::new(7.0))));
        computed
            .mutate_padding()
            .set_padding_top(NonNegative(CssLength::new_length(CSSPixelLength::new(
                19.0,
            ))));
        let position = computed.mutate_position();
        position.set_width(style::values::computed::Size::MinContent);
        position.set_min_height(style::values::computed::Size::MaxContent);
        position.set_max_width(style::values::computed::MaxSize::FitContent);

        let resolved = ResolvedLayoutStyle::from_stylo(ServoArc::new(computed));
        let view = resolved.numeric();
        assert_eq!(view.padding().left, LengthPercentage::length(7.0));
        assert_eq!(view.padding().top, LengthPercentage::length(19.0));
        assert!(view.size().width.is_min_content());
        assert!(Dimension::from(view.min_size().height).is_max_content());
        assert!(Dimension::from(view.max_size().width).is_fit_content());

        let text = ResolvedLayoutStyle::text_leaf_from(&resolved);
        assert!(text.stylo_computed_values().is_some());
        assert_eq!(text.numeric().padding(), INITIAL_STYLE.padding);
        assert_eq!(text.numeric().size(), INITIAL_STYLE.size);
    }

    #[test]
    fn repaint_rejects_changes_to_borrowed_grid_tracks() {
        use style::values::generics::grid::{GenericTrackBreadth, GenericTrackSize};

        let initial = ComputedValues::initial_values_with_font_override(Font::initial_values());
        let mut computed = (*initial).clone();
        computed.mutate_box().set_display(CssDisplay::Grid);
        let before = ResolvedLayoutStyle::from_stylo(ServoArc::new(computed.clone()));

        computed.mutate_position().grid_auto_rows.0 = vec![GenericTrackSize::Breadth(
            GenericTrackBreadth::Breadth(CssLength::new_length(CSSPixelLength::new(32.0))),
        )]
        .into();
        let after = ResolvedLayoutStyle::from_stylo(ServoArc::new(computed));
        assert!(before.numeric().same_scalar_values(&after.numeric()));
        assert!(!before.can_project_style_with(&after));
    }

    #[test]
    fn retained_numeric_snapshot_preserves_box_overrides() {
        let computed = ComputedValues::initial_values_with_font_override(Font::initial_values());
        let mut style = NumericStyle::from_computed(computed);
        let padding = Rect::ZERO.map(|_| LengthPercentage::length(7.0));
        style.set_padding(padding);
        let snapshot = style.clone();

        assert!(style.same_snapshot(&snapshot));
        style.set_padding(Rect::ZERO.map(|_| LengthPercentage::length(11.0)));
        assert!(!style.same_snapshot(&snapshot));
        assert_eq!(snapshot.view().padding(), padding);
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn numeric_style_fits_two_machine_words() {
        assert_eq!(
            std::mem::size_of::<NumericStyle>(),
            2 * std::mem::size_of::<usize>()
        );
    }
}
