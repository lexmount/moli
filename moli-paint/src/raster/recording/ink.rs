//! Device ink for text primitives, bound to the same paint-event identity
//! across scene publications. Each entry also names its exact source command.

use std::collections::HashMap;

use anyrender_vello_cpu::GlyphMeasurer;
use moli_layout::{PaintFragment, PaintGlyphRun, PaintSnapshot, PaintTextDecorationStyle};
use peniko::kurbo::{Affine, Rect};
use vello_common::{
    filter::FilterData,
    filter_effects::{EdgeMode, Filter, FilterPrimitive},
    tile::Tile,
};

use crate::{
    geometry::{device_transform, finite_nonnegative, finite_or_zero},
    scene::{glyph_ink, text_shadow_blur},
};

type TextIdentity = (Option<u64>, usize);

pub(super) struct TextInk {
    entries: HashMap<TextIdentity, TextInkEntry>,
    pub(super) measured: usize,
    pub(super) reused: usize,
}

struct TextInkEntry {
    index: usize,
    bounds: Result<Option<Rect>, ()>,
}

pub(super) struct TextInkBuilder<'a> {
    measurer: &'a mut GlyphMeasurer,
    previous: Option<(&'a PaintSnapshot, &'a TextInk)>,
    current: TextInk,
}

impl<'a> TextInkBuilder<'a> {
    pub(super) fn new(
        measurer: &'a mut GlyphMeasurer,
        previous: Option<(&'a PaintSnapshot, &'a TextInk)>,
    ) -> Self {
        let entries = HashMap::with_capacity(previous.map_or(0, |(_, ink)| ink.entries.len()));
        Self {
            measurer,
            previous,
            current: TextInk {
                entries,
                measured: 0,
                reused: 0,
            },
        }
    }

    /// Return None for commands without text. A failed measurement preserves
    /// the old conservative damage behavior.
    pub(super) fn bounds(
        &mut self,
        identity: TextIdentity,
        snapshot: &PaintSnapshot,
        index: usize,
        scale: f64,
    ) -> Option<Result<Option<Rect>, ()>> {
        let fragment = &snapshot.fragments[index];
        if let PaintFragment::TextDecoration(line) = fragment {
            let x = f64::from(finite_or_zero(line.x));
            let y = f64::from(finite_or_zero(line.y));
            let thickness = f64::from(finite_nonnegative(line.thickness));
            let width = f64::from(finite_nonnegative(line.width));
            if width == 0.0 || thickness == 0.0 {
                return Some(Ok(None));
            }
            let cap = thickness * 0.5;
            let outset = match line.style {
                PaintTextDecorationStyle::Solid
                | PaintTextDecorationStyle::Dotted
                | PaintTextDecorationStyle::Dashed => cap,
                PaintTextDecorationStyle::Double => thickness + cap,
                // The default miter limit bounds joins at the wave peaks.
                PaintTextDecorationStyle::Wavy => (1.5 * thickness).max(1.0) + 4.0 * cap,
            };
            let horizontal = if line.style == PaintTextDecorationStyle::Wavy {
                4.0 * cap
            } else {
                cap
            };
            let rect = Rect::new(
                x - horizontal,
                y - outset,
                x + width + horizontal,
                y + outset,
            );
            return Some(Ok(Some(
                device_transform(line.transform, scale).transform_rect_bbox(rect),
            )));
        }
        if !matches!(
            fragment,
            PaintFragment::GlyphRun(_) | PaintFragment::TextShadow(_)
        ) {
            return None;
        }
        let reuse = self
            .previous
            .filter(|(old, _)| old.surface.device_scale == snapshot.surface.device_scale)
            .and_then(|(old, ink)| {
                let entry = ink.entries.get(&identity)?;
                same_ink(old, &old.fragments[entry.index], snapshot, fragment)
                    .then_some(entry.bounds)
            });
        let bounds = if let Some(bounds) = reuse {
            self.current.reused += 1;
            bounds
        } else {
            self.current.measured += 1;
            match fragment {
                PaintFragment::GlyphRun(run) => {
                    glyph_ink(self.measurer, snapshot, run, None, scale)
                }
                PaintFragment::TextShadow(shadow) => glyph_ink(
                    self.measurer,
                    snapshot,
                    &shadow.run,
                    Some(shadow.offset),
                    scale,
                )
                .and_then(|ink| {
                    ink.map(|ink| shadow_ink(ink, text_shadow_blur(shadow), scale))
                        .transpose()
                }),
                _ => unreachable!("text primitive"),
            }
        };
        self.current
            .entries
            .insert(identity, TextInkEntry { index, bounds });
        Some(bounds)
    }

    pub(super) fn finish(self) -> TextInk {
        self.current
    }
}

fn same_ink(
    old: &PaintSnapshot,
    before: &PaintFragment,
    new: &PaintSnapshot,
    after: &PaintFragment,
) -> bool {
    let (a, b) = match (before, after) {
        (PaintFragment::GlyphRun(a), PaintFragment::GlyphRun(b)) => {
            let stroke_width = |run: &PaintGlyphRun| {
                run.stroke
                    .as_ref()
                    .filter(|style| style.color.alpha > 0.0)
                    .map(|style| finite_nonnegative(style.width()))
                    .unwrap_or(0.0)
            };
            if stroke_width(a) != stroke_width(b) {
                return false;
            }
            (a, b)
        }
        (PaintFragment::TextShadow(a), PaintFragment::TextShadow(b)) => {
            if a.offset != b.offset || text_shadow_blur(a) != text_shadow_blur(b) {
                return false;
            }
            (&a.run, &b.run)
        }
        _ => return false,
    };
    a.font_size == b.font_size
        && a.normalized_coords == b.normalized_coords
        && a.glyph_skew_radians == b.glyph_skew_radians
        && a.glyph_embolden == b.glyph_embolden
        && a.glyphs == b.glyphs
        && a.transform == b.transform
        && old.font(a.font) == new.font(b.font)
}

fn shadow_ink(ink: Rect, blur: f32, scale: f64) -> Result<Rect, ()> {
    if blur == 0.0 {
        return Ok(ink);
    }
    // Extremely large filters retain the general unbounded fallback.
    if !scale.is_finite() || scale <= 0.0 || f64::from(blur) * scale > 512.0 {
        return Err(());
    }
    let filter = Filter::from_primitive(FilterPrimitive::GaussianBlur {
        std_deviation: blur,
        edge_mode: EdgeMode::None,
    });
    let plan = FilterData::new(filter, Affine::scale(scale));
    let padding = plan.filter_padding;
    // The filter output uses the source's snapped strip bounds as well as the
    // backend's snapped padding. Keep one strip tile of phase margin.
    Ok(Rect::new(
        ink.x0 - f64::from(padding.left + Tile::WIDTH),
        ink.y0 - f64::from(padding.top + Tile::HEIGHT),
        ink.x1 + f64::from(padding.right + Tile::WIDTH),
        ink.y1 + f64::from(padding.bottom + Tile::HEIGHT),
    ))
}
