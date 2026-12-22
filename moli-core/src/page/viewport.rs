use anyhow::Result;
use moli_page_types::ViewportSurface;
use moli_renderer_v8::{
    RendererDevToolsPageReply, RendererPageNavigationState, RendererViewportClipboard,
    RendererViewportClipboardAction, RendererViewportClipboardReply,
    RendererViewportClipboardResult, RendererViewportCursor, RendererViewportFrame,
    RendererViewportMouseMoves, RendererViewportPointerInput, RendererViewportPointerSample,
    RendererViewportSubscription, RendererViewportWheelInput,
};
use std::sync::Arc;
use tokio::sync::{Notify, watch};

use super::{
    CompletedPageCommand, Page, PendingPageCommand, RendererPageCommand, RendererPageReply,
};

/// A document's latest viewport paint, without queuing intermediate frames.
pub struct ViewportFrames {
    pub updates: watch::Receiver<Option<RendererViewportFrame>>,
    pub cursor: watch::Receiver<Option<RendererViewportCursor>>,
    /// The viewport revision awaiting display frames, while rendering work is pending.
    pub display_tick_requests: watch::Receiver<Option<u64>>,
    pub resource_wake: Arc<Notify>,
    pub(super) mouse_moves: Arc<RendererViewportMouseMoves>,
}

impl Page {
    /// Follow a browser-initiated commit only while this exact VM is live.
    pub fn adopt_viewport_document(
        &mut self,
        update: &RendererPageNavigationState,
    ) -> Option<super::RendererPageCreationArtifacts> {
        let (state, lifecycle) = self.handle.adopt_viewport_document(update)?;
        self.idle_override = state.idle_override();
        self.requested_document_activity
            .set(state.document_activity);
        self.page_state.replace(state);
        self.page_creation_artifacts = None;
        Some(lifecycle)
    }

    /// Source lookup bound to the currently adopted viewport Document.
    pub fn viewport_document_source(&self, url: &str) -> Option<&super::ViewportDocumentSource> {
        self.handle.viewport_document_source(url)
    }

    /// A native view uses the stable Page command lane, independently of
    /// DevTools session attachment and without owning the renderer lifetime.
    pub fn viewport_controller(&self) -> Self {
        Self::from_attached_handle(self.handle.viewport_handle(), self.page_state.snapshot())
    }

    /// Re-evaluate the window preference without replacing DevTools overrides.
    pub async fn refresh_viewport_color_scheme(&mut self) -> Result<()> {
        self.dispatch_unit_page_command_async(
            RendererPageCommand::RefreshViewportColorScheme,
            "refresh viewport color scheme",
        )
        .await
    }

    /// Dispatches pointer input for the displayed viewport when its geometry is available.
    pub async fn dispatch_viewport_pointer(
        &mut self,
        input: RendererViewportPointerInput,
    ) -> Result<Option<super::RendererInputDispatchOutcome>> {
        self.dispatch_viewport_pointer_with_samples(input, Vec::new())
            .await
    }

    /// Ordered samples ending at `input`. Only moves can contain multiple samples.
    pub async fn dispatch_viewport_pointer_with_samples(
        &mut self,
        input: RendererViewportPointerInput,
        samples: Vec<RendererViewportPointerSample>,
    ) -> Result<Option<super::RendererInputDispatchOutcome>> {
        match self
            .dispatch_page_command_async(RendererPageCommand::DispatchViewportPointer(
                input, samples,
            ))
            .await?
        {
            RendererPageReply::DevTools(RendererDevToolsPageReply::InputDispatchOutcome(
                outcome,
            )) => Ok(Some(outcome)),
            RendererPageReply::Unit => Ok(None),
            reply => Self::unexpected_page_reply(
                "dispatch viewport pointer",
                "an input outcome or unit",
                reply,
            ),
        }
    }

    /// Cancels a pressed pointer for the given viewport, even without usable geometry.
    pub async fn cancel_viewport_pointer(
        &mut self,
        document: crate::RendererDocumentLifecycleIdentity,
        viewport_revision: u64,
    ) -> Result<()> {
        self.dispatch_unit_page_command_async(
            RendererPageCommand::CancelViewportPointer {
                document,
                viewport_revision,
            },
            "cancel viewport pointer",
        )
        .await
    }

    /// Queues desktop wheel input on the renderer owner without waiting for DOM dispatch.
    pub fn enqueue_viewport_wheel(&self, input: RendererViewportWheelInput) -> Result<()> {
        self.handle.enqueue_viewport_wheel(input)
    }

