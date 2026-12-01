// Numeric box adjustments and the borrowed style consumed by Taffy.

use std::rc::Rc;

use style::{Atom, properties::ComputedValues, servo_arc::Arc as ServoArc};
use stylo_taffy::{TaffyStyloStyle, convert};
use taffy::{
    AlignContent, AlignItems, AlignSelf, BlockContainerStyle, BlockItemStyle, BoxGenerationMode,
    BoxSizing, Clear, Contain, CoreStyle, Dimension, Direction, Display, FlexDirection, FlexWrap,
    FlexboxContainerStyle, FlexboxItemStyle, Float, GridItemStyle, GridPlacement, JustifyContent,
    LengthPercentage, LengthPercentageAuto, Line, OofItemStyle, Overflow, Point, Position, Rect,
    Size, Style, TextAlign,
};

use super::{taffy_max_size_dimension, taffy_size_dimension};
use crate::inline::ComparisonLengths;

const INITIAL_STYLE: Style<Atom> = Style::DEFAULT;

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
    size: Option<Size<Dimension>>,
    min_size: Option<Size<LengthPercentageAuto>>,
    max_size: Option<Size<LengthPercentageAuto>>,
    padding: Option<Rect<LengthPercentage>>,
    table_cell_tracks: Option<[(i16, u16); 2]>,
    border: Option<Rect<LengthPercentage>>,
    flex_direction: Option<FlexDirection>,
    float_clear: Option<(Float, Clear)>,
    align_content: Option<AlignContent>,
}

#[derive(Clone)]
enum StyleSource {
    Computed(ServoArc<ComputedValues>),
    Initial(Option<ServoArc<ComputedValues>>),
    Explicit(Rc<Style<Atom>>),
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct BoxAdjustments {
    ignore_scrollbar_width: bool,
    pub(super) clear_insets: bool,
    pub(super) display: Display,
    pub(super) overflow: Point<Overflow>,
    pub(super) position: Position,
    aspect_ratio: f32,
    pub(super) is_table: bool,
    pub(super) is_replaced: bool,
    pub(super) is_compressible_replaced: bool,
}

/// Box-local inputs that may differ from the CSS values. The computed style
/// also owns any calc() expressions borrowed by the numeric algorithms.
#[derive(Clone)]
pub(crate) struct NumericStyleData {
    comparison_lengths: std::cell::OnceCell<ComparisonLengths>,
    source: StyleSource,
    overrides: Option<Rc<BoxOverrides>>,
    pub(super) adjustments: BoxAdjustments,
}

impl std::fmt::Debug for NumericStyleData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NumericStyle")
            .field("display", &self.adjustments.display)
            .field("position", &self.adjustments.position)
            .finish_non_exhaustive()
    }
}

impl NumericStyleData {
    pub(super) fn from_computed(computed: ServoArc<ComputedValues>) -> Self {
        let display = convert::display(computed.clone_display());
        let position = convert::position(computed.clone_position());
        let overflow = Point {
            x: convert::overflow(computed.clone_overflow_x()),
            y: convert::overflow(computed.clone_overflow_y()),
        };
        Self {
            source: StyleSource::Computed(computed),
            overrides: None,
            comparison_lengths: std::cell::OnceCell::new(),
            adjustments: BoxAdjustments {
                position,
                overflow,
                ..BoxAdjustments::initial(display, false)
            },
        }
    }

    pub(super) fn initial(
        inherited: Option<ServoArc<ComputedValues>>,
        display: Display,
        is_table: bool,
    ) -> Self {
        Self {
            source: StyleSource::Initial(inherited),
            overrides: None,
            comparison_lengths: std::cell::OnceCell::new(),
            adjustments: BoxAdjustments::initial(display, is_table),
        }
    }

