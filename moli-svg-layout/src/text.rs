use std::{num::NonZeroU32, ops::Range, sync::Arc};

use moli_layout::{
    DocumentLayoutServices, LayoutRect, PaintColor, PaintPoint, PaintTextStroke,
    svg::{
        SvgTextLayout, SvgTextLengthSpan, SvgTextPath, SvgTextPathSpan, SvgTextPosition,
        SvgTextSpan, SvgViewport, resolve_svg_length, resolve_svg_stroke_style,
        resolve_svg_transform,
    },
};
use moli_svg::{SvgAttributeState, SvgLength, SvgPropertyId, SvgValue};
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
use moli_dom::native::{DomHost, NativeNodeId};

use super::gradient::{computed_svg_color, svg_href_target};

pub struct SvgTextGeometry {
    pub bounds: LayoutRect,
    pub advance: f32,
}

fn svg_text_root(dom: &DomHost, handle: NativeNodeId) -> Option<NativeNodeId> {
    let mut root = handle;
    loop {
        let tag = dom.element(root)?;
        if tag.is_svg_element("text") {
            return Some(root);
        }
        if !["tspan", "textPath", "a"]
            .into_iter()
            .any(|name| tag.is_svg_element(name))
        {
            return None;
        }
        root = dom.parent_node(root)?;
    }
}

