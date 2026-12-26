//! Execute finite image and brush grids within the current output region.

use std::ops::Range;

use anyrender::{ImageRenderer, PaintScene};
use anyrender_vello_cpu::VelloCpuImageRenderer;
use moli_layout::{
    LayoutSize, LayoutTransform2D, PaintColor, PaintImageSampling, PaintPixelGrid, PaintSnapshot,
    PaintTileAxis, PaintTileGrid, PaintTileSource, PaintTiles, PaintViewport, svg::SvgPaintScene,
};
use peniko::kurbo::{Affine, Point, Rect};
use peniko::{
    Blob, Extend, Fill, ImageAlphaType, ImageBrush, ImageData, ImageFormat, ImageQuality,
    ImageSampler,
};

use super::{
    brush::paint_fill,
    image::{raster_brush, raster_scale, svg_scene_snapshot},
};
use crate::geometry::{device_transform, to_backend_rect};
use crate::raster::{RasterPaintResources, capture_bounds, paint_fragment_stream};
use crate::{PaintError, raster_buffer_layout};

pub(crate) const MAX_VECTOR_TILES: usize = 4096;

pub(super) fn paint_tiles(
    scene: &mut impl PaintScene,
    snapshot: &PaintSnapshot,
    tiles: &PaintTiles,
    scale: f64,
    output: Rect,
    input: Rect,
    resources: &mut RasterPaintResources,
) -> Result<(), PaintError> {
    let Some(grid) = ResolvedTileGrid::new(tiles.grid, snapshot.pixel_grid()) else {
        return Ok(());
    };
    let coverage = grid.coverage;
    let Some(source) = to_backend_rect(tiles.source_rect) else {
        return Ok(());
    };
    let transform = device_transform(tiles.transform, scale);
    let inverse = transform.inverse();
    if !inverse.is_finite() {
        return Ok(());
    }
    let device_coverage = transform.transform_rect_bbox(coverage);
    let visible = device_coverage.intersect(input);
    if visible.is_zero_area() {
        return Ok(());
    }

    if let PaintTileSource::Image(id, sampling) = tiles.source {
        let Some(resource) = snapshot.image(id) else {
            return Ok(());
        };
        let dimensions = resource.dimensions();
        let whole = source == Rect::new(0., 0., f64::from(dimensions.0), f64::from(dimensions.1));
        // A repeated background uses the size of one tile. Border slices
        // still sample original pixels so adjacent cut lines agree.
        let stretch = if whole {
            raster_scale(
                transform,
                dimensions,
                (grid.x.max_size(), grid.y.max_size()),
                sampling,
            )
        } else {
            1.
        };
        let Some(image) = resource.pixels_at_scale(stretch)? else {
            return Ok(());
        };
        if image.width == 0 || image.height == 0 {
            return Ok(());
        }
        let full = Rect::new(0.0, 0.0, f64::from(image.width), f64::from(image.height));
        let source = if whole { full } else { source };
        if whole
            && !tiles.grid.snap_tiles
            && [grid.x.axis, grid.y.axis]
                .iter()
                .all(|axis| axis.step == axis.size)
        {
            let brush = raster_brush(image, sampling, Extend::Repeat, Extend::Repeat);
            let tile = Rect::from_origin_size(
                (grid.x.axis.start, grid.y.axis.start),
                (grid.x.axis.size, grid.y.axis.size),
            );
            scene.fill(
                Fill::NonZero,
                transform,
                brush.as_ref(),
                Some(source_transform(source, tile)),
                &coverage,
                anyrender::AntiAliasing::Enabled,
            );
        } else if let Some(texture) = Texture::new(
            &image.rgba,
            image.width,
            image.height,
            source,
            sampling,
            false,
        ) {
            paint_sampled_tiles(scene, texture, grid, visible, output, transform, inverse)?;
        }
        return Ok(());
    }

    let svg = match tiles.source {
        PaintTileSource::Svg(id, viewport) => {
            let Some(resource) = snapshot.svg_image(id) else {
                return Ok(());
            };
            Some((&resource.image, viewport))
        }
        _ => None,
    };
    let tile_ranges = |bounds| {
        let local = inverse.transform_rect_bbox(bounds).intersect(coverage);
        (
            grid.x.visible_tiles(local.x0, local.x1),
            grid.y.visible_tiles(local.y0, local.y1),
        )
    };
    // A damage band must choose the same resolution and sampler as the full
    // paint, even if another stream has evicted the period in the meantime.
    let pattern_bounds = if svg.is_some() && resources.cache.is_some() {
        // Preserve the extra input requested by a surrounding filter.
        device_coverage.intersect(capture_bounds(snapshot.surface)?.union(input))
    } else {
        visible
    };
    let (columns, rows) = tile_ranges(pattern_bounds);
    let densely_repeated = columns.len().saturating_mul(rows.len()) > MAX_VECTOR_TILES;

    // Record a single period in tile-local coordinates. Only the brush
    // moves when the pattern scrolls. A spaced repeat includes transparent
    // pixels after the cropped content, even when only one gap is visible.
    if let Some((svg, viewport)) = svg
        && resources.cache.is_some()
        && (grid.x.axis.count > 1 || grid.y.axis.count > 1)
        && svg.clips_viewport()
        && let [a, 0.0, 0.0, d, x, y] = transform.as_coeffs()
        && let Some((left, width, pitch_x)) = grid.x.repeat_span(columns, a, x)
        && let Some((top, height, pitch_y)) = grid.y.repeat_span(rows, d, y)
        // Decide whether a whole period is worthwhile before looking it up.
        && f64::from(pitch_x) * f64::from(pitch_y) <= pattern_bounds.area()
    {
        let target = Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
        let placement = svg_tile_transform(svg, viewport, source_transform(source, target));
        if let Some(image) =
            resources.svg_pattern(svg, [pitch_x, pitch_y], [width, height], placement)?
        {
            let brush = raster_brush(
                image,
                PaintImageSampling::Nearest,
                Extend::Repeat,
                Extend::Repeat,
            );
            scene.fill(
                Fill::NonZero,
                Affine::IDENTITY,
                brush.as_ref(),
                Some(Affine::translate((left, top))),
                &device_coverage,
                anyrender::AntiAliasing::Enabled,
            );
            return Ok(());
        }
    }
    // Sample one bounded SVG tile for filters and dense grids. The one-shot
    // raster path runs software effects and samples cropped border slices too.
    if let Some((svg, viewport)) = svg
        && (densely_repeated || svg.requires_raster_tiles())
    {
        let [a, b, c, d, _, _] = transform.as_coeffs();
        let width = (grid.x.axis.size * a.hypot(b)).ceil().clamp(1.0, 1024.0) as u32;
        let height = (grid.y.axis.size * c.hypot(d)).ceil().clamp(1.0, 1024.0) as u32;
        let target = Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
        let placement = svg_tile_transform(svg, viewport, source_transform(source, target));
        let mut tile = PaintSnapshot::new(
            PaintViewport::new(width, height, 1.0),
            PaintColor::TRANSPARENT,
        );
        svg.paint_image(&mut tile, placement);
        let image = crate::raster_snapshot(&tile)?;
        if let Some(texture) = Texture::new(
            &image.rgba,
            width,
            height,
            target,
            PaintImageSampling::Linear,
            false,
        ) {
            paint_sampled_tiles(scene, texture, grid, visible, output, transform, inverse)?;
        }
        return Ok(());
    }
    // Ordinary brush and SVG tiles remain vector drawing commands.
    if densely_repeated {
        let [a, b, c, d, _, _] = transform.as_coeffs();
        let width = (grid.x.axis.size * a.hypot(b)).ceil().clamp(1.0, 1024.0) as u32;
        let height = (grid.y.axis.size * c.hypot(d)).ceil().clamp(1.0, 1024.0) as u32;
        let target = Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
        let mut pixels = Vec::new();
        let mut result = Ok(());
        let mut renderer = VelloCpuImageRenderer::new(width, height);
        renderer.render_to_vec(
            |scene| {
                result = paint_vector_tile(
                    scene,
                    snapshot,
                    &tiles.source,
                    source_transform(source, target),
                    target,
                    Affine::IDENTITY,
                    resources,
                );
                if result.is_err() {
                    scene.reset();
                }
            },
            &mut pixels,
        );
        result?;
        if let Some(texture) = Texture::new(
            &pixels,
            width,
            height,
            target,
            PaintImageSampling::Linear,
            true,
        ) {
            paint_sampled_tiles(scene, texture, grid, visible, output, transform, inverse)?;
        }
        return Ok(());
    }
    let (columns, rows) = tile_ranges(visible);
    for row in rows {
        let (top, bottom) = grid.y.edges(row);
        for column in columns.clone() {
            let (left, right) = grid.x.edges(column);
            let tile = Rect::new(left, top, right, bottom);
            let clip = tile.intersect(coverage);
            if !clip.is_zero_area() {
                paint_vector_tile(
                    scene,
                    snapshot,
                    &tiles.source,
                    source_transform(source, tile),
                    clip,
                    transform,
                    resources,
                )?;
            }
        }
    }
    Ok(())
}

