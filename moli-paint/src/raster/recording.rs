mod chunks;
mod effects;
mod ink;

use super::tiles::TILE_SIDE;

use std::{borrow::Borrow, sync::Arc, time::Instant};

pub use chunks::SceneDamageSample;
use chunks::{ChunkChanges, DisplayChunks};
use effects::RetainedEffects;
use moli_layout::{PaintFragment, PaintSnapshot};
use peniko::kurbo::Rect;
use vello_common::geometry::RectU16;
use vello_cpu::{CompositeMode, PixmapMut, RasterizerSettings, RenderMode};

use super::{
    RasterBufferLayout, RasterPaintResources, RasterRegion, TileRasterMetrics,
    composite_premultiplied_on_black, paint_canvas, paint_fragment_stream,
    paint_fragment_stream_in_region, raster_scene, tiles::RetainedRasterTiles, unpremultiply,
    validated_snapshot_layout,
};
use crate::PaintError;

struct SelectedFragment<'a> {
    index: usize,
    fragment: &'a PaintFragment,
}

impl Borrow<PaintFragment> for SelectedFragment<'_> {
    fn borrow(&self) -> &PaintFragment {
        self.fragment
    }
}

enum RasterDamage {
    Full,
    Regions(Vec<RasterRegion>),
}

/// Checks the dimensions and resources used by a retained recording.
pub fn validate_retained_snapshot(snapshot: &PaintSnapshot) -> Result<(), PaintError> {
    validated_snapshot_layout(snapshot).map(|_| ())
}

fn surface_bounds(dimensions: RasterBufferLayout) -> Rect {
    Rect::new(
        0.0,
        0.0,
        f64::from(dimensions.width),
        f64::from(dimensions.height),
    )
}

/// An immutable display list in content coordinates with a device tile cache.
/// Own this on the raster thread for the lifetime of the recording.
pub struct RetainedPaintScene {
    input: Arc<PaintSnapshot>,
    dimensions: RasterBufferLayout,
    device_scale: f32,
    tiles: RetainedRasterTiles,
    interest: Option<RasterRegion>,
    chunks: DisplayChunks,
    chunk_changes: ChunkChanges,
    text_measurer: anyrender_vello_cpu::GlyphMeasurer,
    effects: RetainedEffects,
}

impl RetainedPaintScene {
    /// Prepare a scene without recording commands until a tile needs pixels.
    pub fn new(input: Arc<PaintSnapshot>) -> Result<Self, PaintError> {
        let (dimensions, _) = validated_snapshot_layout(&input)?;
        let mut text_measurer = anyrender_vello_cpu::GlyphMeasurer::default();
        let chunks = DisplayChunks::build_with_ink(&input, dimensions, &mut text_measurer, None);
        Ok(Self {
            dimensions,
            device_scale: input.surface.device_scale,
            input,
            tiles: RetainedRasterTiles::default(),
            interest: None,
            chunks,
            chunk_changes: ChunkChanges::default(),
            text_measurer,
            effects: RetainedEffects::default(),
        })
    }

    /// Allocated tile and filter pixels that survive a capture.
    pub fn retained_pixel_bytes(&self) -> usize {
        self.tiles.retained_bytes() + self.effects.pixels.retained_bytes()
    }

    pub fn text_ink_counts(&self) -> (usize, usize) {
        self.chunks.text_ink_counts()
    }

    /// The largest viewport damage sources from the most recent traced publication.
    pub fn damage_profile(&self) -> &[SceneDamageSample] {
        &self.chunk_changes.samples
    }

    /// Apply a new publication and invalidate tiles affected by its damage.
    pub fn update_for_viewport(
        &mut self,
        input: Arc<PaintSnapshot>,
        trace_viewport: Option<RasterRegion>,
    ) -> Result<bool, PaintError> {
        self.chunk_changes = ChunkChanges::default();
        if Arc::ptr_eq(&self.input, &input) {
            return Ok(false);
        }
        let (dimensions, _) = validated_snapshot_layout(&input)?;
        let next = DisplayChunks::build_with_ink(
            &input,
            dimensions,
            &mut self.text_measurer,
            Some((&self.input, &self.chunks)),
        );
        let (damage, changes) =
            self.chunks
                .diff(&self.input, &next, &input, dimensions, trace_viewport);
        self.chunks = next;
        self.chunk_changes = changes;
        if input.retained_effects.is_empty() {
            self.effects = RetainedEffects::default();
        }
        match damage {
            RasterDamage::Full => self.tiles = RetainedRasterTiles::default(),
            RasterDamage::Regions(regions) if regions.is_empty() => {
                self.input = input;
                return Ok(false);
            }
            RasterDamage::Regions(regions) => {
                for region in regions {
                    self.tiles.invalidate(region);
                }
            }
        }
        self.dimensions = dimensions;
        self.device_scale = input.surface.device_scale;
        self.input = input;
        Ok(true)
    }

