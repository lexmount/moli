//! Exact Window and Document tasks routed through miscellaneous platform APIs.
//!
//! This source is intentionally separate from timers, DOM manipulation, and
//! storage events. A Web API binding may publish an immutable task envelope,
//! but only the Page owner may authorize its exact Window/Document and the
//! selected-task dispatcher remains the sole task-completion authority.

use crate::{
    native_bridge::{WindowDocumentTaskTarget, WindowExecutionContextIdentity},
    runtime::PageOwnerTurnOutcome,
};

use super::{
    RendererPageWindowDocumentTask, RendererPageWindowDocumentTaskOwner,
    window_document_task_source::{
        RendererPageWindowDocumentTaskRoute, RendererPageWindowDocumentTaskSender,
        RendererPageWindowDocumentTaskSource,
    },
};

slotmap::new_key_type! {
    /// Host-local identity for one admitted miscellaneous-platform callback.
    pub(crate) struct RendererPageMiscPlatformApiTaskId;
}

#[cfg(test)]
impl RendererPageMiscPlatformApiTaskId {
    pub(crate) fn from_raw(raw: u64) -> Self {
        slotmap::KeyData::from_ffi(raw).into()
    }
}

/// Concrete result already selected by the owning Web API algorithm.
///
/// The kind exists for exact envelope/payload matching and diagnostics. It
/// does not decide callback presence, owner currentness, or completion policy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RendererPageMiscPlatformApiTaskKind {
    LegacyStorageUsageAndQuota,
    LegacyStorageGrantedQuota,
    LegacyStorageError,
    MediaTrackConstraints,
    EncryptedMediaRequest,
    ContentSecurityPolicyViolation,
    PerformanceObserver,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RendererPageMiscPlatformApiTarget {
    Document(WindowDocumentTaskTarget),
    Window(WindowExecutionContextIdentity),
}

pub(crate) type RendererPageMiscPlatformApiOwner =
    RendererPageWindowDocumentTaskOwner<RendererPageMiscPlatformApiTarget>;
pub(crate) type RendererPageMiscPlatformApiTask = RendererPageWindowDocumentTask<
    RendererPageMiscPlatformApiTaskId,
    RendererPageMiscPlatformApiTaskKind,
    RendererPageMiscPlatformApiTarget,
>;
pub(super) type RendererPageMiscPlatformApiRoute = RendererPageWindowDocumentTaskRoute<
    RendererPageMiscPlatformApiTaskId,
    RendererPageMiscPlatformApiTaskKind,
    RendererPageMiscPlatformApiTarget,
>;
pub(crate) type RendererPageMiscPlatformApiSender = RendererPageWindowDocumentTaskSender<
    RendererPageMiscPlatformApiTaskId,
    RendererPageMiscPlatformApiTaskKind,
    RendererPageMiscPlatformApiTarget,
>;
pub(super) type RendererPageMiscPlatformApiSource = RendererPageWindowDocumentTaskSource<
    RendererPageMiscPlatformApiTaskId,
    RendererPageMiscPlatformApiTaskKind,
    RendererPageMiscPlatformApiTarget,
>;

/// Execution fact produced after exact Window/Document authorization.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PageMiscPlatformApiTargetEffect {
    CallbackInvokedForCurrentOwner,
    CurrentOwnerCallbackRetired,
    DiscardedStaleOwner {
        current_owner: Option<RendererPageMiscPlatformApiOwner>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PageMiscPlatformApiTurnAction {
    pub(crate) owner: RendererPageMiscPlatformApiOwner,
    pub(crate) task_id: RendererPageMiscPlatformApiTaskId,
    pub(crate) kind: RendererPageMiscPlatformApiTaskKind,
    pub(crate) target_effect: PageMiscPlatformApiTargetEffect,
}

pub(crate) type PageMiscPlatformApiTurnOutcome =
    PageOwnerTurnOutcome<PageMiscPlatformApiTurnAction>;
