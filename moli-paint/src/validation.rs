// SPDX-License-Identifier: MIT OR Apache-2.0
//
// Narrowly adapted from DioxusLabs/blitz commit
// d788124ab881f9bb537cb452ec1d837604a374a8:
// - examples/screenshot.rs
// - packages/blitz-paint/src/render.rs
// - crates/anyrender_svg (parsed SVG tree execution)
// The source project is licensed MIT OR Apache-2.0.

//! Resource identities and balanced scopes shared by paint backends.

use crate::PaintError;
use moli_layout::{LayoutTransform2D, PaintFragment, PaintSnapshot, svg::SvgPaintScene};
use std::{collections::HashMap, sync::Arc};

/// Returns the maximum nested filter depth for raster surface byte accounting.
pub(crate) fn validate_fragment_stream(snapshot: &PaintSnapshot) -> Result<usize, PaintError> {
    validate_snapshot(snapshot, &mut HashMap::new())
}

fn validate_snapshot(
    snapshot: &PaintSnapshot,
    svg_filter_depths: &mut HashMap<*const SvgPaintScene, usize>,
) -> Result<usize, PaintError> {
    let mut layers = Vec::new();
    let mut filter_depth = 0usize;
    let mut max_filter_depth = 0;
    for (fragment_index, fragment) in snapshot.fragments.iter().enumerate() {
        match fragment {
            PaintFragment::PushLayer { filter, .. } => {
                let surfaces = match filter {
                    Some(moli_layout::PaintFilter::SvgGraph(graph)) => {
                        graph.raster_temporary_surfaces()
                    }
                    Some(_) => 1,
                    None => 0,
                };
                layers.push(surfaces);
                filter_depth += surfaces;
                max_filter_depth = max_filter_depth.max(filter_depth);
            }
            PaintFragment::Backdrop {
                ancestor_layers, ..
            } => {
                if *ancestor_layers > layers.len() {
                    return Err(PaintError::LayerStackUnderflow { fragment_index });
                }
                max_filter_depth = max_filter_depth.max(filter_depth + 1);
            }
            PaintFragment::PushClip { .. } => {
                layers.push(0);
            }
            PaintFragment::PopLayer => {
                let Some(surfaces) = layers.pop() else {
                    return Err(PaintError::LayerStackUnderflow { fragment_index });
                };
                filter_depth -= surfaces;
            }
            PaintFragment::GlyphRun(run) if snapshot.font(run.font).is_none() => {
                return Err(PaintError::MissingFontResource {
                    index: run.font.index(),
                });
            }
            PaintFragment::TextShadow(shadow) if snapshot.font(shadow.run.font).is_none() => {
                return Err(PaintError::MissingFontResource {
                    index: shadow.run.font.index(),
                });
            }
            PaintFragment::Image(image) if snapshot.image(image.image).is_none() => {
                return Err(PaintError::MissingImageResource {
                    index: image.image.index(),
                });
            }
            PaintFragment::SvgImage(image) => {
                let resource =
                    snapshot
                        .svg_image(image.image)
                        .ok_or(PaintError::MissingSvgImageResource {
                            index: image.image.index(),
                        })?;
                let key = Arc::as_ptr(&resource.image);
                let image_depth = if let Some(depth) = svg_filter_depths.get(&key) {
                    *depth
                } else {
                    let image = crate::scene::svg_scene_snapshot(
                        snapshot,
                        &resource.image,
                        LayoutTransform2D::IDENTITY,
                    );
                    let depth = validate_snapshot(&image, svg_filter_depths)?;
                    svg_filter_depths.insert(key, depth);
                    depth
                };
                max_filter_depth = max_filter_depth.max(filter_depth + image_depth);
            }
            PaintFragment::Tiles(tiles) => match tiles.source {
                moli_layout::PaintTileSource::Image(image, _)
                    if snapshot.image(image).is_none() =>
                {
                    return Err(PaintError::MissingImageResource {
                        index: image.index(),
                    });
                }
                moli_layout::PaintTileSource::Svg(image, _)
                    if snapshot.svg_image(image).is_none() =>
                {
                    return Err(PaintError::MissingSvgImageResource {
                        index: image.index(),
                    });
                }
                _ => {}
            },
            PaintFragment::Fill { .. }
            | PaintFragment::Stroke(_)
            | PaintFragment::Border { .. }
            | PaintFragment::BoxShadow(_)
            | PaintFragment::TextDecoration(_)
            | PaintFragment::GlyphRun(_)
            | PaintFragment::TextShadow(_)
            | PaintFragment::Image(_) => {}
        }
    }
    if !layers.is_empty() {
        return Err(PaintError::UnclosedLayerStack {
            depth: layers.len(),
        });
    }
    Ok(max_filter_depth)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn complex_paths_do_not_prevent_snapshot_validation() {
        use moli_layout::{
            PaintColor, PaintPath, PaintPathElement, PaintPoint, PaintRect, PaintShape,
            PaintViewport,
        };

        let mut snapshot = PaintSnapshot::new(PaintViewport::new(1, 1, 1.0), PaintColor::WHITE);
        let mut elements = vec![PaintPathElement::LineTo(PaintPoint::new(1.0, 1.0)); 1_000_001];
        elements[0] = PaintPathElement::MoveTo(PaintPoint::ZERO);
        elements.push(PaintPathElement::Close);
        snapshot.push_fragment(PaintFragment::PushClip {
            shape: PaintShape::Path(PaintPath {
                elements,
                bounds: PaintRect::new(0.0, 0.0, 1.0, 1.0),
            }),
            transform: moli_layout::PaintTransform2D::IDENTITY,
        });
        snapshot.push_fragment(PaintFragment::PopLayer);

        assert!(validate_fragment_stream(&snapshot).is_ok());
    }
}
