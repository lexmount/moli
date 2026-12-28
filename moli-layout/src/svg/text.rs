use std::{num::NonZeroU32, ops::Range, sync::Arc};

use kurbo::{BezPath, ParamCurve, ParamCurveArclen, PathSeg};
use parley::{FontData, PositionedLayoutItem};
use style::{
    computed_values::{direction, text_anchor::T as TextAnchor, text_orientation, writing_mode},
    properties::ComputedValues,
    servo_arc::Arc as ServoArc,
    values::computed::{AlignmentBaseline, DominantBaseline},
};

use super::{SvgBrush, paint_text_with_brush};
use crate::{
    DocumentLayoutServices, LayoutRect, LayoutTransform2D, PaintColor, PaintFragment, PaintGlyph,
    PaintGlyphRun, PaintPoint, PaintSnapshot, PaintTextDecoration, PaintTextSemantics,
    PaintTextShadow, PaintTextStroke,
    inline::glyph_cluster_ranges,
    stylo_to_parley::{svg_text_style, synthetic_embolden},
};

#[derive(Debug)]
pub struct SvgTextLayout {
    bounds: LayoutRect,
    advance: f32,
    text: Arc<str>,
    runs: Vec<SvgGlyphs>,
    positions: Vec<SvgClusterPosition>,
    paint_transforms: Vec<(usize, LayoutTransform2D)>,
}

pub struct SvgTextSpan {
    pub range: Range<usize>,
    pub style: ServoArc<ComputedValues>,
    pub color: PaintColor,
    pub stroke: Option<PaintTextStroke>,
    pub baseline_shift: f32,
    pub decoration: Option<ServoArc<ComputedValues>>,
    pub opacity: f32,
    pub brushes: [Option<NonZeroU32>; 2],
    pub paint_effects: bool,
}

/// Author positioning resolved in logical character order, after whitespace processing.
#[derive(Clone, Copy, Default)]
pub struct SvgTextPosition {
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub dx: Option<f32>,
    pub dy: Option<f32>,
    pub rotate: Option<f64>,
}

pub struct SvgTextPathSpan {
    pub range: Range<usize>,
    pub path: SvgTextPath,
    pub start_offset: f64,
}

pub struct SvgTextLengthSpan {
    pub range: Range<usize>,
    pub length: f32,
    pub stretch_glyphs: bool,
}

#[derive(Debug)]
struct SvgClusterPosition {
    range: Range<usize>,
    rect: LayoutRect,
    advance: f32,
    baseline: f32,
    shape_baseline: f32,
    line: usize,
    placement: Option<LayoutTransform2D>,
    decorations: Option<Box<[Option<PaintTextDecoration>; 3]>>,
}

impl SvgClusterPosition {
    fn translate(&mut self, offset: PaintPoint) {
        self.rect.x += offset.x;
        self.rect.y += offset.y;
        self.baseline += offset.y;
        if let Some(decorations) = &mut self.decorations {
            for decoration in decorations.iter_mut().flatten() {
                decoration.x += offset.x;
                decoration.y += offset.y;
            }
        }
    }

    fn bounds(&self) -> Option<LayoutRect> {
        self.placement
            .map(|transform| transform.map_rect(self.rect).bounding_rect())
    }
}

#[derive(Debug)]
struct SvgGlyphs {
    font: FontData,
    color: PaintColor,
    stroke: Option<PaintTextStroke>,
    font_size: f32,
    normalized_coords: Vec<i16>,
    glyph_skew: Option<f32>,
    glyph_embolden: PaintPoint,
    glyphs: Vec<PaintGlyph>,
    clusters: Vec<Range<usize>>,
    brushes: [Option<NonZeroU32>; 2],
    shadows: Arc<[crate::stylo_to_parley::TextShadowBrush]>,
}

/// Path segments and cumulative lengths shared by glyph and geometry placement.
pub struct SvgTextPath {
    segments: Vec<(PathSeg, f64)>,
    length: f64,
}

impl SvgTextPath {
    pub fn new(path: &BezPath) -> Option<Self> {
        let mut length = 0.0;
        let segments = path
            .segments()
            .filter_map(|segment| {
                let distance = segment.arclen(1e-4);
                if !distance.is_finite() || distance <= 0.0 {
                    return None;
                }
                length += distance;
                Some((segment, length))
            })
            .collect();
        (length.is_finite() && length > 0.0).then_some(Self { segments, length })
    }

    pub const fn length(&self) -> f64 {
        self.length
    }

    fn end(&self) -> kurbo::Point {
        self.segments.last().unwrap().0.end()
    }

