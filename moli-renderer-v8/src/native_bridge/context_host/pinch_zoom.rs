use moli_layout::{LayoutTransform2D, PaintCaptureRegion, PaintCaptureSurface, PaintViewport};
use moli_page_types::ViewportSurface;

use super::{OwnerDispatchScope, PageScriptHost, rendering_events::RenderingEvent};

/// The part of the layout viewport visible through a desktop pinch. Offsets
/// are in layout CSS pixels, independent of both page zoom and the display DPR.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PinchZoom {
    pub(crate) scale: f64,
    pub(crate) offset: (f64, f64),
}

impl Default for PinchZoom {
    fn default() -> Self {
        Self {
            scale: 1.,
            offset: (0., 0.),
        }
    }
}

impl PinchZoom {
    pub(crate) fn surface_point(self, (x, y): (f64, f64)) -> (f64, f64) {
        (
            (x - self.offset.0) * self.scale,
            (y - self.offset.1) * self.scale,
        )
    }

    pub(crate) fn project_rect(self, rect: &mut [f32; 4]) {
        let [x, y, w, h] = *rect;
        let (x, y) = self.surface_point((f64::from(x), f64::from(y)));
        *rect = [
            x as f32,
            y as f32,
            w * self.scale as f32,
            h * self.scale as f32,
        ];
    }

    pub(crate) fn layout_point(self, (x, y): (f64, f64)) -> (f64, f64) {
        (
            self.offset.0 + x / self.scale,
            self.offset.1 + y / self.scale,
        )
    }

    pub(crate) fn capture(self, viewport: PaintViewport) -> PaintCaptureRegion {
        if self.scale == 1. {
            return PaintCaptureRegion::Viewport;
        }
        let s = self.scale;
        let (x, y) = self.surface_point((0., 0.));
        PaintCaptureRegion::TransformedViewport {
            surface: PaintCaptureSurface::for_viewport(viewport),
            transform: LayoutTransform2D::new([s, 0., 0., s, x, y]),
            scroll_scale: 0.,
        }
    }

    fn clamped(self, surface: ViewportSurface) -> Self {
        let limit = |size| f64::from(size) * (1. - 1. / self.scale);
        Self {
            scale: self.scale,
            offset: (
                self.offset.0.clamp(0., limit(surface.inner_width)),
                self.offset.1.clamp(0., limit(surface.inner_height)),
            ),
        }
    }
}

impl PageScriptHost {
    pub(crate) fn pinch_zoom(&self) -> PinchZoom {
        self.rendering.pinch_zoom.get()
    }

    pub(crate) fn reset_pinch_zoom(&self) {
        self.set_pinch_zoom(PinchZoom::default());
    }

    pub(super) fn constrain_pinch_zoom(&self) {
        self.set_pinch_zoom(self.pinch_zoom());
    }

    /// Keep the content under the gesture center stationary. Any distance
    /// outside the new visual viewport's range belongs to the root scroller.
    pub(crate) fn magnify_viewport(&self, anchor: (f64, f64), factor: f64) -> (f64, f64) {
        let old = self.pinch_zoom();
        let scale = (old.scale * factor).clamp(1., 4.);
        let shift = 1. / old.scale - 1. / scale;
        self.set_pinch_zoom(PinchZoom {
            scale,
            offset: (
                old.offset.0 + anchor.0 * shift,
                old.offset.1 + anchor.1 * shift,
            ),
        })
    }

    pub(crate) fn pan_visual_viewport(&self, delta: (f64, f64)) -> (f64, f64) {
        let old = self.pinch_zoom();
        if old.scale == 1. {
            return delta;
        }
        self.set_pinch_zoom(PinchZoom {
            offset: (old.offset.0 + delta.0, old.offset.1 + delta.1),
            ..old
        })
    }

    fn set_pinch_zoom(&self, requested: PinchZoom) -> (f64, f64) {
        let next = requested.clamped(self.viewport_surface().unwrap_or_default());
        let old = self.rendering.pinch_zoom.replace(next);
        if old != next {
            // Only the projection changed. Keep the retained layout and CSS
            // environment, including fixed positioning and media queries.
            self.document_layout_state
                .borrow_mut()
                .mark_visual_state_dirty();
            if let Some(target) =
                self.current_window_document_task_target_for_dispatch_scope(OwnerDispatchScope::Top)
            {
                if old.scale != next.scale {
                    self.queue_resize_notification(target, false, true, false);
                }
                if old.offset != next.offset {
                    self.queue_rendering_events(target, &[RenderingEvent::VisualViewportScroll]);
                }
            }
        }
        (
            requested.offset.0 - next.offset.0,
            requested.offset.1 - next.offset.1,
        )
    }
}