fn source_transform(source: Rect, tile: Rect) -> Affine {
    Affine::translate(tile.origin().to_vec2())
        * Affine::scale_non_uniform(
            tile.width() / source.width(),
            tile.height() / source.height(),
        )
        * Affine::translate(-source.origin().to_vec2())
}

fn svg_tile_transform(
    svg: &SvgPaintScene,
    viewport: LayoutSize,
    source_to_tile: Affine,
) -> LayoutTransform2D {
    let size = svg.size();
    let svg_to_source = Affine::scale_non_uniform(
        f64::from(viewport.width) / f64::from(size.width),
        f64::from(viewport.height) / f64::from(size.height),
    );
    LayoutTransform2D::new((source_to_tile * svg_to_source).as_coeffs())
}

fn paint_vector_tile(
    scene: &mut impl PaintScene,
    snapshot: &PaintSnapshot,
    source: &PaintTileSource,
    mapping: Affine,
    clip: Rect,
    transform: Affine,
    resources: &mut RasterPaintResources,
) -> Result<(), PaintError> {
    match source {
        PaintTileSource::Brush(brush) => {
            let visible_source = mapping.inverse().transform_rect_bbox(clip);
            paint_fill(
                scene,
                &visible_source,
                brush,
                transform * mapping,
                Fill::NonZero,
            );
        }
        PaintTileSource::Svg(id, viewport) => {
            let Some(resource) = snapshot.svg_image(*id) else {
                return Ok(());
            };
            let placement = svg_tile_transform(&resource.image, *viewport, transform * mapping);
            let image = svg_scene_snapshot(snapshot, &resource.image, placement);
            scene.push_clip_layer(peniko::Fill::NonZero, transform, &clip);
            let output = transform.transform_rect_bbox(clip);
            let result =
                paint_fragment_stream(scene, &image, &image.fragments, 1.0, output, resources);
            scene.pop_layer();
            result?;
        }
        PaintTileSource::Image(..) => unreachable!("raster grids are sampled directly"),
    }
    Ok(())
}

