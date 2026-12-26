//! Range inputs, progress bars and meters. The native look follows
//! `NativeThemeBase::PaintSliderTrack`, `PaintSliderThumb` and
//! `PaintProgressBar` of Chromium and its style sheet for meters.

use style::{
    computed_value_flags::ComputedValueFlags, properties::ComputedValues,
    values::computed::Appearance,
};

use super::{form_controls::author_accent_color, geometry::canonical_shape};
use crate::{
    LayoutBox, LayoutFormControlKind, LayoutGauge, LayoutGaugeRegion, LayoutRect,
    LayoutTransform2D, PaintBorderColors, PaintBorderStyle, PaintBorderStyles, PaintBrush,
    PaintColor, PaintCornerRadii, PaintCornerRadius, PaintEdgeSizes, PaintFillRule, PaintFragment,
    PaintShape, PaintSnapshot,
    style::{InlineDirection, ResolvedLayoutStyle},
};

const TRACK_THICKNESS: f32 = 8.0;
const THUMB_THICKNESS: f32 = 16.0;

pub(super) fn project_gauge_control<N>(
    layout_box: &LayoutBox<N>,
    kind: LayoutFormControlKind,
    border_box: LayoutRect,
    content_box: LayoutRect,
    transform: LayoutTransform2D,
    snapshot: &mut PaintSnapshot,
) {
    let style = &layout_box.style;
    let data = layout_box
        .element_semantics()
        .and_then(|semantics| semantics.metadata.form_control.as_ref());
    let Some(gauge) = data.and_then(|data| data.gauge) else {
        return;
    };
    let is_disabled = data.is_some_and(|data| data.disabled);

    let computed = style.stylo_computed_values().map(|style| &**style);
    let has_appearance =
        computed.is_none_or(|style| style.get_box().clone_appearance() != Appearance::None);
    // A background or border of the page takes the native look away.
    let is_native = has_appearance
        && !computed.is_some_and(|style| {
            style
                .flags
                .contains(ComputedValueFlags::HAS_AUTHOR_SPECIFIED_BORDER_BACKGROUND)
        });

    let mut painter = GaugePainter {
        axis: GaugeAxis::new(style),
        zoom: style.effective_zoom(),
        transform,
        snapshot,
    };
    match kind {
        LayoutFormControlKind::Progress if is_native => {
            painter.native_progress_bar(border_box, gauge, &GaugeColors::new(computed, false));
        }
        LayoutFormControlKind::Progress => painter.plain_progress_bar(content_box, gauge),
        LayoutFormControlKind::Meter if is_native => {
            painter.native_meter(content_box, gauge, uses_dark_scheme(computed));
        }
        LayoutFormControlKind::Meter => painter.plain_meter(content_box, gauge),
        _ => {
            let colors = GaugeColors::new(computed, is_disabled);
            if has_appearance {
                painter.slider_track(border_box, content_box, gauge, &colors);
            }
            painter.slider_thumb(content_box, gauge, colors.value);
        }
    }
}

struct GaugeColors {
    fill: PaintColor,
    border: PaintColor,
    value: PaintColor,
}

impl GaugeColors {
    fn new(style: Option<&ComputedValues>, is_disabled: bool) -> Self {
        let is_dark = uses_dark_scheme(style);
        if is_disabled {
            return Self::disabled(is_dark);
        }

        let own = Self::enabled(is_dark);
        let Some(accent) = style.and_then(|style| author_accent_color(style, is_dark)) else {
            return own;
        };
        // Blink switches the scheme only if the bar behind the value lacks
        // contrast and the other scheme improves it.
        let other = Self::enabled(!is_dark);
        let contrast = accent.contrast_ratio(own.fill);
        let is_other_better = contrast < 3.0 && accent.contrast_ratio(other.fill) > contrast;
        let scheme = if is_other_better { other } else { own };
        Self {
            value: accent,
            ..scheme
        }
    }

    fn enabled(is_dark: bool) -> Self {
        if is_dark {
            Self {
                fill: rgba(0x3B3B3BFF),
                border: rgba(0x858585FF),
                value: rgba(0x99C8FFFF),
            }
        } else {
            Self {
                fill: rgba(0xEFEFEFFF),
                border: rgba(0x76767680),
                value: rgba(0x0075FFFF),
            }
        }
    }

    fn disabled(is_dark: bool) -> Self {
        if is_dark {
            Self {
                fill: rgba(0x363636FF),
                border: rgba(0x626262FF),
                value: rgba(0x757575FF),
            }
        } else {
            Self {
                fill: rgba(0xEFEFEF4D),
                border: rgba(0x7676764D),
                value: rgba(0xCBCBCBFF),
            }
        }
    }
}

