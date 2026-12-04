use std::sync::Arc;

use moli_layout::{
    DocumentLayoutServices, PaintColor, PaintPoint,
    svg::{SvgTextLayout, SvgViewport, resolve_svg_length},
};
use moli_svg::{SvgAttributeState, SvgPropertyId, SvgValue};
use style::{
    computed_values::{direction, white_space_collapse, writing_mode},
    properties::{
        ComputedValues, generated::longhands::visibility::computed_value::T as Visibility,
    },
    values::computed::{
        AlignmentBaseline, BaselineShift, DominantBaseline, SVGOpacity, SVGPaintKind,
    },
};

use crate::{
    document_runtime::DomHandle,
    native_bridge::{PageScriptHost, element::StyleObservation},
};

use super::inline_svg_gradient::computed_svg_color;

pub(crate) fn prepare_svg_text_geometry(
    runtime: &PageScriptHost,
    handle: DomHandle,
    viewport: SvgViewport,
) -> Option<Arc<SvgTextLayout>> {
    let document = runtime.dom_host().owner_document_handle(handle)?;
    runtime.with_inline_svg_text_services(document, |services| {
        let computed = StyleObservation::new(runtime).svg_computed_values(handle)?;
        shape_inline_svg_text(runtime, handle, &computed, viewport, services?)
    })
}

pub(super) fn shape_inline_svg_text(
    runtime: &PageScriptHost,
    handle: DomHandle,
    style: &ComputedValues,
    viewport: SvgViewport,
    services: &mut DocumentLayoutServices,
) -> Option<Arc<SvgTextLayout>> {
    let dom = runtime.dom_host();
    let node = dom.element(handle)?;
    if !node.is_svg_element("text")
        || dom
            .child_handles(handle)
            .any(|child| dom.element(child).is_some())
        || style.clone_direction() != direction::T::Ltr
        || style.clone_writing_mode() != writing_mode::T::HorizontalTb
        || style.clone_white_space_collapse() != white_space_collapse::T::Collapse
        || node.attribute_ns("http://www.w3.org/XML/1998/namespace", "space") == Some("preserve")
        || !matches!(style.clone_stroke().kind, SVGPaintKind::None)
        || style.clone_alignment_baseline() != AlignmentBaseline::Baseline
        || style.clone_baseline_shift() != BaselineShift::zero()
        || !matches!(
            style.clone_dominant_baseline(),
            DominantBaseline::Auto | DominantBaseline::Alphabetic
        )
        || !style.clone_text_decoration_line().is_empty()
        || !style.clone_text_shadow().0.is_empty()
        || style.clone_display().is_none()
    {
        return None;
    }
    let element = dom.svg_element(handle)?;
    if element.raw_attribute(SvgPropertyId::Rotate).is_some()
        || element.raw_attribute(SvgPropertyId::TextLength).is_some()
    {
        return None;
    }
    let text = dom.text_content(handle)?;
    let text = Arc::<str>::from(text.split_ascii_whitespace().collect::<Vec<_>>().join(" "));
    let color = if style.clone_visibility() == Visibility::Visible {
        match (style.clone_fill().kind, style.clone_fill_opacity()) {
            (SVGPaintKind::Color(fill), SVGOpacity::Opacity(opacity)) => {
                computed_svg_color(style, fill, opacity * style.clone_opacity())
            }
            (SVGPaintKind::None, _) => PaintColor::TRANSPARENT,
            _ => return None,
        }
    } else {
        PaintColor::TRANSPARENT
    };
    let context = moli_css_parse::CssNumericContext {
        font_size_px: Some(f64::from(
            style
                .effective_zoom
                .unzoom(style.clone_font_size().computed_size().px()),
        )),
        ..Default::default()
    };
    let position = |property: SvgPropertyId| match element.base_value(property)? {
        SvgAttributeState::Missing => Some(0.0),
        SvgAttributeState::Valid(SvgValue::LengthList(lengths)) => match lengths.as_ref() {
            [] => Some(0.0),
            [length] => resolve_svg_length(
                length.value,
                length.unit,
                viewport.percentage_basis(match property {
                    SvgPropertyId::Dx => "x",
                    SvgPropertyId::Dy => "y",
                    _ => property.name().local_name,
                }),
                context,
            ),
            _ => None,
        },
        _ => None,
    };
    let x = position(SvgPropertyId::X)? + position(SvgPropertyId::Dx)?;
    let y = position(SvgPropertyId::Y)? + position(SvgPropertyId::Dy)?;
    SvgTextLayout::shape(
        services,
        text,
        style,
        color,
        PaintPoint::new(x as f32, y as f32),
    )
    .map(Arc::new)
}
