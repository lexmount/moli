mod async_policy;
mod bootstrap_commit;
mod commit;
mod encoding;
mod frame_owner_resource_timing;
mod initial_empty;
mod lifecycle;
mod live_parser;
mod loads;
mod navigation_admission;
mod parser_preloads;
mod parser_store;
mod response_body;
mod snapshots;

use crate::{
    document_script_scheduler::FrameDocumentClassicScriptSchedulerWork,
    frame_owner_model::{
        ChildDocumentNavigationFetchTarget, FrameDocumentInteractiveLifecycleAction,
        FrameDocumentOwnerTransition,
    },
};
use moli_storage_key::OpaqueOriginNonce;
use url::Url;

pub(crate) enum LocalChildDocumentPreparation {
    /// No local snapshot is available; ordinary fetching/failure handling applies.
    Unavailable,
    /// A local response is available, but must not replace the active Document.
    IgnoredNavigation,
    /// A failed local request still commits an opaque error Document and load.
    ErrorDocument(Box<super::ChildBrowsingContextSnapshot>),
    Ready(Box<super::ChildBrowsingContextSnapshot>),
    /// Restore the historical local resource and its policy container intact;
    /// current iframe attributes apply to new navigations, not this resource.
    Historical(Box<super::ChildBrowsingContextSnapshot>),
}

impl LocalChildDocumentPreparation {
    /// Read-only projections need only a snapshot. Navigation commits must
    /// inspect the disposition so an ignored response cannot clear a Document.
    pub(crate) fn into_snapshot(self) -> Option<super::ChildBrowsingContextSnapshot> {
        match self {
            Self::Ready(snapshot) | Self::Historical(snapshot) => Some(*snapshot),
            Self::Unavailable | Self::IgnoredNavigation | Self::ErrorDocument(_) => None,
        }
    }
}

pub(in crate::native_bridge::context_host) use frame_owner_resource_timing::{
    ChildDocumentNavigationInitiator, CompletedFrameOwnerResourceTiming,
    PendingFrameOwnerResourceTiming,
};
pub(super) use initial_empty::ChildInitialEmptyDocumentInit;
pub(in crate::native_bridge::context_host) use loads::ChildNavigationDownloadPolicy;
pub(crate) use loads::{
    ChildDocumentFetch, ChildDocumentLoadApplication, ChildDocumentLoadBodyActivity,
};
pub(in crate::native_bridge::context_host) use parser_preloads::PendingChildParserPreload;
pub(in crate::native_bridge::context_host) use parser_store::ChildDocumentParserStore;

fn configure_child_document_navigation_request(
    request: moli_fetch::Request,
    initiator_url: &Url,
    parent: Option<&crate::network::context::DocumentResourceLoader>,
    source: Option<&crate::runtime::RendererNavigationInitiator>,
    browser_context: &moli_cookie_jar::BrowserCookieFacadeContext,
) -> moli_fetch::Request {
    let request = request
        .with_browser_site_context(browser_context.clone())
        .with_request_mode(moli_fetch::RequestMode::Navigate)
        .with_subframe_context(true)
        .with_subframe_navigation_cookie_context();
    // Form requests already captured the submitting Document's origin and
    // post-formdata referrer policy. Preserve that admission snapshot.
    if request.request_origin().is_some() {
        request
    } else if let Some(source) = source {
        // srcdoc cannot recover either value from its URL.
        request
            .with_initiator_url(initiator_url)
            .with_request_origin(source.origin())
            .with_fetch_referrer(source.url().as_str())
            .expect("navigation initiator retains a parsed URL")
    } else {
        // An owner document can inherit its origin or be sandboxed independently
        // of its URL. Use the same committed origin as its subresource loads.
        let origin = parent.map_or(moli_url::WebOrigin::Opaque, |loader| {
            loader.fetch_context().request_origin()
        });
        request
            .with_initiator_url(initiator_url)
            .with_request_origin(origin)
    }
}

#[derive(Debug, Clone)]
pub(super) struct PendingChildDocumentNavigation {
    pub(super) admitted_history_entry: Option<moli_session_history::SessionHistoryEntry>,
    pub(super) target: ChildDocumentNavigationFetchTarget,
    pub(super) target_url: Url,
    pub(super) resource_loader: crate::network::navigation::NavigationResourceLoader,
    pub(super) document_credentialless: bool,
    pub(super) credentialless_storage_nonce: Option<OpaqueOriginNonce>,
    pub(super) initiator: ChildDocumentNavigationInitiator,
    pub(super) frame_owner_resource_timing: Option<PendingFrameOwnerResourceTiming>,
    /// The Fetch pause holding this navigation's request, if any.
    pub(super) paused_fetch: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChildDocumentCommitState {
    Ready,
    Pending,
}

pub(super) struct ChildDocumentCommitResult {
    pub(super) state: ChildDocumentCommitState,
    pub(super) initial_classic_ready_work: Option<FrameDocumentClassicScriptSchedulerWork>,
    pub(super) parser_stop_action: Option<FrameDocumentInteractiveLifecycleAction>,
    pub(super) owner_transition: Option<FrameDocumentOwnerTransition>,
}

impl ChildDocumentCommitResult {
    pub(super) fn ready(
        initial_classic_ready_work: Option<FrameDocumentClassicScriptSchedulerWork>,
    ) -> Self {
        Self {
            state: ChildDocumentCommitState::Ready,
            initial_classic_ready_work,
            parser_stop_action: None,
            owner_transition: None,
        }
    }

    pub(super) fn from_install(install: commit::ChildDocumentInstallResult) -> Self {
        Self {
            state: ChildDocumentCommitState::Ready,
            initial_classic_ready_work: install.initial_classic_ready_work,
            parser_stop_action: install.parser_stop_action,
            owner_transition: Some(install.owner_transition),
        }
    }

    pub(super) fn pending() -> Self {
        Self {
            state: ChildDocumentCommitState::Pending,
            initial_classic_ready_work: None,
            parser_stop_action: None,
            owner_transition: None,
        }
    }
}
