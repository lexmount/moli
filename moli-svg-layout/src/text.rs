use std::{num::NonZeroU32, ops::Range, sync::Arc};

use moli_layout::{
    DocumentLayoutServices, LayoutRect, PaintColor, PaintPoint, PaintTextStroke,
    svg::{
        SvgTextLayout, SvgTextLengthSpan, SvgTextPath, SvgTextPathSpan, SvgTextPosition,
        SvgTextSpan, SvgViewport, resolve_svg_length, resolve_svg_stroke_style,
        resolve_svg_transform,
    },
};
use moli_svg::{SvgAttributeState, SvgPropertyId, SvgValue};
use style::{
    computed_values::{visibility, white_space_collapse, writing_mode},
    properties::{ComputedValues, LonghandId},
    servo_arc::Arc as ServoArc,
    values::computed::{
        AlignmentBaseline, BaselineShift, DominantBaseline, Length, SVGOpacity, SVGPaint,
        SVGPaintKind,
    },
    values::generics::box_::BaselineShiftKeyword,
};

use crate::SvgLayoutSource;
use moli_dom::native::NativeNodeId;

use super::gradient::{computed_svg_color, svg_href_target};

pub struct SvgTextGeometry {
    pub bounds: LayoutRect,
    pub advance: f32,
}

