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
