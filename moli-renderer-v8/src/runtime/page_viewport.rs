use std::{sync::Arc, time::Instant};

use moli_input::{InputModifiers, Point, ScrollAction};
use moli_layout::{LayoutFlushReason, PaintCaptureRequest};
use moli_page_types::ViewportSurface;
use parking_lot::Mutex;
use tokio::sync::{Notify, watch};

use super::{
    PageVm, RendererDocumentLifecycleIdentity, RendererInputDispatchOutcome,
    RendererScreencastPaintSession, RendererViewportPointerSample, RendererVisualStateToken,
};
use crate::layout_renderer::layout_viewport_for_surface;
use crate::native_bridge::{HoverSample, LayoutPublicationRequest, element::WheelScrollTarget};
use crate::script_vm::{MouseDispatchCompletion, MousePointerInput, WheelDispatchOptions};
use crate::wheel_input::{WheelInput, WheelPhase, WheelSource};

mod types;

pub use self::types::{
    RendererPageNavigationState, RendererViewportClipboard, RendererViewportClipboardAction,
    RendererViewportClipboardReply, RendererViewportClipboardResult,
    RendererViewportClipboardSource, RendererViewportContextMenu, RendererViewportCopyTarget,
    RendererViewportCursor, RendererViewportCursorKind, RendererViewportEdit,
    RendererViewportEditAction, RendererViewportEditReply, RendererViewportEditor,
    RendererViewportFrame, RendererViewportMenuResource, RendererViewportNavigation,
    RendererViewportPinch, RendererViewportPointerInput, RendererViewportState,
    RendererViewportWheelInput, RendererViewportWheelPhase,
};

pub struct RendererViewportSubscription {
    pub surface: ViewportSurface,
    pub viewport_revision: u64,
    pub initial_pointer_position: Option<(f64, f64)>,
    pub updates: watch::Sender<Option<RendererViewportFrame>>,
    pub cursor: watch::Sender<Option<RendererViewportCursor>>,
    pub display_tick_requests: watch::Sender<Option<u64>>,
    pub resource_wake: Arc<Notify>,
    pub mouse_moves: Arc<RendererViewportMouseMoves>,
}

type MouseMove = (
    RendererViewportPointerInput,
    Vec<RendererViewportPointerSample>,
);

/// Shared by the native view and its renderer for the lifetime of a viewport.
#[derive(Default)]
pub struct RendererViewportMouseMoves(Mutex<Vec<MouseMove>>);

impl RendererViewportMouseMoves {
    /// Only the first move since the last snapshot needs to request a frame.
    pub fn push(&self, input: RendererViewportPointerInput, sampled_at: Instant) -> bool {
        debug_assert_eq!(input.event, "mousemove");
        let sample = RendererViewportPointerSample {
            position: input.position,
            sampled_at,
        };
        let mut pending = self.0.lock();
        let first = pending.is_empty();
        if let Some((previous, samples)) = pending.last_mut()
            && previous.document == input.document
            && previous.viewport_revision == input.viewport_revision
            && previous.button == input.button
            && previous.buttons == input.buttons
            && previous.modifiers == input.modifiers
        {
            *previous = input;
            samples.push(sample);
        } else {
            pending.push((input, vec![sample]));
        }
        first
    }

    /// Detach the entire snapshot before running JS. Further moves belong to the next frame.
    pub fn take(&self) -> Vec<MouseMove> {
        std::mem::take(&mut *self.0.lock())
    }
}

impl RendererViewportWheelPhase {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Ended | Self::Cancelled)
    }
}

impl RendererViewportWheelInput {
    pub(crate) fn coalesce(&mut self, next: &Self) -> bool {
        if !matches!(
            self.phase,
            RendererViewportWheelPhase::Moved | RendererViewportWheelPhase::Unspecified
        ) || next.phase != self.phase
            || self.document != next.document
            || self.viewport_revision != next.viewport_revision
            || self.buttons != next.buttons
            || self.precise != next.precise
        {
            return false;
        }

        let mut scroll = self.scroll_action();
        if !scroll.coalesce(&next.scroll_action()) {
            return false;
        }
        self.delta = (scroll.delta_x, scroll.delta_y);
        true
    }