    fn glyph_transform(&self, x: f64, start_offset: f64) -> Option<LayoutTransform2D> {
        let distance = x + start_offset;
        if !(0.0..=self.length).contains(&distance) {
            return None;
        }
        let index = self.segments.partition_point(|(_, end)| *end < distance);
        let before = index
            .checked_sub(1)
            .map_or(0.0, |previous| self.segments[previous].1);
        let (segment, _) = self.segments.get(index)?;
        let progress = segment.inv_arclen((distance - before).max(0.0), 1e-4);
        let point = segment.eval(progress);
        let tangent =
            segment.eval((progress + 1e-4).min(1.0)) - segment.eval((progress - 1e-4).max(0.0));
        let angle = tangent.y.atan2(tangent.x);
        let translation = |x, y| LayoutTransform2D::new([1.0, 0.0, 0.0, 1.0, x, y]);
        let (sin, cos) = angle.sin_cos();
        let rotation = LayoutTransform2D::new([cos, sin, -sin, cos, 0.0, 0.0]);
        let mapping = translation(point.x, point.y)
            .concatenate(rotation)
            .concatenate(translation(-x, 0.0));
        mapping.is_finite().then_some(mapping)
    }
}

fn anchor_fraction(style: &ComputedValues) -> f32 {
    let rtl = style.clone_direction() == direction::T::Rtl;
    match style.clone_text_anchor() {
        TextAnchor::Middle => 0.5,
        TextAnchor::Start if rtl => 1.0,
        TextAnchor::End if !rtl => 1.0,
        _ => 0.0,
    }
}

fn span_at(spans: &[SvgTextSpan], byte: usize) -> Option<&SvgTextSpan> {
    spans.get(spans.partition_point(|span| span.range.end <= byte))
}

fn baseline_offset(style: &ComputedValues, font: &parley::layout::FontMetrics) -> f32 {
    let baseline = match style.clone_alignment_baseline() {
        AlignmentBaseline::Baseline => style.clone_dominant_baseline(),
        AlignmentBaseline::Alphabetic => DominantBaseline::Alphabetic,
        AlignmentBaseline::TextBottom => DominantBaseline::TextBottom,
        AlignmentBaseline::TextTop => DominantBaseline::TextTop,
        AlignmentBaseline::Ideographic => DominantBaseline::Ideographic,
        AlignmentBaseline::Middle => DominantBaseline::Middle,
        AlignmentBaseline::Central => DominantBaseline::Central,
        AlignmentBaseline::Mathematical => DominantBaseline::Mathematical,
        AlignmentBaseline::Hanging => DominantBaseline::Hanging,
    };
    match baseline {
        DominantBaseline::Auto
            if matches!(
                style.clone_writing_mode(),
                writing_mode::T::VerticalRl | writing_mode::T::VerticalLr
            ) && style.clone_text_orientation() != text_orientation::T::Sideways =>
        {
            (font.ascent - font.descent) * 0.5
        }
        DominantBaseline::Auto | DominantBaseline::Alphabetic => 0.0,
        DominantBaseline::TextBottom | DominantBaseline::Ideographic => -font.descent,
        DominantBaseline::TextTop => font.ascent,
        DominantBaseline::Middle => font.x_height.unwrap_or(font.ascent * 0.5) * 0.5,
        DominantBaseline::Central => (font.ascent - font.descent) * 0.5,
        DominantBaseline::Mathematical => font.cap_height.unwrap_or(font.ascent) * 0.5,
        DominantBaseline::Hanging => font.ascent * 0.8,
    }
}

fn decorations_for_cluster(
    brush: crate::stylo_to_parley::TextDecorationBrush,
    font: &parley::layout::FontMetrics,
    x: f32,
    baseline: f32,
    advance: f32,
) -> Option<Box<[Option<PaintTextDecoration>; 3]>> {
    if brush.color.alpha <= 0.0
        || advance <= 0.0
        || !(brush.underline || brush.overline || brush.line_through)
    {
        return None;
    }
    let thickness = brush
        .thickness
        .unwrap_or(font.underline_size.max(0.5))
        .max(0.5);
    let make = |offset| PaintTextDecoration {
        x,
        y: baseline + offset + thickness * 0.5,
        width: advance,
        thickness,
        color: brush.color,
        style: brush.style,
        transform: LayoutTransform2D::IDENTITY,
    };
    Some(Box::new([
        brush
            .underline
            .then(|| make(brush.underline_offset.unwrap_or(-font.underline_offset))),
        brush.overline.then(|| make(-font.ascent)),
        brush.line_through.then(|| make(-font.strikethrough_offset)),
    ]))
}

