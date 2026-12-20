//! Bounds in snapshot CSS pixels, before the page transform.

use std::ops::Range;

use anyrender_vello_cpu::GlyphMeasurer;
use moli_layout::{
    PaintBlendMode, PaintCompositeMode, PaintFilter, PaintFragment, PaintImage, PaintShape,
    PaintSnapshot, PaintStroke, PaintSvgImage, PaintTextShadow, PaintTransform2D,
};
use peniko::kurbo::{Affine, Rect};

use crate::geometry::{to_backend_rect, to_backend_rect_allow_empty, to_backend_transform};

use super::PdfError;

pub(super) const EFFECT_RASTER_SCALE: f32 = 2.0;

/// A conservative bound on PDF output, including any searchable text.
pub(super) enum PaintBounds {
    Empty,
    Bounded(Rect),
    Unknown,
}

impl PaintBounds {
    pub fn from_rect(rect: Rect) -> Self {
        if rect.is_finite() {
            Self::Bounded(rect)
        } else {
            Self::Unknown
        }
    }

    pub fn page_band(self) -> Option<Range<f64>> {
        match self {
            Self::Empty => None,
            Self::Bounded(rect) => Some(rect.y0..rect.y1),
            Self::Unknown => Some(f64::NEG_INFINITY..f64::INFINITY),
        }
    }

    pub fn outside(self, page: Rect) -> bool {
        match self {
            Self::Empty => true,
            Self::Bounded(rect) => {
                rect.x1 < page.x0 || rect.x0 > page.x1 || rect.y1 < page.y0 || rect.y0 > page.y1
            }
            Self::Unknown => false,
        }
    }
}

pub(super) fn primitive_bounds(
    snapshot: &PaintSnapshot,
    fragment: &PaintFragment,
    page_extent: f64,
) -> PaintBounds {
    let (bounds, transform) = match fragment {
        PaintFragment::Fill {
            shape, transform, ..
        } => {
            let bounds = match shape {
                PaintShape::Path(path) => to_backend_rect_allow_empty(path.bounds),
                _ => to_backend_rect(shape.bounds()),
            };
            (bounds, *transform)
        }
        PaintFragment::Border {
            rect, transform, ..
        }
        | PaintFragment::Image(PaintImage {
            destination: rect,
            transform,
            ..
        }) => (
            snapshot
                .pixel_grid()
                .snap_rect(*rect)
                .and_then(to_backend_rect),
            *transform,
        ),
        PaintFragment::SvgImage(image) => {
            let Some((svg, transform)) = crate::scene::positioned_svg_image(snapshot, image) else {
                return PaintBounds::Unknown;
            };
            if !svg.clips_viewport() {
                return PaintBounds::Unknown;
            }
            let size = svg.size();
            (
                Some(Rect::new(
                    0.0,
                    0.0,
                    f64::from(size.width),
                    f64::from(size.height),
                )),
                transform,
            )
        }
        PaintFragment::Tiles(tiles) => (
            crate::scene::tiles::grid_coverage(tiles.grid, snapshot.pixel_grid()),
            tiles.transform,
        ),
        PaintFragment::Stroke(stroke) => {
            if stroke.width <= 0.0 || stroke.color.alpha <= 0.0 {
                return PaintBounds::Empty;
            }
            (stroke_bounds(stroke), stroke.transform)
        }
        PaintFragment::TextDecoration(decoration) => {
            let Some(bounds) = crate::scene::text_decoration_bounds(decoration) else {
                return PaintBounds::Empty;
            };
            (Some(bounds), decoration.transform)
        }
        // The rasterizer uses this extent to allocate the shadow image.
        PaintFragment::BoxShadow(shadow) => {
            let bounds = box_shadow_bounds(shadow);
            return PaintBounds::from_rect(bounds.expand());
        }
        PaintFragment::TextShadow(shadow) => {
            return PaintBounds::from_rect(text_shadow_bounds(shadow).expand());
        }
        _ => return PaintBounds::Unknown,
    };
    let Some(bounds) = bounds else {
        return PaintBounds::Unknown;
    };
    let matrix = to_backend_transform(transform);
    // Include the operands so a large translation cannot hide rounding error.
    let [a, b, c, d, x, y] = matrix.as_coeffs();
    let max_x = bounds.x0.abs().max(bounds.x1.abs());
    let max_y = bounds.y0.abs().max(bounds.y1.abs());
    let rounding = (a.abs().max(b.abs()) * max_x
        + c.abs().max(d.abs()) * max_y
        + x.abs().max(y.abs())
        + page_extent)
        * f64::from(f32::EPSILON)
        * 4.0;
    let padding = 1.0 + rounding;
    PaintBounds::from_rect(matrix.transform_rect_bbox(bounds).inflate(padding, padding))
}