pub fn prepare_svg_text_geometry(
    reads: &dyn SvgLayoutSource<'_>,
    handle: NativeNodeId,
    viewport: SvgViewport,
    services: &mut DocumentLayoutServices,
) -> Option<SvgTextGeometry> {
    let root = svg_text_root(reads.dom_host(), handle)?;
    let style = reads.svg_computed_values(root)?;
    let text = shape_inline_svg_text(
        reads,
        root,
        &style,
        viewport,
        services,
        SvgTextIntent::Geometry,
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

pub fn svg_text_character_count(
    reads: &dyn SvgLayoutSource<'_>,
    handle: NativeNodeId,
) -> Option<u32> {
    let root = svg_text_root(reads.dom_host(), handle)?;
    let style = reads.svg_computed_values(root)?;
    let input = collect_svg_text(
        reads,
        root,
        &style,
        SvgViewport::new(0.0, 0.0),
        SvgTextIntent::Characters,
    )?;
    let (text, offsets) = input.normalized_source();
    let count = if handle == root {
        text.encode_utf16().count()
    } else if let Some((_, range)) = input.ranges.iter().find(|(node, _)| *node == handle) {
        text[offsets[range.start].bytes..offsets[range.end].bytes]
            .encode_utf16()
            .count()
    } else {
        0
    };
    Some(u32::try_from(count).unwrap_or(u32::MAX))
}

pub(super) struct NativeSvgText {
    pub layout: Arc<SvgTextLayout>,
    pub ranges: Vec<(NativeNodeId, Range<usize>)>,
    pub paint_servers: Vec<SvgTextPaintServer>,
}

#[derive(Clone, Copy)]
pub(super) enum SvgTextIntent {
    Paint,
    Geometry,
    Clip,
    Characters,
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
    intent: SvgTextIntent,
) -> Option<NativeSvgText> {
    let mut input = collect_svg_text(reads, root, style, viewport, intent)?;
    let mut content = input.normalize(viewport);
    let writing_mode = style.clone_writing_mode();
    let vertical = writing_mode != writing_mode::T::HorizontalTb;
    if vertical {
        for position in &mut content.coordinates {
            (position.x, position.y) = (position.y, position.x.map(|x| -x));
            (position.dx, position.dy) = (position.dy, position.dx.map(|dx| -dx));
        }
    }
    let place_on_path = !input.paths.is_empty();
    let reposition = place_on_path
        || !input.lengths.is_empty()
        || content.coordinates.iter().skip(1).any(|position| {
            position.x.is_some()
                || position.y.is_some()
                || position.dx.is_some()
                || position.dy.is_some()
        });
    let rotate = vertical
        || content
            .coordinates
            .iter()
            .any(|position| position.rotate.is_some());
    let first = content.coordinates.first().copied().unwrap_or_default();
    let origin = PaintPoint::new(
        first.x.unwrap_or_default() + first.dx.unwrap_or_default(),
        first.y.unwrap_or_default() + first.dy.unwrap_or_default(),
    );
    let collect_positions = reposition
        || rotate
        || !input.paint_servers.is_empty()
        || !input.ranges.is_empty()
        || content.spans.iter().any(|span| {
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
        Arc::from(content.text),
        style,
        &content.spans,
        if reposition { PaintPoint::ZERO } else { origin },
        collect_positions,
    )?;
    layout.adjust_lengths(&input.lengths);
    if reposition {
        layout.position_glyphs(&content.coordinates, &content.spans, &input.paths, style);
    }
    if rotate || place_on_path {
        layout.place_glyphs(&content.coordinates, &input.paths, style);
    }
    Some(NativeSvgText {
        layout: Arc::new(layout),
        ranges: input.ranges,
        paint_servers: input.paint_servers,
    })
}

fn collect_svg_text<'dom>(
    reads: &dyn SvgLayoutSource<'dom>,
    root: NativeNodeId,
    style: &ServoArc<ComputedValues>,
    viewport: SvgViewport,
    intent: SvgTextIntent,
) -> Option<SvgTextInput<'dom>> {
    let dom = reads.dom_host();
    if !dom.element(root)?.is_svg_element("text") {
        return None;
    }
    let mut ancestors = std::iter::successors(dom.parent_node(root), |&node| dom.parent_node(node));
    let preserve_xml_space = ancestors
        .find_map(|node| xml_space(dom.element(node)?.attribute_ns(XML_NS, "space")))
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
    Some(input)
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
struct TextContext {
    preserve_xml_space: bool,
    baseline_shift: f32,
    parent_font_size: f32,
    decoration: Option<ServoArc<ComputedValues>>,
    rotation: Option<(usize, Arc<[f64]>)>,
    opacity: f32,
    brushes: [Option<NonZeroU32>; 2],
}

struct SvgTextSourceSpan<'dom> {
    text: &'dom str,
    xml_space: bool,
    rotation: Option<(usize, Arc<[f64]>)>,
    paint: SvgTextSpan,
}

struct SvgTextPositioning {
    spans: Range<usize>,
    lengths: [Option<Arc<[SvgLength]>>; 4],
    numeric: moli_css_parse::CssNumericContext,
}

#[derive(Clone, Copy, Default)]
struct TextOffset {
    bytes: usize,
    characters: usize,
}

#[derive(Default)]
struct SvgTextInput<'dom> {
    source: Vec<SvgTextSourceSpan<'dom>>,
    positioning: Vec<SvgTextPositioning>,
    // Ranges are in source spans until whitespace processing assigns offsets.
    ranges: Vec<(NativeNodeId, Range<usize>)>,
    paths: Vec<SvgTextPathSpan>,
    lengths: Vec<SvgTextLengthSpan>,
    paint_servers: Vec<SvgTextPaintServer>,
}

struct SvgTextContent {
    text: String,
    spans: Vec<SvgTextSpan>,
    coordinates: Vec<SvgTextPosition>,
}

