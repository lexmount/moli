use std::cell::RefCell;
use std::time::{Duration, Instant};

use moli_layout::{LayoutError, LayoutFlushReason};

use super::animation_frames::AnimationFrames;
use super::rendering_environment::RenderingEnvironment;
use super::rendering_events::RenderingEvents;
use super::{OwnerDispatchScope, PageScriptHost, WindowDocumentOwner, WindowDocumentTaskTarget};
use crate::page_task_queue::RendererPageRenderingUpdateTaskId;
use crate::{document_runtime::DomHandle, frame_owner_model::FrameDocumentTaskOwner};

/// One Page opportunity drives the Web-facing phases in every layout mode.
/// Only Realtime requests frames for layout and runs the presentation tail.
#[derive(Default)]
pub(super) struct RenderingScheduler {
    #[cfg(feature = "molio")]
    pub(super) pinch_zoom: std::cell::Cell<super::PinchZoom>,
    pub(super) frame: RefCell<FrameState>,
    pub(super) animation_frames: RefCell<AnimationFrames>,
    pub(super) environment: RefCell<RenderingEnvironment>,
    pub(super) rendering_events: RefCell<RenderingEvents>,
}

fn frame_interval(max_fps: u32) -> Option<Duration> {
    let fps = std::num::NonZeroU32::new(max_fps)?;
    Some(Duration::from_nanos(
        1_000_000_000u64.div_ceil(u64::from(fps.get())),
    ))
}

fn next_frame_deadline(
    previous: Option<Instant>,
    now: Instant,
    interval: Option<Duration>,
) -> Instant {
    let Some(interval) = interval else {
        return now;
    };
    let next = previous.unwrap_or(now) + interval;
    if now <= next {
        return next;
    }
    // Preserve the active burst's cadence while skipping elapsed ticks in
    // constant time. A tick exactly at `now` is eligible; don't replay any of
    // the earlier opportunities missed by a long script or layout pass.
    let period = interval.as_nanos();
    let phase = now.duration_since(next).as_nanos() % period;
    now + Duration::from_nanos(((period - phase) % period) as u64)
}

#[derive(Clone, Copy, Debug)]
struct ScheduledFrame {
    id: RendererPageRenderingUpdateTaskId,
    target: WindowDocumentTaskTarget,
    deadline: Instant,
    sample_all_intersections: bool,
}

struct RunningFrame {
    ticket: (RendererPageRenderingUpdateTaskId, WindowDocumentTaskTarget),
    // The root is first. Only an explicit document.open transaction may move
    // these exact targets: it preserves the Web Document and Window, while
    // replacing Moli's task owner. Navigation never transfers this batch.
    documents: Vec<WindowDocumentTaskTarget>,
    sample_all_intersections: bool,
    source_changed: bool,
    focus_fixup_start: Option<u64>,
}

#[derive(Default)]
enum FramePhase {
    #[default]
    Idle,
    Scheduled(ScheduledFrame),
    Running(RunningFrame),
}

#[cfg(feature = "molio")]
struct ViewportDisplayClock {
    revision: u64,
    requests: tokio::sync::watch::Sender<Option<u64>>,
    requested: bool,
    tick: Option<Instant>,
    consumed: Option<Instant>,
}

#[cfg(feature = "molio")]
impl ViewportDisplayClock {
    fn set_requested(&mut self, requested: bool) {
        if self.requested == requested {
            return;
        }
        self.requested = requested;
        if !requested {
            self.tick = None;
            self.consumed = None;
        }
        self.requests
            .send_replace(requested.then_some(self.revision));
    }
}

#[cfg(feature = "molio")]
impl Drop for ViewportDisplayClock {
    fn drop(&mut self) {
        self.set_requested(false);
    }
}

#[derive(Default)]
pub(super) struct FrameState {
    next_id: u64,
    phase: FramePhase,
    // Pacing for an active burst. Idle/canceled/retired work
    // drops the cadence without creating a persistent wake-up source.
    last_deadline: Option<Instant>,
    last_opportunity: Option<Instant>,
    max_fps: Option<u32>,
    #[cfg(feature = "molio")]
    display_clock: Option<ViewportDisplayClock>,
    source_requested: bool,
    document_requested: bool,
    video_frame_requested: bool,
    #[cfg(test)]
    now_for_test: Option<Instant>,
    #[cfg(test)]
    completed_for_test: Option<tokio::sync::oneshot::Sender<()>>,
}

