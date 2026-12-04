use std::sync::Arc;

use parley::{FontData, PositionedLayoutItem};
use style::{computed_values::text_anchor::T as TextAnchor, properties::ComputedValues};

use crate::{
    DocumentLayoutServices, LayoutRect, LayoutTransform2D, PaintColor, PaintFragment, PaintGlyph,
    PaintGlyphRun, PaintPoint, PaintSnapshot, PaintTextSemantics,
    stylo_to_parley::{svg_text_style, synthetic_embolden},
};

#[derive(Debug)]
pub struct SvgTextLayout {
    bounds: LayoutRect,
    advance: f32,
    color: PaintColor,
    text: Arc<str>,
    runs: Vec<SvgGlyphs>,
}

#[derive(Debug)]
struct SvgGlyphs {
    font: FontData,
    font_size: f32,
    normalized_coords: Vec<i16>,
    glyph_skew: Option<f32>,
    glyph_embolden: PaintPoint,
    glyphs: Vec<PaintGlyph>,
    clusters: Vec<std::ops::Range<usize>>,
}

impl SvgTextLayout {
    pub fn shape(
        services: &mut DocumentLayoutServices,
        text: Arc<str>,
        style: &ComputedValues,
        color: PaintColor,
        position: PaintPoint,
    ) -> Option<Self> {
        if text.is_empty() || !position.x.is_finite() || !position.y.is_finite() {
            return None;
        }
        let base_style = svg_text_style(style);
        let parley = services.parley_mut();
        let mut spans = Vec::new();
        for (index, character) in text.char_indices() {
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
                // Parley may split a layout Run around decorations or brush
                // changes. SVG's single style per text run keeps those spans
                // aligned. Export semantics need one range per glyph.
                let mut clusters = run
                    .visual_clusters()
                    .flat_map(|cluster| {
                        std::iter::repeat_n(cluster.text_range(), cluster.glyphs().count())
                    })
                    .collect::<Vec<_>>();
                if clusters.len() != positions.len() {
                    clusters.clear();
                }
                Some(SvgGlyphs {
                    font: run.font().font.clone(),
                    font_size: run.font_size(),
                    normalized_coords: run
                        .normalized_coords()
                        .iter()
                        .map(|coord| coord.to_bits())
                        .collect(),
                    glyph_skew: run.synthesis().skew().map(f32::to_radians),
                    glyph_embolden: synthetic_embolden(
                        run.font_size(),
                        base_style.brush.synthetic_bold
                            && run.synthesis().embolden_with_threshold(0.0),
                    ),

                    glyphs: positions,
                    clusters,
                })
            })
            .collect::<Vec<_>>();
        let bounds = LayoutRect::new(
            x + metrics.inline_min_coord,
            y + metrics.content_block_min_coord,
            metrics.inline_max_coord - metrics.inline_min_coord,
            metrics.content_block_max_coord - metrics.content_block_min_coord,
        );
        (!runs.is_empty()).then_some(Self {
            bounds,
            advance,
            color,
            text,
            runs,
        })
    }

    pub const fn bounds(&self) -> LayoutRect {
        self.bounds
    }

    pub const fn advance(&self) -> f32 {
        self.advance
    }

    pub fn retained_bytes(&self) -> usize {
        size_of::<Self>()
            + self.text.len()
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
    }

    pub(super) fn paint(&self, snapshot: &mut PaintSnapshot, transform: LayoutTransform2D) {
        if self.color.alpha <= 0.0 {
            return;
        }
        for run in &self.runs {
            let font = snapshot.intern_font(&run.font);
            snapshot.push_fragment(PaintFragment::GlyphRun(PaintGlyphRun {
                font,
                font_size: run.font_size,
                normalized_coords: run.normalized_coords.clone(),
                color: self.color,
                glyph_skew_radians: run.glyph_skew,
                glyph_embolden: run.glyph_embolden,
                glyphs: run.glyphs.clone(),
                text: (!run.clusters.is_empty()).then(|| PaintTextSemantics {
                    text: self.text.clone(),
                    clusters: run.clusters.clone(),
                }),
                transform,
                stroke: None,
            }));
        }
    }
}