fn uses_dark_scheme(style: Option<&ComputedValues>) -> bool {
    style.is_some_and(|style| {
        style
            .flags
            .contains(ComputedValueFlags::USES_DARK_COLOR_SCHEME)
    })
}

fn rgba(value: u32) -> PaintColor {
    let [red, green, blue, alpha] = value
        .to_be_bytes()
        .map(|channel| f32::from(channel) / 255.0);
    PaintColor::new(red, green, blue, alpha)
}

/// The direction in which the value of a gauge grows.
#[derive(Clone, Copy)]
struct GaugeAxis {
    is_vertical: bool,
    is_reversed: bool,
}

impl GaugeAxis {
    fn new(style: &ResolvedLayoutStyle) -> Self {
        Self {
            is_vertical: !style.uses_horizontal_writing_mode(),
            is_reversed: style.direction() == InlineDirection::Rtl,
        }
    }

    fn length(self, rect: LayoutRect) -> f32 {
        if self.is_vertical {
            rect.height
        } else {
            rect.width
        }
    }

    fn thickness(self, rect: LayoutRect) -> f32 {
        if self.is_vertical {
            rect.width
        } else {
            rect.height
        }
    }

    /// A bar along the middle of a rectangle.
    fn bar(self, rect: LayoutRect, thickness: f32) -> LayoutRect {
        let offset = (self.thickness(rect) - thickness) / 2.0;
        if self.is_vertical {
            LayoutRect::new(rect.x + offset, rect.y, thickness, rect.height)
        } else {
            LayoutRect::new(rect.x, rect.y + offset, rect.width, thickness)
        }
    }

    /// The part of a bar at a distance from its smallest value.
    fn part(self, bar: LayoutRect, distance: f32, length: f32) -> LayoutRect {
        let offset = if self.is_reversed {
            self.length(bar) - distance - length
        } else {
            distance
        };
        if self.is_vertical {
            LayoutRect::new(bar.x, bar.y + offset, bar.width, length)
        } else {
            LayoutRect::new(bar.x + offset, bar.y, length, bar.height)
        }
    }

    /// How far the center of a part is from the smallest value of a bar.
    fn distance_to_center(self, bar: LayoutRect, part: LayoutRect) -> f32 {
        let start = if self.is_vertical {
            part.y - bar.y
        } else {
            part.x - bar.x
        };
        let distance = start + self.length(part) / 2.0;

        if self.is_reversed {
            self.length(bar) - distance
        } else {
            distance
        }
    }
}

struct GaugePainter<'a> {
    axis: GaugeAxis,
    zoom: f32,
    transform: LayoutTransform2D,
    snapshot: &'a mut PaintSnapshot,
}

