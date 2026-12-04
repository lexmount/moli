use std::{ops::Range, sync::Arc};

use moli_layout::{
    DocumentLayoutServices, LayoutRect, LayoutTransform2D, PaintColor, PaintPoint,
    svg::{SvgTextLayout, SvgTextSpan, SvgViewport, resolve_svg_length, resolve_svg_transform},
};
use moli_svg::{SvgAttributeState, SvgPropertyId, SvgValue};
use style::{
    computed_values::{direction, visibility, white_space_collapse, writing_mode},
    properties::ComputedValues,
    servo_arc::Arc as ServoArc,
    values::computed::{
        AlignmentBaseline, BaselineShift, DominantBaseline, SVGOpacity, SVGPaintKind,
    },
};

use crate::{
    document_runtime::DomHandle,
    native_bridge::{PageScriptHost, element::StyleObservation},
};

use super::inline_svg_gradient::computed_svg_color;

pub(crate) struct SvgTextGeometry {
    pub bounds: LayoutRect,
    pub advance: f32,
}

pub(crate) fn prepare_svg_text_geometry(
    runtime: &PageScriptHost,
    handle: DomHandle,
    viewport: SvgViewport,
) -> Option<SvgTextGeometry> {
    let dom = runtime.dom_host();
    let mut root = handle;
    while dom.element(root)?.is_svg_element("tspan") {
        root = dom.parent_node(root)?;
    }
    let document = dom.owner_document_handle(root)?;
    runtime.with_inline_svg_text_services(document, |services| {
        let mut reads = StyleObservation::new(runtime);
        let style = reads.svg_computed_values(root)?;
        let text = shape_inline_svg_text(&mut reads, root, &style, viewport, services?)?;
        if root == handle {
            Some(SvgTextGeometry {
                bounds: text.layout.bounds(),
                advance: text.layout.advance(),
            })
        } else {
            let (_, range) = text.ranges.iter().find(|(node, _)| *node == handle)?;
            let (bounds, advance) = text.layout.metrics_for_range(range.clone())?;
            Some(SvgTextGeometry { bounds, advance })
        }
    })
}

pub(super) struct NativeSvgText {
    pub layout: Arc<SvgTextLayout>,
    pub ranges: Vec<(DomHandle, Range<usize>)>,
}

pub(super) fn shape_inline_svg_text(
    reads: &mut StyleObservation<'_>,
    root: DomHandle,
    style: &ServoArc<ComputedValues>,
    viewport: SvgViewport,
    services: &mut DocumentLayoutServices,
) -> Option<NativeSvgText> {
    let dom = reads.runtime().dom_host();
    let node = dom.element(root)?;
    if !node.is_svg_element("text") {
        return None;
    }
    let element = dom.svg_element(root)?;
    if element.raw_attribute(SvgPropertyId::Rotate).is_some()
        || element.raw_attribute(SvgPropertyId::TextLength).is_some()
    {
        return None;
    }
    let color = text_fill(style, style.clone_opacity())?;
    let mut input = SvgTextInput::default();
    let context = TextCollectionContext {
        viewport,
        opacity: style.clone_opacity(),
    };
    input.collect(reads, root, style, color, context, 0)?;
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
    let layout = SvgTextLayout::shape(
        services,
        Arc::from(input.text),
        style,
        &input.spans,
        PaintPoint::new(x as f32, y as f32),
        !input.ranges.is_empty(),
    )?;
    Some(NativeSvgText {
        layout: Arc::new(layout),
        ranges: input.ranges,
    })
}

#[derive(Clone, Copy)]
struct TextCollectionContext {
    viewport: SvgViewport,
    opacity: f32,
}

#[derive(Default)]
struct SvgTextInput {
    text: String,
    space_before_next_char: bool,
    spans: Vec<SvgTextSpan>,
    ranges: Vec<(DomHandle, Range<usize>)>,
}