impl SvgTextLayout {
    pub fn shape(
        services: &mut DocumentLayoutServices,
        text: Arc<str>,
        style: &ComputedValues,
        input: &[SvgTextSpan],
        position: PaintPoint,
        collect_positions: bool,
    ) -> Option<Self> {
        if text.is_empty() || !position.x.is_finite() || !position.y.is_finite() {
            return None;
        }
        let parley = services.parley_mut();
        let mut spans = Vec::new();
        for input in input {
            let mut base_style = svg_text_style(&input.style);
            // Whitespace has already been processed across SVG element boundaries.
            base_style.white_space_collapse = parley::WhiteSpaceCollapse::Preserve;
            base_style.brush.color = input.color;
            base_style.brush.color.alpha *= input.opacity;
            base_style.brush.stroke = input.stroke.clone();
            base_style.brush.svg_brushes = input.brushes;
            if !input.paint_effects {
                base_style.brush.shadows = Arc::from([]);
            }
            base_style.brush.decoration =
                input
                    .decoration
                    .as_ref()
                    .map_or_else(Default::default, |style| {
                        let mut decoration = svg_text_style(style).brush.decoration;
                        if style.clone_text_decoration_color().is_currentcolor() {
                            decoration.color = input.color;
                        }
                        decoration.color.alpha *= input.opacity;
                        decoration
                    });
            for (relative_index, character) in text.get(input.range.clone())?.char_indices() {
                let index = input.range.start + relative_index;
                let mut style = base_style.clone();
                parley.resolve_font_families(&mut style, Some(character));
                if let Some((_, end, previous_style)) = spans.last_mut()
                    && *previous_style == style
                {
                    *end = index + character.len_utf8();
                } else {
                    spans.push((index, index + character.len_utf8(), style));
                }
            }
        }
        let mut builder =
            parley
                .layout_context
                .style_run_builder(&mut parley.font_context, &text, 1.0, true);
        builder.set_base_direction(match style.clone_direction() {
            direction::T::Ltr => parley::BaseDirection::Ltr,
            direction::T::Rtl => parley::BaseDirection::Rtl,
        });
        for (start, end, style) in spans {
            let index = builder.push_style(style);
            builder.push_style_run(index, start..end);
        }
        let mut shaped = builder.build(&text);
        shaped.break_all_lines(None);
        let first_baseline = shaped.lines().next()?.metrics().baseline;
        let mut advance = 0.0;
        let mut bounds = None;
        let mut positions = Vec::new();
        let mut runs = Vec::new();
        for (line_index, line) in shaped.lines().enumerate() {
            let metrics = line.metrics();
            advance += metrics.advance;
            let x = position.x - metrics.advance * anchor_fraction(style);
            let y = position.y - first_baseline;
            let bounds_for_line = LayoutRect::new(
                x + metrics.inline_min_coord,
                y + metrics.content_block_min_coord,
                metrics.inline_max_coord - metrics.inline_min_coord,
                metrics.content_block_max_coord - metrics.content_block_min_coord,
            );
            bounds = Some(bounds.map_or(bounds_for_line, |bounds: LayoutRect| {
                bounds.union(bounds_for_line)
            }));

            let shift_for = |range: &Range<usize>, font: &parley::layout::FontMetrics| {
                span_at(input, range.start).map_or(0.0, |span| {
                    baseline_offset(&span.style, font) - span.baseline_shift
                })
            };
            let mut glyph_run_index = None;
            let mut cluster_ranges = Vec::new().into_iter();
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                    continue;
                };
                let run = glyphs.run();
                if glyph_run_index != Some(run.index()) {
                    cluster_ranges = glyph_cluster_ranges(run).into_iter();
                    glyph_run_index = Some(run.index());
                }
                let font = run.font_metrics();
                let mut clusters = Vec::new();
                let glyph_positions = glyphs
                    .positioned_glyphs()
                    .zip(cluster_ranges.by_ref())
                    .map(|(glyph, range)| {
                        let shift = shift_for(&range, font);
                        clusters.push(range);
                        PaintGlyph {
                            id: glyph.id,
                            x: x + glyph.x,
                            y: y + glyph.y + shift,
                        }
                    })
                    .collect::<Vec<_>>();
                if glyph_positions.is_empty() {
                    continue;
                }
                let brush = &glyphs.style().brush;
                runs.push(SvgGlyphs {
                    font: run.font().font.clone(),
                    color: brush.color,
                    stroke: brush.stroke.clone(),
                    font_size: run.font_size(),
                    normalized_coords: run
                        .normalized_coords()
                        .iter()
                        .map(|coord| coord.to_bits())
                        .collect(),
                    glyph_skew: run.synthesis().skew().map(f32::to_radians),
                    glyph_embolden: synthetic_embolden(
                        run.font_size(),
                        brush.synthetic_bold && run.synthesis().embolden_with_threshold(0.0),
                    ),
                    glyphs: glyph_positions,
                    clusters,
                    brushes: brush.svg_brushes,
                    shadows: brush.shadows.clone(),
                });
            }