impl<'dom> SvgTextInput<'dom> {
    #[allow(clippy::too_many_arguments)]
    fn collect(
        &mut self,
        reads: &dyn SvgLayoutSource<'dom>,
        node: NativeNodeId,
        style: &ServoArc<ComputedValues>,
        intent: SvgTextIntent,
        viewport: SvgViewport,
        mut context: TextContext,
        depth: usize,
    ) -> Option<()> {
        if depth >= reads.max_tree_depth() || style.clone_display().is_none() {
            return Some(());
        }
        let dom = reads.dom_host();
        let tag = dom.element(node)?;
        let element = dom.svg_element(node)?;
        let start = self.source.len();
        if let Some(preserve) = xml_space(tag.attribute_ns(XML_NS, "space")) {
            context.preserve_xml_space = preserve;
        }
        context.baseline_shift += baseline_shift(style, context.parent_font_size);
        context.parent_font_size = font_size(style);
        if depth != 0 {
            context.opacity *= style.clone_opacity();
        }
        if matches!(intent, SvgTextIntent::Paint) && !style.clone_text_decoration_line().is_empty()
        {
            context.decoration = Some(style.clone());
        }
        if let Some(SvgAttributeState::Valid(SvgValue::NumberList(degrees))) =
            element.base_value(SvgPropertyId::Rotate)
            && !degrees.is_empty()
        {
            context.rotation = Some((start, degrees));
        }
        let uses_paint = matches!(intent, SvgTextIntent::Paint);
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
                let Some(value) = content.data_value().filter(|value| !value.is_empty()) else {
                    continue;
                };
                self.source.push(SvgTextSourceSpan {
                    text: value,
                    xml_space: context.preserve_xml_space,
                    rotation: context.rotation.clone(),
                    paint: SvgTextSpan {
                        range: 0..0,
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
                        paint_effects: uses_paint,
                    },
                });
            } else if let Some(tag) = content.as_element()
                && let Some(child_style) = reads.svg_computed_values(child)
            {
                if tag.is_svg_element("textPath") && depth == 0 {
                    let path = match intent {
                        SvgTextIntent::Characters => None,
                        _ => svg_text_path(reads, child, &child_style, viewport),
                    };
                    // A missing path skips paint, while the text remains addressable.
                    if path.is_none()
                        && matches!(intent, SvgTextIntent::Paint | SvgTextIntent::Clip)
                    {
                        continue;
                    }
                    let start = self.source.len();
                    self.collect(
                        reads,
                        child,
                        &child_style,
                        intent,
                        viewport,
                        context.clone(),
                        depth + 1,
                    )?;
                    if let Some((path, start_offset)) = path
                        && start != self.source.len()
                    {
                        self.paths.push(SvgTextPathSpan {
                            range: start..self.source.len(),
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
            server.range.end = self.source.len();
        }
        if start == self.source.len() {
            return Some(());
        }
        if depth != 0 {
            self.ranges.push((node, start..self.source.len()));
        }
        if matches!(intent, SvgTextIntent::Characters) {
            return Some(());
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
                range: start..self.source.len(),
                length: length as f32,
                stretch_glyphs: tag.attribute_ns("", "lengthAdjust") == Some("spacingAndGlyphs"),
            });
        }
        let lengths = [
            SvgPropertyId::X,
            SvgPropertyId::Y,
            SvgPropertyId::Dx,
            SvgPropertyId::Dy,
        ]
        .map(|property| match element.base_value(property) {
            Some(SvgAttributeState::Valid(SvgValue::LengthList(lengths))) => Some(lengths),
            _ => None,
        });
        if lengths.iter().any(Option::is_some) {
            self.positioning.push(SvgTextPositioning {
                spans: start..self.source.len(),
                lengths,
                numeric: numeric_context(style),
            });
        }
        Some(())
    }

    fn normalized_source(&self) -> (String, Vec<TextOffset>) {
        use white_space_collapse::T::{BreakSpaces, Collapse, Preserve, PreserveBreaks};

        let mut text = String::new();
        let mut counts = vec![TextOffset::default(); self.source.len()];
        let mut pending = None;
        let mut carriage_return = false;
        let mut push = |index: usize, character: char, text: &mut String| {
            counts[index].bytes += character.len_utf8();
            counts[index].characters += 1;
            text.push(character);
        };
        for (index, span) in self.source.iter().enumerate() {
            let whitespace = span.paint.style.clone_white_space_collapse();
            let xml_space = whitespace == Collapse && span.xml_space;
            for character in span.text.chars() {
                if std::mem::take(&mut carriage_return) && character == '\n' {
                    continue;
                }
                carriage_return = character == '\r';
                let character = if carriage_return { '\n' } else { character };
                if matches!(whitespace, Preserve | BreakSpaces) || xml_space {
                    if let Some(origin) = pending.take() {
                        push(origin, ' ', &mut text);
                    }
                    let character = match character {
                        '\t' => ' ',
                        '\n' if xml_space => ' ',
                        _ => character,
                    };
                    push(index, character, &mut text);
                } else if character == '\n' && whitespace == PreserveBreaks {
                    pending = None;
                    push(index, '\n', &mut text);
                } else if character.is_ascii_whitespace() {
                    if pending.is_none() && !text.is_empty() && !text.ends_with('\n') {
                        pending = Some(index);
                    }
                } else {
                    if let Some(origin) = pending.take() {
                        push(origin, ' ', &mut text);
                    }
                    push(index, character, &mut text);
                }
            }
        }

        // A collapsed space is emitted at the end of its source span, even
        // when a later span determines that the space is visible.
        let mut offsets = Vec::with_capacity(counts.len() + 1);
        offsets.push(TextOffset::default());
        let mut end = TextOffset::default();
        for count in counts {
            end.bytes += count.bytes;
            end.characters += count.characters;
            offsets.push(end);
        }
        (text, offsets)
    }

    fn normalize(&mut self, viewport: SvgViewport) -> SvgTextContent {
        let (text, offsets) = self.normalized_source();
        let bytes = |range: Range<usize>| offsets[range.start].bytes..offsets[range.end].bytes;
        let mut coordinates = Vec::new();
        let spans = std::mem::take(&mut self.source)
            .into_iter()
            .enumerate()
            .filter_map(|(index, source)| {
                let mut paint = source.paint;
                paint.range = bytes(index..index + 1);
                if paint.range.is_empty() {
                    return None;
                }
                if let Some((start, degrees)) = source.rotation {
                    let first = offsets[start].characters;
                    for char_index in offsets[index].characters..offsets[index + 1].characters {
                        coordinate(&mut coordinates, char_index).rotate =
                            Some(degrees[(char_index - first).min(degrees.len() - 1)]);
                    }
                }
                Some(paint)
            })
            .collect();
        for positioning in std::mem::take(&mut self.positioning) {
            let first = offsets[positioning.spans.start].characters;
            let end = offsets[positioning.spans.end].characters;
            for (slot, (axis, values)) in ["x", "y", "x", "y"]
                .into_iter()
                .zip(positioning.lengths)
                .enumerate()
            {
                let Some(values) = values else { continue };
                for (index, length) in (first..end).zip(values.iter()) {
                    let Some(length) = resolve_svg_length(
                        length.value,
                        length.unit,
                        viewport.percentage_basis(axis),
                        positioning.numeric,
                    ) else {
                        continue;
                    };
                    let length = length as f32;
                    if length.is_finite() {
                        let position = coordinate(&mut coordinates, index);
                        // Ranges are collected after their descendants.
                        [
                            &mut position.x,
                            &mut position.y,
                            &mut position.dx,
                            &mut position.dy,
                        ][slot]
                            .get_or_insert(length);
                    }
                }
            }
        }
        self.ranges.retain_mut(|(_, range)| {
            *range = bytes(range.clone());
            range.start < range.end
        });
        self.paths.retain_mut(|path| {
            path.range = bytes(path.range.clone());
            !path.range.is_empty()
        });
        self.lengths.retain_mut(|length| {
            length.range = bytes(length.range.clone());
            !length.range.is_empty()
        });
        for server in &mut self.paint_servers {
            server.range = bytes(server.range.clone());
        }
        SvgTextContent {
            text,
            spans,
            coordinates,
        }
    }
}

fn coordinate(coordinates: &mut Vec<SvgTextPosition>, index: usize) -> &mut SvgTextPosition {
    if coordinates.len() <= index {
        coordinates.resize(index + 1, SvgTextPosition::default());
    }
    &mut coordinates[index]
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
