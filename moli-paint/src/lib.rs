//! AnyRender scene output, CPU rasterization, and PDF output for Moli paint snapshots.
//!
//! The implementation is intentionally a narrow adaptation of the AnyRender
//! screenshot path used by Blitz at commit
//! `d788124ab881f9bb537cb452ec1d837604a374a8`. The referenced Blitz and
//! AnyRender code is licensed under MIT OR Apache-2.0. No Blitz DOM or retained
//! layout state is copied into this crate.

mod error;
mod geometry;
#[cfg(feature = "pdf")]
pub mod pdf;
mod raster;
mod scene;
mod validation;

pub use error::PaintError;
pub use moli_image::RgbaImage as RasterImage;
pub use raster::raster_svg_scene;
pub use raster::{
    MAX_TRANSIENT_RASTER_BYTES, RasterBufferLayout, RasterPixelFormat, RasterRegion,
    RetainedPaintScene, TileRasterMetrics, append_snapshot_to_scene, raster_buffer_layout,
    raster_snapshot, raster_snapshot_into, validate_retained_snapshot,
};
#[cfg(feature = "molio")]
pub use raster::{raster_damage_rows, raster_snapshot_rows_into};
