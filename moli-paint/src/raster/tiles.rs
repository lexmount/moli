use std::collections::HashMap;

use crate::PaintError;

pub(super) const TILE_SIDE: u32 = 256;
const PIXEL_BYTES: usize = 4;

/// A device-pixel rectangle in the coordinate space of a recorded scene.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RasterRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl RasterRegion {
    pub fn contains(self, other: Self) -> bool {
        other.x >= self.x
            && other.y >= self.y
            && other.x.saturating_add(other.width) <= self.x.saturating_add(self.width)
            && other.y.saturating_add(other.height) <= self.y.saturating_add(self.height)
    }

    /// Cover the viewport and its neighbors without recording half a tile.
    pub fn paint_interest(self, extent: (u32, u32)) -> Self {
        let x = self.x.saturating_sub(self.width) / TILE_SIDE * TILE_SIDE;
        let y = self.y.saturating_sub(self.height) / TILE_SIDE * TILE_SIDE;

        let right = self
            .x
            .saturating_add(self.width.saturating_mul(2))
            .div_ceil(TILE_SIDE)
            .saturating_mul(TILE_SIDE);

        let bottom = self
            .y
            .saturating_add(self.height.saturating_mul(2))
            .div_ceil(TILE_SIDE)
            .saturating_mul(TILE_SIDE);
        Self {
            x,
            y,
            width: right.min(extent.0).saturating_sub(x),
            height: bottom.min(extent.1).saturating_sub(y),
        }
    }

    /// Minimum pixel storage for the output, the visible tiles, and their batched readback.
    pub fn retained_viewport_working_bytes(self, extent: (u32, u32)) -> Option<usize> {
        let visible = self.tile_cover(extent)?;
        let needed = self
            .pixel_bytes()
            .saturating_add(visible.pixel_bytes().saturating_mul(2));
        (needed <= super::MAX_TRANSIENT_RASTER_BYTES).then_some(needed)
    }

    pub(super) fn pixel_bytes(self) -> usize {
        (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(PIXEL_BYTES)
    }

    pub(super) fn tile_cover(self, (width, height): (u32, u32)) -> Option<Self> {
        let right = self.x.checked_add(self.width)?;
        let bottom = self.y.checked_add(self.height)?;
        if self.width == 0 || self.height == 0 || right > width || bottom > height {
            return None;
        }
        let x = self.x / TILE_SIDE * TILE_SIDE;
        let y = self.y / TILE_SIDE * TILE_SIDE;
        Some(Self {
            x,
            y,
            width: right
                .div_ceil(TILE_SIDE)
                .saturating_mul(TILE_SIDE)
                .min(width)
                - x,
            height: bottom
                .div_ceil(TILE_SIDE)
                .saturating_mul(TILE_SIDE)
                .min(height)
                - y,
        })
    }

    pub(super) fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self {
            x,
            y,
            width: (self.x + self.width).max(other.x + other.width) - x,
            height: (self.y + self.height).max(other.y + other.height) - y,
        }
    }

    pub(super) fn intersection(self, other: Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        (x < right && y < bottom).then(|| Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        })
    }

    fn intersects(self, other: Self) -> bool {
        other.width != 0
            && other.height != 0
            && self.x < other.x.saturating_add(other.width)
            && other.x < self.x + self.width
            && self.y < other.y.saturating_add(other.height)
            && other.y < self.y + self.height
    }
}

#[derive(Debug, Default)]
pub struct TileRasterMetrics {
    pub record_us: Option<u128>,
    pub tile_raster_us: u128,
    pub filter_us: u128,
    pub reused_filters: usize,
    pub tagged_filters: usize,
    pub filter_bytes: usize,
    pub overlay_us: u128,
    pub color_filter_pixels: u64,
    pub reused_chunks: usize,
    pub changed_chunk_bounds: usize,
    pub refined_clip_damage: usize,
    pub full_chunk_damage: bool,
    pub recorded_commands: usize,
    pub scene_commands: usize,
    pub rasterized_pixels: u64,
    pub copied_retained_pixels: u64,
    pub retained_bytes: usize,
}

pub(super) struct RasterTile {
    pub(super) region: RasterRegion,
    pub(super) pixels: Vec<u8>,
}

/// Keeps device pixels within the recorded region and composes the viewport.
#[derive(Default)]
pub(super) struct RetainedRasterTiles {
    extent: Option<(u32, u32)>,
    tiles: HashMap<(u32, u32), RasterTile>,
}

impl RetainedRasterTiles {
    /// Drops pixels affected by edits to the same recording. Call before using
    /// the recording with changed commands, resources or effect inputs.
    pub(super) fn invalidate(&mut self, damage: RasterRegion) {
        self.tiles.retain(|_, tile| !tile.region.intersects(damage));
    }

    pub(super) fn retained_bytes(&self) -> usize {
        self.tiles.values().map(|tile| tile.pixels.capacity()).sum()
    }

    /// Reserves the visible tile set before any missing tile is allocated.
    /// Recently visible pixels can share the remaining budget.
    pub(super) fn prepare(
        &mut self,
        extent: (u32, u32),
        visible: RasterRegion,
        retention: RasterRegion,
        max_bytes: usize,
    ) -> usize {
        if self.extent != Some(extent) {
            self.tiles.clear();
            self.extent = Some(extent);
        }
        self.tiles
            .retain(|_, tile| tile.region.intersects(retention));
        let visible_bytes = visible.pixel_bytes();
        let other_bytes: usize = self
            .tiles
            .values()
            .filter(|tile| !tile.region.intersects(visible))
            .map(|tile| tile.pixels.capacity())
            .sum();
        if visible_bytes.saturating_add(other_bytes) > max_bytes {
            self.tiles.retain(|_, tile| tile.region.intersects(visible));
            visible_bytes
        } else {
            visible_bytes + other_bytes
        }
    }

