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

const INITIAL_STYLE: Style<Atom> = Style::DEFAULT;

macro_rules! fallback {
    ($view:expr, $field:ident) => {
        $view
            .fallback
            .map_or(INITIAL_STYLE.$field, |style| style.$field)
    };
}

mod grid;
mod projection_cache;

pub(super) use projection_cache::CachedConversions;
pub use projection_cache::LayoutNumericConversionCache;

#[derive(Clone, Default, PartialEq)]
struct BoxOverrides {
    size: Option<Size<Dimension>>,
    min_size: Option<Size<LengthPercentageAuto>>,
    max_size: Option<Size<LengthPercentageAuto>>,
    padding: Option<Rect<LengthPercentage>>,
    table_cell_tracks: Option<[(i16, u16); 2]>,
    border: Option<Rect<LengthPercentage>>,
}

#[derive(Clone)]
enum StyleSource {
    Computed(ServoArc<ComputedValues>, Option<Rc<CachedConversions>>),
    Initial(Option<ServoArc<ComputedValues>>),
    Explicit(Rc<Style<Atom>>),
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct BoxAdjustments {
    pub(super) clear_insets: bool,
    pub(super) display: Display,
    pub(super) overflow: Point<Overflow>,
    pub(super) position: Position,
    pub(super) aspect_ratio: Option<f32>,
    pub(super) flex_direction: Option<FlexDirection>,
    pub(super) float_clear: Option<(Float, Clear)>,
    pub(super) align_content: Option<AlignContent>,
    pub(super) scrollbar_width: f32,
    pub(super) is_table: bool,
    pub(super) is_replaced: bool,
    pub(super) is_compressible_replaced: bool,
}

/// Box-local inputs that may differ from the CSS values. The computed style
/// also owns any calc() expressions borrowed by the numeric algorithms.
#[derive(Clone)]
pub(crate) struct NumericStyle {
    source: StyleSource,
    overrides: Option<Rc<BoxOverrides>>,
    pub(super) adjustments: BoxAdjustments,
}

impl std::fmt::Debug for NumericStyle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NumericStyle")
            .field("display", &self.adjustments.display)
            .field("position", &self.adjustments.position)
            .finish_non_exhaustive()
    }
}

impl NumericStyle {
    pub(super) fn from_computed(
        computed: ServoArc<ComputedValues>,
        conversions: Option<Rc<CachedConversions>>,
    ) -> Self {
        let display = convert::display(computed.clone_display());
        let position = convert::position(computed.clone_position());
        let overflow = Point {
            x: convert::overflow(computed.clone_overflow_x()),
            y: convert::overflow(computed.clone_overflow_y()),
        };
        Self {
            source: StyleSource::Computed(computed, conversions),
            overrides: None,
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
            adjustments: BoxAdjustments::initial(display, is_table),
        }
    }

    pub(crate) fn explicit(style: Style<Atom>) -> Self {
        let adjustments = BoxAdjustments {
            overflow: style.overflow,
            position: style.position,
            aspect_ratio: style.aspect_ratio,
            scrollbar_width: style.scrollbar_width,
            is_replaced: style.item_is_replaced,
            is_compressible_replaced: style.item_is_compressible_replaced,
            ..BoxAdjustments::initial(style.display, style.item_is_table)
        };
        Self {
            source: StyleSource::Explicit(Rc::new(style)),
            overrides: None,
            adjustments,
        }
    }

    pub(super) fn computed_values(&self) -> Option<&ServoArc<ComputedValues>> {
        match &self.source {
            StyleSource::Computed(computed, _) => Some(computed),
            StyleSource::Initial(inherited) => inherited.as_ref(),
            StyleSource::Explicit(_) => None,
        }
    }

