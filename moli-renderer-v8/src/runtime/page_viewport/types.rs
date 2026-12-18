use std::{ops::Range, sync::Arc};

use moli_layout::PaintSnapshot;

use super::RendererDocumentLifecycleIdentity;

pub use crate::context_bootstrap::viewport_edit::RendererViewportCopyTarget;
pub use style::values::specified::ui::CursorKind as RendererViewportCursorKind;

/// The resolved native cursor keyword for the current viewport pointer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RendererViewportCursor {
    pub document: RendererDocumentLifecycleIdentity,
    pub viewport_revision: u64,
    pub kind: RendererViewportCursorKind,
}

/// An image and its enclosing link can have different referrer policies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RendererViewportMenuResource {
    pub image_response: Option<Arc<crate::runtime::RendererPendingDownloadResponse>>,
    pub url: url::Url,
    pub suggested_filename: Option<String>,
    pub initiator: Option<crate::runtime::RendererNavigationInitiator>,
}

/// Context of the actual event target, resolved in its owning document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RendererViewportContextMenu {
    pub backend_node_id: Option<u32>,
    pub allows_downloads: bool,
    pub link: Option<RendererViewportMenuResource>,
    pub image: Option<RendererViewportMenuResource>,
    pub selection: Option<(RendererViewportCopyTarget, String)>,
    /// Match against the current editor before offering editing commands.
    pub editor_target: Option<u32>,
}