impl FrameState {
    fn sampled_now(&self) -> Instant {
        #[cfg(test)]
        if let Some(now) = self.now_for_test {
            return now;
        }
        Instant::now()
    }

    fn next_frame_deadline(&self) -> Instant {
        let now = self.sampled_now();
        #[cfg(feature = "molio")]
        if let Some(clock) = &self.display_clock
            && let Some(tick) = clock.tick
        {
            if clock.consumed != Some(tick) {
                return now;
            }
            // Display callbacks can stop during a native resize or occlusion.
            // Resume timer pacing until the window publishes another tick.
            let timeout = tick + Duration::from_millis(250);
            if timeout > now {
                return timeout;
            }
        }
        let max_fps = self
            .max_fps
            .unwrap_or(moli_page_types::DEFAULT_REALTIME_MAX_FPS);
        let interval = frame_interval(max_fps);
        if self.video_frame_requested && self.last_deadline.is_none() {
            // The media clock already paces decoded frames. At the start of
            // a burst, wait only for the remaining frame-rate budget.
            return self
                .last_opportunity
                .zip(interval)
                .map_or(now, |(last, interval)| now.max(last + interval));
        }
        next_frame_deadline(self.last_deadline, now, interval)
    }

    pub(super) fn is_idle(&self) -> bool {
        matches!(self.phase, FramePhase::Idle)
    }

    fn scheduled(&self) -> Option<ScheduledFrame> {
        match self.phase {
            FramePhase::Scheduled(frame) => Some(frame),
            _ => None,
        }
    }

    fn running(&self) -> Option<&RunningFrame> {
        match &self.phase {
            FramePhase::Running(frame) => Some(frame),
            _ => None,
        }
    }

    #[cfg(feature = "molio")]
    fn publish_display_tick_request(&mut self) {
        let requested = match &self.phase {
            FramePhase::Idle => false,
            FramePhase::Scheduled(frame) => frame.sample_all_intersections,
            FramePhase::Running(frame) => frame.sample_all_intersections,
        };
        if let Some(clock) = &mut self.display_clock {
            clock.set_requested(requested);
        }
    }

    fn clear_cadence(&mut self) {
        self.last_deadline = None;
        #[cfg(feature = "molio")]
        self.publish_display_tick_request();
    }

    fn clear_source_requests(&mut self) {
        self.document_requested = false;
        self.source_requested = false;
        self.video_frame_requested = false;
    }

    fn reset_document(&mut self, keep_ticket: bool) {
        // Do not reuse ids across document.open(), or a stale claimed task
        // could retire the replacement's payload during discard.
        // The running body can outlive its Document through author callbacks.
        // Only that body's settlement may release the non-reentrancy guard.
        if !keep_ticket && matches!(self.phase, FramePhase::Scheduled(_)) {
            self.phase = FramePhase::Idle;
        }
        self.clear_cadence();
        self.last_opportunity = None;
        self.clear_source_requests();
        #[cfg(test)]
        self.completed_for_test.take();
    }
}