#[cfg(any(feature = "pdf", feature = "molio"))]
pub(crate) fn grid_coverage(grid: PaintTileGrid, pixel_grid: PaintPixelGrid) -> Option<Rect> {
    ResolvedTileGrid::new(grid, pixel_grid).map(|grid| grid.coverage)
}

pub(crate) fn valid_tile_axis(axis: PaintTileAxis) -> bool {
    [axis.start, axis.size, axis.step]
        .into_iter()
        .all(f64::is_finite)
        && axis.size > 0.0
        && axis.count > 0
        && axis.step >= if axis.count == 1 { 0.0 } else { axis.size }
        && (axis.start + axis.size + f64::from(axis.count - 1) * axis.step).is_finite()
}

struct ResolvedTileGrid {
    x: TileAxis,
    y: TileAxis,
    coverage: Rect,
}

impl ResolvedTileGrid {
    fn new(grid: PaintTileGrid, pixel_grid: PaintPixelGrid) -> Option<Self> {
        let coverage = to_backend_rect(grid.coverage)?;
        if ![grid.x, grid.y].into_iter().all(valid_tile_axis) {
            return None;
        }
        let x = TileAxis::new(grid.x, grid.snap_tiles, pixel_grid);
        let y = TileAxis::new(grid.y, grid.snap_tiles, pixel_grid);
        let (left, _) = x.edges(0);
        let (top, _) = y.edges(0);
        let (_, right) = x.edges(grid.x.count - 1);
        let (_, bottom) = y.edges(grid.y.count - 1);
        let coverage = coverage.intersect(Rect::new(left, top, right, bottom));
        (!coverage.is_zero_area() && coverage.is_finite()).then_some(Self { x, y, coverage })
    }
}

