use super::{OwnerDispatchScope, PageScriptHost, WindowDocumentOwner, WindowDocumentTaskTarget};
use crate::document_runtime::DomHandle;

#[derive(Clone, Copy)]
pub(crate) struct ResizeNotification {
    pub(crate) target: WindowDocumentTaskTarget,
    pub(crate) window_resize: bool,
    pub(crate) visual_resize: bool,
    pub(crate) responsive_images: bool,
}

#[derive(Default)]
pub(super) struct RenderingEnvironment {
    notifications: Vec<ResizeNotification>,
    // Last observed screen sizes outlive geometry-cache eviction. Rebuilding
    // the same viewport must not fabricate another resize notification.
    frame_viewports: Vec<(WindowDocumentTaskTarget, (u32, u32))>,
}

impl RenderingEnvironment {
    pub(super) fn has_pending(&self) -> bool {
        !self.notifications.is_empty()
    }

    pub(super) fn rebind(&mut self, retired: WindowDocumentOwner, current: WindowDocumentOwner) {
        for target in self
            .notifications
            .iter_mut()
            .map(|pending| &mut pending.target)
            .chain(self.frame_viewports.iter_mut().map(|(target, _)| target))
        {
            if target.owner() == retired {
                *target = WindowDocumentTaskTarget::new(current, target.dispatch_scope());
            }
        }
    }

    pub(super) fn retain(&mut self, mut current: impl FnMut(WindowDocumentTaskTarget) -> bool) {
        self.notifications.retain(|pending| current(pending.target));
        self.frame_viewports.retain(|(target, _)| current(*target));
    }
}

pub(super) struct ChildViewportSnapshot {
    frame: DomHandle,
    target: WindowDocumentTaskTarget,
    size: (f64, f64),
}

impl PageScriptHost {
    pub(crate) fn child_window_inner_size(&self, frame: DomHandle) -> (f64, f64) {
        if self.layout_policy().is_realtime() && !self.child_browsing_context_host_is_active(frame)
        {
            return (0.0, 0.0);
        }
        let viewport =
            super::super::element::iframe_handle_viewport(self, frame).unwrap_or_default();
        let fallback = moli_browser_profile::DEFAULT_WINDOW_SURFACE_PROFILE;
        (
            viewport.width.unwrap_or(fallback.inner_width),
            viewport.height.unwrap_or(fallback.inner_height),
        )
    }

    /// Realtime publishes child content boxes after layout. In Mock and Lazy
    /// compare the same sizes as the Window getters across the viewport commit
    /// without materializing layout or new child realms.
    pub(super) fn snapshot_child_viewports(&self) -> Vec<ChildViewportSnapshot> {
        if self.layout_policy().is_realtime() {
            return Vec::new();
        }
        self.child_browsing_context_handles_in_document_order()
            .into_iter()
            .filter_map(|frame| {
                let scope = OwnerDispatchScope::Child(frame);
                self.current_registered_window_execution_context_identity(scope)?;
                Some(ChildViewportSnapshot {
                    frame,
                    target: self.current_window_document_task_target_for_dispatch_scope(scope)?,
                    size: self.child_window_inner_size(frame),
                })
            })
            .collect()
    }

    pub(super) fn sample_window_resize(
        &self,
        owner: OwnerDispatchScope,
        previous: crate::protocol_types::ViewportSurface,
        current: crate::protocol_types::ViewportSurface,
    ) -> Option<WindowDocumentTaskTarget> {
        let window_resize = (previous.inner_width, previous.inner_height)
            != (current.inner_width, current.inner_height);
        let visual_resize =
            previous.visual_viewport_geometry() != current.visual_viewport_geometry();
        if !window_resize && !visual_resize {
            return None;
        }
        let target = self.current_window_document_task_target_for_dispatch_scope(owner)?;
        self.queue_resize_notification(target, window_resize, visual_resize, false);
        Some(target)
    }

    pub(super) fn sample_root_viewport_change(
        &self,
        previous: Option<crate::protocol_types::ViewportSurface>,
        children: Vec<ChildViewportSnapshot>,
    ) {
        let previous = previous.unwrap_or_default();
        let current = self.viewport_surface().unwrap_or_default();
        self.sample_window_resize(OwnerDispatchScope::Top, previous, current);
        for child in children {
            // A child has no independent visual viewport scale.
            if self.child_window_inner_size(child.frame) != child.size {
                self.queue_resize_notification(child.target, true, true, false);
            }
        }
        self.sample_media_queries(None);
    }

    pub(super) fn sample_realtime_frame_viewport(
        &self,
        target: WindowDocumentTaskTarget,
        size: (u32, u32),
    ) {
        let state = &self.rendering;
        let changed = {
            let mut environment = state.environment.borrow_mut();
            if let Some((_, previous)) = environment
                .frame_viewports
                .iter_mut()
                .find(|(sampled, _)| *sampled == target)
            {
                let changed = *previous != size;
                *previous = size;
                changed
            } else {
                environment.frame_viewports.push((target, size));
                size != (0, 0)
            }
        };
        if changed {
            self.queue_resize_notification(target, true, true, false);
            self.sample_media_queries(Some(target));
        }
    }

    pub(crate) fn has_environment_notifications(&self) -> bool {
        self.rendering.environment.borrow().has_pending() || self.has_media_query_notifications()
    }

    pub(super) fn queue_resize_notification(
        &self,
        target: WindowDocumentTaskTarget,
        window_resize: bool,
        visual_resize: bool,
        responsive_images: bool,
    ) {
        if self
            .current_registered_window_execution_context_identity(target.dispatch_scope())
            .is_none()
        {
            return;
        }
        self.restore_resize_notification(ResizeNotification {
            target,
            window_resize,
            visual_resize,
            responsive_images,
        });
    }

    pub(crate) fn restore_resize_notification(&self, notification: ResizeNotification) {
        let state = &self.rendering;
        if !self.window_document_owner_is_current_for_dispatch_scope(
            notification.target.owner(),
            notification.target.dispatch_scope(),
        ) {
            return;
        }
        if notification.window_resize
            || notification.visual_resize
            || notification.responsive_images
        {
            let mut environment = state.environment.borrow_mut();
            if let Some(pending) = environment
                .notifications
                .iter_mut()
                .find(|p| p.target == notification.target)
            {
                pending.window_resize |= notification.window_resize;
                pending.visual_resize |= notification.visual_resize;
                pending.responsive_images |= notification.responsive_images;
            } else {
                environment.notifications.push(notification);
            }
        }
        self.refresh_rendering_opportunity();
    }

    pub(crate) fn take_resize_notification(
        &self,
        target: WindowDocumentTaskTarget,
    ) -> Option<ResizeNotification> {
        let mut environment = self.rendering.environment.borrow_mut();
        let index = environment
            .notifications
            .iter()
            .position(|p| p.target == target)?;
        Some(environment.notifications.remove(index))
    }

    pub(super) fn prune_rendering_environment(&self) {
        self.rendering.environment.borrow_mut().retain(|target| {
            self.window_document_owner_is_current_for_dispatch_scope(
                target.owner(),
                target.dispatch_scope(),
            )
        });
    }
}