    pub(crate) fn view(&self) -> LayoutStyleView<'_> {
        let conversions = match &self.source {
            StyleSource::Computed(_, conversions) => conversions.as_deref(),
            _ => None,
        };
        let (computed, fallback) = match &self.source {
            StyleSource::Computed(computed, _) => (Some(TaffyStyloStyle::from(&**computed)), None),
            StyleSource::Initial(_) => (None, None),
            StyleSource::Explicit(style) => (None, Some(&**style)),
        };
        LayoutStyleView {
            computed,
            fallback,
            conversions,
            adjustments: Some(&self.adjustments),
            overrides: self.overrides.as_deref(),
        }
    }

    fn overrides_mut(&mut self) -> &mut BoxOverrides {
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

    pub(crate) fn set_align_content(&mut self, align_content: AlignContent) {
        self.adjustments.align_content = Some(align_content);
    }

    pub(crate) fn suppress_aspect_ratio(&mut self) {
        self.adjustments.aspect_ratio = None;
    }

    pub(crate) fn set_border(&mut self, border: Rect<LengthPercentage>) {
        self.overrides_mut().border = Some(border);
    }

    pub(super) fn zero_box(&mut self) {
        let overrides = self.overrides_mut();
        overrides.size = Some(Size::ZERO.map(taffy::style_helpers::length));
        overrides.min_size = Some(Size::ZERO.map(taffy::style_helpers::length));
        overrides.max_size = Some(Size::ZERO.map(taffy::style_helpers::length));
        overrides.padding = Some(Rect::ZERO.map(taffy::style_helpers::length));
        overrides.border = Some(Rect::ZERO.map(taffy::style_helpers::length));
        self.adjustments.aspect_ratio = None;
    }

    /// Retained measurement entries are scoped to their immutable CSS input
    /// and the box adjustments present when the algorithm ran.
    pub(crate) fn same_snapshot(&self, other: &Self) -> bool {
        self.adjustments == other.adjustments
            && self.overrides == other.overrides
            && match (&self.source, &other.source) {
                (StyleSource::Computed(a, _), StyleSource::Computed(b, _)) => {
                    ServoArc::ptr_eq(a, b)
                }
                (StyleSource::Explicit(a), StyleSource::Explicit(b)) => Rc::ptr_eq(a, b),
                (StyleSource::Initial(_), StyleSource::Initial(_)) => true,
                _ => false,
            }
    }
}

