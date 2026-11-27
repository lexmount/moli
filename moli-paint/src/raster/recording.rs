mod chunks;
mod effects;
mod ink;

use super::tiles::TILE_SIDE;

use std::{borrow::Borrow, sync::Arc, time::Instant};

use anyrender::{PaintScene, Scene};
pub use chunks::SceneDamageSample;
use chunks::{ChunkChanges, DisplayChunks};
use effects::RetainedEffects;
use moli_layout::{PaintFragment, PaintSnapshot};
use peniko::kurbo::{Affine, Rect};
use vello_common::geometry::RectU16;
use vello_common::tile::Tile;
use vello_cpu::{CompositeMode, PixmapMut, RasterizerSettings, RenderMode};

use super::{
    RasterBufferLayout, RasterPaintResources, RasterRegion, TileRasterMetrics, paint_canvas,
    paint_fragment_stream, paint_fragment_stream_in_region, raster_scene,
    tiles::RetainedRasterTiles, unpremultiply, validated_snapshot_layout,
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
    overlay_pixels: Vec<u8>,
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
            overlay_pixels: Vec::new(),
            interest: None,
            chunks,
            chunk_changes: ChunkChanges::default(),
            text_measurer,
            effects: RetainedEffects::default(),
        })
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

    /// Composite a viewport-relative front layer after the retained
    /// scrolling layer, then return straight-alpha RGBA8 to the caller.
    pub fn paint_with_overlay(
        &mut self,
        viewport: RasterRegion,
        pixels: &mut [u8],
        overlay: Option<&PaintSnapshot>,
    ) -> Result<Option<TileRasterMetrics>, PaintError> {
        let Some(overlay) = overlay else {
            let result = self.paint_tiles(viewport, pixels)?;
            if result.is_some() {
                unpremultiply::<false>(pixels);
            }
            return Ok(result);
        };
        let (dimensions, _) = validated_snapshot_layout(overlay)?;
        if dimensions.width != viewport.width
            || dimensions.height != viewport.height
            || overlay.surface.device_scale != self.device_scale
        {
            return Ok(None);
        }
        if pixels.len() != dimensions.byte_len {
            return Err(PaintError::UnexpectedBufferLength {
                expected: dimensions.byte_len,
                actual: pixels.len(),
            });
        }

        let offset_x = viewport.x % u32::from(Tile::WIDTH);
        let offset_y = viewport.y % u32::from(Tile::HEIGHT);
        let mut scratch = std::mem::take(&mut self.overlay_pixels);
        let (target, storage) = if offset_x == 0 && offset_y == 0 {
            (viewport, &mut *pixels)
        } else {
            // Read an aligned document rectangle and crop after compositing.
            let target = RasterRegion {
                x: viewport.x - offset_x,
                y: viewport.y - offset_y,
                width: viewport.width + offset_x,
                height: viewport.height + offset_y,
            };
            scratch.resize(target.width as usize * target.height as usize * 4, 0);
            (target, scratch.as_mut_slice())
        };
        let mut result = self.paint_tiles(target, storage)?;
        if let Some(metrics) = &mut result {
            let started = Instant::now();
            let mut painter = raster_scene(self.dimensions.width, self.dimensions.height);
            let mut commands = Scene::new();
            paint_fragment_stream(
                &mut commands,
                overlay,
                &overlay.fragments,
                f64::from(overlay.surface.device_scale),
                surface_bounds(dimensions),
                &mut RasterPaintResources::for_raster(dimensions.byte_len),
            )?;
            painter.append_scene(
                commands,
                Affine::translate((f64::from(viewport.x), f64::from(viewport.y))),
            );
            painter.render_ctx.flush();
            let pixmap = PixmapMut::new(target.width as u16, target.height as u16, storage)
                .expect("overlay storage has a checked shape");
            painter.render_ctx.render_with(
                pixmap,
                &mut painter.resources,
                RasterizerSettings {
                    composite_mode: CompositeMode::SrcOver,
                    source_region: Some(RectU16::new(
                        target.x as u16,
                        target.y as u16,
                        (target.x + target.width) as u16,
                        (target.y + target.height) as u16,
                    )),
                    ..RasterizerSettings::default()
                },
            );
            if offset_x != 0 || offset_y != 0 {
                let stride = target.width as usize * 4;
                let start = offset_y as usize * stride + offset_x as usize * 4;
                let row_bytes = viewport.width as usize * 4;
                for (row, dest) in pixels.chunks_exact_mut(row_bytes).enumerate() {
                    let origin = start + row * stride;
                    dest.copy_from_slice(&scratch[origin..origin + row_bytes]);
                }
            }
            unpremultiply::<false>(pixels);
            metrics.overlay_us = started.elapsed().as_micros();
        }
        self.overlay_pixels = scratch;
        Ok(result)
    }

    fn paint_tiles(
        &mut self,
        viewport: RasterRegion,
        pixels: &mut [u8],
    ) -> Result<Option<TileRasterMetrics>, PaintError> {
        if self
            .interest
            .is_some_and(|interest| !interest.contains(viewport))
        {
            return Ok(None);
        }
        let dimensions = self.dimensions;
        let input = &self.input;
        let mut recorded_commands = 0;
        let mut readback_pixels = 0;
        let mut record_us = None;
        let mut raster_us = 0;
        let mut rasterized_pixels = 0;
        let mut filter_us = 0;
        let mut reused_filters = 0;
        let mut filter_bytes = 0;
        let mut tagged_filters = 0;
        let effects = &mut self.effects;
        let retention = self.interest.unwrap_or(viewport);
        let result = self.tiles.render(
            (dimensions.width, dimensions.height),
            viewport,
            retention,
            pixels,
            |tiles| {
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
                paint_canvas(&mut painter, input.canvas_color, dimensions.bounds());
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
                    surface_bounds(dimensions),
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
                filter_bytes = effects.pixels.retained_bytes();
                raster.render_with(target, settings);
                for tile in tiles {
                    let region = tile.region;
                    let row_bytes = region.width as usize * 4;
                    let origin = (region.y - missing.y) as usize * stride
                        + (region.x - missing.x) as usize * 4;
                    for (row, output) in tile.pixels.chunks_exact_mut(row_bytes).enumerate() {
                        let start = origin + row * stride;
                        output.copy_from_slice(&region_pixels[start..start + row_bytes]);
                    }
                }
                raster_us = start.elapsed().as_micros();
                rasterized_pixels = u64::from(width) * u64::from(height);
                Ok(())
            },
        )?;
        Ok(result.map(|mut metrics| {
            metrics.record_us = record_us;
            metrics.tile_raster_us = raster_us;
            metrics.filter_us = filter_us;
            metrics.reused_filters = reused_filters;
            metrics.tagged_filters = tagged_filters;
            metrics.filter_bytes = filter_bytes;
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