    pub(crate) fn explicit(style: Style<Atom>) -> Self {
        let adjustments = BoxAdjustments {
            overflow: style.overflow,
            position: style.position,
            aspect_ratio: style.aspect_ratio.unwrap_or(0.0),
            is_replaced: style.item_is_replaced,
            is_compressible_replaced: style.item_is_compressible_replaced,
            ..BoxAdjustments::initial(style.display, style.item_is_table)
        };
        Self {
            source: StyleSource::Explicit(Rc::new(style)),
            overrides: None,
            comparison_lengths: std::cell::OnceCell::new(),
            adjustments,
        }
    }

    pub(super) fn computed_values(&self) -> Option<&ServoArc<ComputedValues>> {
        match &self.source {
            StyleSource::Computed(computed) => Some(computed),
            StyleSource::Initial(inherited) => inherited.as_ref(),
            StyleSource::Explicit(_) => None,
        }
    }

    pub(crate) fn view(&self) -> LayoutStyleView<'_> {
        let (computed, fallback) = match &self.source {
            StyleSource::Computed(computed) => (Some(TaffyStyloStyle::from(&**computed)), None),
            StyleSource::Initial(_) => (None, None),
            StyleSource::Explicit(style) => (None, Some(&**style)),
        };
        LayoutStyleView {
            computed,
            fallback,
            adjustments: Some(&self.adjustments),
            overrides: self.overrides.as_deref(),
        }
    }

    pub(crate) fn comparison_lengths(&self) -> ComparisonLengths {
        *self
            .comparison_lengths
            .get_or_init(|| ComparisonLengths::for_style(&self.view()))
    }

    fn overrides_mut(&mut self) -> &mut BoxOverrides {
        self.comparison_lengths.take();
        Rc::make_mut(self.overrides.get_or_insert_with(Rc::default))
    }

    pub(crate) fn set_size(&mut self, size: Size<Dimension>) {
        self.overrides_mut().size = Some(size);
    }

    pub(crate) fn set_min_size(&mut self, min_size: Size<LengthPercentageAuto>) {
        self.overrides_mut().min_size = Some(min_size);
    }

    pub(crate) fn set_max_size(&mut self, max_size: Size<LengthPercentageAuto>) {
        self.overrides_mut().max_size = Some(max_size);
    }

    pub(crate) fn set_table_cell_tracks(&mut self, rows: (i16, u16), columns: (i16, u16)) {
        self.overrides_mut().table_cell_tracks = Some([rows, columns]);
    }

    pub(crate) fn set_table_cell_rows(&mut self, rows: (i16, u16)) {
        self.overrides_mut()
            .table_cell_tracks
            .as_mut()
            .expect("table cell tracks")[0] = rows;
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
        self.set_size(size);
        self.set_min_size(min_size);
        self.set_max_size(max_size);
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

    pub(super) fn set_aspect_ratio(&mut self, ratio: Option<f32>) {
        self.adjustments.aspect_ratio = ratio.unwrap_or(0.0);
    }

    pub(crate) fn set_align_content(&mut self, align_content: AlignContent) {
        self.overrides_mut().align_content = Some(align_content);
    }

    pub(crate) fn suppress_aspect_ratio(&mut self) {
        self.adjustments.aspect_ratio = 0.0;
    }

    pub(crate) fn set_border(&mut self, border: Rect<LengthPercentage>) {
        self.overrides_mut().border = Some(border);
    }

    pub(super) fn set_numeric_overflow(&mut self, overflow: Point<Overflow>) {
        self.adjustments.overflow = overflow;
        if self.view().scrollbar_width().to_bits() != 0 {
            self.adjustments.ignore_scrollbar_width = true;
        }
    }

    pub(super) fn zero_box(&mut self) {
        let overrides = self.overrides_mut();
        overrides.size = Some(Size::ZERO.map(taffy::style_helpers::length));
        overrides.min_size = Some(Size::ZERO.map(taffy::style_helpers::length));
        overrides.max_size = Some(Size::ZERO.map(taffy::style_helpers::length));
        overrides.padding = Some(Rect::ZERO.map(taffy::style_helpers::length));
        overrides.border = Some(Rect::ZERO.map(taffy::style_helpers::length));
        self.adjustments.aspect_ratio = 0.0;
    }

    /// Retained measurement entries are scoped to their immutable CSS input
    /// and the box adjustments present when the algorithm ran.
    pub(crate) fn same_snapshot(&self, other: &Self) -> bool {
        self.adjustments == other.adjustments
            && self.overrides == other.overrides
            && match (&self.source, &other.source) {
                (StyleSource::Computed(a), StyleSource::Computed(b)) => ServoArc::ptr_eq(a, b),
                (StyleSource::Explicit(a), StyleSource::Explicit(b)) => Rc::ptr_eq(a, b),
                (StyleSource::Initial(_), StyleSource::Initial(_)) => true,
                _ => false,
            }
    }
}