    /// The source region is tile-aligned and contains all of the viewports
    /// served by this publication. A new region invalidates the command
    /// recording. Pixels already produced in its overlap are still valid.
    pub fn set_paint_interest(&mut self, interest: Option<RasterRegion>) -> bool {
        let scene = RasterRegion {
            x: 0,
            y: 0,
            width: self.dimensions.width,
            height: self.dimensions.height,
        };
        let interest = interest.filter(|region| {
            let right = region.x.saturating_add(region.width);
            let bottom = region.y.saturating_add(region.height);
            region.x % TILE_SIDE == 0
                && region.y % TILE_SIDE == 0
                && (right % TILE_SIDE == 0 || right == scene.width)
                && (bottom % TILE_SIDE == 0 || bottom == scene.height)
                && region.width != 0
                && region.height != 0
                && scene.contains(*region)
        });
        if self.interest == interest {
            return false;
        }
        self.interest = interest;
        true
    }

    /// Composite a viewport-relative front layer after the retained scrolling
    /// layer and return straight-alpha RGBA8. The pixel budget also includes
    /// the caller's output and the batched tile readback.
    pub fn paint_with_overlay(
        &mut self,
        viewport: RasterRegion,
        pixels: &mut [u8],
        overlay: Option<&PaintSnapshot>,
        pixel_budget: usize,
    ) -> Result<Option<TileRasterMetrics>, PaintError> {
        self.paint_with_overlay_and_convert(
            viewport,
            pixels,
            overlay,
            pixel_budget,
            unpremultiply::<false>,
        )
    }

    /// Composite the retained viewport and its overlay onto an opaque black matte.
    pub fn paint_with_overlay_on_black(
        &mut self,
        viewport: RasterRegion,
        pixels: &mut [u8],
        overlay: Option<&PaintSnapshot>,
        pixel_budget: usize,
    ) -> Result<Option<TileRasterMetrics>, PaintError> {
        self.paint_with_overlay_and_convert(
            viewport,
            pixels,
            overlay,
            pixel_budget,
            composite_premultiplied_on_black,
        )
    }

    fn paint_with_overlay_and_convert(
        &mut self,
        viewport: RasterRegion,
        pixels: &mut [u8],
        overlay: Option<&PaintSnapshot>,
        pixel_budget: usize,
        convert: fn(&mut [u8]),
    ) -> Result<Option<TileRasterMetrics>, PaintError> {
        let extent = (self.dimensions.width, self.dimensions.height);
        let Some(visible) = viewport.tile_cover(extent) else {
            return Ok(None);
        };
        let temporary_bytes = viewport.pixel_bytes() + visible.pixel_bytes();
        let Some(retention_budget) = pixel_budget.checked_sub(temporary_bytes) else {
            return Ok(None);
        };
        if visible.pixel_bytes() > retention_budget {
            return Ok(None);
        }
        let overlay_dimensions = if let Some(overlay) = overlay {
            let (dimensions, _) = validated_snapshot_layout(overlay)?;
            if dimensions.width != viewport.width
                || dimensions.height != viewport.height
                || overlay.surface.device_scale != self.device_scale
            {
                return Ok(None);
            }
            Some(dimensions)
        } else {
            None
        };
        let Some(mut metrics) = self.paint_tiles(viewport, visible, pixels, retention_budget)?
        else {
            return Ok(None);
        };
        if let (Some(overlay), Some(dimensions)) = (overlay, overlay_dimensions) {
            let started = Instant::now();
            // The overlay is already in viewport coordinates. The viewport
            // buffer can be its destination without a document-space copy.
            let mut painter = raster_scene(dimensions.width, dimensions.height);
            paint_fragment_stream(
                &mut painter,
                overlay,
                &overlay.fragments,
                f64::from(overlay.surface.device_scale),
                surface_bounds(dimensions),
                &mut RasterPaintResources::for_raster(dimensions.byte_len),
            )?;
            painter.render_ctx.flush();
            let pixmap = PixmapMut::new(dimensions.width as u16, dimensions.height as u16, pixels)
                .expect("overlay storage has a checked shape");
            painter.render_ctx.render_with(
                pixmap,
                &mut painter.resources,
                RasterizerSettings {
                    composite_mode: CompositeMode::SrcOver,
                    ..RasterizerSettings::default()
                },
            );
            metrics.overlay_us = started.elapsed().as_micros();
        }
        convert(pixels);
        Ok(Some(metrics))
    }