    pub async fn dispatch_viewport_pinch(
        &mut self,
        document: crate::RendererDocumentLifecycleIdentity,
        viewport_revision: u64,
        pinch: crate::RendererViewportPinch,
    ) -> Result<()> {
        self.dispatch_unit_page_command_async(
            RendererPageCommand::DispatchViewportPinch {
                document,
                viewport_revision,
                pinch,
            },
            "dispatch viewport pinch",
        )
        .await
    }

    pub async fn viewport_selected_text(
        &mut self,
        document: crate::RendererDocumentLifecycleIdentity,
    ) -> Result<Option<String>> {
        match self
            .dispatch_page_command_async(RendererPageCommand::ReadViewportSelection(document))
            .await?
        {
            RendererPageReply::OptionalString(text) => Ok(text),
            _ => anyhow::bail!("unexpected viewport selection reply"),
        }
    }

    /// Complete the shortcut, clipboard action and editor checkpoint on the page owner.
    pub async fn dispatch_viewport_clipboard(
        &mut self,
        input: RendererViewportClipboard,
    ) -> Result<RendererViewportClipboardReply> {
        match self
            .dispatch_page_command_async(RendererPageCommand::DispatchViewportClipboard(input))
            .await?
        {
            RendererPageReply::ViewportClipboard(reply) => Ok(*reply),
            _ => anyhow::bail!("unexpected viewport clipboard reply"),
        }
    }

    pub async fn copy_viewport_selection(
        &mut self,
        document: crate::RendererDocumentLifecycleIdentity,
    ) -> Result<Option<String>> {
        self.write_viewport_clipboard(document, RendererViewportClipboardAction::Copy, None)
            .await
    }

    pub async fn cut_viewport_selection(
        &mut self,
        document: crate::RendererDocumentLifecycleIdentity,
    ) -> Result<Option<String>> {
        self.cut_viewport_selection_with_sequence(document, None)
            .await
    }

    pub async fn cut_viewport_selection_with_sequence(
        &mut self,
        document: crate::RendererDocumentLifecycleIdentity,
        sequence: Option<u64>,
    ) -> Result<Option<String>> {
        self.write_viewport_clipboard(document, RendererViewportClipboardAction::Cut, sequence)
            .await
    }

    async fn write_viewport_clipboard(
        &mut self,
        document: crate::RendererDocumentLifecycleIdentity,
        action: RendererViewportClipboardAction,
        sequence: Option<u64>,
    ) -> Result<Option<String>> {
        let reply = self
            .dispatch_viewport_clipboard(RendererViewportClipboard {
                document,
                action,
                sequence,
                source: Default::default(),
            })
            .await?;
        Ok(match reply.result {
            RendererViewportClipboardResult::Write(text) => text,
            _ => None,
        })
    }

    pub async fn paste_viewport_text(
        &mut self,
        document: crate::RendererDocumentLifecycleIdentity,
        text: Option<String>,
        sequence: Option<u64>,
    ) -> Result<bool> {
        let reply = self
            .dispatch_viewport_clipboard(RendererViewportClipboard {
                document,
                action: RendererViewportClipboardAction::Paste(text),
                sequence,
                source: Default::default(),
            })
            .await?;
        Ok(matches!(
            reply.result,
            RendererViewportClipboardResult::Paste(true)
        ))
    }

    pub async fn drop_viewport_files(
        &mut self,
        document: crate::RendererDocumentLifecycleIdentity,
        position: (f64, f64),
        files: Vec<super::RendererDraggedFile>,
        modifiers: u8,
    ) -> Result<bool> {
        let reply = self
            .dispatch_page_command_async(RendererPageCommand::DropViewportFiles {
                document,
                x: position.0,
                y: position.1,
                files,
                modifiers,
            })
            .await?;
        Self::decode_bool_page_reply(reply, "drop viewport files")
    }

    pub async fn viewport_editor(&mut self) -> Result<Option<crate::RendererViewportEditor>> {
        Ok(self.viewport_editor_state().await?.editor)
    }

    /// The editor state supersedes queued frames through the returned sequence.
    pub async fn viewport_editor_state(&mut self) -> Result<super::ViewportState> {
        match self
            .dispatch_page_command_async(RendererPageCommand::ReadViewportEditor)
            .await?
        {
            RendererPageReply::ViewportEditor(state) => Ok(state),
            _ => anyhow::bail!("unexpected viewport editor reply"),
        }
    }

