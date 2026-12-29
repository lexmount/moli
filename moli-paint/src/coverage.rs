//! Sparse coverage for solid Canvas paths. Use the same Vello stroker and
//! pixel grid as a cropped snapshot, stopping before the RGBA render pass.
use crate::geometry::{path_elements, to_backend_transform};
use crate::scene::{stroke_style, to_backend_color};
use moli_layout::{PaintColor, PaintFillRule, PaintPath, PaintStroke, PaintTransform2D};
use vello_common::{
    fearless_simd::Level,
    geometry::RectU16,
    strip::{StripFillSegment, visit_strip_fill_segments},
    strip_generator::{StripGenerator, StripStorage},
};

pub enum Path {
    Stroke(PaintStroke),
    Fill {
        path: PaintPath,
        transform: PaintTransform2D,
        rule: PaintFillRule,
        color: PaintColor,
    },
}

/// Coordinates are relative to the cropped raster, including its antialiasing fringe.
pub struct Draw {
    pub origin: [u32; 2],
    pub size: [u16; 2],
    pub path: Path,
}

struct Segment {
    x: u32,
    y: u32,
    width: u16,
    rows: u8,
    color: [u8; 4],
    offset: Option<u32>,
}

/// Each column in an edge segment carries coverage for up to four rows.
/// Interior runs have full coverage and need no per-pixel storage.
pub struct Run<'a> {
    pub x: u32,
    pub y: u32,
    pub width: u16,
    pub rows: u8,
    pub premultiplied: [u8; 4],
    pub columns: Option<&'a [[u8; 4]]>,
}

pub struct Coverage {
    segments: Vec<Segment>,
    alphas: Vec<u8>,
}

impl Coverage {
    /// Scratch belongs to this work group. In particular, a complex path
    /// cannot leave high-water allocations on an idle thread or isolate.
    pub fn rasterize(draws: &[Draw]) -> Self {
        let mut generator =
            StripGenerator::new(1, 1, Level::try_detect().unwrap_or(Level::baseline()));
        let mut storage = StripStorage::default();
        let mut segments = Vec::new();
        for draw in draws {
            let [w, h] = draw.size;
            if w == 0 || h == 0 {
                continue;
            }
            generator.reset(w, h);
            let color = match &draw.path {
                Path::Stroke(stroke) => {
                    if !stroke.width.is_finite() || stroke.width <= 0. || stroke.color.alpha <= 0. {
                        continue;
                    }
                    generator.generate_stroked_path(
                        path_elements(&stroke.path),
                        &stroke_style(stroke),
                        to_backend_transform(stroke.transform),
                        None,
                        &mut storage,
                        None,
                    );
                    stroke.color
                }
                Path::Fill {
                    path,
                    transform,
                    rule,
                    color,
                } => {
                    let fill = match rule {
                        PaintFillRule::NonZero => peniko::Fill::NonZero,
                        PaintFillRule::EvenOdd => peniko::Fill::EvenOdd,
                    };
                    generator.generate_filled_path(
                        path_elements(path),
                        fill,
                        to_backend_transform(*transform),
                        None,
                        &mut storage,
                        None,
                    );
                    *color
                }
            };
            let color = to_backend_color(color)
                .premultiply()
                .to_rgba8()
                .to_u8_array();
            // Replace mode resets strips for each path but appends the alpha
            // bytes. Their indices stay valid for this whole work group.
            let mut append = |fill: StripFillSegment, offset| {
                let rect = fill.pixel_rect();
                let width = w.min(rect.x1).saturating_sub(rect.x0);
                let rows = h.min(rect.y1).saturating_sub(rect.y0);
                if width != 0 && rows != 0 {
                    segments.push(Segment {
                        x: draw.origin[0] + u32::from(rect.x0),
                        y: draw.origin[1] + u32::from(rect.y0),
                        width,
                        rows: rows as u8,
                        color,
                        offset,
                    });
                }
            };
            visit_strip_fill_segments(
                &storage.strips,
                RectU16::new(0, 0, w.div_ceil(4), h.div_ceil(4)),
                &mut append,
                |add, edge| add(edge.fill, Some(edge.alpha_idx)),
                |add, fill| add(fill, None),
            );
        }
        Self {
            segments,
            alphas: storage.alphas,
        }
    }

    pub fn runs(&self) -> impl Iterator<Item = Run<'_>> {
        self.segments.iter().map(|segment| Run {
            x: segment.x,
            y: segment.y,
            width: segment.width,
            rows: segment.rows,
            premultiplied: segment.color,
            columns: segment.offset.map(|offset| {
                let start = offset as usize;
                self.alphas[start..start + 4 * usize::from(segment.width)]
                    .as_chunks::<4>()
                    .0
            }),
        })
    }
}