    fn scroll_action(&self) -> ScrollAction {
        ScrollAction {
            modifiers: InputModifiers::from_bits(self.modifiers),
            ..ScrollAction::pixels(
                Point::new(self.position.0, self.position.1),
                self.delta.0,
                self.delta.1,
            )
        }
    }
}

pub(super) struct ViewportFrameState {
    subscription: RendererViewportSubscription,
    painted: Option<RendererVisualStateToken>,
    paint_session: RendererScreencastPaintSession,
    sequence: u64,
    editing: crate::context_bootstrap::viewport_edit::ViewportEditing,
    pointer: Option<(f64, f64)>,
    sampled_pointer: Option<(f64, f64)>,
    // Hover and wheel hit testing can move the cursor without a mouse event.
    last_mouse_position: Option<(f64, f64)>,
    pressed_pointer: Option<RendererViewportPointerInput>,
}

impl ViewportFrameState {
    pub(super) fn subscribed_surface(&self) -> Option<ViewportSurface> {
        (!self.subscription.updates.is_closed()).then_some(self.subscription.surface)
    }

    fn pressed_pointer_for(
        &self,
        document: RendererDocumentLifecycleIdentity,
    ) -> Option<RendererViewportPointerInput> {
        self.pressed_pointer.filter(|pointer| {
            pointer.document == document
                && pointer.viewport_revision == self.subscription.viewport_revision
        })
    }

    pub(super) fn discard_document(&mut self) {
        self.subscription.mouse_moves.take();
        self.painted = None;
        self.editing = Default::default();
        self.last_mouse_position = None;
        self.pressed_pointer = None;
        self.subscription.updates.send_replace(None);
        self.clear_cursor();
    }

    fn clear_cursor(&mut self) {
        self.sampled_pointer = None;
        self.subscription
            .cursor
            .send_if_modified(|cursor| cursor.take().is_some());
    }

    fn publish_cursor(
        &self,
        document: RendererDocumentLifecycleIdentity,
        kind: RendererViewportCursorKind,
    ) {
        let next = Some(RendererViewportCursor {
            document,
            viewport_revision: self.subscription.viewport_revision,
            kind,
        });
        self.subscription.cursor.send_if_modified(|cursor| {
            let changed = *cursor != next;
            *cursor = next;
            changed
        });
    }
}

impl PageVm {
    /// Synchronize the shell cursor without synthesizing mousemove. Leaving
    /// the page ends the last DOM hover even when no new target was hit.
    pub(super) fn set_viewport_pointer_position(
        &mut self,
        viewport_revision: u64,
        position: Option<(f64, f64)>,
    ) -> anyhow::Result<()> {
        if self
            .viewport_frames
            .active
            .as_ref()
            .is_some_and(|state| state.subscription.viewport_revision == viewport_revision)
        {
            let zoom = self.vm().pinch_zoom();
            let position = position.map(|point| zoom.layout_point(point));
            if let Some(sample) = self.update_viewport_pointer_position(position)
                && !self.devtools.overlay.captures_pointer()
            {
                self.vm_mut().dispatch_viewport_leave(sample)?;
            }
        }
        Ok(())
    }

    /// Only an explicit exit from the shell dispatches the returned sample.
    /// Visibility changes and already-dispatched input just reset the cursor.
    pub(super) fn update_viewport_pointer_position(
        &mut self,
        position: Option<(f64, f64)>,
    ) -> Option<HoverSample> {
        let state = self.viewport_frames.active.as_mut()?;
        let position = visible_pointer_position(
            state.subscription.surface,
            self.document_settings.document_activity.visible,
            position,
        );
        if position.is_none() {
            state.last_mouse_position = None;
        }
        if state.pointer != position {
            state.pointer = position;
            if self.devtools.overlay.inspecting() && position.is_none() {
                self.clear_inspection_highlight();
                return None;
            }
            if position.is_some() {
                self.wake_viewport_frames();
            } else {
                state.clear_cursor();
                return self.vm().clear_viewport_hover();
            }
        }
        None
    }