impl SvgTextInput {
    fn collect(
        &mut self,
        reads: &mut StyleObservation<'_>,
        node: DomHandle,
        style: &ServoArc<ComputedValues>,
        color: PaintColor,
        context: TextCollectionContext,
        depth: usize,
    ) -> Option<()> {
        if depth >= 128 || !text_style_supported(reads.runtime(), node, style) {
            return None;
        }
        let dom = reads.runtime().dom_host();
        let start = self.text.len();
        for child in dom.child_handles(node) {
            let content = dom.node(child)?;
            if content.is_text() || content.is_cdata_section() {
                self.push_text(content.data_value()?, style, color);
            } else if let Some(tag) = content.as_element() {
                if tag.is_svg_element("title") || tag.is_svg_element("desc") {
                    continue;
                }
                if !tag.is_svg_element("tspan") {
                    return None;
                }
                let span_style = reads.svg_computed_values(child)?;
                if span_style.clone_display().is_none() {
                    continue;
                }
                let span = dom.svg_element(child)?;
                if span_style.clone_opacity() != 1.0
                    || !span_style.clone_filter().0.is_empty()
                    || !matches!(
                        span_style.clone_clip_path(),
                        style::values::computed::basic_shape::ClipPath::None
                    )
                    || super::inline_svg::has_mask(&span_style)
                    || super::inline_svg::svg_filter_attribute(reads.runtime(), child, &span_style)
                        .is_some()
                    || resolve_svg_transform(&span_style, context.viewport, || None)?
                        != LayoutTransform2D::IDENTITY
                    || [
                        SvgPropertyId::X,
                        SvgPropertyId::Y,
                        SvgPropertyId::Dx,
                        SvgPropertyId::Dy,
                        SvgPropertyId::Rotate,
                        SvgPropertyId::TextLength,
                    ]
                    .into_iter()
                    .any(|property| span.raw_attribute(property).is_some())
                {
                    return None;
                }
                let fill = text_fill(&span_style, context.opacity)?;
                self.collect(reads, child, &span_style, fill, context, depth + 1)?;
            }
        }
        if depth != 0 && start != self.text.len() {
            self.ranges.push((node, start..self.text.len()));
        }
        Some(())
    }

    fn push_text(&mut self, value: &str, style: &ServoArc<ComputedValues>, color: PaintColor) {
        let start = self.text.len();
        for character in value.chars() {
            if character.is_ascii_whitespace() {
                self.space_before_next_char = !self.text.is_empty();
            } else {
                if std::mem::take(&mut self.space_before_next_char) {
                    self.text.push(' ');
                }
                self.text.push(character);
            }
        }
        if start != self.text.len() {
            self.spans.push(SvgTextSpan {
                range: start..self.text.len(),
                style: style.clone(),
                color,
            });
        }
    }
}

fn text_style_supported(runtime: &PageScriptHost, node: DomHandle, style: &ComputedValues) -> bool {
    let Some(node) = runtime.dom_host().element(node) else {
        return false;
    };
    style.clone_direction() == direction::T::Ltr
        && style.clone_writing_mode() == writing_mode::T::HorizontalTb
        && style.clone_white_space_collapse() == white_space_collapse::T::Collapse
        && node.attribute_ns("http://www.w3.org/XML/1998/namespace", "space") != Some("preserve")
        && matches!(style.clone_stroke().kind, SVGPaintKind::None)
        && style.clone_alignment_baseline() == AlignmentBaseline::Baseline
        && style.clone_baseline_shift() == BaselineShift::zero()
        && matches!(
            style.clone_dominant_baseline(),
            DominantBaseline::Auto | DominantBaseline::Alphabetic
        )
        && style.clone_text_decoration_line().is_empty()
        && style.clone_text_shadow().0.is_empty()
        && !style.clone_display().is_none()
}

fn text_fill(style: &ComputedValues, opacity: f32) -> Option<PaintColor> {
    if style.clone_visibility() != visibility::T::Visible {
        return Some(PaintColor::TRANSPARENT);
    }
    match (style.clone_fill().kind, style.clone_fill_opacity()) {
        (SVGPaintKind::Color(fill), SVGOpacity::Opacity(fill_opacity)) => {
            Some(computed_svg_color(style, fill, fill_opacity * opacity))
        }
        (SVGPaintKind::None, _) => Some(PaintColor::TRANSPARENT),
        _ => None,
    }
}