    /// Composes an integer viewport. The source rasterizer must render the
    /// requested region from the complete scene, using its existing clips,
    /// effect source extents and sampling phase.
    pub(super) fn render(
        &mut self,
        extent: (u32, u32),
        viewport: RasterRegion,
        pixels: &mut [u8],
        rasterize_regions: impl FnOnce(&mut [RasterTile]) -> Result<(), PaintError>,
    ) -> Result<Option<TileRasterMetrics>, PaintError> {
        let (width, height) = extent;
        let (Some(right), Some(bottom)) = (
            viewport.x.checked_add(viewport.width),
            viewport.y.checked_add(viewport.height),
        ) else {
            return Ok(None);
        };
        if viewport.width == 0 || viewport.height == 0 || right > width || bottom > height {
            return Ok(None);
        }
        let expected = crate::raster::raster_buffer_layout(
            viewport.width as f32,
            viewport.height as f32,
            1.0,
        )?
        .byte_len;
        if pixels.len() != expected {
            return Err(PaintError::UnexpectedBufferLength {
                expected,
                actual: pixels.len(),
            });
        }

        let mut metrics = TileRasterMetrics::default();
        let first_x = viewport.x / TILE_SIDE * TILE_SIDE;
        let first_y = viewport.y / TILE_SIDE * TILE_SIDE;
        let mut missing = Vec::new();
        for y in (first_y..bottom).step_by(TILE_SIDE as usize) {
            for x in (first_x..right).step_by(TILE_SIDE as usize) {
                if let Some(tile) = self.tiles.get(&(x, y)) {
                    metrics.copied_retained_pixels +=
                        copy_visible_rows(tile, viewport, right, bottom, pixels);
                } else {
                    let region = RasterRegion {
                        x,
                        y,
                        width: TILE_SIDE.min(width - x),
                        height: TILE_SIDE.min(height - y),
                    };
                    let area = u64::from(region.width) * u64::from(region.height);
                    missing.push(RasterTile {
                        region,
                        pixels: vec![0; area as usize * PIXEL_BYTES],
                    });
                    metrics.rasterized_pixels += area;
                }
            }
        }
        if !missing.is_empty() {
            rasterize_regions(&mut missing)?;
            for tile in missing {
                copy_visible_rows(&tile, viewport, right, bottom, pixels);
                self.tiles.insert((tile.region.x, tile.region.y), tile);
            }
        }
        metrics.retained_bytes = self.retained_bytes();
        Ok(Some(metrics))
    }
}

fn copy_visible_rows(
    tile: &RasterTile,
    viewport: RasterRegion,
    right: u32,
    bottom: u32,
    pixels: &mut [u8],
) -> u64 {
    let region = tile.region;
    let left = region.x.max(viewport.x);
    let top = region.y.max(viewport.y);
    let width = (region.x + region.width).min(right) - left;
    let height = (region.y + region.height).min(bottom) - top;
    let copy_bytes = width as usize * PIXEL_BYTES;
    let tile_stride = region.width as usize * PIXEL_BYTES;
    let output_stride = viewport.width as usize * PIXEL_BYTES;
    let mut source =
        (top - region.y) as usize * tile_stride + (left - region.x) as usize * PIXEL_BYTES;
    let mut destination =
        (top - viewport.y) as usize * output_stride + (left - viewport.x) as usize * PIXEL_BYTES;
    for _ in 0..height {
        pixels[destination..destination + copy_bytes]
            .copy_from_slice(&tile.pixels[source..source + copy_bytes]);
        source += tile_stride;
        destination += output_stride;
    }
    u64::from(width) * u64::from(height)
}

#[cfg(test)]
mod tests {
    use super::{PIXEL_BYTES, RasterRegion, RetainedRasterTiles, TILE_SIDE};

    #[test]
    fn cached_tiles_outside_viewport_follow_damage_and_recording_bounds() {
        let row = |y| RasterRegion {
            x: 0,
            y,
            width: TILE_SIDE,
            height: TILE_SIDE,
        };
        let first = row(0);
        let second = row(TILE_SIDE);
        let third = row(2 * TILE_SIDE);
        let coverage = first.union(second);
        let extent = (TILE_SIDE, 3 * TILE_SIDE);
        let mut tiles = RetainedRasterTiles::default();
        let bytes = TILE_SIDE as usize * TILE_SIDE as usize * PIXEL_BYTES;
        let render = |tiles: &mut RetainedRasterTiles, viewport: RasterRegion, retention, color| {
            let mut pixels = vec![0; bytes];
            tiles.prepare(
                extent,
                viewport.tile_cover(extent).unwrap(),
                retention,
                usize::MAX,
            );
            let metrics = tiles
                .render(extent, viewport, &mut pixels, |missing| {
                    for tile in missing {
                        tile.pixels.fill(color);
                    }
                    Ok(())
                })
                .unwrap()
                .unwrap();
            (pixels[0], metrics.retained_bytes)
        };

        assert_eq!(render(&mut tiles, first, coverage, 1), (1, bytes));
        assert_eq!(render(&mut tiles, second, coverage, 2), (2, 2 * bytes));
        assert_eq!(render(&mut tiles, first, coverage, 3), (1, 2 * bytes));
        assert_eq!(render(&mut tiles, second, coverage, 3), (2, 2 * bytes));
        tiles.invalidate(first);
        assert_eq!(render(&mut tiles, first, coverage, 3), (3, 2 * bytes));

        assert_eq!(
            render(&mut tiles, third, second.union(third), 4),
            (4, 2 * bytes),
        );
        assert_eq!(render(&mut tiles, first, coverage, 5), (5, 2 * bytes));
    }
}
