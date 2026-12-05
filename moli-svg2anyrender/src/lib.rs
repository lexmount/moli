// SPDX-License-Identifier: MIT OR Apache-2.0

//! Paint a resolved SVG into any AnyRender [`PaintScene`].
//!
//! A host can provide its own [`SvgLayoutSource`] to the Moli layout solver.
//! For SVG files or strings, `moli-svg-layout` provides an inert image document.
//!
//! ```
//! use moli_svg_layout::SvgImageDocument;
//! use moli_svg2anyrender::{LayoutSize, LayoutTransform2D, PaintViewport, Scene, render_svg};
//! use url::Url;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let document = SvgImageDocument::parse(
//!     br#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32">
//!         <circle cx="16" cy="16" r="12" fill="royalblue"/>
//!     </svg>"#,
//!     Url::parse("about:blank")?,
//! )?;
//! let svg = document.layout(LayoutSize::new(32.0, 32.0)).expect("SVG layout");
//! let mut scene = Scene::new();
//! render_svg(
//!     &mut scene,
//!     &svg,
//!     PaintViewport::new(64, 48, 1.0),
//!     LayoutTransform2D::translation(8.0, 4.0),
//! )?;
//! # Ok(())
//! # }
//! ```

pub use anyrender::{PaintScene, Scene};
pub use moli_layout::{
    LayoutSize, LayoutTransform2D, PaintViewport,
    svg::{SvgPaintScene, solver::SvgLayoutSource},
};
use moli_layout::{PaintColor, PaintSnapshot};
pub use moli_paint::PaintError;

/// Failure while appending an SVG to an AnyRender scene.
#[derive(Debug, thiserror::Error)]
pub enum SvgRenderError {
    #[error("SVG placement must be finite")]
    NonFinitePlacement,
    #[error(transparent)]
    Paint(#[from] PaintError),
}

/// Append a resolved SVG to the destination scene.
///
/// `placement` maps SVG viewport coordinates into the output's logical pixels.
/// `output` specifies the destination extent and device pixel ratio. The
/// appended AnyRender commands use device pixels and the destination's
/// existing content and layer stack are preserved.
///
/// Returns an error before altering the destination if the placement,
/// surface dimensions, or software effect allocation is invalid.
pub fn render_svg(
    destination: &mut impl PaintScene,
    svg: &SvgPaintScene,
    output: PaintViewport,
    placement: LayoutTransform2D,
) -> Result<(), SvgRenderError> {
    if !placement.is_finite() {
        return Err(SvgRenderError::NonFinitePlacement);
    }
    let mut snapshot = PaintSnapshot::new(output, PaintColor::TRANSPARENT);
    svg.paint_image(&mut snapshot, placement);
    moli_paint::append_snapshot_to_scene(destination, &snapshot)?;
    Ok(())
}