pub fn prepare_svg_text_geometry(
    reads: &dyn SvgLayoutSource<'_>,
    handle: NativeNodeId,
    viewport: SvgViewport,
    services: &mut DocumentLayoutServices,
) -> Option<SvgTextGeometry> {
    let dom = reads.dom_host();
    let mut root = handle;
    while dom
        .element(root)
        .is_some_and(|tag| tag.is_svg_element("tspan") || tag.is_svg_element("textPath"))
    {
        root = dom.parent_node(root)?;
    }
    let style = reads.svg_computed_values(root)?;
    let text = shape_inline_svg_text(
        reads,
        root,
        &style,
        viewport,
        services,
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
}

pub(super) struct NativeSvgText {
    pub layout: Arc<SvgTextLayout>,
    pub ranges: Vec<(NativeNodeId, Range<usize>)>,
    pub paint_servers: Vec<SvgTextPaintServer>,
}

#[derive(Clone, Copy)]
pub(super) enum SvgTextPaintIntent {
    Paint,
    Geometry,
    Clip,
}

pub(super) struct SvgTextPaintServer {
    pub owner: NativeNodeId,
    pub range: Range<usize>,
    pub paint: SVGPaint,
    pub property: LonghandId,
}

pub(super) fn shape_inline_svg_text(
    reads: &dyn SvgLayoutSource<'_>,
    root: NativeNodeId,
    style: &ServoArc<ComputedValues>,
    viewport: SvgViewport,
    services: &mut DocumentLayoutServices,
    intent: SvgTextPaintIntent,
) -> Option<NativeSvgText> {
    let dom = reads.dom_host();
    let node = dom.element(root)?;
    if !node.is_svg_element("text") {
        return None;
    }
    let mut ancestors = std::iter::successors(dom.parent_node(root), |&node| dom.parent_node(node));
    let preserve_xml_space = ancestors
        .find_map(|node| {
            let tag = dom.element(node)?;
            xml_space(tag.attribute_ns(XML_NS, "space"))
        })
        .unwrap_or_default();
    let mut input = SvgTextInput::default();
    input.collect(
        reads,
        root,
        style,
        intent,
        viewport,
        TextContext {
            preserve_xml_space,
            opacity: 1.0,
            parent_font_size: font_size(style),
            ..Default::default()
        },
        0,
    )?;
    let writing_mode = style.clone_writing_mode();
    let vertical = writing_mode != writing_mode::T::HorizontalTb;
    if vertical {
        for position in &mut input.coordinates {
            (position.x, position.y) = (position.y, position.x.map(|x| -x));
            (position.dx, position.dy) = (position.dy, position.dx.map(|dx| -dx));
        }
    }
    let place_on_path = !input.paths.is_empty();
    let reposition = place_on_path
        || !input.lengths.is_empty()
        || input.coordinates.iter().skip(1).any(|position| {
            position.x.is_some()
                || position.y.is_some()
                || position.dx.is_some()
                || position.dy.is_some()
        });
    let rotate = vertical
        || input
            .coordinates
            .iter()
            .any(|position| position.rotate.is_some());
    let first = input.coordinates.first().copied().unwrap_or_default();
    let origin = PaintPoint::new(
        first.x.unwrap_or_default() + first.dx.unwrap_or_default(),
        first.y.unwrap_or_default() + first.dy.unwrap_or_default(),
    );
    let collect_positions = reposition
        || rotate
        || !input.paint_servers.is_empty()
        || !input.ranges.is_empty()
        || input.spans.iter().any(|span| {
            span.baseline_shift != 0.0
                || span.decoration.is_some()
                || span.style.clone_alignment_baseline() != AlignmentBaseline::Baseline
                || !matches!(
                    span.style.clone_dominant_baseline(),
                    DominantBaseline::Auto | DominantBaseline::Alphabetic
                )
        });
    let mut layout = SvgTextLayout::shape(
        services,
        Arc::from(input.text),
        style,
        &input.spans,
        if reposition { PaintPoint::ZERO } else { origin },
        collect_positions,
    )?;
    layout.adjust_lengths(&input.lengths);
    if reposition {
        layout.position_glyphs(&input.coordinates, &input.spans, &input.paths, style);
    }
    if rotate || place_on_path {
        layout.place_glyphs(&input.coordinates, &input.paths, style);
    }
    Some(NativeSvgText {
        layout: Arc::new(layout),
        ranges: input.ranges,
        paint_servers: input.paint_servers,
    })
}

fn svg_text_path(
    reads: &dyn SvgLayoutSource<'_>,
    handle: NativeNodeId,
    computed: &ComputedValues,
    viewport: SvgViewport,
) -> Option<(SvgTextPath, f64)> {
    let dom = reads.dom_host();
    let tag = dom.element(handle)?;
    let mut path_length = None;
    let geometry = if let Some(data) = tag.attribute_ns("", "path") {
        moli_svg::parse_path_data(data)
    } else {
        let target = svg_href_target(dom, handle, tag.svg_href()?)?;
        let element = dom.svg_element(target)?.as_geometry()?;
        let style = reads.svg_computed_values(target)?;
        let geometry =
            crate::svg_geometry_for_viewport(element.element(), Some(&style), viewport, |unit| {
                reads.length_context(target, unit)
            })?;
        let transform = resolve_svg_transform(&style, viewport, || {
            moli_svg::bounding_box_for_element(&geometry)
        })?;
        let mut path = moli_svg::geometry_path(&geometry)?;
        path.apply_affine(kurbo::Affine::new(transform.coefficients));
        path_length = element.path_length();
        path
    };
    let path = if tag.attribute_ns("", "side") == Some("right") {
        SvgTextPath::new(&geometry.reverse_subpaths())?
    } else {
        SvgTextPath::new(&geometry)?
    };
    let offset = match dom
        .svg_element(handle)?
        .base_value(SvgPropertyId::StartOffset)?
    {
        SvgAttributeState::Missing => 0.0,
        SvgAttributeState::Valid(SvgValue::Length(length)) => {
            let value = resolve_svg_length(
                length.value,
                length.unit,
                path.length(),
                numeric_context(computed),
            )?;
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

const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

fn xml_space(value: Option<&str>) -> Option<bool> {
    match value {
        Some("preserve") => Some(true),
        Some("default") => Some(false),
        _ => None,
    }
}

fn font_size(style: &ComputedValues) -> f32 {
    style
        .effective_zoom
        .unzoom(style.clone_font_size().computed_size().px())
}

fn numeric_context(style: &ComputedValues) -> moli_css_parse::CssNumericContext {
    moli_css_parse::CssNumericContext {
        font_size_px: Some(f64::from(font_size(style))),
        ..Default::default()
    }
}

fn baseline_shift(style: &ComputedValues, parent_size: f32) -> f32 {
    use style::values::computed::font::LineHeight;
    match style.clone_baseline_shift() {
        BaselineShift::Keyword(BaselineShiftKeyword::Sub) => -parent_size / 5.0,
        BaselineShift::Keyword(BaselineShiftKeyword::Super) => parent_size / 3.0,
        BaselineShift::Keyword(_) => 0.0,
        BaselineShift::Length(length) => {
            let size = style.clone_font_size().computed_size().px();
            let line_height = match style.clone_line_height() {
                LineHeight::Normal => size * 1.2,
                LineHeight::Number(number) => size * number.0,
                LineHeight::Length(length) => length.0.px(),
            };
            style
                .effective_zoom
                .unzoom(length.resolve(Length::new(line_height)).px())
        }
    }
}

#[derive(Clone, Default)]
struct TextContext<'a> {
    preserve_xml_space: bool,
    baseline_shift: f32,
    parent_font_size: f32,
    decoration: Option<ServoArc<ComputedValues>>,
    rotation: Option<(usize, &'a [f64])>,
    opacity: f32,
    brushes: [Option<NonZeroU32>; 2],
}

#[derive(Default)]
struct SvgTextInput {
    text: String,
    chars: usize,
    space_before_next_char: bool,
    spans: Vec<SvgTextSpan>,
    ranges: Vec<(NativeNodeId, Range<usize>)>,
    coordinates: Vec<SvgTextPosition>,
    paths: Vec<SvgTextPathSpan>,
    lengths: Vec<SvgTextLengthSpan>,
    paint_servers: Vec<SvgTextPaintServer>,
}

impl SvgTextInput {
    #[allow(clippy::too_many_arguments)]
    fn collect(
        &mut self,
        reads: &dyn SvgLayoutSource<'_>,
        node: NativeNodeId,
        style: &ServoArc<ComputedValues>,
        intent: SvgTextPaintIntent,
        viewport: SvgViewport,
        mut context: TextContext<'_>,
        depth: usize,
    ) -> Option<()> {
        if depth >= reads.max_tree_depth() || style.clone_display().is_none() {
            return Some(());
        }
        let dom = reads.dom_host();
        let tag = dom.element(node)?;
        let element = dom.svg_element(node)?;
        let start = self.text.len();
        let first = self.chars;
        if let Some(preserve) = xml_space(tag.attribute_ns(XML_NS, "space")) {
            context.preserve_xml_space = preserve;
        }
        context.baseline_shift += baseline_shift(style, context.parent_font_size);
        context.parent_font_size = font_size(style);
        if depth != 0 {
            context.opacity *= style.clone_opacity();
        }
        if matches!(intent, SvgTextPaintIntent::Paint)
            && !style.clone_text_decoration_line().is_empty()
        {
            context.decoration = Some(style.clone());
        }
        let rotations = element.base_value(SvgPropertyId::Rotate);
        let mut context = context;
        if let Some(SvgAttributeState::Valid(SvgValue::NumberList(degrees))) = &rotations
            && !degrees.is_empty()
        {
            context.rotation = Some((first, degrees));
        }
        let uses_paint = matches!(intent, SvgTextPaintIntent::Paint);
        let first_server = self.paint_servers.len();
        if uses_paint {
            for (slot, (paint, property)) in [
                (style.clone_fill(), LonghandId::Fill),
                (style.clone_stroke(), LonghandId::Stroke),
            ]
            .into_iter()
            .enumerate()
            {
                let inherited = context.brushes[slot]
                    .filter(|id| self.paint_servers[id.get() as usize - 1].paint == paint);
                context.brushes[slot] = if matches!(
                    paint.kind,
                    SVGPaintKind::PaintServer(_)
                        | SVGPaintKind::ContextFill
                        | SVGPaintKind::ContextStroke
                ) {
                    inherited.or_else(|| {
                        let id =
                            NonZeroU32::new(u32::try_from(self.paint_servers.len() + 1).ok()?)?;
                        self.paint_servers.push(SvgTextPaintServer {
                            owner: node,
                            range: start..start,
                            paint,
                            property,
                        });
                        Some(id)
                    })
                } else {
                    None
                };
            }
        }
        let paint = text_paint(style, viewport, uses_paint, context.brushes);
        for child in dom.child_handles(node) {
            let Some(content) = dom.node(child) else {
                continue;
            };
            if content.is_text() || content.is_cdata_section() {
                if let Some(value) = content.data_value() {
                    self.push_text(value, style, &paint, &context, uses_paint);
                }
            } else if let Some(tag) = content.as_element()
                && let Some(child_style) = reads.svg_computed_values(child)
            {
                if tag.is_svg_element("textPath") && depth == 0 {
                    let Some((path, start_offset)) =
                        svg_text_path(reads, child, &child_style, viewport)
                    else {
                        continue;
                    };
                    let start = self.text.len();
                    self.collect(
                        reads,
                        child,
                        &child_style,
                        intent,
                        viewport,
                        context.clone(),
                        depth + 1,
                    )?;
                    if start != self.text.len() {
                        self.paths.push(SvgTextPathSpan {
                            range: start..self.text.len(),
                            path,
                            start_offset,
                        });
                    }
                } else if tag.is_svg_element("tspan") || tag.is_svg_element("a") {
                    self.collect(
                        reads,
                        child,
                        &child_style,
                        intent,
                        viewport,
                        context.clone(),
                        depth + 1,
                    )?;
                }
            }
        }
        for server in &mut self.paint_servers[first_server..] {
            if server.owner != node {
                break;
            }
            server.range.end = self.text.len();
        }
        if start == self.text.len() {
            return Some(());
        }
        if depth != 0 {
            self.ranges.push((node, start..self.text.len()));
        }
        if let Some(SvgAttributeState::Valid(SvgValue::Length(length))) =
            element.base_value(SvgPropertyId::TextLength)
            && let Some(length) = resolve_svg_length(
                length.value,
                length.unit,
                viewport.percentage_basis("width"),
                numeric_context(style),
            )
            && (length as f32).is_finite()
            && length >= 0.0
        {
            self.lengths.push(SvgTextLengthSpan {
                range: start..self.text.len(),
                length: length as f32,
                stretch_glyphs: tag.attribute_ns("", "lengthAdjust") == Some("spacingAndGlyphs"),
            });
        }
        for (property, axis) in [
            (SvgPropertyId::X, "x"),
            (SvgPropertyId::Y, "y"),
            (SvgPropertyId::Dx, "x"),
            (SvgPropertyId::Dy, "y"),
        ] {
            let Some(SvgAttributeState::Valid(SvgValue::LengthList(lengths))) =
                element.base_value(property)
            else {
                continue;
            };
            let basis = viewport.percentage_basis(axis);
            let numeric = numeric_context(style);
            for (index, length) in (first..self.chars).zip(lengths.iter()) {
                let Some(length) = resolve_svg_length(length.value, length.unit, basis, numeric)
                else {
                    continue;
                };
                let length = length as f32;
                if !length.is_finite() {
                    continue;
                }
                let position = self.coordinate(index);
                let coordinate = match property {
                    SvgPropertyId::X => &mut position.x,
                    SvgPropertyId::Y => &mut position.y,
                    SvgPropertyId::Dx => &mut position.dx,
                    SvgPropertyId::Dy => &mut position.dy,
                    _ => unreachable!(),
                };
                // A descendant's explicit list entries override its ancestor's.
                coordinate.get_or_insert(length);
            }
        }
        Some(())
    }

    fn coordinate(&mut self, index: usize) -> &mut SvgTextPosition {
        if self.coordinates.len() <= index {
            self.coordinates
                .resize(index + 1, SvgTextPosition::default());
        }
        &mut self.coordinates[index]
    }

    fn push_character(&mut self, character: char, context: &TextContext<'_>) {
        if let Some((first, degrees)) = context.rotation {
            let index = (self.chars - first).min(degrees.len() - 1);
            let character = self.chars;
            self.coordinate(character).rotate = Some(degrees[index]);
        }
        self.chars += 1;
        self.text.push(character);
    }

    fn push_text(
        &mut self,
        value: &str,
        style: &ServoArc<ComputedValues>,
        paint: &TextPaint,
        context: &TextContext<'_>,
        paint_effects: bool,
    ) {
        use white_space_collapse::T::{BreakSpaces, Collapse, Preserve, PreserveBreaks};
        let start = self.text.len();
        let space = style.clone_white_space_collapse();
        for character in value.chars() {
            if matches!(space, Preserve | BreakSpaces)
                || (space == Collapse && context.preserve_xml_space)
            {
                if std::mem::take(&mut self.space_before_next_char) {
                    self.push_character(' ', context);
                }
                let character = match character {
                    '\t' | '\r' => ' ',
                    '\n' if space == Collapse => ' ',
                    _ => character,
                };
                self.push_character(character, context);
            } else if character == '\n' && space == PreserveBreaks {
                self.space_before_next_char = false;
                self.push_character('\n', context);
            } else if character.is_ascii_whitespace() {
                self.space_before_next_char = !self.text.is_empty() && !self.text.ends_with('\n');
            } else {
                if std::mem::take(&mut self.space_before_next_char) {
                    self.push_character(' ', context);
                }
                self.push_character(character, context);
            }
        }
        if start != self.text.len() {
            self.spans.push(SvgTextSpan {
                range: start..self.text.len(),
                style: style.clone(),
                color: paint.fill,
                stroke: paint.stroke.clone().map(|mut stroke| {
                    stroke.color.alpha *= context.opacity;
                    stroke
                }),
                baseline_shift: context.baseline_shift,
                decoration: context.decoration.clone(),
                opacity: context.opacity,
                brushes: context.brushes,
                paint_effects,
            });
        }
    }
}

struct TextPaint {
    fill: PaintColor,
    stroke: Option<PaintTextStroke>,
}

fn text_paint(
    style: &ComputedValues,
    viewport: SvgViewport,
    uses_paint: bool,
    brushes: [Option<NonZeroU32>; 2],
) -> TextPaint {
    use style::values::specified::svg::PaintOrder;
    if style.clone_visibility() != visibility::T::Visible {
        return TextPaint {
            fill: PaintColor::TRANSPARENT,
            stroke: None,
        };
    }
    if !uses_paint {
        return TextPaint {
            fill: PaintColor::WHITE,
            stroke: None,
        };
    }
    let resolve = |paint: SVGPaint, opacity, server| {
        let SVGOpacity::Opacity(opacity) = opacity else {
            return PaintColor::TRANSPARENT;
        };
        match paint.kind {
            SVGPaintKind::Color(fill) => computed_svg_color(style, fill, opacity),
            _ if server => PaintColor::new(1.0, 1.0, 1.0, opacity),
            _ => PaintColor::TRANSPARENT,
        }
    };
    let fill = resolve(
        style.clone_fill(),
        style.clone_fill_opacity(),
        brushes[0].is_some(),
    );
    let stroke = resolve(
        style.clone_stroke(),
        style.clone_stroke_opacity(),
        brushes[1].is_some(),
    );
    let stroke = (stroke.alpha > 0.0)
        .then(|| {
            let order = style.clone_paint_order();
            let paint_first = (0..3)
                .map(|index| order.order_at(index))
                .find(|part| matches!(part, PaintOrder::Fill | PaintOrder::Stroke))
                == Some(PaintOrder::Stroke);
            resolve_svg_stroke_style(style, viewport, || 1.0)
                .map(|outline| PaintTextStroke::svg(outline, stroke, paint_first))
        })
        .flatten();
    TextPaint { fill, stroke }
}
