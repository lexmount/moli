use std::{ops::Range, sync::Arc};

use kurbo::{BezPath, ParamCurve, ParamCurveArclen, PathSeg};
use parley::{FontData, PositionedLayoutItem};
use style::{
    computed_values::text_anchor::T as TextAnchor, properties::ComputedValues,
    servo_arc::Arc as ServoArc,
};

use crate::{
    DocumentLayoutServices, LayoutRect, LayoutTransform2D, PaintColor, PaintFragment, PaintGlyph,
    PaintGlyphRun, PaintPoint, PaintSnapshot, PaintTextSemantics, PaintTextStroke,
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
    glyph_transform: LayoutTransform2D,
}

pub struct SvgTextSpan {
    pub range: Range<usize>,
    pub style: ServoArc<ComputedValues>,
    pub color: PaintColor,
    pub stroke: Option<PaintTextStroke>,
}

#[derive(Debug)]
struct SvgClusterPosition {
    range: Range<usize>,
    rect: LayoutRect,
    advance: f32,
    baseline: f32,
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
    clusters: Vec<std::ops::Range<usize>>,
    glyph_transforms: Option<Vec<Option<LayoutTransform2D>>>,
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
            base_style.brush.color = input.color;
            base_style.brush.stroke = input.stroke;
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
        for (start, end, style) in spans {
            let index = builder.push_style(style);
            builder.push_style_run(index, start..end);
        }
        let mut shaped = builder.build(&text);
        shaped.break_all_lines(None);
        let line = shaped.lines().next()?;
        let metrics = line.metrics();
        let advance = metrics.advance;
        let x = position.x
            - match style.clone_text_anchor() {
                TextAnchor::Start => 0.0,
                TextAnchor::Middle => advance * 0.5,
                TextAnchor::End => advance,
            };
        let y = position.y - metrics.baseline;
        let mut glyph_run_index = None;
        let mut cluster_ranges = Vec::new().into_iter();
        let runs = line
            .items()
            .filter_map(|item| {
                let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                    return None;
                };
                let run = glyphs.run();
                let positions = glyphs
                    .positioned_glyphs()
                    .map(|glyph| PaintGlyph {
                        id: glyph.id,
                        x: x + glyph.x,
                        y: y + glyph.y,
                    })
                    .collect::<Vec<_>>();
                if positions.is_empty() {
                    return None;
                }
                if glyph_run_index != Some(run.index()) {
                    cluster_ranges = glyph_cluster_ranges(run).into_iter();
                    glyph_run_index = Some(run.index());
                }
                let clusters = cluster_ranges
                    .by_ref()
                    .take(positions.len())
                    .collect::<Vec<_>>();
                let brush = &glyphs.style().brush;
                Some(SvgGlyphs {
                    font: run.font().font.clone(),
                    color: brush.color,
                    stroke: brush.stroke,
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

                    glyphs: positions,
                    clusters,
                    glyph_transforms: None,
                })
            })
            .collect::<Vec<_>>();
        let bounds = LayoutRect::new(
            x + metrics.inline_min_coord,
            y + metrics.content_block_min_coord,
            metrics.inline_max_coord - metrics.inline_min_coord,
            metrics.content_block_max_coord - metrics.content_block_min_coord,
        );
        let mut positions = Vec::new();
        let mut offset = x + metrics.offset;
        for run in line.runs().take_while(|_| collect_positions) {
            let font = run.font_metrics();
            let top = position.y - font.ascent;
            let height = font.ascent + font.descent;
            for cluster in run.visual_clusters() {
                let advance = cluster.advance();
                let next = offset + advance;
                positions.push(SvgClusterPosition {
                    range: cluster.text_range(),
                    rect: LayoutRect::new(offset.min(next), top, advance.abs(), height),
                    advance,
                    baseline: position.y,
                });
                offset = next;
            }
        }
        positions.sort_unstable_by_key(|cluster| cluster.range.start);
        (!runs.is_empty()).then_some(Self {
            bounds,
            advance,
            text,
            runs,
            positions,
            glyph_transform: LayoutTransform2D::IDENTITY,
        })
    }

    pub fn place_on_path(&mut self, path: &SvgTextPath, offset: f64) {
        let transformations: Vec<_> = self
            .positions
            .iter()
            .map(|position| {
                let center = f64::from(position.rect.x) + f64::from(position.rect.width) * 0.5;
                path.glyph_transform(center, offset)
            })
            .collect();
        for run in &mut self.runs {
            run.glyph_transforms = Some(
                run.clusters
                    .iter()
                    .map(|range| {
                        let index = self
                            .positions
                            .partition_point(|position| position.range.end <= range.start);
                        transformations.get(index).copied().flatten()
                    })
                    .collect(),
            );
        }
        let mut transformations = transformations.into_iter();
        self.positions.retain_mut(|position| {
            if let Some(transform) = transformations.next().flatten() {
                position.rect = transform.map_rect(position.rect).bounding_rect();
                true
            } else {
                false
            }
        });
        self.bounds = self
            .positions
            .iter()
            .map(|position| position.rect)
            .reduce(LayoutRect::union)
            .unwrap_or_default();
    }

    pub fn position_glyphs(
        &mut self,
        x: &[f32],
        y: &[f32],
        dx: &[f32],
        dy: &[f32],
        baseline: f32,
        style: &ComputedValues,
    ) {
        let characters = self
            .text
            .char_indices()
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        let mut offsets = Vec::with_capacity(self.positions.len());
        let mut chunks = Vec::new();
        let (mut current_x, mut current_y) = (0.0, 0.0);
        let mut chunk_start = (0, 0.0);
        let anchor = match style.clone_text_anchor() {
            TextAnchor::Start => 0.0,
            TextAnchor::Middle => 0.5,
            TextAnchor::End => 1.0,
        };
        for (index, position) in self.positions.iter().enumerate() {
            let character = characters.partition_point(|&offset| offset < position.range.start);
            let absolute_x = x.get(character).copied();
            let absolute_y = y.get(character).copied();
            if index != 0 && (absolute_x.is_some() || absolute_y.is_some()) {
                chunks.push((chunk_start.0..index, (current_x - chunk_start.1) * anchor));
            }
            current_x = absolute_x.unwrap_or(current_x) + dx.get(character).copied().unwrap_or(0.0);
            current_y = absolute_y.unwrap_or(current_y) + dy.get(character).copied().unwrap_or(0.0);
            if index == 0 || absolute_x.is_some() || absolute_y.is_some() {
                chunk_start = (index, current_x);
            }
            offsets.push(PaintPoint::new(
                current_x - position.rect.x,
                current_y - baseline,
            ));
            current_x += position.advance;
        }
        chunks.push((
            chunk_start.0..offsets.len(),
            (current_x - chunk_start.1) * anchor,
        ));
        for (span, shift) in chunks {
            for offset in &mut offsets[span] {
                offset.x -= shift;
            }
        }
        for run in &mut self.runs {
            for (glyph, cluster) in run.glyphs.iter_mut().zip(&run.clusters) {
                let index = self
                    .positions
                    .partition_point(|position| position.range.end <= cluster.start);
                if let Some(offset) = offsets.get(index) {
                    glyph.x += offset.x;
                    glyph.y += offset.y;
                }
            }
        }
        for (position, offset) in self.positions.iter_mut().zip(offsets) {
            position.rect.x += offset.x;
            position.rect.y += offset.y;
            position.baseline += offset.y;
        }
        self.bounds = self
            .positions
            .iter()
            .map(|position| position.rect)
            .reduce(LayoutRect::union)
            .unwrap_or_default();
    }

    pub fn adjust_length(
        &mut self,
        desired: f32,
        stretch: bool,
        anchor: f32,
        style: &ComputedValues,
    ) {
        if self.advance <= 0.0 || !desired.is_finite() || desired < 0.0 {
            return;
        }
        if stretch {
            let scale = f64::from(desired) / f64::from(self.advance);
            let translation = f64::from(anchor) * (1.0 - scale);
            let transform = LayoutTransform2D::new([scale, 0.0, 0.0, 1.0, translation, 0.0]);
            self.glyph_transform = transform;
            self.bounds = transform.map_rect(self.bounds).bounding_rect();
            for position in &mut self.positions {
                position.rect = transform.map_rect(position.rect).bounding_rect();
                position.advance = (f64::from(position.advance) * scale) as f32;
            }
            self.advance = desired;
        } else {
            let Some(gaps) = self
                .positions
                .len()
                .checked_sub(1)
                .filter(|&count| count > 0)
            else {
                return;
            };
            let difference = desired - self.advance;
            let step = difference / gaps as f32;
            let shift = -difference
                * match style.clone_text_anchor() {
                    TextAnchor::Start => 0.0,
                    TextAnchor::Middle => 0.5,
                    TextAnchor::End => 1.0,
                };
            let mut ranks: Vec<usize> = (0..self.positions.len()).collect();
            ranks.sort_by(|&left, &right| {
                self.positions[left]
                    .rect
                    .x
                    .total_cmp(&self.positions[right].rect.x)
            });
            let mut adjustments = vec![0.0; self.positions.len()];
            for (index, rank) in ranks.into_iter().enumerate() {
                adjustments[rank] = shift + step * index as f32;
            }
            for run in &mut self.runs {
                for (glyph, cluster) in run.glyphs.iter_mut().zip(&run.clusters) {
                    let index = self
                        .positions
                        .partition_point(|position| position.range.end <= cluster.start);
                    if let Some(adjustment) = adjustments.get(index) {
                        glyph.x += adjustment;
                    }
                }
            }
            for (position, adjustment) in self.positions.iter_mut().zip(adjustments) {
                position.rect.x += adjustment;
            }
            self.bounds = self
                .positions
                .iter()
                .map(|position| position.rect)
                .reduce(LayoutRect::union)
                .unwrap_or_default();
        }
    }

    pub fn rotate_glyphs(&mut self, degrees: &[f64]) {
        if degrees.is_empty() {
            return;
        }
        let characters = self
            .text
            .char_indices()
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        let placements: Vec<_> = self
            .positions
            .iter()
            .map(|position| {
                let index = characters.partition_point(|&offset| offset < position.range.start);
                let angle = degrees[index.min(degrees.len() - 1)].to_radians();
                let (sin, cos) = angle.sin_cos();
                let (x, y) = (f64::from(position.rect.x), f64::from(position.baseline));
                LayoutTransform2D::new([
                    cos,
                    sin,
                    -sin,
                    cos,
                    x * (1.0 - cos) + y * sin,
                    y * (1.0 - cos) - x * sin,
                ])
            })
            .collect();
        for run in &mut self.runs {
            run.glyph_transforms = Some(
                run.clusters
                    .iter()
                    .map(|range| {
                        let index = self
                            .positions
                            .partition_point(|position| position.range.end <= range.start);
                        placements.get(index).copied()
                    })
                    .collect(),
            );
        }
        for (position, transform) in self.positions.iter_mut().zip(placements) {
            position.rect = transform.map_rect(position.rect).bounding_rect();
        }
        self.bounds = self
            .positions
            .iter()
            .map(|position| position.rect)
            .reduce(LayoutRect::union)
            .unwrap_or_default();
    }

    pub(super) fn ink_bounds(&self) -> LayoutRect {
        let outset = self
            .runs
            .iter()
            .filter_map(|run| run.stroke)
            .map(|stroke| PaintTextStroke::ink_outset(stroke.width, 0.0))
            .fold(0.0, f32::max);
        LayoutRect::new(
            self.bounds.x - outset,
            self.bounds.y - outset,
            self.bounds.width + 2.0 * outset,
            self.bounds.height + 2.0 * outset,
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
            .map(|cluster| (cluster.rect, cluster.advance))
            .reduce(|(left, before), (right, after)| (left.union(right), before + after))
    }

    pub fn retained_bytes(&self) -> usize {
        size_of::<Self>()
            + self.text.len()
            + self.positions.capacity() * size_of::<SvgClusterPosition>()
            + self
                .runs
                .iter()
                .map(|run| {
                    size_of::<SvgGlyphs>()
                        + size_of_val(run.glyphs.as_slice())
                        + size_of_val(run.normalized_coords.as_slice())
                        + size_of_val(run.clusters.as_slice())
                        + run.glyph_transforms.as_deref().map_or(0, size_of_val)
                })
                .sum::<usize>()
    }

    pub(super) fn paint_fragment_count(&self) -> usize {
        self.runs
            .iter()
            .map(|run| run.glyph_transforms.as_ref().map_or(1, Vec::len))
            .sum()
    }

    pub(super) fn paint(&self, snapshot: &mut PaintSnapshot, transform: LayoutTransform2D) {
        let transform = transform.concatenate(self.glyph_transform);
        for run in &self.runs {
            if run.color.alpha <= 0.0 && run.stroke.is_none() {
                continue;
            }
            let font = snapshot.intern_font(&run.font);
            let fragment = |glyphs, clusters: Vec<Range<usize>>, transform| {
                PaintFragment::GlyphRun(PaintGlyphRun {
                    font,
                    font_size: run.font_size,
                    normalized_coords: run.normalized_coords.clone(),
                    color: run.color,
                    glyph_skew_radians: run.glyph_skew,
                    glyph_embolden: run.glyph_embolden,
                    glyphs,
                    text: (!clusters.is_empty()).then(|| PaintTextSemantics {
                        text: self.text.clone(),
                        clusters,
                    }),
                    transform,
                    stroke: run.stroke,
                })
            };
            if let Some(placements) = &run.glyph_transforms {
                for ((glyph, range), placement) in
                    run.glyphs.iter().zip(&run.clusters).zip(placements)
                {
                    if let Some(placement) = placement {
                        snapshot.push_fragment(fragment(
                            vec![*glyph],
                            vec![range.clone()],
                            transform.concatenate(*placement),
                        ));
                    }
                }
            } else {
                snapshot.push_fragment(fragment(
                    run.glyphs.clone(),
                    run.clusters.clone(),
                    transform,
                ));
            }
        }
    }
}
