use std::{ops::Range, sync::Arc};

use moli_layout::{
    DocumentLayoutServices, LayoutRect, LayoutTransform2D, PaintColor, PaintPoint, PaintTextStroke,
    svg::{
        SvgTextLayout, SvgTextPath, SvgTextSpan, SvgViewport, resolve_svg_length,
        resolve_svg_transform, svg_stroke_width,
    },
};
use moli_svg::{SvgAttributeState, SvgPropertyId, SvgValue};
use style::{
    computed_values::{direction, visibility, white_space_collapse, writing_mode},
    properties::ComputedValues,
    servo_arc::Arc as ServoArc,
    values::computed::{
        AlignmentBaseline, BaselineShift, DominantBaseline, SVGOpacity, SVGPaint, SVGPaintKind,
    },
};

use crate::{
    document_runtime::DomHandle,
    native_bridge::{PageScriptHost, element::StyleObservation},
};

use super::inline_svg_gradient::{computed_svg_color, svg_href_target};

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
    while dom
        .element(root)
        .is_some_and(|tag| tag.is_svg_element("tspan") || tag.is_svg_element("textPath"))
    {
        root = dom.parent_node(root)?;
    }
    let document = dom.owner_document_handle(root)?;
    runtime.with_inline_svg_text_services(document, |services| {
        let mut reads = StyleObservation::new(runtime);
        let style = reads.svg_computed_values(root)?;
        let text = shape_inline_svg_text(
            &mut reads,
            root,
            &style,
            viewport,
            services?,
            SvgTextPaintIntent::Geometry,
        )?;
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
    pub fill_server: Option<SVGPaint>,
}

#[derive(Clone, Copy)]
pub(super) enum SvgTextPaintIntent {
    Paint,
    Geometry,
    Clip,
}

#[derive(Clone)]
enum SvgTextPaintMode {
    Paint,
    FillMask(SVGPaint),
    Mask,
}

pub(super) fn shape_inline_svg_text(
    reads: &mut StyleObservation<'_>,
    root: DomHandle,
    style: &ServoArc<ComputedValues>,
    viewport: SvgViewport,
    services: &mut DocumentLayoutServices,
    intent: SvgTextPaintIntent,
) -> Option<NativeSvgText> {
    let dom = reads.runtime().dom_host();
    let node = dom.element(root)?;
    if !node.is_svg_element("text") {
        return None;
    }
    let element = dom.svg_element(root)?;
    let rotation = match element.base_value(SvgPropertyId::Rotate)? {
        SvgAttributeState::Missing => None,
        SvgAttributeState::Valid(SvgValue::NumberList(degrees)) => Some(degrees),
        _ => return None,
    };
    let desired_length = match element.base_value(SvgPropertyId::TextLength)? {
        SvgAttributeState::Missing => None,
        SvgAttributeState::Valid(SvgValue::Length(length)) => Some(length),
        _ => return None,
    };
    if rotation.is_some() && desired_length.is_some() {
        return None;
    }
    let text_path = dom.child_handles(root).find(|&node| {
        dom.element(node)
            .is_some_and(|tag| tag.is_svg_element("textPath"))
    });
    let mut input = SvgTextInput::default();
    let mode_for_style = |style: &ComputedValues| match intent {
        SvgTextPaintIntent::Geometry | SvgTextPaintIntent::Clip => SvgTextPaintMode::Mask,
        SvgTextPaintIntent::Paint => {
            let fill = style.clone_fill();
            if matches!(fill.kind, SVGPaintKind::PaintServer(_)) {
                SvgTextPaintMode::FillMask(fill)
            } else {
                SvgTextPaintMode::Paint
            }
        }
    };
    let (shape_style, path_placement, mode) = if let Some(path) = text_path {
        if rotation.is_some()
            || desired_length.is_some()
            || !text_style_supported(reads.runtime(), root, style)
            || dom
                .child_handles(root)
                .filter(|&node| node != path)
                .any(|node| {
                    let Some(node) = dom.node(node) else {
                        return true;
                    };
                    if let Some(tag) = node.as_element() {
                        !tag.is_svg_element("title") && !tag.is_svg_element("desc")
                    } else {
                        node.data_value()
                            .is_some_and(|text| node.is_text() && !text.trim().is_empty())
                    }
                })
        {
            return None;
        }
        let path_style = reads.svg_computed_values(path)?;
        let placement = svg_text_path(reads, path, &path_style, viewport)?;
        let mode = mode_for_style(&path_style);
        input.collect(reads, path, &path_style, &mode, viewport, 1)?;
        (path_style, Some(placement), mode)
    } else {
        let mode = mode_for_style(style);
        input.collect(reads, root, style, &mode, viewport, 0)?;
        (style.clone(), None, mode)
    };
    let context = moli_css_parse::CssNumericContext {
        font_size_px: Some(f64::from(
            style
                .effective_zoom
                .unzoom(style.clone_font_size().computed_size().px()),
        )),
        ..Default::default()
    };
    let coordinates = |property: SvgPropertyId| -> Option<smallvec::SmallVec<[f32; 1]>> {
        match element.base_value(property)? {
            SvgAttributeState::Missing => Some(smallvec::SmallVec::new()),
            SvgAttributeState::Valid(SvgValue::LengthList(values)) => values
                .iter()
                .map(|length| {
                    let basis = viewport.percentage_basis(match property {
                        SvgPropertyId::Dx => "x",
                        SvgPropertyId::Dy => "y",
                        _ => property.name().local_name,
                    });
                    let value =
                        resolve_svg_length(length.value, length.unit, basis, context)? as f32;
                    value.is_finite().then_some(value)
                })
                .collect(),
            _ => None,
        }
    };
    let xs = coordinates(SvgPropertyId::X)?;
    let ys = coordinates(SvgPropertyId::Y)?;
    let dxs = coordinates(SvgPropertyId::Dx)?;
    let dys = coordinates(SvgPropertyId::Dy)?;
    let multi = [xs.len(), ys.len(), dxs.len(), dys.len()]
        .into_iter()
        .any(|len| len > 1);
    if multi && (path_placement.is_some() || desired_length.is_some()) {
        return None;
    }
    let first = |coordinates: &[f32]| coordinates.first().copied().unwrap_or_default();
    let x = first(&xs) + first(&dxs);
    let y = if path_placement.is_none() {
        first(&ys)
    } else {
        0.0
    } + first(&dys);
    let mut layout = SvgTextLayout::shape(
        services,
        Arc::from(input.text),
        &shape_style,
        &input.spans,
        PaintPoint::new(x, y),
        !input.ranges.is_empty() || rotation.is_some() || desired_length.is_some() || multi,
    )?;
    if multi {
        layout.position_glyphs(&xs, &ys, &dxs, &dys, y, &shape_style);
    }
    if let Some((path, offset)) = path_placement {
        layout.place_on_path(&path, offset);
    } else if let Some(length) = desired_length {
        let length = resolve_svg_length(
            length.value,
            length.unit,
            viewport.percentage_basis("width"),
            context,
        )?;
        let stretch = match node.attribute_ns("", "lengthAdjust") {
            None | Some("spacing") => false,
            Some("spacingAndGlyphs") => true,
            _ => return None,
        };
        layout.adjust_length(length as f32, stretch, x, &shape_style);
    } else if let Some(rotation) = rotation {
        layout.rotate_glyphs(&rotation);
    }
    Some(NativeSvgText {
        layout: Arc::new(layout),
        ranges: input.ranges,
        fill_server: match mode {
            SvgTextPaintMode::FillMask(paint) => Some(paint),
            _ => None,
        },
    })
}

fn svg_text_path(
    reads: &mut StyleObservation<'_>,
    handle: DomHandle,
    computed: &ComputedValues,
    viewport: SvgViewport,
) -> Option<(SvgTextPath, f64)> {
    let runtime = reads.runtime();
    let dom = runtime.dom_host();
    let tag = dom.element(handle)?;
    if tag
        .attribute_ns("", "method")
        .is_some_and(|value| value != "align")
        || tag
            .attribute_ns("", "side")
            .is_some_and(|value| value != "left")
        || tag.attribute_ns("", "textLength").is_some()
        || computed.clone_opacity() != 1.0
        || !computed.clone_filter().0.is_empty()
        || super::inline_svg::has_mask(computed)
        || super::inline_svg::svg_filter_attribute(runtime, handle, computed).is_some()
        || !matches!(
            computed.clone_clip_path(),
            style::values::computed::basic_shape::ClipPath::None
        )
        || resolve_svg_transform(computed, viewport, || None)? != LayoutTransform2D::IDENTITY
    {
        return None;
    }
    let mut path_length = None;
    let geometry = if let Some(data) = tag.attribute_ns("", "path") {
        moli_svg::parse_path_data(data)
    } else {
        let target = svg_href_target(dom, handle, tag.svg_href()?)?;
        let element = dom.svg_element(target)?.as_geometry()?;
        let style = reads.svg_computed_values(target)?;
        let geometry = crate::context_bootstrap::svg_runtime::svg_geometry_for_viewport(
            runtime,
            target,
            Some(&style),
            viewport,
        )?;
        let transform = resolve_svg_transform(&style, viewport, || {
            moli_svg::bounding_box_for_element(&geometry)
        })?;
        let mut path = moli_svg::geometry_path(&geometry)?;
        path.apply_affine(kurbo::Affine::new(transform.coefficients));
        path_length = element.path_length();
        path
    };
    let path = SvgTextPath::new(&geometry)?;
    let offset = match dom
        .svg_element(handle)?
        .base_value(SvgPropertyId::StartOffset)?
    {
        SvgAttributeState::Missing => 0.0,
        SvgAttributeState::Valid(SvgValue::Length(length)) => {
            let numeric = moli_css_parse::CssNumericContext {
                font_size_px: Some(f64::from(
                    computed
                        .effective_zoom
                        .unzoom(computed.clone_font_size().computed_size().px()),
                )),
                ..Default::default()
            };
            let value = resolve_svg_length(length.value, length.unit, path.length(), numeric)?;
            if let Some(path_length) =
                path_length.filter(|_| length.unit != moli_svg::SvgLengthUnit::Percentage)
            {
                value * path.length() / path_length
            } else {
                value
            }
        }
        _ => return None,
    };
    Some((path, offset))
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
        mode: &SvgTextPaintMode,
        viewport: SvgViewport,
        depth: usize,
    ) -> Option<()> {
        if depth >= 128 || !text_style_supported(reads.runtime(), node, style) {
            return None;
        }
        let dom = reads.runtime().dom_host();
        let start = self.text.len();
        let paint = text_paint(style, viewport, mode)?;
        for child in dom.child_handles(node) {
            let content = dom.node(child)?;
            if content.is_text() || content.is_cdata_section() {
                self.push_text(content.data_value()?, style, paint);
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
                    || resolve_svg_transform(&span_style, viewport, || None)?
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
                self.collect(reads, child, &span_style, mode, viewport, depth + 1)?;
            }
        }
        if depth != 0 && start != self.text.len() {
            self.ranges.push((node, start..self.text.len()));
        }
        Some(())
    }

    fn push_text(&mut self, value: &str, style: &ServoArc<ComputedValues>, paint: TextPaint) {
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
                color: paint.fill,
                stroke: paint.stroke,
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

#[derive(Clone, Copy)]
struct TextPaint {
    fill: PaintColor,
    stroke: Option<PaintTextStroke>,
}

fn text_paint(
    style: &ComputedValues,
    viewport: SvgViewport,
    mode: &SvgTextPaintMode,
) -> Option<TextPaint> {
    use style::computed_values::stroke_linejoin;
    use style::values::computed::SVGStrokeDashArray;
    use style::values::specified::svg::PaintOrder;
    if style.clone_visibility() != visibility::T::Visible {
        return Some(TextPaint {
            fill: PaintColor::TRANSPARENT,
            stroke: None,
        });
    }
    match mode {
        SvgTextPaintMode::Mask => {
            return Some(TextPaint {
                fill: PaintColor::new(1.0, 1.0, 1.0, 1.0),
                stroke: None,
            });
        }
        SvgTextPaintMode::FillMask(expected) => {
            if style.clone_fill() != *expected
                || !matches!(style.clone_stroke().kind, SVGPaintKind::None)
            {
                return None;
            }
            let SVGOpacity::Opacity(opacity) = style.clone_fill_opacity() else {
                return None;
            };
            return Some(TextPaint {
                fill: PaintColor::new(1.0, 1.0, 1.0, opacity),
                stroke: None,
            });
        }
        SvgTextPaintMode::Paint => {}
    }
    let fill = match (style.clone_fill().kind, style.clone_fill_opacity()) {
        (SVGPaintKind::Color(fill), SVGOpacity::Opacity(opacity)) => {
            computed_svg_color(style, fill, opacity)
        }
        (SVGPaintKind::None, _) => PaintColor::TRANSPARENT,
        _ => return None,
    };
    let stroke = match (
        style.clone_stroke().kind,
        style.clone_stroke_opacity(),
        svg_stroke_width(style, viewport),
    ) {
        (SVGPaintKind::None, _, _) | (_, _, None) => None,
        (SVGPaintKind::Color(color), SVGOpacity::Opacity(opacity), Some(width)) => {
            if !matches!(style.clone_stroke_dasharray(), SVGStrokeDashArray::Values(values) if values.is_empty())
                || style.clone_stroke_linejoin() != stroke_linejoin::T::Miter
                || style.clone_stroke_miterlimit().0 != PaintTextStroke::MITER_LIMIT
            {
                return None;
            }
            let order = style.clone_paint_order();
            let paint_first = (0..3)
                .map(|index| order.order_at(index))
                .find(|part| matches!(part, PaintOrder::Fill | PaintOrder::Stroke))
                == Some(PaintOrder::Stroke);
            Some(PaintTextStroke {
                width: width as f32,
                color: computed_svg_color(style, color, opacity),
                paint_first,
            })
        }
        _ => return None,
    };
    Some(TextPaint { fill, stroke })
}