#[derive(Clone, Copy)]
struct TileAxis {
    axis: PaintTileAxis,
    snap: Option<PaintPixelGrid>,
}

impl TileAxis {
    fn new(axis: PaintTileAxis, snap: bool, grid: PaintPixelGrid) -> Self {
        Self {
            axis,
            snap: (snap && (axis.count == 1 || axis.size >= grid.pixel_size())).then_some(grid),
        }
    }

    fn max_size(self) -> f64 {
        let Some(grid) = self.snap else {
            return self.axis.size;
        };
        if self.axis.count == 1 {
            return grid.snap_axis(self.axis.start, self.axis.size).1;
        }
        // Adjacent snapped tiles can differ in width by a device pixel.
        (self.axis.size / grid.pixel_size()).ceil() * grid.pixel_size()
    }

    fn raw_start(self, index: u32) -> f64 {
        self.axis.start + f64::from(index) * self.axis.step
    }

    fn edges(self, index: u32) -> (f64, f64) {
        let start = self.raw_start(index);
        let size = self.axis.size;
        let (start, size) = self
            .snap
            .map_or((start, size), |grid| grid.snap_axis(start, size));
        (start, start + size)
    }

    // A single repeat brush needs a constant device-pixel pitch. Snapping
    // can alternate adjacent widths or gaps, so verify the visible spans.
    fn repeat_span(
        self,
        mut tiles: Range<u32>,
        scale: f64,
        offset: f64,
    ) -> Option<(f64, u32, u32)> {
        let edges = |i| {
            let (start, end) = self.edges(i);
            (start * scale + offset, end * scale + offset)
        };
        let (start, end) = edges(tiles.next()?);
        let size = end - start;
        let pitch = if self.axis.count == 1 || self.axis.step == self.axis.size {
            size
        } else {
            self.axis.step * scale
        };
        if size <= 0.0 || pitch < size || [start, size, pitch].iter().any(|v| v.fract() != 0.0) {
            return None;
        }
        // Integral grid strides produce identical snapped periods without
        // walking the grid. Keep the dense fallback bounded for other grids.
        if self
            .snap
            .is_some_and(|grid| (self.axis.step / grid.pixel_size()).fract() != 0.0)
        {
            if tiles.len() > MAX_VECTOR_TILES {
                return None;
            }
            let mut next = start;
            for i in tiles {
                next += pitch;
                if edges(i) != (next, next + size) {
                    return None;
                }
            }
        }
        Some((start, size as u32, pitch as u32))
    }