/// Keep styles inline until a measured box has a second owner.
#[derive(Clone, Debug)]
pub(crate) enum NumericStyle {
    Inline(NumericStyleData),
    Shared(Rc<NumericStyleData>),
}

pub(crate) type NumericStyleSnapshot = Rc<NumericStyleData>;

impl std::ops::Deref for NumericStyle {
    type Target = NumericStyleData;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Inline(style) => style,
            Self::Shared(style) => style,
        }
    }
}

impl std::ops::DerefMut for NumericStyle {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Self::Inline(style) => style,
            Self::Shared(style) => Rc::make_mut(style),
        }
    }
}

impl NumericStyle {
    pub(super) fn from_computed(computed: ServoArc<ComputedValues>) -> Self {
        Self::Inline(NumericStyleData::from_computed(computed))
    }

    pub(super) fn initial(
        inherited: Option<ServoArc<ComputedValues>>,
        display: Display,
        is_table: bool,
    ) -> Self {
        Self::Inline(NumericStyleData::initial(inherited, display, is_table))
    }

    pub(crate) fn explicit(style: Style<Atom>) -> Self {
        Self::Inline(NumericStyleData::explicit(style))
    }

    pub(crate) fn into_snapshot(self) -> NumericStyleSnapshot {
        match self {
            Self::Inline(style) => Rc::new(style),
            Self::Shared(style) => style,
        }
    }

    pub(crate) fn share_snapshot(&mut self) -> NumericStyleSnapshot {
        if let Self::Shared(snapshot) = self {
            return snapshot.clone();
        }
        let snapshot = Rc::new((**self).clone());
        *self = Self::Shared(snapshot.clone());
        snapshot
    }

    pub(crate) fn matches_snapshot(&self, snapshot: &NumericStyleSnapshot) -> bool {
        matches!(self, Self::Shared(current) if Rc::ptr_eq(current, snapshot))
            || self.same_snapshot(snapshot)
    }

    pub(crate) fn set_size(&mut self, value: Size<Dimension>) {
        std::ops::DerefMut::deref_mut(self).set_size(value);
    }

    pub(crate) fn set_min_size(&mut self, value: Size<LengthPercentageAuto>) {
        std::ops::DerefMut::deref_mut(self).set_min_size(value);
    }

    #[cfg(test)]
    pub(crate) fn set_max_size(&mut self, value: Size<LengthPercentageAuto>) {
        std::ops::DerefMut::deref_mut(self).set_max_size(value);
    }

    pub(crate) fn set_padding(&mut self, value: Rect<LengthPercentage>) {
        std::ops::DerefMut::deref_mut(self).set_padding(value);
    }

    pub(crate) fn set_border(&mut self, value: Rect<LengthPercentage>) {
        std::ops::DerefMut::deref_mut(self).set_border(value);
    }

    pub(super) fn set_numeric_overflow(&mut self, overflow: Point<Overflow>) {
        if self.adjustments.overflow != overflow || self.view().scrollbar_width().to_bits() != 0 {
            std::ops::DerefMut::deref_mut(self).set_numeric_overflow(overflow);
        }
    }
}