fn stroke_bounds(stroke: &PaintStroke) -> Option<Rect> {
    let outset = f64::from(stroke.width.max(0.0)) * f64::from(stroke.miter_limit.max(1.0));
    Some(to_backend_rect_allow_empty(stroke.path.bounds)?.inflate(outset, outset))
}

fn box_shadow_bounds(shadow: &moli_layout::PaintBoxShadow) -> Rect {
    let scale = f64::from(EFFECT_RASTER_SCALE);
    let bounds = crate::raster::box_shadow_bounds(shadow, scale);
    Affine::scale(scale.recip()).transform_rect_bbox(bounds)
}

fn text_shadow_bounds(shadow: &PaintTextShadow) -> Rect {
    let mut bounds = Rect::ZERO;
    for (i, glyph) in shadow.run.glyphs.iter().enumerate() {
        let point = Rect::new(
            glyph.x.into(),
            glyph.y.into(),
            glyph.x.into(),
            glyph.y.into(),
        );
        bounds = if i == 0 { point } else { bounds.union(point) };
    }
    let padding = (shadow.run.font_size * 2.0
        + shadow.blur_radius * 3.0
        + shadow.offset.x.abs().max(shadow.offset.y.abs())) as f64;
    to_backend_transform(shadow.run.transform).transform_rect_bbox(bounds.inflate(padding, padding))
}

/// The allocation extent for one raster primitive. An unknown extent uses
/// the current page. Glyph runs here use raster ink instead of native text bounds.
pub(super) fn raster_fragment_bounds(
    snapshot: &PaintSnapshot,
    fragment: &PaintFragment,
    glyphs: &mut GlyphMeasurer,
) -> Result<Option<Rect>, PdfError> {
    let (bounds, transform) = match fragment {
        PaintFragment::Fill {
            shape, transform, ..
        } => (super::rect(shape.bounds()), *transform),
        PaintFragment::Image(PaintImage {
            destination,
            transform,
            ..
        })
        | PaintFragment::SvgImage(PaintSvgImage {
            destination,
            transform,
            ..
        })
        | PaintFragment::Border {
            rect: destination,
            transform,
            ..
        } => {
            let Some(rect) = snapshot.pixel_grid().snap_rect(*destination) else {
                return Ok(None);
            };
            (super::rect(rect), *transform)
        }
        PaintFragment::Tiles(tiles) => {
            let Some(bounds) =
                crate::scene::tiles::grid_coverage(tiles.grid, snapshot.pixel_grid())
            else {
                return Ok(None);
            };
            (bounds, tiles.transform)
        }
        PaintFragment::Stroke(stroke) => {
            let Some(bounds) = stroke_bounds(stroke) else {
                return Ok(None);
            };
            (bounds, stroke.transform)
        }
        PaintFragment::TextDecoration(decoration) => (
            crate::scene::text_decoration_bounds(decoration).unwrap_or(Rect::ZERO),
            decoration.transform,
        ),
        PaintFragment::GlyphRun(run) => {
            return super::text::ink_bounds(snapshot, run, glyphs).map(Some);
        }
        PaintFragment::BoxShadow(shadow) => return Ok(Some(box_shadow_bounds(shadow))),
        PaintFragment::TextShadow(shadow) => return Ok(Some(text_shadow_bounds(shadow))),
        _ => return Ok(None),
    };
    Ok(Some(
        to_backend_transform(transform).transform_rect_bbox(bounds),
    ))
}