            let mut offset = x + metrics.offset;
            for run in line.runs().take_while(|_| collect_positions) {
                let font = run.font_metrics();
                let height = font.ascent + font.descent;
                for cluster in run.visual_clusters() {
                    let range = cluster.text_range();
                    let baseline = y + metrics.baseline + shift_for(&range, font);
                    let advance = cluster.advance();
                    let next = offset + advance;
                    let x = offset.min(next);
                    let brush = cluster.style().brush.decoration;
                    positions.push(SvgClusterPosition {
                        range,
                        rect: LayoutRect::new(x, baseline - font.ascent, advance.abs(), height),
                        advance,
                        baseline,
                        shape_baseline: y + metrics.baseline,
                        line: line_index,
                        placement: Some(LayoutTransform2D::IDENTITY),
                        decorations: decorations_for_cluster(brush, font, x, baseline, advance),
                    });
                    offset = next;
                }
            }
        }
        positions.sort_unstable_by_key(|cluster| cluster.range.start);
        let mut layout = Self {
            bounds: bounds?,
            advance,
            text,
            runs,
            positions,
            paint_transforms: Vec::new(),
        };
        layout.update_bounds();
        (!layout.runs.is_empty()).then_some(layout)
    }

    /// Keep shaping in Parley's visual order. SVG's author arrays address logical
    /// characters and adjust the origin of each anchored chunk afterwards.
    pub fn position_glyphs(
        &mut self,
        coordinates: &[SvgTextPosition],
        spans: &[SvgTextSpan],
        paths: &[SvgTextPathSpan],
        style: &ComputedValues,
    ) {
        let characters: Vec<_> = self.text.char_indices().map(|(byte, _)| byte).collect();
        let entries: Vec<_> = self
            .positions
            .iter()
            .map(|cluster| {
                let index = characters.partition_point(|&byte| byte < cluster.range.start);
                let position = coordinates.get(index).copied().unwrap_or_default();
                (position, text_path_at(paths, cluster.range.start))
            })
            .collect();

        let mut offsets = Vec::with_capacity(self.positions.len());
        let mut start = 0;
        let mut cursor = PaintPoint::ZERO;
        let mut previous_path: Option<usize> = None;
        while start < entries.len() {
            let (origin, path) = entries[start];
            let line = self.positions[start].line;
            let mut end = start + 1;
            while end < entries.len() {
                let (position, next_path) = entries[end];
                if position.x.is_some()
                    || position.y.is_some()
                    || next_path != path
                    || self.positions[end].line != line
                {
                    break;
                }
                end += 1;
            }
            if path != previous_path {
                cursor = path.map_or_else(
                    || {
                        previous_path.map_or(PaintPoint::ZERO, |index| {
                            let end = paths[index].path.end();
                            PaintPoint::new(end.x as f32, end.y as f32)
                        })
                    },
                    |_| PaintPoint::ZERO,
                );
            }
            let left = self.positions[start..end]
                .iter()
                .map(|p| p.rect.x)
                .fold(f32::INFINITY, f32::min);
            let baseline = self.positions[start].shape_baseline;
            if start != 0 && self.positions[start - 1].line != line {
                cursor.x = coordinates
                    .first()
                    .and_then(|position| position.x)
                    .unwrap_or(0.0);
                cursor.y += baseline - self.positions[start - 1].shape_baseline;
            }
            cursor.x = origin.x.unwrap_or(cursor.x);
            if path.is_none() {
                cursor.y = origin.y.unwrap_or(cursor.y);
            }
            let anchor_x = cursor.x + origin.dx.unwrap_or(0.0);
            let (mut min_x, mut max_x) = (f32::INFINITY, f32::NEG_INFINITY);
            for (cluster, (position, _)) in
                self.positions[start..end].iter().zip(&entries[start..end])
            {
                cursor.x += position.dx.unwrap_or(0.0);
                cursor.y += position.dy.unwrap_or(0.0);
                let x = cursor.x + cluster.rect.x - left;
                min_x = min_x.min(x);
                max_x = max_x.max(x + cluster.advance);
                offsets.push(PaintPoint::new(cursor.x - left, cursor.y - baseline));
            }
            let chunk_style =
                span_at(spans, self.positions[start].range.start).map_or(style, |span| &span.style);
            let shift = (min_x - anchor_x) + (max_x - min_x) * anchor_fraction(chunk_style);
            for offset in &mut offsets[start..end] {
                offset.x -= shift;
            }
            cursor.x += self.positions[start..end]
                .iter()
                .map(|p| p.rect.x + p.advance - left)
                .fold(0.0, f32::max);
            previous_path = path;
            start = end;
        }
        self.translate_clusters(&offsets);
    }

    fn translate_clusters(&mut self, offsets: &[PaintPoint]) {
        for run in &mut self.runs {
            for (glyph, cluster) in run.glyphs.iter_mut().zip(&run.clusters) {
                let index = self
                    .positions
                    .partition_point(|position| position.range.end <= cluster.start);
                if let Some(offset) = offsets.get(index)
                    && self.positions[index].placement == Some(LayoutTransform2D::IDENTITY)
                {
                    glyph.x += offset.x;
                    glyph.y += offset.y;
                }
            }
        }
        for (position, offset) in self.positions.iter_mut().zip(offsets) {
            if let Some(placement) = &mut position.placement {
                if *placement == LayoutTransform2D::IDENTITY {
                    position.translate(*offset);
                } else {
                    *placement =
                        LayoutTransform2D::translation(offset.x, offset.y).concatenate(*placement);
                }
            }
        }
        self.update_bounds();
    }

    fn update_bounds(&mut self) {
        if !self.positions.is_empty() {
            self.bounds = self
                .positions
                .iter()
                .filter_map(SvgClusterPosition::bounds)
                .reduce(LayoutRect::union)
                .unwrap_or_default();
        }
    }

    /// Apply length adjustments from descendants to ancestors, before SVG
    /// absolute positioning. Keep the glyph advance distinct from added spacing.
    pub fn adjust_lengths(&mut self, lengths: &[SvgTextLengthSpan]) {
        if lengths.is_empty() {
            return;
        }

        struct Adjustment {
            advance: f32,
            glyph_scale: f32,
            resolved_by: Option<usize>,
        }

        let mut adjustments: Vec<_> = self
            .positions
            .iter()
            .map(|cluster| Adjustment {
                advance: cluster.advance,
                glyph_scale: 1.0,
                resolved_by: None,
            })
            .collect();
        let visual_order = |a: usize, b: usize| {
            let a = &self.positions[a];
            let b = &self.positions[b];
            a.line
                .cmp(&b.line)
                .then_with(|| a.rect.x.total_cmp(&b.rect.x))
        };
        for length in lengths {
            let start = self
                .positions
                .partition_point(|p| p.range.end <= length.range.start);
            let end = self
                .positions
                .partition_point(|p| p.range.start < length.range.end);
            let Some(last) = (start..end).max_by(|&a, &b| visual_order(a, b)) else {
                continue;
            };
            let span = &mut adjustments[start..end];
            let last = last - start;
            let trailing =
                span[last].advance - self.positions[start + last].advance * span[last].glyph_scale;
            let used = span.iter().map(|glyph| glyph.advance).sum::<f32>() - trailing;
            if used <= 0.0 || !used.is_finite() {
                continue;
            }
            if length.stretch_glyphs {
                let scale = length.length / used;
                for glyph in &mut *span {
                    glyph.advance *= scale;
                    if glyph.resolved_by.is_none() {
                        glyph.glyph_scale = scale;
                    }
                }
                span[last].advance += trailing * (1.0 - scale);
            } else {
                // A resolved descendant contributes one spacing opportunity at its first cluster.
                let can_add_spacing = |index, glyph: &Adjustment| {
                    glyph.resolved_by.is_none_or(|first| first == start + index)
                };
                let opportunities = span
                    .iter()
                    .enumerate()
                    .filter(|&(index, glyph)| can_add_spacing(index, glyph))
                    .count();
                if opportunities > 1 {
                    let spacing = (length.length - used) / (opportunities - 1) as f32;
                    for (index, glyph) in span.iter_mut().enumerate() {
                        if can_add_spacing(index, glyph) {
                            // Spacing after the last cluster shifts following text.
                            glyph.advance += spacing;
                        }
                    }
                }
            }
            for glyph in span {
                glyph.resolved_by = Some(start);
            }
        }

        let mut order: Vec<_> = (0..self.positions.len()).collect();
        order.sort_unstable_by(|&a, &b| visual_order(a, b));
        let mut offsets = vec![PaintPoint::ZERO; self.positions.len()];
        let mut offset = 0.0;
        let mut line = None;
        for index in order {
            let cluster = &self.positions[index];
            if line != Some(cluster.line) {
                line = Some(cluster.line);
                offset = 0.0;
            }
            offsets[index].x = offset;
            offset += adjustments[index].advance - cluster.advance;
        }
        self.translate_clusters(&offsets);
        self.advance = 0.0;
        for (cluster, adjustment) in self.positions.iter_mut().zip(adjustments) {
            let scale = adjustment.glyph_scale;
            cluster.advance *= scale;
            self.advance += cluster.advance;
            if scale != 1.0 {
                let translate = f64::from(cluster.rect.x) * (1.0 - f64::from(scale));
                cluster.placement = Some(LayoutTransform2D::new([
                    scale.into(),
                    0.0,
                    0.0,
                    1.0,
                    translate,
                    0.0,
                ]));
            }
        }
        self.update_bounds();
    }

    pub fn place_glyphs(
        &mut self,
        coordinates: &[SvgTextPosition],
        paths: &[SvgTextPathSpan],
        style: &ComputedValues,
    ) {
        let writing_mode = style.clone_writing_mode();
        let vertical = writing_mode != writing_mode::T::HorizontalTb;
        let quarter_turn = std::f64::consts::FRAC_PI_2;
        let axis = if vertical {
            LayoutTransform2D::rotation(quarter_turn)
        } else {
            LayoutTransform2D::IDENTITY
        };
        let characters: Vec<_> = self.text.char_indices().collect();
        self.paint_transforms.clear();
        for (cluster_index, cluster) in self.positions.iter_mut().enumerate() {
            let Some(placement) = cluster.placement else {
                continue;
            };
            let index = characters.partition_point(|&(byte, _)| byte < cluster.range.start);
            let angle = coordinates
                .get(index)
                .and_then(|position| position.rotate)
                .unwrap_or_default();
            let rect = placement.map_rect(cluster.rect).bounding_rect();
            let upright = vertical
                && characters
                    .get(index)
                    .is_some_and(|&(_, character)| upright_glyph(character, style));
            let rotate_around = |point: PaintPoint, angle: f64| {
                LayoutTransform2D::translation(point.x, point.y)
                    .concatenate(LayoutTransform2D::rotation(angle))
                    .concatenate(LayoutTransform2D::translation(-point.x, -point.y))
            };
            let center = rect.x + rect.width * 0.5;
            let origin = PaintPoint::new(cluster.rect.x, cluster.baseline);
            let upright_rotation = if upright {
                rotate_around(
                    PaintPoint::new(center, rect.y + rect.height * 0.5),
                    -quarter_turn,
                )
            } else {
                LayoutTransform2D::IDENTITY
            };
            let rotation = if angle == 0.0 {
                placement
            } else {
                rotate_around(placement.map_point(origin), angle.to_radians())
                    .concatenate(placement)
            };
            let rotation = upright_rotation.concatenate(rotation);
            cluster.placement = if let Some(path) = text_path_at(paths, cluster.range.start) {
                let path = &paths[path];
                path.path
                    .glyph_transform(center.into(), path.start_offset)
                    .map(|path| path.concatenate(rotation))
            } else {
                if angle != 0.0 && placement.coefficients[0] != 1.0 {
                    // Paint stretches the rotated glyph along the inline axis. The
                    // API bounds are the rotated, already-stretched character cell.
                    self.paint_transforms.push((
                        cluster_index,
                        axis.concatenate(upright_rotation)
                            .concatenate(placement)
                            .concatenate(rotate_around(origin, angle.to_radians())),
                    ));
                }
                Some(axis.concatenate(rotation))
            };
        }
        self.update_bounds();
    }

    pub fn stroke_outset(&self) -> f32 {
        self.runs
            .iter()
            .filter_map(|run| run.stroke.as_ref())
            .map(|stroke| stroke.outline_outset(0.0))
            .fold(0.0, f32::max)
    }

    pub(super) fn ink_bounds(&self) -> LayoutRect {
        let outset = self.stroke_outset();
        let bounds =
            self.paint_transforms
                .iter()
                .fold(self.bounds, |bounds, (index, transform)| {
                    bounds.union(
                        transform
                            .map_rect(self.positions[*index].rect)
                            .bounding_rect(),
                    )
                });
        LayoutRect::new(
            bounds.x - outset,
            bounds.y - outset,
            bounds.width + 2.0 * outset,
            bounds.height + 2.0 * outset,
        )
    }

    pub const fn bounds(&self) -> LayoutRect {
        self.bounds
    }

    pub const fn advance(&self) -> f32 {
        self.advance
    }

    pub fn metrics_for_range(&self, range: Range<usize>) -> Option<(LayoutRect, f32)> {
        let start = self
            .positions
            .partition_point(|cluster| cluster.range.end <= range.start);
        self.positions[start..]
            .iter()
            .take_while(|cluster| cluster.range.start < range.end)
            .filter_map(|cluster| Some((cluster.bounds()?, cluster.advance)))
            .reduce(|(left, before), (right, after)| (left.union(right), before + after))
    }

    pub(super) fn hit_character_ranges(
        &self,
        point: crate::LayoutPoint,
    ) -> impl Iterator<Item = &Range<usize>> {
        let inside = self.bounds.contains(point);
        self.positions
            .iter()
            .rev()
            .take_while(move |_| inside)
            .filter(move |position| {
                position
                    .placement
                    .and_then(LayoutTransform2D::inverse)
                    .is_some_and(|inverse| position.rect.contains(inverse.map_point(point)))
            })
            .map(|position| &position.range)
    }

    pub fn retained_bytes(&self) -> usize {
        size_of::<Self>()
            + self.text.len()
            + self.positions.capacity() * size_of::<SvgClusterPosition>()
            + self.paint_transforms.capacity() * size_of::<(usize, LayoutTransform2D)>()
            + self
                .runs
                .iter()
                .map(|run| {
                    size_of::<SvgGlyphs>()
                        + size_of_val(run.glyphs.as_slice())
                        + size_of_val(run.normalized_coords.as_slice())
                        + size_of_val(run.clusters.as_slice())
                })
                .sum::<usize>()
            + self
                .positions
                .iter()
                .filter_map(|position| position.decorations.as_deref())
                .map(size_of_val)
                .sum::<usize>()
    }

    pub(super) fn paint_fragment_count(&self, brushes: &[SvgBrush]) -> usize {
        let placed = self.has_placements();
        self.runs
            .iter()
            .map(|run| {
                let per_run = 1
                    + run.shadows.len()
                    + run
                        .brushes
                        .iter()
                        .flatten()
                        .map(|id| match brushes.get(id.get() as usize - 1) {
                            None | Some(SvgBrush::Solid(_)) => 0,
                            Some(SvgBrush::Pattern(pattern)) => {
                                pattern.fragment_count.saturating_add(5)
                            }
                            _ => 6,
                        })
                        .sum::<usize>();
                per_run.saturating_mul(if placed { run.glyphs.len() } else { 1 })
            })
            .sum::<usize>()
            + self
                .positions
                .iter()
                .filter_map(|position| position.decorations.as_ref())
                .map(|decorations| decorations.iter().flatten().count())
                .sum::<usize>()
    }

    fn has_placements(&self) -> bool {
        self.positions
            .iter()
            .any(|position| position.placement != Some(LayoutTransform2D::IDENTITY))
    }

    fn glyph_placement(&self, range: &Range<usize>) -> Option<LayoutTransform2D> {
        self.paint_placement(self.cluster_index(range))
    }

    fn cluster_index(&self, range: &Range<usize>) -> usize {
        self.positions
            .partition_point(|position| position.range.end <= range.start)
    }

    fn paint_placement(&self, index: usize) -> Option<LayoutTransform2D> {
        match self
            .paint_transforms
            .binary_search_by_key(&index, |&(index, _)| index)
        {
            Ok(overridden) => Some(self.paint_transforms[overridden].1),
            Err(_) => self.positions.get(index)?.placement,
        }
    }

    fn paint_decorations(
        &self,
        snapshot: &mut PaintSnapshot,
        transform: LayoutTransform2D,
        indices: &[usize],
    ) {
        for &index in indices {
            let mut pending: Option<PaintTextDecoration> = None;
            for (cluster, position) in self.positions.iter().enumerate() {
                let decoration = self.paint_placement(cluster).and_then(|placement| {
                    let mut decoration = position.decorations.as_ref()?[index].clone()?;
                    decoration.transform = transform.concatenate(placement);
                    Some(decoration)
                });
                if let Some(pending) = &mut pending
                    && let Some(decoration) = &decoration
                    && (pending.x + pending.width - decoration.x).abs() < 0.001
                    && pending.y == decoration.y
                    && pending.thickness == decoration.thickness
                    && pending.color == decoration.color
                    && pending.style == decoration.style
                    && pending.transform == decoration.transform
                {
                    pending.width += decoration.width;
                    continue;
                }
                if let Some(pending) = pending.take() {
                    snapshot.push_fragment(PaintFragment::TextDecoration(pending));
                }
                pending = decoration;
            }
            if let Some(pending) = pending {
                snapshot.push_fragment(PaintFragment::TextDecoration(pending));
            }
        }
    }

    pub(super) fn paint(
        &self,
        snapshot: &mut PaintSnapshot,
        transform: LayoutTransform2D,
        brushes: &[SvgBrush],
    ) {
        let placed = self.has_placements();
        self.paint_decorations(snapshot, transform, &[0, 1]);
        for run in &self.runs {
            if run.color.alpha <= 0.0 && run.stroke.is_none() {
                continue;
            }
            let font = snapshot.intern_font(&run.font);
            let mut start = 0;
            while start < run.glyphs.len() {
                let placement = |index: usize| {
                    if placed {
                        self.glyph_placement(&run.clusters[index])
                    } else {
                        Some(LayoutTransform2D::IDENTITY)
                    }
                };
                let current = placement(start);
                let mut end = start + 1;
                while end < run.glyphs.len() && placement(end) == current {
                    end += 1;
                }
                if let Some(current) = current {
                    let glyphs = PaintGlyphRun {
                        font,
                        font_size: run.font_size,
                        normalized_coords: run.normalized_coords.clone(),
                        color: run.color,
                        glyph_skew_radians: run.glyph_skew,
                        glyph_embolden: run.glyph_embolden,
                        glyphs: run.glyphs[start..end].to_vec().into(),
                        text: Some(PaintTextSemantics {
                            text: self.text.clone(),
                            clusters: run.clusters[start..end].to_vec(),
                        }),
                        transform: transform.concatenate(current),
                        stroke: run.stroke.clone(),
                    };
                    let bounds = if run.brushes.iter().any(Option::is_some) {
                        let outset = 1.0
                            + run
                                .stroke
                                .as_ref()
                                .map_or(0.0, |stroke| stroke.outline_outset(0.0));
                        let bounds = run.clusters[start..end]
                            .iter()
                            .filter_map(|range| {
                                let index = self.cluster_index(range);
                                Some(
                                    self.paint_placement(index)?
                                        .map_rect(self.positions[index].rect)
                                        .bounding_rect(),
                                )
                            })
                            .reduce(LayoutRect::union)
                            .unwrap_or(self.bounds);
                        crate::overflow::outset_rect(bounds, outset, outset, outset, outset)
                    } else {
                        LayoutRect::default()
                    };
                    paint_glyph_run(snapshot, run, glyphs, brushes, transform, bounds);
                }
                start = end;
            }
        }
        self.paint_decorations(snapshot, transform, &[2]);
    }
}

