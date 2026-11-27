use std::{ops::Range, sync::Arc};

use moli_layout::PaintSnapshot;

use super::RendererDocumentLifecycleIdentity;

pub use style::values::specified::ui::CursorKind as RendererViewportCursorKind;

/// The resolved native cursor keyword for the current viewport pointer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RendererViewportCursor {
    pub document: RendererDocumentLifecycleIdentity,
    pub viewport_revision: u64,
    pub kind: RendererViewportCursorKind,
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
    Cut {
        reply: tokio::sync::oneshot::Sender<Option<String>>,
    },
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