    fn viewport_pressed_buttons(&self) -> i32 {
        let document = self.document_lifecycle.identity();
        self.viewport_frames
            .active
            .as_ref()
            .and_then(|state| state.pressed_pointer_for(document))
            .map_or(0, |pointer| pointer.buttons)
    }

    pub(super) fn flush_viewport_mouse_moves(&mut self) {
        let Some(state) = self.viewport_frames.active.as_ref() else {
            return;
        };
        for (input, samples) in state.subscription.mouse_moves.take() {
            if let Err(error) = self.dispatch_viewport_pointer(input, samples) {
                tracing::warn!(%error, "could not dispatch viewport mouse move");
            }
        }
    }

    pub(super) fn dispatch_viewport_pointer(
        &mut self,
        mut input: RendererViewportPointerInput,
        mut samples: Vec<RendererViewportPointerSample>,
    ) -> anyhow::Result<Option<RendererInputDispatchOutcome>> {
        if self.viewport_pressed_buttons() == 0 {
            if input.event == "mouseup" {
                return Ok(None);
            }
            if input.event == "mousemove" {
                input.buttons = 0;
            }
        }
        let zoom = self.vm().pinch_zoom();
        if let Some(last) = samples.last() {
            anyhow::ensure!(
                (input.event == "mousemove" || samples.len() == 1)
                    && last.position == input.position,
                "pointer samples must end at the dispatched position and only moves can be batched"
            );
        } else {
            samples.push(RendererViewportPointerSample {
                position: input.position,
                sampled_at: std::time::Instant::now(),
            });
        }
        let previous_position = self
            .viewport_frames
            .active
            .as_ref()
            .and_then(|state| state.last_mouse_position)
            .map(|point| zoom.layout_point(point));
        let position = input.position;
        input.position = zoom.layout_point(position);
        for sample in &mut samples {
            sample.position = zoom.layout_point(sample.position);
        }
        let outcome = self.dispatch_viewport_mouse(
            input,
            MousePointerInput {
                properties: Default::default(),
                previous_position,
                samples,
            },
        )?;
        if outcome.is_some() {
            let state = self
                .viewport_frames
                .active
                .as_mut()
                .expect("input requires a viewport subscription");
            state.last_mouse_position = Some(position);
            state.pressed_pointer = (input.buttons != 0).then_some(input);
        } else if input.event == "mouseup" {
            self.cancel_viewport_pointer(input.document, input.viewport_revision)?;
        }
        Ok(outcome)
    }

    pub(super) fn cancel_viewport_pointer(
        &mut self,
        document: RendererDocumentLifecycleIdentity,
        viewport_revision: u64,
    ) -> anyhow::Result<()> {
        if document == self.document_lifecycle.identity()
            && self
                .viewport_frames
                .active
                .as_ref()
                .is_some_and(|state| state.subscription.viewport_revision == viewport_revision)
        {
            self.cancel_active_viewport_pointer()?;
        }
        Ok(())
    }

    fn cancel_active_viewport_pointer(&mut self) -> anyhow::Result<()> {
        let document = self.document_lifecycle.identity();
        let pressed = self.viewport_frames.active.as_mut().and_then(|state| {
            let pressed = state.pressed_pointer_for(document);
            state.last_mouse_position = None;
            state.pressed_pointer = None;
            pressed
        });
        if let Some(input) = pressed {
            self.vm_mut()
                .cancel_viewport_mouse(input.position, input.modifiers)?;
            self.wake_viewport_frames();
        }
        Ok(())
    }

    fn accepts_viewport_input(
        &self,
        document: RendererDocumentLifecycleIdentity,
        revision: u64,
    ) -> bool {
        document == self.document_lifecycle.identity()
            && self.document_settings.document_activity.visible
            && self.viewport_frames.active.as_ref().is_some_and(|state| {
                state.subscription.viewport_revision == revision
                    && state
                        .subscription
                        .updates
                        .borrow()
                        .as_ref()
                        .is_some_and(|frame| frame.document == document && frame.snapshot.is_some())
            })
    }