impl GaugePainter<'_> {
    fn slider_track(
        &mut self,
        border_box: LayoutRect,
        content_box: LayoutRect,
        gauge: LayoutGauge,
        colors: &GaugeColors,
    ) {
        let axis = self.axis;
        let thickness = (TRACK_THICKNESS * self.zoom).min(axis.thickness(border_box));
        let bar = axis.bar(border_box, thickness);
        let length = (axis.length(bar) - 2.0 * self.zoom).max(0.0);
        let track = axis.part(bar, self.zoom, length);

        // The value ends under the thumb.
        let value_length = axis.distance_to_center(track, self.thumb(content_box, gauge));
        self.native_bar(track, value_length, colors);
    }

    fn slider_thumb(&mut self, content_box: LayoutRect, gauge: LayoutGauge, color: PaintColor) {
        let circle = inset(self.thumb(content_box, gauge), self.zoom / 2.0);
        self.fill(with_round_ends(circle), color);
    }

    fn thumb(&self, content_box: LayoutRect, gauge: LayoutGauge) -> LayoutRect {
        let size = THUMB_THICKNESS * self.zoom;
        let room = (self.axis.length(content_box) - size).max(0.0);
        let bar = self.axis.bar(content_box, size);
        self.axis.part(bar, gauge.fraction() * room, size)
    }

    /// A bar without a value looks as at the start of Chromium's animation.
    fn native_progress_bar(&mut self, rect: LayoutRect, gauge: LayoutGauge, colors: &GaugeColors) {
        const INDETERMINATE_FRACTION: f32 = 0.2;

        let bar = self.axis.bar(rect, self.axis.thickness(rect) / 2.0);
        let fraction = match gauge.position {
            Some(_) => gauge.fraction(),
            None => INDETERMINATE_FRACTION,
        };
        self.native_bar(bar, fraction * self.axis.length(bar), colors);
    }

    /// The colors of Blink's style sheet for the parts of a progress bar.
    fn plain_progress_bar(&mut self, rect: LayoutRect, gauge: LayoutGauge) {
        self.plain_bar(rect, gauge, rgba(0x808080FF), rgba(0x008000FF));
    }

    fn native_meter(&mut self, rect: LayoutRect, gauge: LayoutGauge, is_dark: bool) {
        let (light, dark) = match gauge.region {
            LayoutGaugeRegion::Optimum => (0x107C10FF, 0x74B374FF),
            LayoutGaugeRegion::Suboptimum => (0xFFB900FF, 0xF2C812FF),
            LayoutGaugeRegion::EvenLessGood => (0xD83B01FF, 0xE98F6DFF),
        };
        let (fill, border, value_color) = if is_dark {
            (0x3B3B3BFF, 0x858585FF, dark)
        } else {
            (0xEFEFEFFF, 0x7676764D, light)
        };
        let bar = self.axis.bar(rect, self.axis.thickness(rect) / 2.0);
        // The value lies inside the border.
        let inner = inset(bar, self.zoom);
        let value = self
            .axis
            .part(inner, 0.0, gauge.fraction() * self.axis.length(inner));

        self.fill(with_round_ends(bar), rgba(fill));
        self.fill_clipped(with_round_ends(inner), value, rgba(value_color));
        self.border(bar, rgba(border));
    }

    /// Chromium shades these colors.
    fn plain_meter(&mut self, rect: LayoutRect, gauge: LayoutGauge) {
        let value_color = match gauge.region {
            LayoutGaugeRegion::Optimum => 0x77AA33FF,
            LayoutGaugeRegion::Suboptimum => 0xDDBB33FF,
            LayoutGaugeRegion::EvenLessGood => 0xDD4444FF,
        };
        let bar = self.axis.bar(rect, self.axis.thickness(rect) / 2.0);
        self.plain_bar(bar, gauge, rgba(0xCCCCCCFF), rgba(value_color));
    }

    fn native_bar(&mut self, bar: LayoutRect, value_length: f32, colors: &GaugeColors) {
        let value = self.axis.part(bar, 0.0, value_length);

        self.fill(with_round_ends(bar), colors.fill);
        self.fill_clipped(with_round_ends(bar), value, colors.value);
        self.border(bar, colors.border);
    }

    fn plain_bar(
        &mut self,
        bar: LayoutRect,
        gauge: LayoutGauge,
        color: PaintColor,
        value_color: PaintColor,
    ) {
        let value_length = gauge.fraction() * self.axis.length(bar);
        let value = self.axis.part(bar, 0.0, value_length);

        self.fill(PaintShape::Rect(bar), color);
        self.fill(PaintShape::Rect(value), value_color);
    }

    fn fill_clipped(&mut self, clip: PaintShape, rect: LayoutRect, color: PaintColor) {
        self.snapshot.push_fragment(PaintFragment::PushClip {
            shape: clip,
            transform: self.transform,
        });
        self.fill(PaintShape::Rect(rect), color);
        self.snapshot.push_fragment(PaintFragment::PopLayer);
    }

    fn fill(&mut self, shape: PaintShape, color: PaintColor) {
        self.snapshot.push_fragment(PaintFragment::Fill {
            fill_rule: PaintFillRule::NonZero,
            shape,
            brush: PaintBrush::Solid(color),
            transform: self.transform,
        });
    }

    fn border(&mut self, rect: LayoutRect, color: PaintColor) {
        self.snapshot.push_fragment(PaintFragment::Border {
            fallback_for: None,
            rect,
            widths: PaintEdgeSizes::new(self.zoom, self.zoom, self.zoom, self.zoom),
            colors: PaintBorderColors::all(color),
            styles: PaintBorderStyles::all(PaintBorderStyle::Solid),
            radii: round_ends(rect),
            transform: self.transform,
        });
    }
}

fn inset(rect: LayoutRect, distance: f32) -> LayoutRect {
    LayoutRect::new(
        rect.x + distance,
        rect.y + distance,
        (rect.width - 2.0 * distance).max(0.0),
        (rect.height - 2.0 * distance).max(0.0),
    )
}

fn round_ends(bar: LayoutRect) -> PaintCornerRadii {
    let radius = bar.width.min(bar.height) / 2.0;
    PaintCornerRadii::all(PaintCornerRadius::new(radius, radius))
}

fn with_round_ends(bar: LayoutRect) -> PaintShape {
    canonical_shape(bar, round_ends(bar))
}