    fn visible_tiles(self, from: f64, to: f64) -> Range<u32> {
        let axis = self.axis;
        if axis.count == 1 {
            return 0..1;
        }
        let fringe = self.snap.map_or(0.0, |grid| grid.pixel_size() * 0.5);
        let first = ((from - axis.start - axis.size - fringe) / axis.step).ceil() as u32;
        let last = ((to - axis.start + fringe) / axis.step).ceil() as u32;
        first.min(axis.count)..last.min(axis.count)
    }

    fn position(self, coordinate: f64) -> Option<f64> {
        let axis = self.axis;
        let mut index = if axis.count == 1 {
            0
        } else {
            (((coordinate - axis.start) / axis.step).floor() as u32).min(axis.count - 1)
        };
        let (mut start, mut end) = self.edges(index);
        // Snapping can move a start by at most half a device pixel. A
        // snapped repeated axis has at least a device pixel between starts.
        if let Some(grid) = self.snap {
            if coordinate < start && index > 0 {
                index -= 1;
                (start, end) = self.edges(index);
            } else if index + 1 < axis.count
                && coordinate >= self.raw_start(index + 1) - grid.pixel_size() * 0.5
            {
                let next = self.edges(index + 1);
                if coordinate >= next.0 {
                    index += 1;
                    (start, end) = next;
                }
            }
        }
        if end <= start || (coordinate >= end && index + 1 < axis.count) {
            return None;
        }
        // The clip supplies transformed antialiasing at the exterior edges.
        Some(((coordinate - start) / (end - start)).clamp(0.0, 1.0))
    }
}

struct Texture<'a> {
    pixels: &'a [[u8; 4]],
    stride: usize,
    source: Rect,
    x: (usize, usize),
    y: (usize, usize),
    sampling: PaintImageSampling,
    premultiplied: bool,
}

impl<'a> Texture<'a> {
    fn new(
        pixels: &'a [u8],
        width: u32,
        height: u32,
        source: Rect,
        sampling: PaintImageSampling,
        premultiplied: bool,
    ) -> Option<Self> {
        let clipped = source.intersect(Rect::new(0.0, 0.0, f64::from(width), f64::from(height)));
        if clipped.is_zero_area()
            || pixels.len() / 4 != (width as usize).checked_mul(height as usize)?
        {
            return None;
        }
        Some(Self {
            pixels: pixels.as_chunks::<4>().0,
            stride: width as usize,
            source,
            x: (clipped.x0.floor() as usize, clipped.x1.ceil() as usize - 1),
            y: (clipped.y0.floor() as usize, clipped.y1.ceil() as usize - 1),
            sampling,
            premultiplied,
        })
    }

    fn pixel(&self, x: usize, y: usize) -> [f32; 4] {
        let mut pixel = self.pixels[y * self.stride + x].map(f32::from);
        if !self.premultiplied && pixel[3] < 255.0 {
            let alpha = pixel[3] / 255.0;
            for channel in &mut pixel[..3] {
                *channel *= alpha;
            }
        }
        pixel
    }

    fn sample(&self, u: f64, v: f64) -> [f32; 4] {
        let x = self.source.x0 + u * self.source.width();
        let y = self.source.y0 + v * self.source.height();
        if self.sampling == PaintImageSampling::Nearest {
            return self.pixel(
                (x.floor() as usize).clamp(self.x.0, self.x.1),
                (y.floor() as usize).clamp(self.y.0, self.y.1),
            );
        }
        let linear = |center: f64, (min, max): (usize, usize)| {
            let position = (center - 0.5).clamp(min as f64, max as f64);
            let first = position.floor() as usize;
            (first, (first + 1).min(max), position.fract() as f32)
        };
        let (x0, x1, dx) = linear(x, self.x);
        let (y0, y1, dy) = linear(y, self.y);
        let top_left = self.pixel(x0, y0);
        if dx == 0.0 && dy == 0.0 {
            return top_left;
        }
        let top_right = self.pixel(x1, y0);
        let bottom_left = self.pixel(x0, y1);
        let bottom_right = self.pixel(x1, y1);
        std::array::from_fn(|channel| {
            let top = top_left[channel] * (1.0 - dx) + top_right[channel] * dx;
            let bottom = bottom_left[channel] * (1.0 - dx) + bottom_right[channel] * dx;
            top * (1.0 - dy) + bottom * dy
        })
    }
}