/// Owned input for presenting one version of a live viewport on another thread.
#[derive(Clone, Debug)]
pub struct RendererViewportFrame {
    pub document: RendererDocumentLifecycleIdentity,
    pub viewport_revision: u64,
    pub sequence: u64,
    pub editor: Option<RendererViewportEditor>,
    pub snapshot: Option<Arc<PaintSnapshot>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RendererViewportEditor {
    pub target: u32,
    pub revision: u64,
    pub text: String,
    pub password: bool,
    pub text_start: usize,
    /// A DOM range may select only non-text nodes.
    pub has_selection: bool,
    pub selection: Range<usize>,
    pub reversed: bool,
    pub marked: Option<Range<usize>>,
    pub caret_rect: Option<[f32; 4]>,
    pub mark_rects: Vec<(usize, [f32; 4])>,
}

/// Editor snapshot and the latest frame published on its subscription at the time of the read.
pub struct RendererViewportState {
    pub document: RendererDocumentLifecycleIdentity,
    pub sequence: u64,
    pub editor: Option<RendererViewportEditor>,
}

pub struct RendererViewportEdit {
    pub document: RendererDocumentLifecycleIdentity,
    pub target: u32,
    pub revision: u64,
    pub sequence: u64,
    pub previous: Option<u64>,
    pub action: RendererViewportEditAction,
}

/// A page-initiated text write. Dropping the request rejects the JS promise
/// if the desktop has lost focus, navigated, or closed before delivery.
pub struct RendererViewportClipboardWrite {
    pub window: crate::runtime::RendererPageWindowIdentity,
    pub document: RendererDocumentLifecycleIdentity,
    pub(crate) text: String,
    pub(crate) complete: Option<Box<dyn FnOnce(bool) + Send>>,
}

impl RendererViewportClipboardWrite {
    pub fn apply(mut self, write: impl FnOnce(String)) {
        write(std::mem::take(&mut self.text));
        if let Some(complete) = self.complete.take() {
            complete(true);
        }
    }
}

impl Drop for RendererViewportClipboardWrite {
    fn drop(&mut self) {
        if let Some(complete) = self.complete.take() {
            complete(false);
        }
    }
}

/// One native clipboard action, including its optional keydown and edit barrier.
pub struct RendererViewportClipboard {
    pub document: RendererDocumentLifecycleIdentity,
    pub action: RendererViewportClipboardAction,
    pub source: RendererViewportClipboardSource,
    pub sequence: Option<u64>,
}

pub enum RendererViewportClipboardAction {
    Copy,
    Cut,
    Paste(Option<String>),
}

/// Shortcuts resolve focus after keydown. Menus validate their original
/// selection or editor before dispatching the clipboard event.
#[derive(Default)]
pub enum RendererViewportClipboardSource {
    #[default]
    Direct,
    Shortcut {
        key: String,
        code: String,
        modifiers: u8,
        repeat: bool,
    },
    Selection(RendererViewportCopyTarget),
    Editor {
        target: u32,
        revision: u64,
    },
}

pub enum RendererViewportClipboardResult {
    Canceled,
    Write(Option<String>),
    Paste(bool),
}

pub struct RendererViewportClipboardReply {
    pub result: RendererViewportClipboardResult,
    pub sequence: Option<u64>,
    pub state: RendererViewportState,
    pub pending_download: Option<crate::runtime::RendererPendingDownloadActivation>,
}

pub enum RendererViewportEditAction {
    Compose {
        range: Option<Range<usize>>,
        text: String,
        selection: Option<Range<usize>>,
    },
    Commit {
        range: Option<Range<usize>>,
        text: String,
    },
    SelectAll,
    /// Versioned edit. Reject a changed selection after cut listeners and
    /// return the default text only on successful deletion. Shortcuts and menus
    /// use RendererViewportClipboard and follow the live selection instead.
    Cut {
        reply: tokio::sync::oneshot::Sender<Option<String>>,
    },
    /// Versioned paste requires the original target and editor revision.
    Paste {
        text: String,
    },
    Finish,
    Cancel,
}

pub struct RendererViewportEditReply {
    pub applied: bool,
    pub editor: Option<RendererViewportEditor>,
    /// Last frame published on this subscription before taking the editor snapshot.
    pub last_frame_sequence: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RendererViewportNavigation {
    pub url: url::Url,
    pub title: String,
    pub favicon_urls: Arc<[url::Url]>,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

/// Latest navigation metadata for the Page's committed Document.
#[derive(Clone)]
pub struct RendererPageNavigationState {
    pub document: RendererDocumentLifecycleIdentity,
    pub navigation: RendererViewportNavigation,
    // Keep ownership of the renderer endpoints opaque to viewport clients.
    pub(in crate::runtime) binding: crate::runtime::owner_local::ViewportDocumentBinding,
}

impl PartialEq for RendererPageNavigationState {
    fn eq(&self, other: &Self) -> bool {
        self.document == other.document && self.navigation == other.navigation
    }
}
impl Eq for RendererPageNavigationState {}

impl std::fmt::Debug for RendererPageNavigationState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RendererPageNavigationState")
            .field("document", &self.document)
            .field("navigation", &self.navigation)
            .finish_non_exhaustive()
    }
}

/// A trackpad gesture in the displayed viewport, independent of page zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RendererViewportPinch {
    Update {
        /// Position on the surface in CSS pixels before pinch magnification.
        position: (f64, f64),
        /// Multiplicative scale relative to the preceding sample.
        scale_delta: f64,
        modifiers: u8,
        first: bool,
    },
    End,
    Reset,
}

/// Pointer input in CSS pixels for the displayed document and viewport.
#[derive(Clone, Copy, Debug)]
pub struct RendererViewportPointerInput {
    pub document: RendererDocumentLifecycleIdentity,
    pub viewport_revision: u64,
    pub position: (f64, f64),
    pub event: &'static str,
    pub button: i32,
    pub buttons: i32,
    pub click_count: i32,
    pub modifiers: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RendererViewportWheelPhase {
    /// A mouse wheel whose platform does not provide transaction phases.
    Unspecified,
    Started,
    Moved,
    Ended,
    Cancelled,
}

/// A wheel event expressed in CSS pixels for a particular viewport revision.
#[derive(Clone, Copy, Debug)]
pub struct RendererViewportWheelInput {
    pub document: RendererDocumentLifecycleIdentity,
    pub viewport_revision: u64,
    pub position: (f64, f64),
    pub buttons: i32,
    pub delta: (f64, f64),
    pub modifiers: u8,
    pub phase: RendererViewportWheelPhase,
    pub precise: bool,
}