impl BoxAdjustments {
    fn initial(display: Display, is_table: bool) -> Self {
        Self {
            display,
            is_table,
            clear_insets: false,
            overflow: INITIAL_STYLE.overflow,
            position: INITIAL_STYLE.position,
            aspect_ratio: INITIAL_STYLE.aspect_ratio,
            flex_direction: None,
            float_clear: None,
            align_content: None,
            scrollbar_width: INITIAL_STYLE.scrollbar_width,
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
    conversions: Option<&'a CachedConversions>,
    adjustments: Option<&'a BoxAdjustments>,
    overrides: Option<&'a BoxOverrides>,
}

impl<'a> LayoutStyleView<'a> {
    pub(crate) fn explicit(style: &'a Style<Atom>) -> Self {
        Self {
            computed: None,
            fallback: Some(style),
            conversions: None,
            adjustments: None,
            overrides: None,
        }
    }

    fn memoized<T: Copy + 'a>(
        &self,
        slot: impl FnOnce(&'a CachedConversions) -> &'a std::cell::OnceCell<T>,
        convert: impl FnOnce() -> T,
    ) -> T {
        match self.conversions {
            Some(values) => *slot(values).get_or_init(convert),
            None => convert(),
        }
    }

    fn css(&self) -> Option<&ComputedValues> {
        self.computed.as_ref().map(|style| style.style)
    }

    fn table_cell_tracks(&self) -> Option<[(i16, u16); 2]> {
        self.overrides?.table_cell_tracks
    }

    pub(crate) fn display(&self) -> Display {
        self.adjustments
            .map_or(fallback!(self, display), |style| style.display)
    }

    pub(crate) fn align_content(&self) -> AlignContent {
        self.adjustments
            .and_then(|style| style.align_content)
            .unwrap_or_else(|| {
                self.memoized(
                    |values| &values.align_content,
                    || {
                        self.css().map_or(fallback!(self, align_content), |style| {
                            convert::content_alignment(
                                style.get_position().align_content,
                                style.clone_display(),
                            )
                        })
                    },
                )
            })
    }

    pub(crate) fn justify_content(&self) -> JustifyContent {
        self.memoized(
            |values| &values.justify_content,
            || {
                self.css()
                    .map_or(fallback!(self, justify_content), |style| {
                        let position = style.get_position();
                        convert::justify_content(
                            position.justify_content,
                            position.flex_direction,
                            style.clone_direction(),
                            style.clone_display(),
                        )
                    })
            },
        )
    }

    pub(crate) fn align_items(&self) -> AlignItems {
        self.memoized(
            |values| &values.align_items,
            || {
                self.css().map_or(fallback!(self, align_items), |style| {
                    convert::default_item_alignment(style.get_position().align_items.0, false)
                })
            },
        )
    }

    pub(crate) fn align_self(&self) -> Option<AlignSelf> {
        self.memoized(
            |values| &values.align_self,
            || {
                self.css().map_or(fallback!(self, align_self), |style| {
                    convert::item_alignment(style.get_position().align_self.0, false)
                })
            },
        )
    }

    fn justify_items(&self) -> AlignItems {
        self.memoized(
            |values| &values.justify_items,
            || {
                self.css().map_or(fallback!(self, justify_items), |style| {
                    convert::default_item_alignment(
                        (style.get_position().justify_items.computed.0).0,
                        style.clone_direction() == style::computed_values::direction::T::Rtl,
                    )
                })
            },
        )
    }

    fn justify_self(&self) -> Option<AlignSelf> {
        self.memoized(
            |values| &values.justify_self,
            || {
                self.css().map_or(fallback!(self, justify_self), |style| {
                    convert::item_alignment(
                        style.get_position().justify_self.0,
                        style.clone_direction() == style::computed_values::direction::T::Rtl,
                    )
                })
            },
        )
    }

    pub(crate) fn is_table(&self) -> bool {
        self.adjustments
            .map_or(fallback!(self, item_is_table), |style| style.is_table)
    }

    /// Build an explicit table grid or compare styles for paint-only updates.
    pub(crate) fn to_owned_projection(&self) -> Style<Atom> {
        let mut style = self.css().map_or_else(
            || self.fallback.cloned().unwrap_or_default(),
            stylo_taffy::to_taffy_style,
        );
        style.display = self.display();
        style.position = self.position();
        style.overflow = self.overflow();
        style.scrollbar_width = self.scrollbar_width();
        style.aspect_ratio = self.aspect_ratio();
        style.item_is_table = self.is_table();
        if let Some(adjustments) = self.adjustments {
            style.item_is_replaced = adjustments.is_replaced;
            style.item_is_compressible_replaced = adjustments.is_compressible_replaced;
        }
        if self.table_cell_tracks().is_some() {
            style.grid_row = GridItemStyle::grid_row(self);
            style.grid_column = GridItemStyle::grid_column(self);
        }
        style.margin = self.margin();
        style.inset = self.inset();
        style.size = self.size();
        style.min_size = self.min_size();
        style.max_size = self.max_size();
        style.padding = self.padding();
        style.border = self.border();
        style.float = self.float();
        style.clear = self.clear();
        style.flex_direction = self.flex_direction();
        style.align_content = self.align_content();
        style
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
        self.memoized(
            |values| &values.box_sizing,
            || {
                self.css().map_or(fallback!(self, box_sizing), |style| {
                    convert::box_sizing(style.clone_box_sizing())
                })
            },
        )
    }

    fn direction(&self) -> Direction {
        self.memoized(
            |values| &values.direction,
            || {
                self.css().map_or(fallback!(self, direction), |style| {
                    convert::direction(style.clone_direction())
                })
            },
        )
    }

    fn overflow(&self) -> Point<Overflow> {
        self.adjustments
            .map_or(fallback!(self, overflow), |style| style.overflow)
    }

    fn scrollbar_width(&self) -> f32 {
        self.adjustments
            .map_or(fallback!(self, scrollbar_width), |style| {
                style.scrollbar_width
            })
    }

    fn contain(&self) -> Contain {
        self.memoized(
            |values| &values.contain,
            || {
                self.css().map_or(fallback!(self, contain), |style| {
                    convert::contain(style.clone_contain(), style.clone_display())
                })
            },
        )
    }

    fn position(&self) -> Position {
        self.adjustments
            .map_or(fallback!(self, position), |style| style.position)
    }

    fn inset(&self) -> Rect<LengthPercentageAuto> {
        if self.adjustments.is_some_and(|style| style.clear_insets) {
            Rect::auto()
        } else {
            self.memoized(
                |values| &values.inset,
                || {
                    self.css()
                        .map_or(fallback!(self, inset), convert::inset_rect)
                },
            )
        }
    }

    fn size(&self) -> Size<Dimension> {
        self.overrides
            .and_then(|edges| edges.size)
            .unwrap_or_else(|| {
                self.memoized(
                    |values| &values.size,
                    || {
                        self.css().map_or(fallback!(self, size), |style| {
                            let position = style.get_position();
                            Size {
                                width: taffy_size_dimension(
                                    &position.width,
                                    convert::dimension(&position.width),
                                ),
                                height: taffy_size_dimension(
                                    &position.height,
                                    convert::dimension(&position.height),
                                ),
                            }
                        })
                    },
                )
            })
    }

    fn min_size(&self) -> Size<LengthPercentageAuto> {
        self.overrides
            .and_then(|edges| edges.min_size)
            .unwrap_or_else(|| {
                self.memoized(
                    |values| &values.min_size,
                    || {
                        self.css().map_or(fallback!(self, min_size), |style| {
                            let position = style.get_position();
                            let size = |value| {
                                taffy_size_dimension(value, convert::min_size(value).into()).into()
                            };
                            Size {
                                width: size(&position.min_width),
                                height: size(&position.min_height),
                            }
                        })
                    },
                )
            })
    }

    fn max_size(&self) -> Size<LengthPercentageAuto> {
        self.overrides
            .and_then(|edges| edges.max_size)
            .unwrap_or_else(|| {
                self.memoized(
                    |values| &values.max_size,
                    || {
                        self.css().map_or(fallback!(self, max_size), |style| {
                            let position = style.get_position();
                            let size = |value| {
                                taffy_max_size_dimension(value, convert::max_size(value).into())
                                    .into()
                            };
                            Size {
                                width: size(&position.max_width),
                                height: size(&position.max_height),
                            }
                        })
                    },
                )
            })
    }

    fn aspect_ratio(&self) -> Option<f32> {
        self.adjustments
            .map_or(fallback!(self, aspect_ratio), |style| style.aspect_ratio)
    }

    fn margin(&self) -> Rect<LengthPercentageAuto> {
        if self.table_cell_tracks().is_some() {
            return Rect::ZERO.map(taffy::style_helpers::length);
        }
        self.memoized(
            |values| &values.margin,
            || {
                self.css().map_or(fallback!(self, margin), |style| {
                    let margin = style.get_margin();
                    Rect {
                        left: convert::margin(&margin.margin_left),
                        right: convert::margin(&margin.margin_right),
                        top: convert::margin(&margin.margin_top),
                        bottom: convert::margin(&margin.margin_bottom),
                    }
                })
            },
        )
    }

    fn padding(&self) -> Rect<LengthPercentage> {
        self.overrides
            .and_then(|edges| edges.padding)
            .unwrap_or_else(|| {
                self.memoized(
                    |values| &values.padding,
                    || {
                        self.css().map_or(fallback!(self, padding), |style| {
                            let padding = style.get_padding();
                            Rect {
                                left: convert::length_percentage(&padding.padding_left.0),
                                right: convert::length_percentage(&padding.padding_right.0),
                                top: convert::length_percentage(&padding.padding_top.0),
                                bottom: convert::length_percentage(&padding.padding_bottom.0),
                            }
                        })
                    },
                )
            })
    }

    fn border(&self) -> Rect<LengthPercentage> {
        self.overrides
            .and_then(|edges| edges.border)
            .unwrap_or_else(|| {
                self.memoized(
                    |values| &values.border,
                    || {
                        self.css().map_or(fallback!(self, border), |style| {
                            let border = style.get_border();
                            Rect {
                                left: convert::border(
                                    &border.border_left_width,
                                    border.border_left_style,
                                ),
                                right: convert::border(
                                    &border.border_right_width,
                                    border.border_right_style,
                                ),
                                top: convert::border(
                                    &border.border_top_width,
                                    border.border_top_style,
                                ),
                                bottom: convert::border(
                                    &border.border_bottom_width,
                                    border.border_bottom_style,
                                ),
                            }
                        })
                    },
                )
            })
    }
}

impl BlockContainerStyle for LayoutStyleView<'_> {
    fn text_align(&self) -> TextAlign {
        self.memoized(
            |values| &values.text_align,
            || {
                use style::values::specified::TextAlignKeyword;
                self.css().map_or(fallback!(self, text_align), |style| {
                    match style.clone_text_align() {
                        TextAlignKeyword::MozLeft => TextAlign::LegacyLeft,
                        TextAlignKeyword::MozRight => TextAlign::LegacyRight,
                        TextAlignKeyword::MozCenter => TextAlign::LegacyCenter,
                        _ => TextAlign::Auto,
                    }
                })
            },
        )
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
        self.adjustments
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
        self.adjustments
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
        self.adjustments
            .and_then(|style| style.flex_direction)
            .unwrap_or_else(|| {
                self.memoized(
                    |values| &values.flex_direction,
                    || {
                        self.css().map_or(fallback!(self, flex_direction), |style| {
                            convert::flex_direction(style.get_position().flex_direction)
                        })
                    },
                )
            })
    }

    fn flex_wrap(&self) -> FlexWrap {
        self.memoized(
            |values| &values.flex_wrap,
            || {
                self.computed
                    .as_ref()
                    .map_or(fallback!(self, flex_wrap), FlexboxContainerStyle::flex_wrap)
            },
        )
    }

    fn flex_line_count(&self) -> u16 {
        self.memoized(
            |values| &values.flex_line_count,
            || {
                self.computed.as_ref().map_or(
                    fallback!(self, flex_line_count),
                    FlexboxContainerStyle::flex_line_count,
                )
            },
        )
    }

    fn gap(&self) -> Size<LengthPercentage> {
        self.memoized(
            |values| &values.gap,
            || {
                self.computed
                    .as_ref()
                    .map_or(fallback!(self, gap), FlexboxContainerStyle::gap)
            },
        )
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
        self.memoized(
            |values| &values.flex_basis,
            || {
                self.computed
                    .as_ref()
                    .map_or(fallback!(self, flex_basis), FlexboxItemStyle::flex_basis)
            },
        )
    }

    fn flex_grow(&self) -> f32 {
        self.memoized(
            |values| &values.flex_grow,
            || {
                self.computed
                    .as_ref()
                    .map_or(fallback!(self, flex_grow), FlexboxItemStyle::flex_grow)
            },
        )
    }

    fn flex_shrink(&self) -> f32 {
        self.memoized(
            |values| &values.flex_shrink,
            || {
                self.computed
                    .as_ref()
                    .map_or(fallback!(self, flex_shrink), FlexboxItemStyle::flex_shrink)
            },
        )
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
        let eager = stylo_taffy::to_taffy_style(&computed);

        let resolved = ResolvedLayoutStyle::from_stylo(ServoArc::new(computed));
        let view = resolved.numeric();
        assert_eq!(view.padding(), eager.padding);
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
    fn same_computed_style_reuses_conversions_and_keeps_box_overrides_local() {
        let computed = ComputedValues::initial_values_with_font_override(Font::initial_values());
        let mut cache = LayoutNumericConversionCache::default();
        let mut first = cache.project(computed.clone());
        let second = cache.project(computed);
        let StyleSource::Computed(_, Some(first_values)) = &first.numeric.source else {
            panic!("expected cached computed style");
        };
        let StyleSource::Computed(_, Some(second_values)) = &second.numeric.source else {
            panic!("expected cached computed style");
        };
        assert!(Rc::ptr_eq(first_values, second_values));
        assert!(second_values.padding.get().is_none());
        let original = second.numeric().padding();
        assert_eq!(second_values.padding.get().copied(), Some(original));

        let padding = Rect::ZERO.map(|_| LengthPercentage::length(7.0));
        first.numeric.set_padding(padding);
        assert_eq!(first.numeric().padding(), padding);
        assert_eq!(second.numeric().padding(), original);
    }
}
