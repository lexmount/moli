//! Reusable scratch space for Canvas 2D strokes.
use super::{RasterBufferLayout, raster_buffer_layout, unpremultiply};
use crate::{PaintError, scene::paint_stroke};
use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use moli_layout::PaintStroke;
use std::borrow::Cow;

/// Scratch space for rendering successive independent strokes onto transparent
/// bitmaps. Keep one per renderer isolate, shared between its 2D contexts.
#[derive(Default)]
pub struct CanvasStrokeRasterizer {
    backend: Option<Box<VelloCpuImageRenderer>>,
    rgba: Vec<u8>,
}

impl CanvasStrokeRasterizer {
    /// Render a stroke into a tightly packed, straight-alpha RGBA bitmap.
    pub fn rasterize(
        &mut self,
        width: u32,
        height: u32,
        stroke: &PaintStroke,
    ) -> Result<Cow<'_, [u8]>, PaintError> {
        let layout = raster_buffer_layout(width as f32, height as f32, 1.)?;
        // Keep short strokes hot without retaining a large canvas, a complex
        // path or the potentially much larger expansion of a dashed curve.
        if layout.byte_len > 1024 * 1024
            || stroke.path.elements.len() > 256
            || !stroke.dash_pattern.is_empty()
        {
            let mut temporary = Self::default();
            temporary.draw(layout, stroke);
            return Ok(Cow::Owned(temporary.rgba));
        }
        self.draw(layout, stroke);
        Ok(Cow::Borrowed(&self.rgba))
    }

    fn draw(&mut self, layout: RasterBufferLayout, stroke: &PaintStroke) {
        let renderer = if let Some(backend) = &mut self.backend {
            // Vello's resize resets the scene, even for an unchanged size.
            backend.resize(layout.width, layout.height);
            backend
        } else {
            self.backend.insert(Box::new(VelloCpuImageRenderer::new(
                layout.width,
                layout.height,
            )))
        };
        self.rgba
            .reserve_exact(layout.byte_len.saturating_sub(self.rgba.len()));
        self.rgba.resize(layout.byte_len, 0);
        renderer.render(|scene| paint_stroke(scene, stroke, 1.), &mut self.rgba);
        unpremultiply::<false>(&mut self.rgba);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster_snapshot;
    use moli_layout::{
        PaintColor, PaintFragment, PaintLineCap, PaintLineJoin, PaintPath, PaintPathElement,
        PaintPoint, PaintRect, PaintSnapshot, PaintTransform2D, PaintViewport,
    };

    #[test]
    fn canvas_stroke_scratch_matches_fresh_snapshots_across_resizes() {
        let mut rasterizer = CanvasStrokeRasterizer::default();
        let mut stroke = PaintStroke {
            path: PaintPath {
                elements: vec![
                    PaintPathElement::MoveTo(PaintPoint::new(0., 2.)),
                    PaintPathElement::QuadTo(PaintPoint::new(11., 8.), PaintPoint::new(24., 2.)),
                ],
                bounds: PaintRect::new(0., 2., 24., 6.),
            },
            color: PaintColor::new(0.5, 0.7, 0.1, 0.75),
            width: 2.,
            join: PaintLineJoin::Miter,
            start_cap: PaintLineCap::Round,
            end_cap: PaintLineCap::Round,
            miter_limit: 10.,
            dash_pattern: vec![],
            dash_offset: 0.,
            transform: PaintTransform2D::IDENTITY,
        };
        for (w, h, dy, dashed, reuse) in [
            (32, 15, 0., false, true),
            (32, 15, 30., false, true),
            (9, 31, 16., false, true),
            (513, 512, 0., false, false),
            (9, 31, 1., false, true),
            (32, 15, 0., true, false),
        ] {
            stroke.transform = PaintTransform2D::translation(0., dy);
            stroke.dash_pattern = if dashed { vec![2., 3.] } else { vec![] };
            let mut snapshot =
                PaintSnapshot::new(PaintViewport::new(w, h, 1.), PaintColor::TRANSPARENT);
            snapshot.push_fragment(PaintFragment::Stroke(stroke.clone()));
            let expected = raster_snapshot(&snapshot).unwrap();
            let actual = rasterizer.rasterize(w, h, &stroke).unwrap();
            assert_eq!(matches!(actual, Cow::Borrowed(_)), reuse);
            assert_eq!(
                actual.as_ref(),
                expected.rgba.as_slice(),
                "{w} by {h} at {dy}"
            );
        }
        assert!(rasterizer.rgba.capacity() < 4096);
        assert!(rasterizer.rasterize(65536, 1, &stroke).is_err());
    }
}