impl BoxAdjustments {
    fn initial(display: Display, is_table: bool) -> Self {
        Self {
            display,
            is_table,
            clear_insets: false,
            ignore_scrollbar_width: false,
            overflow: INITIAL_STYLE.overflow,
            position: INITIAL_STYLE.position,
            aspect_ratio: 0.0,
            is_replaced: false,
            is_compressible_replaced: false,
        }
    }
}

/// Taffy reads this view while it runs an algorithm. Physical axes match
/// Moli's numeric tree, which passes writing modes to Taffy separately.
pub struct LayoutStyleView<'a> {
    computed: Option<TaffyStyloStyle<&'a ComputedValues>>,
    fallback: Option<&'a Style<Atom>>,
    adjustments: Option<&'a BoxAdjustments>,
    overrides: Option<&'a BoxOverrides>,
}

impl<'a> LayoutStyleView<'a> {
    pub(crate) fn explicit(style: &'a Style<Atom>) -> Self {
        Self {
            computed: None,
            fallback: Some(style),
            adjustments: None,
            overrides: None,
        }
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
            None => read_explicit(self.fallback.unwrap_or(&INITIAL_STYLE)),
        }
    }

    fn table_cell_tracks(&self) -> Option<[(i16, u16); 2]> {
        self.overrides?.table_cell_tracks
    }

    pub(crate) fn display(&self) -> Display {
        self.adjustments
            .map_or(fallback!(self, display), |style| style.display)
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
        self.adjustments
            .map_or(fallback!(self, item_is_table), |style| style.is_table)
    }

    pub(super) fn same_scalar_values(&self, other: &Self) -> bool {
        let left = self;
        let right = other;
        left.display() == right.display()
            && left.position() == right.position()
            && left.direction() == right.direction()
            && left.box_sizing() == right.box_sizing()
            && left.overflow() == right.overflow()
            && left.scrollbar_width() == right.scrollbar_width()
            && left.contain() == right.contain()
            && left.is_table() == right.is_table()
            && left.is_replaced() == right.is_replaced()
            && left.compressible_replaced_flag() == right.compressible_replaced_flag()
            && left.float() == right.float()
            && left.clear() == right.clear()
            && left.size() == right.size()
            && left.min_size() == right.min_size()
            && left.max_size() == right.max_size()
            && left.inset() == right.inset()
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

    fn compressible_replaced_flag(&self) -> bool {
        self.adjustments
            .map_or(fallback!(self, item_is_compressible_replaced), |style| {
                style.is_compressible_replaced
            })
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
        self.adjustments
            .map_or(fallback!(self, item_is_replaced), |style| style.is_replaced)
    }

    fn is_compressible_replaced(&self) -> bool {
        self.is_replaced()
            || self
                .adjustments
                .map_or(fallback!(self, item_is_compressible_replaced), |style| {
                    style.is_compressible_replaced
                })
    }

    fn box_sizing(&self) -> BoxSizing {
        self.css_or(CoreStyle::box_sizing, |style| style.box_sizing)
    }

    fn direction(&self) -> Direction {
        self.css_or(CoreStyle::direction, |style| style.direction)
    }

    fn overflow(&self) -> Point<Overflow> {
        self.adjustments
            .map_or(fallback!(self, overflow), |style| style.overflow)
    }

    fn scrollbar_width(&self) -> f32 {
        if self
            .adjustments
            .is_some_and(|adjustments| adjustments.ignore_scrollbar_width)
        {
            0.0
        } else {
            fallback!(self, scrollbar_width)
        }
    }

    fn contain(&self) -> Contain {
        self.css_or(CoreStyle::contain, |style| style.contain)
    }

    fn position(&self) -> Position {
        self.adjustments
            .map_or(fallback!(self, position), |style| style.position)
    }

    fn inset(&self) -> Rect<LengthPercentageAuto> {
        if self.adjustments.is_some_and(|style| style.clear_insets) {
            Rect::auto()
        } else {
            self.css_or(CoreStyle::inset, |style| style.inset)
        }
    }

    fn size(&self) -> Size<Dimension> {
        self.overrides
            .and_then(|edges| edges.size)
            .unwrap_or_else(|| self.css_or(CoreStyle::size, |style| style.size))
    }

    fn min_size(&self) -> Size<LengthPercentageAuto> {
        self.overrides
            .and_then(|edges| edges.min_size)
            .unwrap_or_else(|| {
                self.css().map_or(fallback!(self, min_size), |style| {
                    let position = style.get_position();
                    let size =
                        |value| taffy_size_dimension(value, convert::min_size(value).into()).into();
                    Size {
                        width: size(&position.min_width),
                        height: size(&position.min_height),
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
                    let size = |value| {
                        taffy_max_size_dimension(value, convert::max_size(value).into()).into()
                    };
                    Size {
                        width: size(&position.max_width),
                        height: size(&position.max_height),
                    }
                })
            })
    }

    fn aspect_ratio(&self) -> Option<f32> {
        self.adjustments
            .map_or(fallback!(self, aspect_ratio), |style| {
                (style.aspect_ratio > 0.0).then_some(style.aspect_ratio)
            })
    }

    fn margin(&self) -> Rect<LengthPercentageAuto> {
        if self.table_cell_tracks().is_some() {
            Rect::ZERO.map(taffy::style_helpers::length)
        } else {
            self.css_or(CoreStyle::margin, |style| style.margin)
        }
    }

    fn padding(&self) -> Rect<LengthPercentage> {
        self.overrides
            .and_then(|edges| edges.padding)
            .unwrap_or_else(|| self.css_or(CoreStyle::padding, |style| style.padding))
    }

    fn border(&self) -> Rect<LengthPercentage> {
        self.overrides
            .and_then(|edges| edges.border)
            .unwrap_or_else(|| self.css_or(CoreStyle::border, |style| style.border))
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
        if let Some([rows, _]) = self.table_cell_tracks() {
            return table_track_placement(rows);
        }
        self.computed.as_ref().map_or_else(
            || {
                self.fallback
                    .map_or(INITIAL_STYLE.grid_row, |style| style.grid_row.clone())
            },
            GridItemStyle::grid_row,
        )
    }

    fn grid_column(&self) -> Line<GridPlacement<Atom>> {
        if let Some([_, columns]) = self.table_cell_tracks() {
            return table_track_placement(columns);
        }
        self.computed.as_ref().map_or_else(
            || {
                self.fallback
                    .map_or(INITIAL_STYLE.grid_column, |style| style.grid_column.clone())
            },
            GridItemStyle::grid_column,
        )
    }

    fn align_self(&self) -> Option<AlignSelf> {
        self.align_self()
    }
    fn justify_self(&self) -> Option<AlignSelf> {
        self.justify_self()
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

fn table_track_placement((start, span): (i16, u16)) -> Line<GridPlacement<Atom>> {
    Line {
        start: taffy::style_helpers::line(start),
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
        assert!(!before.can_repaint_with(&after));
    }

    #[test]
    fn retained_numeric_snapshot_preserves_box_overrides() {
        let computed = ComputedValues::initial_values_with_font_override(Font::initial_values());
        let mut style = NumericStyle::from_computed(computed);
        let padding = Rect::ZERO.map(|_| LengthPercentage::length(7.0));
        style.set_padding(padding);
        let snapshot = style.share_snapshot();

        assert!(style.matches_snapshot(&snapshot));
        style.set_padding(Rect::ZERO.map(|_| LengthPercentage::length(11.0)));
        assert!(!style.matches_snapshot(&snapshot));
        assert_eq!(snapshot.view().padding(), padding);
    }
}
