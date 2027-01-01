//! Stable facade crate for Moli.
//!
//! This crate is the public entry point for browser runtime APIs such as
//! `runtime`, `page`, `network`, and `protocol_types`, while the heavier
//! implementation now lives in the split internal crates.

// The Browser and NavigationEngine Send/Sync assertions traverse Stylo's
// nested rule and mixin types when checking the full renderer.
#![cfg_attr(test, recursion_limit = "256")]

mod config;
mod dom;
pub mod download;
pub mod network;
pub mod page;
mod parser;
mod renderer;
pub mod runtime;
mod selector;
pub mod storage;
#[doc(hidden)]
pub mod testing;

pub use moli_page_types as protocol_types;
pub use moli_page_types::{LayoutConfiguration, LayoutPolicy, OptionalResourceFetchMask};
pub use moli_renderer_v8::renderer_output_transport_channel;
pub use moli_renderer_v8::{
    DiagnosticEvent, DiagnosticSource, DiagnosticsSubscription, ErrorReportOutcome,
    ExceptionOrigin, ProcessEnvironmentOwner,
};
pub use moli_renderer_v8::{
    PageId, RendererBrowserContextRuntimeId, RendererDocumentLifecycleIdentity,
    RendererDocumentTitleChanged, RendererOutputCursor, RendererOutputFence,
    RendererOutputFenceLeaseId, RendererOutputItem, RendererOutputPublication,
    RendererOutputRecord, RendererOutputResidenceIdentity, RendererOutputStreamCloseReason,
    RendererOutputStreamControl, RendererOutputStreamEpoch, RendererOutputStreamIdentity,
    RendererOutputTransportDiagnostics, RendererOutputTransportMessage,
    RendererOutputTransportReceiver, RendererOutputTransportSendError,
    RendererOutputTransportSender, RendererOwnerAction, RendererOwnerLocalHostId,
    RendererOwnerResourceActivitySource, RendererOwnerRuntimeActivitySource,
    RendererProtocolObservation, RendererRuntimeCommandCausalIdentity,
    RendererRuntimeInspectorAsyncCompletion, RendererRuntimeInspectorResponseChannel,
    RendererRuntimeInspectorResponseSender, RendererRuntimeRemoteObjectResolution,
};
#[cfg(feature = "devtools")]
pub use moli_renderer_v8::{
    RendererCdpCall, RendererDevToolsPageCommand, RendererDevToolsPageReply,
    RendererNativeCommandReadyResponse, RendererNativeCommandResponseGuard,
    RendererNativeCommandTerminal, RendererNativeOperation, RendererNativeOperationStep,
    RendererNativeProtocolError, RendererNativeProtocolNotification,
    RendererNativeProtocolResponse, RendererNativeProtocolStateUpdate, RendererOverlayHighlight,
    RendererOverlayNode,
};
pub use moli_renderer_v8::{RendererPageAccessError, RendererPageCommand, RendererPageReply};
#[cfg(feature = "molio")]
pub use moli_renderer_v8::{
    RendererPageNavigationState, RendererViewportClipboard, RendererViewportClipboardAction,
    RendererViewportClipboardReply, RendererViewportClipboardResult,
    RendererViewportClipboardSource, RendererViewportContextMenu, RendererViewportCopyTarget,
    RendererViewportCursor, RendererViewportCursorKind, RendererViewportEdit,
    RendererViewportEditAction, RendererViewportEditReply, RendererViewportEditor,
    RendererViewportFrame, RendererViewportMenuResource, RendererViewportNavigation,
    RendererViewportPinch, RendererViewportPointerInput, RendererViewportPointerSample,
    RendererViewportWheelInput, RendererViewportWheelPhase,
};

/// ACE page tasks executed on the renderer owner thread.
#[cfg(feature = "ace-protocol")]
pub use moli_renderer_v8::ace_page_task;