    pub async fn edit_viewport(
        &mut self,
        edit: crate::RendererViewportEdit,
    ) -> Result<crate::RendererViewportEditReply> {
        match self
            .dispatch_page_command_async(RendererPageCommand::ApplyViewportEdit(edit))
            .await?
        {
            RendererPageReply::ViewportEdit(reply) => Ok(reply),
            _ => anyhow::bail!("unexpected viewport editing reply"),
        }
    }

    /// Navigate the existing browsing context. `None` reloads its current entry.
    pub fn start_viewport_navigation(&self, target: Option<String>) -> Result<PendingPageCommand> {
        self.start_page_command(RendererPageCommand::NavigateViewport(target))
    }

    /// Open a link or image in a fresh tab with its source Document's request context.
    pub fn start_viewport_resource_navigation(
        &self,
        url: url::Url,
        initiator: super::RendererNavigationInitiator,
    ) -> Result<PendingPageCommand> {
        self.start_page_command(RendererPageCommand::OpenViewportResource { url, initiator })
    }

    pub fn finish_viewport_navigation(&mut self, completion: CompletedPageCommand) -> Result<bool> {
        match self.finish_page_command(completion) {
            RendererPageReply::ViewportNavigation(navigated) => Ok(navigated),
            _ => anyhow::bail!("unexpected viewport navigation reply"),
        }
    }

    pub fn start_viewport_history_traversal(&self, delta: i64) -> Result<PendingPageCommand> {
        self.start_page_command(RendererPageCommand::TraverseViewportHistory(delta))
    }

    pub async fn traverse_viewport_history(&mut self, delta: i64) -> Result<bool> {
        let pending = self.start_viewport_history_traversal(delta)?;
        self.finish_viewport_navigation(pending.wait().await?)
    }

    /// Watch committed navigation state across Document replacements and visibility changes.
    ///
    /// The subscription closes with the Page and does not require a paint surface.
    pub async fn subscribe_navigation_state(
        &self,
    ) -> Result<watch::Receiver<Option<RendererPageNavigationState>>> {
        self.handle.subscribe_navigation_state().await
    }

    pub async fn subscribe_viewport_frames(
        &mut self,
        surface: ViewportSurface,
        viewport_revision: u64,
    ) -> Result<ViewportFrames> {
        self.subscribe_viewport_frames_with_pointer(surface, viewport_revision, None)
            .await
    }

    pub(super) async fn subscribe_viewport_frames_with_pointer(
        &mut self,
        surface: ViewportSurface,
        viewport_revision: u64,
        initial_pointer_position: Option<(f64, f64)>,
    ) -> Result<ViewportFrames> {
        let (updates, receiver) = watch::channel(None);
        let (cursor, cursor_receiver) = watch::channel(None);
        let (display_tick_requests, display_tick_receiver) = watch::channel(None);
        let resource_wake = Arc::new(Notify::new());
        let mouse_moves = Arc::new(RendererViewportMouseMoves::default());
        self.dispatch_unit_page_command_async(
            RendererPageCommand::SubscribeViewportFrames(RendererViewportSubscription {
                surface,
                viewport_revision,
                initial_pointer_position,
                updates,
                cursor,
                display_tick_requests,
                resource_wake: Arc::clone(&resource_wake),
                mouse_moves: Arc::clone(&mouse_moves),
            }),
            "subscribe to viewport frames",
        )
        .await?;
        Ok(ViewportFrames {
            updates: receiver,
            cursor: cursor_receiver,
            display_tick_requests: display_tick_receiver,
            resource_wake,
            mouse_moves,
        })
    }

    pub async fn set_viewport_pointer_position(
        &mut self,
        viewport_revision: u64,
        position: Option<(f64, f64)>,
    ) -> Result<()> {
        self.dispatch_unit_page_command_async(
            RendererPageCommand::SetViewportPointerPosition {
                viewport_revision,
                position,
            },
            "set viewport pointer position",
        )
        .await
    }

    /// Signals that the native window has reached another display frame.
    pub async fn viewport_display_tick(
        &self,
        revision: u64,
        time: std::time::Instant,
    ) -> Result<()> {
        self.handle.viewport_display_tick(revision, time).await
    }

    pub async fn wake_viewport_frames(&mut self) -> Result<()> {
        self.dispatch_unit_page_command_async(
            RendererPageCommand::WakeViewportFrames,
            "wake viewport frames",
        )
        .await
    }
}
