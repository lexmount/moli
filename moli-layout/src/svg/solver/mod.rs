//! SVG used values and layout over a read-only source.

mod clip;
mod filter;
mod geometry;
mod gradient;
mod image;
mod marker;
mod mask;
mod path;
mod pattern;
mod query;
mod scene;
mod source;
#[cfg(test)]
mod tests;
mod text;

pub use geometry::{
    SvgUsePlacement, svg_geometry_for_viewport, svg_nested_viewport, svg_use_placement,
    svg_viewport_mapping,
};
pub use image::svg_image_positioning_rect;
pub use query::{SvgQueryPath, SvgQueryViewport, SvgTransformSpace};
pub use scene::{
    SvgBoundsKind, clips_svg_overflow, collect_svg_image_scene, collect_svg_input,
    collect_svg_input_reusing, svg_element_bounds,
};
pub use source::{SvgForeignObjectLayout, SvgLayoutSource, SvgReference, SvgUseInstance};
pub use text::{SvgTextGeometry, prepare_svg_text_geometry, svg_text_character_count};

use source::SvgElement;

const MAX_SVG_SCENE_BYTES: usize = 16 * 1024 * 1024;
const MAX_RESOURCE_DEPTH: usize = 16;

/// A scene and all its sub-scenes share one allowance for resource expansion.
/// Clip paths have their own nesting limit, even inside a mask or pattern.
struct SvgResources<N> {
    ancestors: Vec<N>,
    clip_ancestors: Vec<N>,
    remaining_bytes: usize,
}

impl<N> SvgResources<N> {
    fn new() -> Self {
        Self {
            ancestors: Vec::new(),
            clip_ancestors: Vec::new(),
            remaining_bytes: MAX_SVG_SCENE_BYTES,
        }
    }

    fn charge(&mut self, bytes: usize) -> Option<()> {
        self.charge_since(self.remaining_bytes, bytes)
    }

    /// The parent's size includes its descendants. Count them only once,
    /// but never refund work if a child failed or was discarded.
    fn charge_since(&mut self, remaining_at_entry: usize, bytes: usize) -> Option<()> {
        self.remaining_bytes = self
            .remaining_bytes
            .min(remaining_at_entry.saturating_sub(bytes));
        (bytes <= remaining_at_entry).then_some(())
    }
}
