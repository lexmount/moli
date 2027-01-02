//! Native checkbox and radio painting. Use the same resolved color scheme as
//! CSS system colors, including nested elements with their own color-scheme.

use std::{fmt::Debug, hash::Hash};

use style::{
    properties::ComputedValues,
    values::{computed::Appearance, generics::color::ColorOrAuto},
};

use super::{
    composite_canvas_background, gauge_controls::project_gauge_control, geometry::canonical_shape,
};
use crate::{
    LayoutBox, LayoutElementCategory, LayoutFormControlKind, LayoutInputControlKind, LayoutRect,
    LayoutTransform2D, PaintBrush, PaintColor, PaintCornerRadii, PaintFragment, PaintLineCap,
    PaintLineJoin, PaintPath, PaintPathElement, PaintShape, PaintSnapshot, PaintStroke,
    style::absolute_paint_color,
};

pub(super) fn project_form_control_appearance<N>(
    layout_box: &LayoutBox<N>,
    rect: LayoutRect,
    content_box: LayoutRect,
    transform: LayoutTransform2D,
    snapshot: &mut PaintSnapshot,
) where
    N: Copy + Debug + Eq + Hash,
{
    let Some(semantics) = layout_box.element_semantics() else {
        return;
    };
    let LayoutElementCategory::FormControl(kind) = semantics.category else {
        return;
    };
    if !semantics.is_replaced() || rect.width <= 0.0 || rect.height <= 0.0 {
        return;
    }
    if matches!(
        kind,
        LayoutFormControlKind::Input(LayoutInputControlKind::Range)
            | LayoutFormControlKind::Progress
            | LayoutFormControlKind::Meter
    ) {
        project_gauge_control(layout_box, kind, rect, content_box, transform, snapshot);
        return;
    }
    let LayoutFormControlKind::Input(
        control @ (LayoutInputControlKind::Checkbox | LayoutInputControlKind::Radio),
    ) = kind
    else {
        return;
    };
    let computed = layout_box.style.stylo_computed_values();
    if computed.is_some_and(|style| style.get_box().clone_appearance() == Appearance::None) {
        return;
    }
    let data = semantics.metadata.form_control.as_ref();
    let disabled = data.is_some_and(|control| control.disabled);
    let checked = data.is_some_and(|control| control.checked);
    let dark = super::uses_dark_scheme(&layout_box.style);
    let gray = |value: u8| {
        let v = f32::from(value) / 255.0;
        PaintColor::new(v, v, v, 1.0)
    };
    // Chromium web-native control colors. The text color only participates
    // when an author explicitly selects currentColor as the accent.
    let dark_surface = gray(59);
    let (mut surface, border, mut accent) = match (dark, disabled) {
        (false, false) => (
            PaintColor::WHITE,
            gray(118),
            PaintColor::new(0.0, 117.0 / 255.0, 1.0, 1.0),
        ),
        (false, true) => (gray(248), gray(209), gray(209)),
        (true, false) => (
            dark_surface,
            gray(133),
            PaintColor::new(153.0 / 255.0, 200.0 / 255.0, 1.0, 1.0),
        ),
        (true, true) => (dark_surface, gray(98), gray(117)),
    };
    if checked
        && !disabled
        && let Some(style) = computed
        && let Some(author_accent) = author_accent_color(style, dark)
    {
        accent = author_accent;
        // Blink switches schemes for the checkmark or the radio's inner ring
        // only if the current scheme lacks contrast and the other improves it.
        let contrast = accent.contrast_ratio(surface);
        let alternate = if dark {
            PaintColor::WHITE
        } else {
            dark_surface
        };
        if contrast < 3.0 && accent.contrast_ratio(alternate) > contrast {
            surface = alternate;
        }
    }

    let size = rect.width.min(rect.height);
    let x = rect.x + (rect.width - size) / 2.0;
    let y = rect.y + (rect.height - size) / 2.0;
    let mut fill = |shape, color| {
        snapshot.push_fragment(PaintFragment::Fill {
            fill_rule: crate::PaintFillRule::NonZero,
            shape,
            brush: PaintBrush::Solid(color),
            transform,
        });
    };
    let outer = if checked { accent } else { border };
    // The box already includes CSS zoom. Only fixed native lengths need scaling.
    let zoom = layout_box.style.effective_zoom();
    // At most two CSS pixels leave no room inside the one-pixel border.
    if size <= 2.0 * zoom {
        fill(PaintShape::Rect(LayoutRect::new(x, y, size, size)), outer);
        return;
    }
    let radio = control == LayoutInputControlKind::Radio;
    let radius = if radio {
        size / 2.0
    } else {
        (2.0 * zoom).min(size / 2.0)
    };
    let shape = |inset: f32| {
        let side = size - 2.0 * inset;
        let r = (radius - inset).max(0.0);
        canonical_shape(
            LayoutRect::new(x + inset, y + inset, side, side),
            PaintCornerRadii::all(crate::PaintCornerRadius::new(r, r)),
        )
    };
    // Keep the entire border inside the control's content box.
    fill(shape(0.0), outer);
    if !checked || radio {
        fill(shape(zoom), surface);
        if checked {
            fill(shape(size * 0.2), accent);
        }
        return;
    }

    // The checkmark scales with the square, independently of the font size.
    let point = |u, v| crate::LayoutPoint::new(x + size * u, y + size * v);
    snapshot.push_fragment(PaintFragment::Stroke(PaintStroke {
        path: PaintPath {
            elements: vec![
                PaintPathElement::MoveTo(point(0.2, 0.5)),
                PaintPathElement::LineTo(point(0.4, 0.7)),
                PaintPathElement::LineTo(point(0.8, 0.2)),
            ],
            bounds: rect,
        },
        color: surface,
        width: size * 0.16,
        join: PaintLineJoin::Miter,
        start_cap: PaintLineCap::Butt,
        end_cap: PaintLineCap::Butt,
        miter_limit: 4.0,
        dash_pattern: Vec::new(),
        dash_offset: 0.0,
        transform,
    }));
}

/// `accent-color` as Chromium uses it for a native control.
pub(super) fn author_accent_color(style: &ComputedValues, dark: bool) -> Option<PaintColor> {
    let ColorOrAuto::Color(color) = style.clone_accent_color() else {
        return None;
    };
    let accent = absolute_paint_color(color.resolve_to_absolute(&style.clone_color()));
    if accent.alpha >= 1.0 {
        return Some(accent);
    }

    // Use the CSS Canvas of this control's used scheme, even on colored pages.
    // Chromium composites with 8-bit alpha before choosing the mark color.
    Some(composite_canvas_background(
        PaintColor::new(
            accent.red.clamp(0.0, 1.0),
            accent.green.clamp(0.0, 1.0),
            accent.blue.clamp(0.0, 1.0),
            (accent.alpha * 255.0).round() / 255.0,
        ),
        super::system_canvas_color(dark),
    ))
}