    fn dispatch_viewport_mouse(
        &mut self,
        input: RendererViewportPointerInput,
        pointer: MousePointerInput,
    ) -> anyhow::Result<Option<RendererInputDispatchOutcome>> {
        if !self.accepts_viewport_input(input.document, input.viewport_revision) {
            return Ok(None);
        }
        match self.dispatch_mouse_input(
            input.position.0,
            input.position.1,
            input.event,
            input.button,
            Some(input.buttons),
            input.click_count,
            0.,
            0.,
            pointer,
            input.modifiers,
            false,
            MouseDispatchCompletion::FinishViewportTurn,
        ) {
            Ok(outcome) => Ok(Some(outcome)),
            // A document can lose its geometry after the last frame was painted.
            Err(error)
                if error.downcast_ref::<moli_layout::LayoutError>()
                    == Some(&moli_layout::LayoutError::NoLayoutSnapshot) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub(super) fn dispatch_viewport_pinch(
        &mut self,
        document: RendererDocumentLifecycleIdentity,
        viewport_revision: u64,
        pinch: RendererViewportPinch,
    ) -> anyhow::Result<()> {
        let Some(state) = self.viewport_frames.active.as_ref() else {
            return Ok(());
        };
        if self.document_lifecycle.identity() != document
            || state.subscription.viewport_revision != viewport_revision
        {
            return Ok(());
        }
        let zoom = self.vm().pinch_zoom();
        match pinch {
            RendererViewportPinch::End => {
                self.vm().wheel_input.borrow_mut().end_platform_sequence()
            }
            RendererViewportPinch::Reset => {
                if zoom.scale != 1. {
                    let pointer = state.pointer.map(|point| zoom.surface_point(point));
                    self.vm().reset_pinch_zoom();
                    self.update_viewport_pointer_position(pointer);
                    self.wake_viewport_frames();
                }
            }
            RendererViewportPinch::Update {
                position,
                scale_delta,
                modifiers,
                first,
            } => {
                if !scale_delta.is_finite()
                    || scale_delta <= 0.
                    || scale_delta == 1.
                    || !self.wheel_position_in_bounds(position.0, position.1)
                    || !self.accepts_viewport_input(document, viewport_revision)
                {
                    return Ok(());
                }
                // Chromium exposes a pinch as a Ctrl+wheel event. The inverse
                // mapping used by web applications is exp(-deltaY / 100).
                self.dispatch_viewport_wheel_update(
                    position,
                    (0., -100. * scale_delta.ln()),
                    modifiers | InputModifiers::CONTROL.bits(),
                    if first {
                        WheelPhase::Began
                    } else {
                        WheelPhase::Changed
                    },
                    Some(WheelScrollTarget::Pinch {
                        position,
                        scale_delta,
                    }),
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn dispatch_viewport_wheel(
        &mut self,
        input: RendererViewportWheelInput,
    ) -> anyhow::Result<()> {
        if input.document != self.document_lifecycle.identity() {
            return Ok(());
        }
        let phase = match input.phase {
            RendererViewportWheelPhase::Ended => WheelPhase::Ended,
            RendererViewportWheelPhase::Cancelled => WheelPhase::Cancelled,
            RendererViewportWheelPhase::Unspecified => WheelPhase::Unspecified,
            RendererViewportWheelPhase::Started => WheelPhase::Began,
            RendererViewportWheelPhase::Moved => WheelPhase::Changed,
        };
        // Some platforms include the last movement with End. Forward that
        // delta only with current geometry, and always finish the sequence.
        let has_update = match phase {
            WheelPhase::Ended => {
                input.delta != (0., 0.)
                    && self.wheel_position_in_bounds(input.position.0, input.position.1)
            }
            WheelPhase::Cancelled => false,
            _ => true,
        };
        let result =
            if has_update && self.accepts_viewport_input(input.document, input.viewport_revision) {
                let scale = self.vm().pinch_zoom().scale;
                self.dispatch_viewport_wheel_update(
                    input.position,
                    (input.delta.0 / scale, input.delta.1 / scale),
                    input.modifiers,
                    if phase == WheelPhase::Ended {
                        WheelPhase::Changed
                    } else {
                        phase
                    },
                    None,
                )
            } else {
                Ok(())
            };
        if input.phase.is_terminal() {
            self.vm().wheel_input.borrow_mut().end_platform_sequence();
        }
        result
    }

    fn dispatch_viewport_wheel_update(
        &mut self,
        position: (f64, f64),
        delta: (f64, f64),
        modifiers: u8,
        phase: WheelPhase,
        scroll_target: Option<WheelScrollTarget>,
    ) -> anyhow::Result<()> {
        let document = self.document_lifecycle.identity();
        let buttons = self.viewport_pressed_buttons();
        let before = self.vm().pinch_zoom();
        let result = self.vm_mut().dispatch_wheel_input(
            WheelInput {
                position: before.layout_point(position),
                delta,
                modifiers,
                timestamp: std::time::Instant::now(),
                phase,
                source: WheelSource::Platform,
            },
            WheelDispatchOptions {
                buttons: Some(buttons),
                scroll_target,
                ..Default::default()
            },
        );
        if let Err(error) = &result {
            if error.downcast_ref::<moli_layout::LayoutError>()
                == Some(&moli_layout::LayoutError::NoLayoutSnapshot)
            {
                return Ok(());
            }
            tracing::warn!(%error, "viewport wheel dispatch failed");
        } else if self.document_lifecycle.identity() == document {
            let after = self.vm().pinch_zoom();
            self.update_viewport_pointer_position(Some(after.layout_point(position)));
            if after != before {
                self.wake_viewport_frames();
            }
        }
        result.map(drop)
    }

    pub(super) fn read_viewport_selection(
        &mut self,
        document: RendererDocumentLifecycleIdentity,
    ) -> anyhow::Result<Option<String>> {
        if document != self.document_lifecycle.identity()
            || !self.document_settings.document_activity.focused
        {
            return Ok(None);
        }
        self.vm_mut().viewport_selected_text()
    }

    pub(super) fn dispatch_viewport_clipboard(
        &mut self,
        input: RendererViewportClipboard,
    ) -> anyhow::Result<RendererViewportClipboardReply> {
        let current = |page: &Self| {
            page.document_lifecycle.identity() == input.document
                && page.document_settings.document_activity.focused
                && page.vm.is_some()
        };
        // Finish the normal keydown checkpoint before resolving the live
        // clipboard target. A listener can redirect focus or cancel the action.
        let mut allowed = current(self);
        let mut pending_download = None;
        if allowed
            && let RendererViewportClipboardSource::Shortcut {
                key,
                code,
                modifiers,
                repeat,
            } = &input.source
        {
            let outcome = self
                .vm_mut()
                .dispatch_viewport_clipboard_keydown(key, code, *modifiers, *repeat)?;
            allowed = outcome.handled;
            pending_download = outcome.pending_download;
        }
        let mut result = RendererViewportClipboardResult::Canceled;
        if current(self)
            && let Some(vm) = self.vm.as_mut()
        {
            // Document selection can be copied without a frame subscription.
            let mut transient = Default::default();
            let editing = match self.viewport_frames.active.as_mut() {
                Some(state) => &mut state.editing,
                None => {
                    allowed &= !matches!(input.action, RendererViewportClipboardAction::Paste(_));
                    &mut transient
                }
            };
            result = vm.dispatch_viewport_clipboard(
                editing,
                allowed.then_some(input.action),
                input.source,
                input.sequence,
            )?;
            self.wake_viewport_frames();
        }
        Ok(RendererViewportClipboardReply {
            result,
            sequence: input.sequence,
            state: self.read_viewport_state(),
            pending_download,
        })
    }

    pub(super) fn drop_viewport_files(
        &mut self,
        document: RendererDocumentLifecycleIdentity,
        x: f64,
        y: f64,
        files: Vec<super::RendererDraggedFile>,
        modifiers: u8,
    ) -> anyhow::Result<bool> {
        if document != self.document_lifecycle.identity()
            || !self.document_settings.document_activity.visible
            || files.is_empty()
        {
            return Ok(false);
        }
        let (x, y) = self.vm().pinch_zoom().layout_point((x, y));
        let data = super::RendererDragData {
            items: Vec::new(),
            files,
            directories: Vec::new(),
            drag_operations_mask: 1,
        };
        let entered = self.vm_mut().dispatch_drag_event_at_point(
            x,
            y,
            "dragenter",
            data.clone(),
            modifiers,
        )?;
        if !entered.handled || document != self.document_lifecycle.identity() {
            return Ok(false);
        }
        let outcome = self
            .vm_mut()
            .dispatch_drag_event_at_point(x, y, "drop", data, modifiers)?;
        Ok(outcome.handled)
    }

    fn read_viewport_editor(&mut self) -> Option<RendererViewportEditor> {
        if !self.document_settings.document_activity.focused {
            return None;
        }
        let editing = &self.viewport_frames.active.as_ref()?.editing;
        let vm = self.vm.as_mut()?;
        let mut editor = vm.viewport_editor_snapshot(editing)?;
        let zoom = vm.pinch_zoom();
        if zoom.scale != 1. {
            if let Some(rect) = &mut editor.caret_rect {
                zoom.project_rect(rect);
            }
            for (_, rect) in &mut editor.mark_rects {
                zoom.project_rect(rect);
            }
        }
        Some(editor)
    }

    fn last_viewport_frame_sequence(&self) -> u64 {
        self.viewport_frames
            .active
            .as_ref()
            .map_or(0, |state| state.sequence)
    }

    pub(super) fn read_viewport_state(&mut self) -> RendererViewportState {
        RendererViewportState {
            document: self.document_lifecycle.identity(),
            sequence: self.last_viewport_frame_sequence(),
            editor: self.read_viewport_editor(),
        }
    }

    pub(super) fn apply_viewport_edit(
        &mut self,
        edit: RendererViewportEdit,
    ) -> anyhow::Result<RendererViewportEditReply> {
        let last_frame_sequence = self.last_viewport_frame_sequence();
        if edit.document != self.document_lifecycle.identity()
            || !self.document_settings.document_activity.focused
        {
            return Ok(RendererViewportEditReply {
                applied: false,
                editor: None,
                last_frame_sequence,
            });
        }
        let (Some(state), Some(vm)) = (self.viewport_frames.active.as_mut(), self.vm.as_mut())
        else {
            return Ok(RendererViewportEditReply {
                applied: false,
                editor: None,
                last_frame_sequence,
            });
        };
        let applied = vm.apply_viewport_editor_input(&mut state.editing, edit)?;
        self.wake_viewport_frames();
        Ok(RendererViewportEditReply {
            applied,
            editor: self.read_viewport_editor(),
            last_frame_sequence,
        })
    }

    pub(super) fn subscribe_viewport_frames(
        &mut self,
        mut subscription: RendererViewportSubscription,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.layout_configuration.policy.is_realtime(),
            "Viewport frames require the Realtime layout policy"
        );
        if let Err(error) = self.cancel_active_viewport_pointer() {
            tracing::warn!(%error, "could not cancel the previous viewport's pointer input");
        }
        self.set_viewport_surface(Some(subscription.surface))?;
        let pointer = visible_pointer_position(
            subscription.surface,
            self.document_settings.document_activity.visible,
            subscription
                .initial_pointer_position
                .take()
                .map(|point| self.vm().pinch_zoom().layout_point(point)),
        );
        if pointer.is_none() {
            self.vm().clear_viewport_hover();
        }
        let editing = self
            .viewport_frames
            .active
            .as_mut()
            .map(|state| std::mem::take(&mut state.editing))
            .unwrap_or_default();
        self.restore_viewport_frames(Box::new(ViewportFrameState {
            subscription,
            painted: None,
            paint_session: RendererScreencastPaintSession::default(),
            sequence: 0,
            editing,
            pointer,
            sampled_pointer: None,
            last_mouse_position: None,
            pressed_pointer: None,
        }));
        Ok(())
    }

    pub(super) fn restore_viewport_frames(&mut self, state: Box<ViewportFrameState>) {
        self.vm().attach_screen_paint_consumer(&state.paint_session);
        self.vm()
            .set_viewport_resource_wake(&state.subscription.resource_wake);
        self.vm().set_viewport_display_clock(Some((
            state.subscription.viewport_revision,
            state.subscription.display_tick_requests.clone(),
        )));
        self.viewport_frames.active = Some(state);
        self.wake_viewport_frames();
    }

    pub(super) fn take_viewport_frames(&mut self) -> Option<Box<ViewportFrameState>> {
        let mut frames = self.viewport_frames.active.take()?;
        if let Some(vm) = &self.vm {
            // A replacement document starts unmagnified at the same physical pointer.
            frames.pointer = frames
                .pointer
                .map(|point| vm.pinch_zoom().surface_point(point));
            vm.set_viewport_display_clock(None);
        }
        Some(frames)
    }

    pub(super) fn accept_viewport_display_tick(
        &self,
        revision: u64,
        time: std::time::Instant,
    ) -> bool {
        if let Some(vm) = &self.vm
            && self.document_settings.document_activity.visible
            && self.viewport_frames.active.as_ref().is_some_and(|state| {
                state.subscription.viewport_revision == revision
                    && !state.subscription.updates.is_closed()
            })
        {
            vm.accept_viewport_display_tick(time)
        } else {
            false
        }
    }

    pub(super) fn wake_viewport_frames(&mut self) {
        if let Some(state) = self.viewport_frames.active.as_ref()
            && !state.subscription.updates.is_closed()
        {
            // A new surface or a position-only update can move the page under
            // the cursor without a DOM move. Keep picker input out of the page.
            let pointer = state
                .pointer
                .filter(|_| !self.devtools.overlay.captures_pointer());
            self.vm().request_viewport_frame(pointer);
        }
    }

    pub(super) fn update_viewport_frame(&mut self) {
        if !self.document_settings.document_activity.visible {
            return;
        }
        let Some(state) = self.viewport_frames.active.as_ref() else {
            return;
        };
        if state.subscription.updates.is_closed() {
            drop(self.take_viewport_frames());
            self.vm().clear_viewport_hover();
            return;
        }
        let surface = state.subscription.surface;
        let viewport = layout_viewport_for_surface(surface);
        let paint_session = state.paint_session.clone();
        let document = self.document_lifecycle.identity();
        let before = self
            .vm()
            .visual_state_token(document, viewport, [255; 4])
            .with_overlay_generation(self.devtools.overlay.generation());
        let pixels_current = state.painted.as_ref() == Some(&before);
        let pointer_to_sample = state.pointer.filter(|_| {
            !self.devtools.overlay.captures_pointer()
                && (!pixels_current || state.pointer != state.sampled_pointer)
        });
        let hover_changed = if let Some(position) = pointer_to_sample {
            let (kind, hover_changed) = self
                .vm()
                .refresh_viewport_pointer(position)
                .unwrap_or_else(|error| {
                    tracing::debug!(%error, "could not resolve viewport cursor");
                    (RendererViewportCursorKind::Default, false)
                });
            let state = self
                .viewport_frames
                .active
                .as_mut()
                .expect("viewport subscription");
            // Recheck on the next frame if the hover change moves the hit geometry.
            state.sampled_pointer = (!hover_changed).then_some(position);
            state.publish_cursor(document, kind);
            hover_changed
        } else {
            false
        };
        if pixels_current && !hover_changed {
            return;
        }

        let started = moli_trace::cpu_profile_enabled().then(std::time::Instant::now);
        let vm = self.vm_mut();
        let reason = LayoutFlushReason::RenderingOpportunity;
        let capture = PaintCaptureRequest {
            region: vm.pinch_zoom().capture(viewport),
            ..PaintCaptureRequest::viewport()
        };
        let snapshot = match vm
            .paint_current_screen_layout(Some(&paint_session), viewport, capture, reason)
            .and_then(|snapshot| match snapshot {
                Some(_) => Ok(snapshot),
                None => vm.paint_layout_snapshot_with_capture(
                    viewport,
                    reason,
                    capture,
                    LayoutPublicationRequest::Screen,
                    None,
                ),
            }) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                tracing::warn!(%error, "could not produce viewport frame");
                return;
            }
        };
        if self.document_lifecycle.identity() != document {
            self.wake_viewport_frames();
            return;
        }
        // Composite the inspector on the displayed frame only. Keep the retained
        // page paint and normal screenshot output free of debugging UI.
        let snapshot = snapshot.map(|snapshot| self.paint_overlay_highlight(snapshot));
        let after = self
            .vm()
            .visual_state_token(document, viewport, [255; 4])
            .with_overlay_generation(self.devtools.overlay.generation());
        let editor = self.read_viewport_editor();
        let state = self
            .viewport_frames
            .active
            .as_mut()
            .expect("viewport subscription");
        state.painted = Some(super::page_screenshot::visual_state_for_rendered_frame(
            before, after,
        ));
        state.sequence += 1;
        if let Some(started) = started {
            tracing::info!(target: "moli_cpu_profile", stage = "viewport_snapshot",
                ?document, revision = state.subscription.viewport_revision, sequence = state.sequence,
                snapshot_us = started.elapsed().as_micros() as u64,
                has_snapshot = snapshot.is_some(),
                fragments = snapshot.as_ref().map_or(0, |paint| paint.fragments.len()));
        }
        state
            .subscription
            .updates
            .send_replace(Some(RendererViewportFrame {
                document,
                viewport_revision: state.subscription.viewport_revision,
                sequence: state.sequence,
                editor,
                snapshot: snapshot.map(Arc::new),
            }));
    }
}

fn visible_pointer_position(
    surface: ViewportSurface,
    visible: bool,
    position: Option<(f64, f64)>,
) -> Option<(f64, f64)> {
    position.filter(|&(x, y)| {
        visible
            && (0.0..f64::from(surface.inner_width)).contains(&x)
            && (0.0..f64::from(surface.inner_height)).contains(&y)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{
        PageId, RendererDocumentToken, RendererFrameToken, RendererLifecycleEpoch,
    };

    #[test]
    fn realtime_viewport_snapshots_all_compatible_mouse_moves() {
        let page_id = PageId::new_for_testing(1);
        let drag = RendererViewportPointerInput {
            document: RendererDocumentLifecycleIdentity {
                frame: RendererFrameToken { page_id },
                document: RendererDocumentToken::new_for_testing(page_id, 1),
                epoch: RendererLifecycleEpoch(0),
            },
            viewport_revision: 1,
            position: (10., 10.),
            event: "mousemove",
            button: -1,
            buttons: 1,
            click_count: 0,
            modifiers: 0,
        };
        let moves = RendererViewportMouseMoves::default();
        for i in 0..600 {
            let input = RendererViewportPointerInput {
                position: (f64::from(i), 10.),
                ..drag
            };
            assert_eq!(moves.push(input, Instant::now()), i == 0);
        }
        let snapshot = moves.take();
        // Arrivals during dispatch cannot extend the current frame.
        assert!(moves.push(drag, Instant::now()));
        let [(latest, samples)] = snapshot.as_slice() else {
            panic!("expected one drag")
        };
        assert_eq!(latest.position, (599., 10.));
        assert_eq!(samples.len(), 600);
        for (i, sample) in samples.iter().enumerate() {
            assert_eq!(sample.position, (i as f64, 10.));
        }
        assert!(
            samples
                .windows(2)
                .all(|pair| pair[0].sampled_at <= pair[1].sampled_at)
        );
        assert_eq!(moves.take()[0].1.len(), 1);

        let mut navigated = drag;
        navigated.document.epoch = RendererLifecycleEpoch(1);
        for boundary in [
            RendererViewportPointerInput { buttons: 0, ..drag },
            RendererViewportPointerInput { buttons: 3, ..drag },
            RendererViewportPointerInput { button: 0, ..drag },
            RendererViewportPointerInput {
                modifiers: 1,
                ..drag
            },
            RendererViewportPointerInput {
                viewport_revision: 2,
                ..drag
            },
            navigated,
        ] {
            for input in [drag, boundary, boundary, drag] {
                moves.push(input, Instant::now());
            }
            let snapshot = moves.take();
            let counts: Vec<_> = snapshot.iter().map(|(_, samples)| samples.len()).collect();
            assert_eq!(counts, [1, 2, 1]);
        }
    }
}