impl PageScriptHost {
    pub(super) fn rebind_rendering_document_after_open(
        &mut self,
        document: DomHandle,
        retired: FrameDocumentTaskOwner,
        current: FrameDocumentTaskOwner,
        dispatch_scope: OwnerDispatchScope,
    ) {
        debug_assert_eq!(retired.local_window_id, current.local_window_id);
        self.retire_document_layout_publication(document, retired);
        let retired = WindowDocumentOwner::Frame(retired);
        let current = WindowDocumentOwner::Frame(current);
        self.replace_animation_document_owner(
            retired,
            Some(WindowDocumentTaskTarget::new(current, dispatch_scope)),
        );
        // Callback residence can follow document.open().
        self.media_queries.borrow_mut().rebind(retired, current);
        let state = &self.rendering;
        state.environment.borrow_mut().rebind(retired, current);
        self.rebind_realtime_font_readiness(retired, current);
        self.rebind_animation_frame_document(retired, current);
        crate::observer_runtime::rebind_resize_observer_document(self, retired, current);
        {
            let mut frame = state.frame.borrow_mut();
            // A frame ticket belongs to the Web Document. Individual phase
            // entries still validate their own Document or generation.
            match &mut frame.phase {
                FramePhase::Scheduled(scheduled) if scheduled.target.owner() == retired => {
                    scheduled.target =
                        WindowDocumentTaskTarget::new(current, scheduled.target.dispatch_scope());
                }
                FramePhase::Running(running) => {
                    for target in &mut running.documents {
                        if target.owner() == retired {
                            *target =
                                WindowDocumentTaskTarget::new(current, target.dispatch_scope());
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn reset_rendering_for_document(&self) {
        // The layout reset after document.open() must not invalidate an
        // already claimed ticket for the same Web Document.
        let keep_ticket = self.current_rendering_opportunity().is_some()
            && (self.has_environment_notifications()
                || self.has_rendering_events()
                || self.has_runnable_animation_frames());
        self.rendering
            .frame
            .borrow_mut()
            .reset_document(keep_ticket);
    }

    pub(super) fn retire_rendering_document(&self, retired: WindowDocumentOwner) {
        self.retire_animation_frame_document(retired);
        self.retire_realtime_font_readiness(retired);
        {
            let state = &self.rendering;
            state
                .environment
                .borrow_mut()
                .retain(|target| target.owner() != retired);
            state.rendering_events.borrow_mut().retire(self, retired);
        }
        crate::observer_runtime::retire_resize_observer_document(self, retired);
        self.refresh_rendering_opportunity();
    }

    #[cfg(test)]
    pub(crate) fn set_realtime_opportunity_clock_for_test(&self, now: Instant) {
        self.rendering.frame.borrow_mut().now_for_test = Some(now);
    }

    #[cfg(test)]
    pub(crate) fn observe_next_realtime_opportunity_for_test(
        &self,
        completed: tokio::sync::oneshot::Sender<()>,
    ) {
        self.rendering.frame.borrow_mut().completed_for_test = Some(completed);
    }

    /// Request a frame for Document work without forcing a layout invalidation.
    pub(super) fn request_document_frame(&self) {
        self.rendering.frame.borrow_mut().document_requested = true;
        self.refresh_rendering_opportunity();
    }

    /// Source commits register semantic demand; the stable Page source owns
    /// deadline residence. This neither computes layout nor calls page JS.
    pub(crate) fn request_realtime_rendering_opportunity(&self) {
        self.request_realtime_source_frame(false);
    }

    #[cfg(all(
        feature = "media-ext",
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    ))]
    pub(crate) fn request_realtime_video_frame(&self) {
        self.request_realtime_source_frame(true);
    }

    fn request_realtime_source_frame(&self, video_frame: bool) {
        if !self.layout_policy().is_realtime() {
            return;
        }
        let state = &self.rendering;
        let already_requested = {
            let mut frame = state.frame.borrow_mut();
            if let FramePhase::Running(running) = &mut frame.phase {
                running.sample_all_intersections = true;
                running.source_changed = true;
            }
            frame.video_frame_requested |= video_frame;
            std::mem::replace(&mut frame.source_requested, true)
        };
        if !already_requested {
            crate::observer_runtime::request_realtime_resize_observer_checks(self);
        }
        self.refresh_rendering_opportunity();
    }

    #[cfg(feature = "molio")]
    pub(crate) fn set_viewport_display_clock(
        &self,
        clock: Option<(u64, tokio::sync::watch::Sender<Option<u64>>)>,
    ) {
        if self.layout_policy().is_realtime() {
            let state = &self.rendering;
            let mut frame = state.frame.borrow_mut();
            frame.display_clock = clock.map(|(revision, requests)| ViewportDisplayClock {
                revision,
                requests,
                requested: false,
                tick: None,
                consumed: None,
            });
            frame.publish_display_tick_request();
            drop(frame);
            self.refresh_rendering_opportunity();
        }
    }

    /// Returns whether the owner needs to reindex the frame deadline.
    #[cfg(feature = "molio")]
    pub(crate) fn accept_viewport_display_tick(&self, time: Instant) -> bool {
        let mut frame = self.rendering.frame.borrow_mut();
        let Some(clock) = frame.display_clock.as_mut().filter(|clock| clock.requested) else {
            return false;
        };
        if clock.tick.is_some_and(|previous| previous >= time) {
            return false;
        }
        clock.tick = Some(time);
        let now = frame.sampled_now();
        if !frame
            .scheduled()
            .is_some_and(|scheduled| scheduled.sample_all_intersections && scheduled.deadline > now)
        {
            return false;
        }
        // Replace a timer deadline with this display opportunity.
        frame.phase = FramePhase::Idle;
        drop(frame);
        self.refresh_rendering_opportunity();
        true
    }

    pub(crate) fn set_realtime_max_fps(&self, max_fps: u32) {
        if self.layout_policy().is_realtime() {
            let state = &self.rendering;
            let mut frame = state.frame.borrow_mut();
            if frame.max_fps != Some(max_fps) {
                frame.max_fps = Some(max_fps);
                if matches!(frame.phase, FramePhase::Scheduled(_)) {
                    frame.phase = FramePhase::Idle;
                }
                frame.clear_cadence();
            }
            drop(frame);
            self.refresh_rendering_opportunity();
        }
    }

    /// Reconcile semantic demand with the single deadline residence. rAF
    /// registration/cancellation does not manufacture a layout source change.
    pub(crate) fn refresh_rendering_opportunity(&self) {
        let state = &self.rendering;
        // Policy is installed before Page task capabilities during bootstrap.
        // The capability installation requests the initial opportunity once
        // the stable owner route exists; source commits still update inputs.
        if self.page_task_capabilities.get().is_none() {
            return;
        }
        let Some(target) =
            self.current_window_document_task_target_for_dispatch_scope(OwnerDispatchScope::Top)
        else {
            return;
        };
        if matches!(state.frame.borrow().phase, FramePhase::Running(_)) {
            // This also covers document.open during a callback. There can
            // never be a second opportunity nested inside the running body.
            return;
        }
        let callbacks_pending = self.has_runnable_animation_frames();
        let realtime = self.layout_policy().is_realtime();
        let resize_pending =
            realtime && crate::observer_runtime::has_pending_realtime_resize_observers(self, None);
        let environment_pending = self.has_environment_notifications();
        let events_pending = self.has_rendering_events();
        let mut frame = state.frame.borrow_mut();
        if !self.document_activity().visible {
            frame.phase = FramePhase::Idle;
            frame.clear_cadence();
            return;
        }
        // A completed observer check clears its request, while its observed
        // targets still need the geometry from subsequent animation frames.
        let has_animation_consumer = realtime
            && (crate::observer_runtime::has_active_realtime_resize_observers(self)
                || crate::observer_runtime::has_active_realtime_intersection_observers(self));
        #[cfg(feature = "devtools")]
        let has_animation_consumer = has_animation_consumer
            || self
                .realtime_layout_state
                .as_ref()
                .is_some_and(|state| state.has_screencast_frame_subscribers());
        #[cfg(feature = "molio")]
        let has_animation_consumer = has_animation_consumer || frame.display_clock.is_some();
        let sample_all_intersections = frame.document_requested
            || frame.source_requested
            || callbacks_pending
            || resize_pending
            || environment_pending
            || events_pending
            || (has_animation_consumer
                && self.has_advancing_viewport_animation(frame.sampled_now()));
        let pending = frame.scheduled().filter(|pending| pending.target == target);
        // A pending frame already has its budget. An event may start a
        // non-visual burst immediately, but it cannot advance a scheduled
        // frame or reset the cadence of a running scroll/rAF loop.
        if sample_all_intersections && pending.is_some_and(|frame| frame.sample_all_intersections) {
            return;
        }
        let deadline = if self.rendering_update_is_blocked(target) {
            (sample_all_intersections
                || realtime
                    && crate::observer_runtime::next_realtime_intersection_deadline(self).is_some())
            .then(|| {
                pending.map_or_else(
                    || frame.sampled_now() + Duration::from_millis(16),
                    |pending| pending.deadline,
                )
            })
        } else if realtime && sample_all_intersections {
            // One rendering opportunity also runs every pending rAF. A short
            // CSS iteration must not create an extra frame between ticks,
            // even if its wake was armed before the first rAF registration.
            // The animation phase samples all due events at the frame time.
            Some(frame.next_frame_deadline())
        } else {
            let wake = if realtime {
                crate::observer_runtime::next_realtime_intersection_deadline(self)
            } else if sample_all_intersections {
                let tick =
                    if frame.last_deadline.is_none() && (environment_pending || events_pending) {
                        frame.sampled_now()
                    } else {
                        frame.next_frame_deadline()
                    };
                Some(pending.map_or(tick, |pending| tick.min(pending.deadline)))
            } else {
                None
            };
            wake.into_iter()
                .chain(self.rendering_event_deadline())
                .min()
        };
        let Some(deadline) = deadline else {
            frame.phase = FramePhase::Idle;
            frame.clear_cadence();
            return;
        };
        if let Some(mut pending) = pending.filter(|pending| pending.deadline == deadline) {
            pending.sample_all_intersections = sample_all_intersections;
            frame.phase = FramePhase::Scheduled(pending);
            frame.last_deadline = sample_all_intersections.then_some(deadline);
            #[cfg(feature = "molio")]
            frame.publish_display_tick_request();
            return;
        }
        frame.phase = FramePhase::Idle;
        let Some(next_id) = frame.next_id.checked_add(1) else {
            frame.clear_cadence();
            tracing::error!("rendering opportunity id exhausted");
            return;
        };
        let Some(binding) = self.rendering_document_target(target) else {
            frame.clear_cadence();
            return;
        };
        frame.next_id = next_id;
        let id = RendererPageRenderingUpdateTaskId::Frame(next_id);
        frame.phase = FramePhase::Scheduled(ScheduledFrame {
            id,
            target,
            deadline,
            sample_all_intersections,
        });
        if self
            .page_rendering_update_sender()
            .schedule_frame(binding, id, deadline)
            .is_err()
        {
            frame.phase = FramePhase::Idle;
            frame.last_deadline = None;
            state.rendering_events.borrow_mut().clear();
            tracing::debug!(
                ?target,
                ?id,
                "retired rendering opportunity after route closure"
            );
        } else {
            // Only a burst of ordinary work sets the cadence. An IO deadline
            // can have an arbitrary offset from a previous rendering tick.
            frame.last_deadline = sample_all_intersections.then_some(deadline);
        }
        #[cfg(feature = "molio")]
        frame.publish_display_tick_request();
    }

    #[cfg(all(test, feature = "devtools"))]
    pub(crate) fn realtime_frame_is_idle_for_test(&self) -> bool {
        let frame = self.rendering.frame.borrow();
        frame.is_idle() && !frame.source_requested
    }

    pub(crate) fn next_idle_period_work_deadline(&self) -> Option<Instant> {
        self.next_html_timer_deadline()
            .into_iter()
            .chain(self.current_scheduled_frame().map(|frame| frame.deadline))
            .min()
    }

    pub(crate) fn current_rendering_opportunity(
        &self,
    ) -> Option<(RendererPageRenderingUpdateTaskId, WindowDocumentTaskTarget)> {
        self.current_scheduled_frame()
            .map(|pending| (pending.id, pending.target))
    }

    fn current_scheduled_frame(&self) -> Option<ScheduledFrame> {
        let pending = self.rendering.frame.borrow().scheduled()?;
        self.window_document_owner_is_current_for_dispatch_scope(
            pending.target.owner(),
            pending.target.dispatch_scope(),
        )
        .then_some(pending)
    }

    pub(crate) fn discard_rendering_opportunity(
        &self,
        id: RendererPageRenderingUpdateTaskId,
    ) -> bool {
        let state = &self.rendering;
        let mut frame = state.frame.borrow_mut();
        if frame.scheduled().is_some_and(|pending| pending.id == id) {
            frame.phase = FramePhase::Idle;
            #[cfg(feature = "molio")]
            frame.publish_display_tick_request();
            true
        } else {
            false
        }
    }

    pub(crate) fn begin_rendering_opportunity(
        &self,
        id: RendererPageRenderingUpdateTaskId,
        target: WindowDocumentTaskTarget,
    ) -> anyhow::Result<bool> {
        anyhow::ensure!(
            self.current_rendering_opportunity() == Some((id, target)),
            "authorized rendering opportunity lost its exact payload"
        );
        let state = &self.rendering;
        let mut frame = state.frame.borrow_mut();
        let scheduled = frame.scheduled().expect("authorized rendering opportunity");
        frame.phase = FramePhase::Idle;
        if !self.document_activity().visible {
            frame.clear_cadence();
            return Ok(false);
        }
        if self.rendering_update_is_blocked(target) {
            drop(frame);
            self.refresh_rendering_opportunity();
            return Ok(false);
        }
        let mut documents = self.rendering_documents_in_order();
        if documents.first() != Some(&target) {
            frame.clear_cadence();
            anyhow::bail!("rendering root changed before its batch");
        }
        documents.retain(|&document| !self.rendering_update_is_blocked(document));
        if scheduled.sample_all_intersections {
            frame.last_opportunity = Some(frame.sampled_now());
        }
        #[cfg(feature = "molio")]
        if scheduled.sample_all_intersections
            && let Some(clock) = &mut frame.display_clock
        {
            clock.consumed = clock.tick;
        }
        frame.document_requested = false;
        frame.phase = FramePhase::Running(RunningFrame {
            ticket: (id, target),
            documents,
            sample_all_intersections: scheduled.sample_all_intersections,
            source_changed: frame.source_requested,
            focus_fixup_start: None,
        });
        Ok(true)
    }

    fn has_advancing_viewport_animation(&self, now: Instant) -> bool {
        self.animation_service()
            .has_advancing_effects(now, |target| {
                let dom = self.dom_host();
                dom.is_connected(target)
                    && matches!(
                        self.owner_dispatch_scope_for_node(target),
                        Some(OwnerDispatchScope::Top | OwnerDispatchScope::Child(_))
                    )
                    && dom
                        .owner_document_handle(target)
                        .is_some_and(|document| self.document_is_fully_active(document))
            })
    }

    pub(crate) fn realtime_frame_sample_time(&self) -> Instant {
        self.rendering.frame.borrow().sampled_now()
    }

    pub(super) fn note_realtime_focus_style_change(&self) {
        if self.realtime_layout_state.is_none() {
            self.note_realtime_layout_input_change();
            return;
        }
        // Let the screen restyle classify the focus damage against the
        // published styles before deciding whether geometry needs rebuilding.
        self.invalidate_layout_projection();
        if let FramePhase::Running(running) = &mut self.rendering.frame.borrow_mut().phase
            && running.focus_fixup_start.is_some()
        {
            running.sample_all_intersections = true;
            running.source_changed = true;
            return;
        }
        self.request_realtime_rendering_opportunity();
    }

    pub(crate) fn begin_realtime_focus_fixup(&self) {
        let mut frame = self.rendering.frame.borrow_mut();
        if let FramePhase::Running(running) = &mut frame.phase {
            running.focus_fixup_start = Some(self.layout_snapshot_cache_publishes.get());
        }
    }

    pub(crate) fn finish_realtime_focus_fixup(
        &self,
        id: RendererPageRenderingUpdateTaskId,
        root: WindowDocumentTaskTarget,
        invoked: bool,
    ) -> Result<(), LayoutError> {
        if !self.rendering_opportunity_is_current(id, root) {
            return Ok(());
        }
        let start = {
            let mut frame = self.rendering.frame.borrow_mut();
            let FramePhase::Running(running) = &mut frame.phase else {
                return Ok(());
            };
            running.focus_fixup_start.take()
        };
        if invoked && let Some(start) = start {
            self.ensure_current_screen_layout(LayoutFlushReason::RenderingOpportunity)?;
            if self.layout_snapshot_cache_publishes.get() != start {
                // A focus selector or a blur callback can change geometry
                // after this frame's ResizeObserver loop has finished.
                crate::observer_runtime::request_realtime_resize_observer_checks(self);
            }
        }
        Ok(())
    }

    pub(crate) fn realtime_intersection_sample(&self) -> (Instant, bool) {
        let frame = self.rendering.frame.borrow();
        let running = frame.running().expect("running Realtime frame");
        (self.animation_time(), running.sample_all_intersections)
    }

    pub(super) fn note_realtime_animation_sample(&self) {
        if let FramePhase::Running(running) = &mut self.rendering.frame.borrow_mut().phase {
            running.sample_all_intersections = true;
            running.source_changed = true;
            crate::observer_runtime::request_realtime_resize_observer_checks(self);
        }
    }

    pub(crate) fn realtime_opportunity_has_source_changes(&self) -> bool {
        self.rendering
            .frame
            .borrow()
            .running()
            .expect("running Realtime frame")
            .source_changed
    }

    pub(crate) fn rendering_opportunity_is_current(
        &self,
        id: RendererPageRenderingUpdateTaskId,
        target: WindowDocumentTaskTarget,
    ) -> bool {
        let Some(root) = self.rendering_document(id, target, 0) else {
            return false;
        };
        self.window_document_owner_is_current_for_dispatch_scope(
            root.owner(),
            root.dispatch_scope(),
        )
    }

    pub(crate) fn rendering_document(
        &self,
        id: RendererPageRenderingUpdateTaskId,
        root: WindowDocumentTaskTarget,
        index: usize,
    ) -> Option<WindowDocumentTaskTarget> {
        let frame = self.rendering.frame.borrow();
        let running = frame.running()?;
        (running.ticket == (id, root))
            .then(|| running.documents.get(index).copied())
            .flatten()
    }

    /// No page callbacks are invoked while native style/layout borrows exist.
    pub(crate) fn run_realtime_layout_phase(
        &self,
        id: RendererPageRenderingUpdateTaskId,
        target: WindowDocumentTaskTarget,
    ) -> anyhow::Result<()> {
        if !self.rendering_opportunity_is_current(id, target) {
            return Ok(());
        }
        // This phase consumes all source changes preceding it, including
        // writes in rAF and its microtasks. Synchronous getters did not consume
        // lifecycle demand, but their geometry can satisfy this phase.
        self.rendering.frame.borrow_mut().clear_source_requests();
        // The shared freshness gate also publishes an empty result when the
        // root was removed, retiring the previous geometry and computation.
        self.ensure_current_screen_layout(LayoutFlushReason::RenderingOpportunity)?;
        self.remember_intrinsic_sizes();
        #[cfg(test)]
        if let Some(completed) = self.rendering.frame.borrow_mut().completed_for_test.take() {
            let _ = completed.send(());
        }
        Ok(())
    }

    pub(crate) fn finish_rendering_opportunity(
        &self,
        id: RendererPageRenderingUpdateTaskId,
        target: WindowDocumentTaskTarget,
        succeeded: bool,
    ) {
        let state = &self.rendering;
        #[cfg(feature = "devtools")]
        let presentation;
        {
            let mut frame = state.frame.borrow_mut();
            let Some(running) = frame
                .running()
                .filter(|running| running.ticket == (id, target))
            else {
                // Callback navigation may already have installed a new
                // document's request. Never settle it with the old ticket.
                return;
            };
            let current_root = running.documents[0];
            #[cfg(feature = "devtools")]
            {
                presentation =
                    (succeeded && running.sample_all_intersections).then(|| self.animation_time());
            }
            frame.phase = FramePhase::Idle;
            if !succeeded
                && self.window_document_owner_is_current_for_dispatch_scope(
                    current_root.owner(),
                    current_root.dispatch_scope(),
                )
            {
                // Retain uncalled callbacks but require new explicit demand
                // after a fatal layout/checkpoint/watchdog failure.
                frame.clear_source_requests();
                frame.clear_cadence();
                return;
            }
        }
        self.prune_animation_frames();
        self.prune_media_queries();
        self.prune_rendering_environment();
        self.prune_rendering_events();
        if self.layout_policy().is_realtime() {
            crate::observer_runtime::prune_realtime_resize_observers(self);
        }
        #[cfg(feature = "devtools")]
        if let (Some(state), Some(sample)) = (&self.realtime_layout_state, presentation) {
            state.notify_screencast_frame_ready(sample);
        }
        self.refresh_rendering_opportunity();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_frame_deadline_accepts_current_ticks_and_skips_elapsed_ticks() {
        let anchor = Instant::now();
        let period = frame_interval(moli_page_types::DEFAULT_REALTIME_MAX_FPS).unwrap();
        assert_eq!(period, Duration::from_nanos(16_666_667));
        assert_eq!(
            next_frame_deadline(None, anchor, Some(period)),
            anchor + period
        );
        for (elapsed, expected) in [
            (Duration::ZERO, period),
            (period, period),
            (period + Duration::from_nanos(1), period * 2),
            (period * 60_000, period * 60_000),
            (period * 60_000 + Duration::from_nanos(1), period * 60_001),
        ] {
            assert_eq!(
                next_frame_deadline(Some(anchor), anchor + elapsed, Some(period)),
                anchor + expected,
                "elapsed: {elapsed:?}"
            );
        }
    }

    #[test]
    fn configured_realtime_frame_interval_supports_high_refresh_and_unlimited() {
        let now = Instant::now();
        let fast = frame_interval(120);
        assert_eq!(fast, Some(Duration::from_nanos(8_333_334)));
        assert_eq!(next_frame_deadline(None, now, fast), now + fast.unwrap());
        assert_eq!(next_frame_deadline(Some(now), now, frame_interval(0)), now);
    }

    #[test]
    fn ready_video_uses_only_the_remaining_frame_budget_after_idle() {
        let last = Instant::now();
        let now = last + Duration::from_millis(10);
        let period = frame_interval(60).unwrap();
        let mut frame = FrameState {
            last_opportunity: Some(last),
            max_fps: Some(60),
            now_for_test: Some(now),
            source_requested: true,
            video_frame_requested: true,
            ..Default::default()
        };
        assert_eq!(frame.next_frame_deadline(), last + period);
        let next = now + period;
        frame.now_for_test = Some(next);
        assert_eq!(frame.next_frame_deadline(), next);

        frame.clear_source_requests();
        assert_eq!(frame.next_frame_deadline(), next + period);
    }

    #[cfg(feature = "molio")]
    #[test]
    fn viewport_display_clock_consumes_each_tick_once_and_resumes_timer_pacing() {
        let tick = Instant::now();
        let (requests, needed) = tokio::sync::watch::channel(None);
        let mut frame = FrameState {
            now_for_test: Some(tick),
            display_clock: Some(ViewportDisplayClock {
                revision: 1,
                requests,
                requested: true,
                tick: Some(tick),
                consumed: None,
            }),
            ..Default::default()
        };
        assert_eq!(frame.next_frame_deadline(), tick);
        frame.display_clock.as_mut().unwrap().consumed = Some(tick);
        let fallback = tick + Duration::from_millis(250);
        assert_eq!(frame.next_frame_deadline(), fallback);
        frame.now_for_test = Some(fallback);
        assert_eq!(
            frame.next_frame_deadline(),
            fallback + Duration::from_nanos(16_666_667)
        );
        let resumed = fallback + Duration::from_millis(10);
        frame.now_for_test = Some(resumed);
        frame.display_clock.as_mut().unwrap().tick = Some(resumed);
        assert_eq!(frame.next_frame_deadline(), resumed);

        frame.clear_cadence();
        assert_eq!(*needed.borrow(), None);
        assert_eq!(
            frame.next_frame_deadline(),
            resumed + Duration::from_nanos(16_666_667)
        );
    }
}