fn apply_solid_text_brush<'a>(
    color: &mut PaintColor,
    brush: Option<&'a SvgBrush>,
) -> Option<&'a SvgBrush> {
    if let Some(SvgBrush::Solid(solid)) = brush {
        let alpha = color.alpha;
        *color = *solid;
        color.alpha *= alpha;
        None
    } else {
        brush
    }
}

fn paint_glyph_run(
    snapshot: &mut PaintSnapshot,
    run: &SvgGlyphs,
    mut glyphs: PaintGlyphRun,
    brushes: &[SvgBrush],
    transform: LayoutTransform2D,
    bounds: LayoutRect,
) {
    let brush = |index: usize| run.brushes[index].and_then(|id| brushes.get(id.get() as usize - 1));
    let fill = apply_solid_text_brush(&mut glyphs.color, brush(0));
    let stroke = glyphs
        .stroke
        .as_mut()
        .and_then(|stroke| apply_solid_text_brush(&mut stroke.color, brush(1)));
    for shadow in run.shadows.iter().rev() {
        snapshot.push_fragment(PaintFragment::TextShadow(PaintTextShadow {
            run: glyphs.clone(),
            color: shadow.color,
            offset: shadow.offset,
            blur_radius: shadow.blur_radius,
        }));
    }
    if fill.is_none() && stroke.is_none() {
        snapshot.push_fragment(PaintFragment::GlyphRun(glyphs));
        return;
    }

    let paint_fill = |snapshot: &mut PaintSnapshot| {
        if glyphs.color.alpha <= 0.0 {
            return;
        }
        let mut glyphs = glyphs.clone();
        glyphs.stroke = None;
        if let Some(fill) = fill {
            paint_text_with_brush(snapshot, glyphs, fill, bounds, transform);
        } else {
            snapshot.push_fragment(PaintFragment::GlyphRun(glyphs));
        }
    };
    let paint_stroke = |snapshot: &mut PaintSnapshot| {
        let Some(style) = &glyphs.stroke else { return };
        if style.color.alpha <= 0.0 {
            return;
        }
        let mut glyphs = glyphs.clone();
        if glyphs.color.alpha > 0.0 {
            glyphs.text = None;
        }
        glyphs.color = PaintColor::TRANSPARENT;
        if let Some(stroke) = stroke {
            paint_text_with_brush(snapshot, glyphs, stroke, bounds, transform);
        } else {
            snapshot.push_fragment(PaintFragment::GlyphRun(glyphs));
        }
    };
    if glyphs
        .stroke
        .as_ref()
        .is_some_and(|stroke| stroke.paint_first)
    {
        paint_stroke(snapshot);
        paint_fill(snapshot);
    } else {
        paint_fill(snapshot);
        paint_stroke(snapshot);
    }
}

fn text_path_at(paths: &[SvgTextPathSpan], index: usize) -> Option<usize> {
    let candidate = paths.partition_point(|path| path.range.end <= index);
    paths
        .get(candidate)
        .filter(|path| path.range.contains(&index))
        .map(|_| candidate)
}

fn upright_glyph(character: char, style: &ComputedValues) -> bool {
    use icu_properties::{CodePointMapData, props::VerticalOrientation as Orientation};
    match style.clone_text_orientation() {
        text_orientation::T::Upright => true,
        text_orientation::T::Sideways => false,
        text_orientation::T::Mixed => {
            matches!(
                style.clone_writing_mode(),
                writing_mode::T::VerticalRl | writing_mode::T::VerticalLr
            ) && matches!(
                CodePointMapData::<Orientation>::new().get(character),
                Orientation::Upright | Orientation::TransformedUpright
            )
        }
    }
}