fn paint_sampled_tiles(
    scene: &mut impl PaintScene,
    texture: Texture<'_>,
    grid: ResolvedTileGrid,
    visible: Rect,
    output: Rect,
    transform: Affine,
    inverse: Affine,
) -> Result<(), PaintError> {
    let layout_for =
        |bounds: Rect| raster_buffer_layout(bounds.width() as f32, bounds.height() as f32, 1.0);
    let mut bounds = visible.expand();
    let layout = match layout_for(bounds) {
        Ok(layout) => layout,
        Err(_) => {
            // A filter can expose a much larger input than the target. Keep the
            // output samples when the extra coverage exceeds the raster budget.
            bounds = visible.intersect(output).expand();
            if bounds.is_zero_area() {
                return Ok(());
            }
            layout_for(bounds)?
        }
    };
    let (width, height) = (layout.width, layout.height);
    let sample = |x, y| {
        let location = inverse * Point::new(x, y);
        match (grid.x.position(location.x), grid.y.position(location.y)) {
            (Some(u), Some(v)) => texture.sample(u, v),
            _ => [0.0; 4],
        }
    };
    let [a, b, c, d, e, f] = transform.as_coeffs();
    let aligned_transform = b == 0.0 && c == 0.0 && e.fract() == 0.0 && f.fract() == 0.0;
    let antialias_gaps = [(grid.x, a), (grid.y, d)].into_iter().any(|(axis, scale)| {
        axis.axis.count > 1
            && axis.axis.step > axis.axis.size
            && !(aligned_transform
                && axis
                    .snap
                    .is_some_and(|grid| (scale * grid.pixel_size()).fract() == 0.0))
    });

    // Work and temporary sampling buffers are bounded by the visible output,
    // irrespective of the source size or how many periods the grid contains.
    let rows_per_band = (4 * 1024 * 1024 / (width * 4)).max(1);
    scene.push_clip_layer(peniko::Fill::NonZero, transform, &grid.coverage);
    for first in (0..height).step_by(rows_per_band as usize) {
        let rows = rows_per_band.min(height - first);
        let origin_y = bounds.y0 + f64::from(first);
        let mut pixels = Vec::with_capacity(width as usize * rows as usize * 4);
        for row in 0..rows {
            let y = origin_y + f64::from(row);
            for column in 0..width {
                let x = bounds.x0 + f64::from(column);
                let color = if antialias_gaps {
                    let samples = [
                        sample(x + 0.25, y + 0.25),
                        sample(x + 0.75, y + 0.25),
                        sample(x + 0.25, y + 0.75),
                        sample(x + 0.75, y + 0.75),
                    ];
                    std::array::from_fn(|channel| {
                        samples.iter().map(|pixel| pixel[channel]).sum::<f32>() * 0.25
                    })
                } else {
                    sample(x + 0.5, y + 0.5)
                };
                pixels.extend(color.map(|value| value.round() as u8));
            }
        }
        let brush = ImageBrush {
            image: ImageData {
                data: Blob::from(pixels),
                format: ImageFormat::Rgba8,
                alpha_type: ImageAlphaType::AlphaPremultiplied,
                width,
                height: rows,
            },
            sampler: ImageSampler {
                quality: ImageQuality::Low,
                ..Default::default()
            },
        };
        scene.draw_image(brush.as_ref(), Affine::translate((bounds.x0, origin_y)));
    }
    scene.pop_layer();
    Ok(())
}