pub(super) struct RasterGroup {
    /// Full allocation extent, before restricting it to a page's required input.
    pub extent: Option<Rect>,
    pub input_padding: f64,
    pub reads_page: bool,
    can_cull: bool,
}

impl RasterGroup {
    pub fn prepare(
        snapshot: &PaintSnapshot,
        fragments: &[PaintFragment],
        glyphs: &mut GlyphMeasurer,
    ) -> Result<Self, PdfError> {
        let mut extent: Option<Rect> = None;
        let mut bounded = true;
        let mut input_padding = 0.0;
        let mut can_cull = true;
        let mut depth = 0usize;
        let mut reads_page = false;
        for fragment in fragments {
            let local = match fragment {
                PaintFragment::PushLayer {
                    filters,
                    transform,
                    composite,
                    blend_mode,
                    ..
                } => {
                    depth += 1;
                    if *composite != PaintCompositeMode::SrcOver
                        || *blend_mode == PaintBlendMode::PlusLighter
                    {
                        can_cull = false;
                    }
                    input_padding += filters
                        .iter()
                        .map(|f| filter_padding(f, *transform))
                        .sum::<f64>();
                    let [PaintFilter::SvgGraph(graph)] = filters.as_ref() else {
                        continue;
                    };
                    // A graph can paint with empty input. Preserve the existing
                    // allocation for it and keep it eligible on every page.
                    can_cull = false;
                    let output = super::rect(graph.nodes().last().unwrap().region)
                        .intersect(super::rect(graph.region()));
                    if output.width() <= 0.0 || output.height() <= 0.0 {
                        continue;
                    }
                    to_backend_transform(*transform).transform_rect_bbox(output)
                }
                PaintFragment::PushClip { .. } => {
                    depth += 1;
                    continue;
                }
                PaintFragment::PopLayer => {
                    depth -= 1;
                    continue;
                }
                PaintFragment::Backdrop {
                    ancestor_layers,
                    clip,
                    transform,
                    filters,
                } => {
                    reads_page |= *ancestor_layers >= depth;
                    input_padding += filters
                        .iter()
                        .map(|filter| filter_padding(filter, *transform))
                        .sum::<f64>();
                    to_backend_transform(*transform).transform_rect_bbox(super::rect(clip.bounds()))
                }
                _ if !bounded => continue,
                _ => {
                    let Some(bounds) = raster_fragment_bounds(snapshot, fragment, glyphs)? else {
                        bounded = false;
                        continue;
                    };
                    bounds
                }
            };
            if local.width() > 0.0 && local.height() > 0.0 {
                extent = Some(extent.map_or(local, |bounds| bounds.union(local)));
            }
        }
        let extent = bounded.then(|| {
            extent.map_or(Rect::ZERO, |bounds| {
                bounds.inflate(input_padding, input_padding)
            })
        });
        Ok(Self {
            extent,
            input_padding,
            reads_page,
            can_cull,
        })
    }

    pub fn page_bounds(&self) -> PaintBounds {
        let Some(extent) = self
            .extent
            .filter(|_| self.can_cull && self.input_padding.is_finite())
        else {
            return PaintBounds::Unknown;
        };
        if extent.width() <= 0.0 || extent.height() <= 0.0 {
            return PaintBounds::Empty;
        }
        // Keep pages whose padded input window can touch the raster extent.
        // An image drawn from that window can also enable native text on the page.
        let padding = self.input_padding.max(0.0);
        PaintBounds::from_rect(extent.inflate(padding, padding))
    }
}

fn filter_padding(filter: &PaintFilter, transform: PaintTransform2D) -> f64 {
    let radius = match filter {
        PaintFilter::Blur(radius) => radius * 3.0,
        PaintFilter::Offset(offset) => offset.x.abs().max(offset.y.abs()),
        PaintFilter::DropShadow {
            offset,
            blur_radius,
            ..
        } => blur_radius * 3.0 + offset.x.abs().max(offset.y.abs()),
        // SVG graphs rasterize their requested input regions themselves.
        _ => 0.0,
    };
    let [a, b, c, d, _, _] = transform.coefficients;
    f64::from(radius) * (a.abs() + c.abs()).max(b.abs() + d.abs())
}