    fn paint_tiles(
        &mut self,
        viewport: RasterRegion,
        visible: RasterRegion,
        pixels: &mut [u8],
        retention_budget: usize,
    ) -> Result<Option<TileRasterMetrics>, PaintError> {
        if self
            .interest
            .is_some_and(|interest| !interest.contains(viewport))
        {
            return Ok(None);
        }
        let dimensions = self.dimensions;
        let bounds = surface_bounds(dimensions);
        let input = &self.input;
        let mut recorded_commands = 0;
        let mut readback_pixels = 0;
        let mut record_us = None;
        let mut raster_us = 0;
        let mut rasterized_pixels = 0;
        let mut filter_us = 0;
        let mut reused_filters = 0;
        let mut tagged_filters = 0;
        let effects = &mut self.effects;
        let extent = (dimensions.width, dimensions.height);
        let tile_bytes = self.tiles.prepare(
            extent,
            visible,
            self.interest.unwrap_or(visible),
            retention_budget,
        );
        effects.pixels.set_byte_limit(retention_budget - tile_bytes);
        let result = self.tiles.render(extent, viewport, pixels, |tiles| {
            let missing = tiles
                .iter()
                .map(|tile| tile.region)
                .reduce(RasterRegion::union)
                .expect("at least one missing tile");
            let (width, height) = (missing.width, missing.height);
            let stride = width as usize * 4;
            let mut region_pixels = vec![0; stride * height as usize];
            let mut painter = raster_scene(dimensions.width, dimensions.height);
            let start = Instant::now();
            let bindings = effects.bind(input, self.interest);
            paint_canvas(&mut painter, input.canvas_color, bounds);
            let regions = tiles.iter().map(|tile| tile.region).collect::<Vec<_>>();
            let ranges = self.chunks.visible_ranges(&regions);
            let commands: Vec<_> = ranges
                .into_iter()
                .flatten()
                .map(|index| SelectedFragment {
                    index,
                    fragment: &input.fragments[index],
                })
                .collect();
            recorded_commands = commands.len();
            let mut tag = |painter: &mut anyrender_vello_cpu::VelloCpuScenePainter,
                           index: usize| {
                if let Some(identity) = bindings.get(&commands[index].index) {
                    painter.render_ctx.identify_next_filter(*identity);
                    tagged_filters += 1;
                }
            };
            readback_pixels += paint_fragment_stream_in_region(
                &mut painter,
                input,
                &commands,
                f64::from(input.surface.device_scale),
                bounds,
                Some(missing),
                (!bindings.is_empty()).then_some(&mut tag),
                &mut RasterPaintResources::for_raster(region_pixels.len()),
            )?;
            painter.render_ctx.flush();
            record_us = Some(start.elapsed().as_micros());

            let start = Instant::now();
            let target = PixmapMut::new(width as u16, height as u16, &mut region_pixels)
                .expect("raster storage has a checked shape");
            let settings = RasterizerSettings {
                source_region: Some(RectU16::new(
                    missing.x as u16,
                    missing.y as u16,
                    (missing.x + width) as u16,
                    (missing.y + height) as u16,
                )),
                ..RasterizerSettings::default()
            };
            let raster = painter.render_ctx.into_recorded_raster_reusing(
                painter.resources,
                RenderMode::OptimizeSpeed,
                Some(&mut effects.pixels),
            );
            filter_us = start.elapsed().as_micros();
            reused_filters = effects.pixels.reused();
            raster.render_with(target, settings);
            for tile in tiles {
                let region = tile.region;
                let row_bytes = region.width as usize * 4;
                let origin =
                    (region.y - missing.y) as usize * stride + (region.x - missing.x) as usize * 4;
                for (row, output) in tile.pixels.chunks_exact_mut(row_bytes).enumerate() {
                    let start = origin + row * stride;
                    output.copy_from_slice(&region_pixels[start..start + row_bytes]);
                }
            }
            raster_us = start.elapsed().as_micros();
            rasterized_pixels = u64::from(width) * u64::from(height);
            Ok(())
        })?;
        Ok(result.map(|mut metrics| {
            metrics.record_us = record_us;
            metrics.tile_raster_us = raster_us;
            metrics.filter_us = filter_us;
            metrics.reused_filters = reused_filters;
            metrics.tagged_filters = tagged_filters;
            metrics.filter_bytes = self.effects.pixels.retained_bytes();
            metrics.rasterized_pixels = rasterized_pixels;
            metrics.color_filter_pixels = readback_pixels;
            metrics.reused_chunks = self.chunk_changes.unchanged;
            metrics.changed_chunk_bounds = self.chunk_changes.invalidated;
            metrics.refined_clip_damage = self.chunk_changes.refined_clips;
            metrics.full_chunk_damage = self.chunk_changes.broad;
            metrics.recorded_commands = recorded_commands;
            metrics.scene_commands = input.fragments.len();
            metrics
        }))
    }
}
