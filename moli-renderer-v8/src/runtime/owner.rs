use super::access::run_named_owner_local_task;
use super::document_lifecycle_turn::DocumentLifecycleObserverOutcome;
use super::navigation::{
    PageCreationNavigationFailurePublication, PageCreationResolution, PageNavigationOwnerFailure,
};
use super::owner_local::RendererAttachedPage;
use super::owner_local_store::{
    CommittedNavigationEntry, FollowedLocationNavigation, LivePageEntry,
    LivePageEntryCheckoutError, LivePageNavigationFailureRecipient,
    LivePageNavigationFollowEntryAdvance, LivePageNavigationFollowOutcome,
    LivePageNavigationFollowTurn, LivePagePendingNavigationCompletion,
    LivePagePendingNavigationPhaseOneAdvance, NavigationReplyPolicy, PageRestore,
    PendingPhaseOneEntryAdvance, RendererDisplacedOrdinaryTurn, RendererDocumentIsolateAllocator,
    RendererDocumentIsolateReservation, RendererOwnerLocalContext, RendererOwnerLocalStore,
    RendererPageCommandDispatch, RendererPageCreationResolution, RendererPageScheduledTurn,
    RendererPageToken, RendererPageTurnAdmission, RendererPageTurnCheckoutError,
    RendererPendingPageCreation, RendererPreparedDocumentResidence, RetiringPageEntry,
    advance_document_lifecycle_one_page_turn_via_local_task,
    advance_dom_stable_wait_turn_on_entry_via_local_task,
    advance_idle_wait_turn_on_entry_via_local_task, advance_page_owner_one_turn_via_local_task,
    advance_pending_phase_one_navigation_on_entry_via_local_task,
    advance_runtime_command_lifecycle_on_entry_via_local_task,
    advance_runtime_expression_await_turn_on_entry_via_local_task,
    advance_script_truthy_wait_turn_on_entry_via_local_task,
    advance_selector_wait_turn_on_entry_via_local_task,
    advance_subresource_response_wait_turn_on_entry_via_local_task,
    begin_post_parse_lifecycle_on_entry_via_local_task, bind_render_runtime_owner_local_store,
    checkout_entry_for_owner_turn_on_bound_owner_local_store,
    checkout_scheduled_page_turn_on_bound_owner_local_store,
    claim_due_owner_maintenance_task_on_bound_owner_local_store,
    commit_page_state_on_entry_via_local_task,
    commit_page_state_on_entry_via_local_task_with_policy,
    dispatch_async_command_on_entry_via_local_task,
    finalize_pending_page_creation_on_bound_owner_local_store,
    follow_pending_location_navigation_one_turn_on_entry_via_local_task,
    has_pending_document_lifecycle_turn_on_entry, has_ready_page_tasks_on_bound_owner_local_store,
    install_page_vm_on_bound_owner_local_store,
    install_phase_one_blocked_page_on_bound_owner_local_store,
    next_owner_maintenance_deadline_on_bound_owner_local_store,
    next_page_task_deadline_on_bound_owner_local_store, observe_document_lifecycle_on_entry,
    owner_local_store_session, page_accepts_continuations_on_bound_owner_local_store,
    page_turn_readiness_after_restore_on_bound_owner_local_store,
    pending_phase_one_admission_after_restore_on_bound_owner_local_store,
    publish_page_navigation_failure_on_bound_owner_local_store,
    release_lifecycle_gate_on_bound_owner_local_store,
    release_post_response_document_lifecycle_on_bound_owner_local_store,
    remove_page_on_bound_owner_local_store, remove_page_on_bound_owner_local_store_via_local_task,
    renderer_output_fence_for_tail_on_bound_owner_local_store,
    renderer_page_token_for_owner_context,
    resolve_pending_page_creation_on_bound_owner_local_store,
    restore_entry_after_command_on_bound_owner_local_store,
    restore_entry_after_document_lifecycle_on_bound_owner_local_store,
    restore_retiring_entry_after_command_on_bound_owner_local_store,
    schedule_page_turn_on_bound_owner_local_store,
    settle_owner_maintenance_task_on_bound_owner_local_store,
    snapshot_due_page_task_tokens_on_bound_owner_local_store,
    take_entry_for_command_on_bound_owner_local_store,
};
use super::owner_maintenance::{
    RendererOwnerMaintenanceTask, execute_owner_maintenance_task_on_local_lane,
};
use super::page_turn_scheduler::{PageOwnerNextTurn, PageTurnTrigger};
use super::page_vm::{
    DocumentLifecycleTurnAction, DocumentLifecycleTurnOutcome, DocumentLifecycleTurnReadiness,
    LocationNavigationStep, PageVmRuntimeCommandLifecycleAdvance,
    PageVmRuntimeCommandOutputScopeId,
};
use super::phase_one::{
    ConcurrentParseTimeRuntime, ExternalRawDocumentBodyStream, ParseTimePageVmCreationOutcome,
    StreamingHtmlPageCreationResult, StreamingNavigationPageCreationResult,
};
use super::*;
use crate::RendererTopLevelNavigationDispatch;
use crate::devtools::ingress::io::RendererInspectorIoOwnerWake;
#[cfg(feature = "devtools")]
use crate::devtools::ingress::main::RendererInspectorMainFirstDispatchGuard;
#[cfg(feature = "devtools")]
use crate::devtools::ingress::main::RendererInspectorMainOwnerWake;
use crate::document_runtime::DocumentPolicyContainer;
use crate::page_task_queue::{
    LocationNavigationKey, PostParsePageOwnedWork, RendererOwnerWake, RendererOwnerWakeSender,
    RendererOwnerWakeSource, RendererTopLevelNavigationHandoff,
};
use crate::render_runtime::{RenderRuntimeEnvelope, RenderRuntimeHandle, RenderRuntimeOwner};
#[cfg(feature = "devtools")]
use crate::script_vm::dispatch_inspector_main_owner_wake;
use crate::script_vm::{
    PendingRuntimeEvaluateCall, RendererDocumentIsolateBootstrap, RuntimeEvaluateResultMode,
    dispatch_inspector_io_owner_wake,
};
use crate::service_worker_runtime::{
    ServiceWorkerRuntimeOwnerWake, service_worker_owner_wake_channel,
};
use crate::shared_worker_runtime::{
    SharedWorkerRuntimeOwnerWake, shared_worker_owner_wake_channel,
};
use moli_page_types::LayoutPolicy;
use std::collections::VecDeque;
use tokio::sync::{mpsc, oneshot};

mod document_response;
mod lifecycle_decision;
mod owner_commands;
mod owner_loop;
mod page_commands;
mod page_creation;
mod page_replacement;
mod page_turn_completion;
mod scheduler;

use self::lifecycle_decision::PendingLifecycleNavigation;

#[derive(Debug, Clone)]
pub struct RendererPreparedDocumentCommitConfiguration {
    pub web_mcp_invocation: Option<moli_page_types::RendererWebMcpNavigation>,
    pub document_start_scripts: Vec<DocumentStartScript>,
    pub runtime_bindings: Vec<crate::protocol_types::RuntimeBindingRegistration>,
    pub runtime_inspector_session_restore_snapshots: Vec<RendererInspectorSessionRestoreSnapshot>,
    pub runtime_isolated_worlds: Vec<crate::protocol_types::RuntimeIsolatedWorldDefinition>,
    pub permission_overrides: Vec<crate::protocol_types::PermissionOverrideRegistration>,
    pub extra_http_headers: moli_fetch::RequestHeaders,
    pub document_settings: moli_page_types::DocumentSettings,
    pub browser_resource_runtime: crate::network::BrowserResourceRuntime,
    pub navigator_identity: moli_browser_profile::BrowserIdentityProfile,
    pub network_offline: bool,
    pub bypass_service_worker: bool,
    pub cache_disabled: bool,
    pub blocked_url_patterns: Vec<String>,
    /// Applied only when renderer DevTools is enabled.
    pub fetch_subresource_interception_classes: crate::SubresourceInterceptionClasses,
}

#[derive(Debug)]
pub struct RendererCreateHtmlPageRequest {
    pub window_identity: super::RendererPageWindowIdentity,
    pub web_mcp_invocation: Option<moli_page_types::RendererWebMcpNavigation>,
    /// Exact owner-local Page identity reserved before this request is queued.
    ///
    /// Parser/resource output produced while the Page is still being built
    /// must route through this identity rather than the currently installed
    /// protocol target.
    pub page_reservation: RendererPageReservationToken,
    pub root_frame_id: Option<String>,
    pub main_document_commit: Option<RendererMainDocumentCommit>,
    pub top_level_storage_key: Option<moli_storage_key::MoliStorageKey>,
    pub requested_url: Url,
    pub navigation_initiator_url: Option<Url>,
    pub navigation_redirected: bool,
    pub navigation_redirect_count: usize,
    pub response_status: u16,
    pub response_headers: Vec<(String, Vec<u8>)>,
    pub loader: ResourceRequestClient,
    pub navigator_identity: moli_browser_profile::BrowserIdentityProfile,
    pub web_storage: crate::RendererWebStorageHandles,
    pub final_url: Url,
    pub html: String,
    pub document_start_scripts: Vec<DocumentStartScript>,
    pub runtime_bindings: Vec<crate::protocol_types::RuntimeBindingRegistration>,
    pub runtime_inspector_session_restore_snapshots: Vec<RendererInspectorSessionRestoreSnapshot>,
    pub runtime_isolated_worlds: Vec<crate::protocol_types::RuntimeIsolatedWorldDefinition>,
    pub permission_overrides: Vec<crate::protocol_types::PermissionOverrideRegistration>,
    pub extra_http_headers: moli_fetch::RequestHeaders,
    pub document_settings: moli_page_types::DocumentSettings,
    pub network_offline: bool,
    pub blocked_url_patterns: Vec<String>,
    pub indexed_db_manager: Option<crate::context_bootstrap::WeakIndexedDbManager>,
    pub storage_bucket_store: Option<crate::context_bootstrap::SharedStorageBucketStore>,
    pub fetch_subresource_interception_classes: crate::SubresourceInterceptionClasses,
    pub layout_configuration: moli_page_types::LayoutConfiguration,
    pub wpt_extensions_enabled: bool,
    pub stage: PageVmInitStage,
    pub reply_boundary: crate::RendererReplyBoundary,
    pub lifecycle_decider: Option<RendererLifecycleDecider>,
    /// Decides whether a non-`javascript:` location request remains inside
    /// the standalone adapter or becomes a browser-owner output action.
    ///
    /// This belongs to Page creation, not protocol capture: every later
    /// command and lifecycle turn must observe the same navigation owner.
    pub top_level_navigation_dispatch: RendererTopLevelNavigationDispatch,
    pub reserved_service_worker_client: Option<RendererReservedServiceWorkerClient>,
}

pub struct RendererCreateStreamingRawPageRequest {
    pub window_identity: super::RendererPageWindowIdentity,
    pub web_mcp_invocation: Option<moli_page_types::RendererWebMcpNavigation>,
    pub(super) document_replacement:
        Option<Arc<super::document_replacement::RendererDocumentReplacementScope>>,
    pub root_frame_id: Option<String>,
    pub main_document_commit: Option<RendererMainDocumentCommit>,
    pub requested_url: Url,
    pub final_url: Url,
    pub navigation_initiator_url: Option<Url>,
    pub navigation_redirected: bool,
    pub navigation_redirect_count: usize,
    pub navigation_redirect_chain: Vec<crate::protocol_types::NavigationRedirect>,
    pub response_status: u16,
    pub response_headers: Vec<(String, Vec<u8>)>,
    pub loader: ResourceRequestClient,
    pub navigator_identity: moli_browser_profile::BrowserIdentityProfile,
    pub web_storage: crate::RendererWebStorageHandles,
    pub raw_body: ExternalRawDocumentBodyStream,
    pub document_start_scripts: Vec<DocumentStartScript>,
    pub runtime_bindings: Vec<crate::protocol_types::RuntimeBindingRegistration>,
    pub runtime_inspector_session_restore_snapshots: Vec<RendererInspectorSessionRestoreSnapshot>,
    pub runtime_isolated_worlds: Vec<crate::protocol_types::RuntimeIsolatedWorldDefinition>,
    pub permission_overrides: Vec<crate::protocol_types::PermissionOverrideRegistration>,
    pub extra_http_headers: moli_fetch::RequestHeaders,
    pub document_settings: moli_page_types::DocumentSettings,
    pub network_offline: bool,
    pub blocked_url_patterns: Vec<String>,
    pub indexed_db_manager: Option<crate::context_bootstrap::WeakIndexedDbManager>,
    pub storage_bucket_store: Option<crate::context_bootstrap::SharedStorageBucketStore>,
    pub fetch_subresource_interception_classes: crate::SubresourceInterceptionClasses,
    pub layout_configuration: moli_page_types::LayoutConfiguration,
    pub wpt_extensions_enabled: bool,
    pub stage: PageVmInitStage,
    pub reply_boundary: crate::RendererReplyBoundary,
    pub lifecycle_decider: Option<RendererLifecycleDecider>,
    pub(super) top_level_navigation_dispatch: RendererTopLevelNavigationDispatch,
    pub(super) navigation_reply_policy: NavigationReplyPolicy,
    pub reserved_service_worker_client: Option<RendererReservedServiceWorkerClient>,
}

pub enum RendererOwnerCommand {
    ReleaseCapturedDocumentEnvironment {
        id: u64,
    },
    CreateHtmlPage(RendererCreateHtmlPageRequest),
    CancelPendingAuxiliaryPage {
        reservation: RendererPageReservationToken,
    },
    ReserveLivePageReplacement(RendererPageReplacementReservationRequest),
    CancelLivePageReplacementReservation {
        token: RendererPageToken,
        reservation_nonce: u64,
    },
    PrepareStreamingRawDocument {
        token: RendererPageReservationToken,
        request: RendererCreateStreamingRawPageRequest,
    },
    UpdatePreparedRendererDocumentCommitConfiguration {
        token: RendererPageReservationToken,
        configuration: RendererPreparedDocumentCommitConfiguration,
    },
    CommitPreparedRendererDocument {
        permit: RendererDocumentCommitPermit,
        configuration: Option<Box<RendererPreparedDocumentCommitConfiguration>>,
    },
    CommitPreparedPageReplacement {
        permit: RendererDocumentCommitPermit,
        configuration: Option<Box<RendererPreparedDocumentCommitConfiguration>>,
    },
    CancelPreparedRendererDocument {
        token: RendererPageReservationToken,
    },
    RunAsyncPageCommand {
        token: RendererPageToken,
        command: RendererPageCommand,
    },
    RunProtocolPageCommand {
        token: RendererPageToken,
        command: RendererPageCommand,
    },
    /// Renderer-side cleanup after the browser/protocol owner has already
    /// disconnected a DevTools session and suspended both of its ingress lanes.
    /// Replacement frontend work remains queued behind this lifecycle task so
    /// it cannot reuse the V8 session before destruction completes.
    #[cfg(feature = "devtools")]
    FinalizeRuntimeInspectorSessionDetach {
        token: RendererPageToken,
        inspector_session_id: Option<String>,
        pause_guard: RendererRuntimeInspectorSessionDetachGuard,
    },
    WaitForIdle {
        token: RendererPageToken,
        mode: crate::RendererPageIdleWaitMode,
        timeout_ms: u64,
        loader: ResourceRequestClient,
    },
    WaitForDomStable {
        token: RendererPageToken,
        timeout_ms: u64,
        loader: ResourceRequestClient,
    },
    RemovePage {
        token: RendererPageToken,
    },
    #[cfg(feature = "molio")]
    SubscribePageNavigation {
        token: RendererPageToken,
    },
    #[cfg(feature = "molio")]
    ViewportDisplayTick {
        token: RendererPageToken,
        viewport_revision: u64,
        time: std::time::Instant,
    },
    TestingCurrentPageState {
        token: RendererPageToken,
    },
    TestingRendererPageView {
        token: RendererPageToken,
    },
    TestingOwnerSlot {
        token: RendererPageToken,
    },
    TestingHostInstanceKey {
        token: RendererPageToken,
    },
    TestingHostUniqueDocumentIsolateCount {
        token: RendererPageToken,
    },
    #[cfg(test)]
    TestingRealtimeLayoutObservation {
        token: RendererPageToken,
    },
    #[cfg(test)]
    TestingDeferredPageVmDropPendingCount,
}

pub enum RendererOwnerReply {
    CapturedDocumentEnvironmentReleased,
    PageCreated(Box<RendererAttachedPage>),
    PendingAuxiliaryPageCanceled,
    PageReplacementCommitted(Box<RendererPageReplacementCommit>),
    LivePageReplacementReserved {
        reservation: RendererPageReservationToken,
        ready: Option<tokio::sync::oneshot::Receiver<()>>,
    },
    PreparedRendererDocumentStored {
        renderer_devtools_agent_token: RendererDevToolsAgentToken,
        #[cfg(feature = "devtools")]
        inspector_endpoint: RendererPageInspectorEndpoint,
    },
    PreparedRendererDocumentCommitConfigurationUpdated,
    PreparedRendererDocumentCanceled,
    AsyncPageCommandRan(Box<RendererCommandTurnOutput>),
    RuntimeInspectorSessionResponseSettled {
        output: Box<RendererCommandTurnOutput>,
        response_succeeded: bool,
    },
    RuntimeInspectorSessionErrorSettled(RendererOutputFence),
    RuntimeInspectorSessionDetachFinalized(bool),
    PageRemoved,
    #[cfg(feature = "molio")]
    PageNavigationSubscription(
        tokio::sync::watch::Receiver<Option<super::RendererPageNavigationState>>,
    ),
    #[cfg(feature = "molio")]
    ViewportDisplayTickProcessed,
    TestingCurrentPageState(Arc<RendererPageState>),
    TestingRendererPageView(RendererPageView),
    TestingOwnerSlot(RendererPageSlotHandle),
    TestingHostInstanceKey(usize),
    TestingHostUniqueDocumentIsolateCount(usize),
    #[cfg(test)]
    TestingRealtimeLayoutObservation(Box<super::owner_local::RendererRealtimeLayoutObservation>),
    #[cfg(test)]
    TestingDeferredPageVmDropPendingCount(usize),
}

enum RenderRuntimeDispatchOutcome {
    Reply(Box<Result<RendererOwnerReply>>),
    #[cfg(feature = "devtools")]
    InspectorMainCommandClaimed {
        reply_tx: Option<oneshot::Sender<Result<RendererOwnerReply>>>,
        turn: Box<RenderRuntimeTurn>,
        command_admission_output_predecessor: Option<RendererOutputFence>,
    },
    PageCreatedAndContinueNavigation {
        page: Box<RendererAttachedPage>,
        continuation: RenderRuntimePageCreationContinuation,
    },
    PageReplacementCommittedAndContinueNavigation {
        replacement: Box<RendererPageReplacementCommit>,
        continuation: RenderRuntimePageCreationContinuation,
    },
    BackgroundComplete(Result<()>),
    PageCreationNavigationFailurePublished {
        token: RendererPageToken,
        failure: PageNavigationOwnerFailure,
    },
    /// One Page scheduler turn (ordinary or exact-Document lifecycle) has
    /// restored its stable residence. The admission bit is carried across that
    /// restore so the owner can join a selected parser task directly to its
    /// logical phase-one consumer.
    PageTurnComplete {
        result: Result<()>,
        parser_continuation_admitted: bool,
    },
    ContinueNextTurn(Box<RenderRuntimeTurn>),
    ContinueAfterWakeOrDeadline {
        turn: Box<RenderRuntimeTurn>,
        wake_token: RendererPageToken,
        ready_at: Instant,
        condition: RenderRuntimeParkCondition,
    },
    ContinueAfterPageWake {
        turn: Box<RenderRuntimeTurn>,
        wake_token: RendererPageToken,
    },
    ContinueAfterSpecificWake {
        turn: Box<RenderRuntimeTurn>,
        wake_token: RendererPageToken,
        condition: RenderRuntimeParkCondition,
    },
}

enum RenderRuntimePageCreationContinuation {
    NextTurn(Box<RenderRuntimeTurn>),
    AfterCommittedDocumentResponse {
        turn: Box<RenderRuntimeTurn>,
        wake_token: RendererPageToken,
    },
}

impl RenderRuntimePageCreationContinuation {
    fn next_turn(turn: RenderRuntimeTurn) -> Self {
        Self::NextTurn(Box::new(turn))
    }

    fn into_turn(self) -> RenderRuntimeTurn {
        match self {
            Self::NextTurn(turn) | Self::AfterCommittedDocumentResponse { turn, .. } => *turn,
        }
    }

    fn requires_committed_document_response_release(&self) -> bool {
        matches!(self, Self::AfterCommittedDocumentResponse { .. })
    }
}

enum LivePageNavigationFailureDisposition {
    ReturnToInitiator(anyhow::Error),
    PublishToPageCreation(PageNavigationOwnerFailure),
    ReportBackground(PageNavigationOwnerFailure),
}

impl std::fmt::Display for LivePageNavigationFailureDisposition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ReturnToInitiator(error) => std::fmt::Display::fmt(error, f),
            Self::PublishToPageCreation(failure) | Self::ReportBackground(failure) => {
                std::fmt::Display::fmt(failure, f)
            }
        }
    }
}

impl LivePageNavigationFailureDisposition {
    fn publish_page_creation_failure(
        &self,
        token: RendererPageToken,
    ) -> Option<Result<PageCreationNavigationFailurePublication>> {
        match self {
            Self::PublishToPageCreation(failure) => Some(
                publish_page_navigation_failure_on_bound_owner_local_store(token, *failure),
            ),
            Self::ReturnToInitiator(_) | Self::ReportBackground(_) => None,
        }
    }

    fn into_dispatch_outcome(
        self,
        token: RendererPageToken,
        page_creation_publication: Option<Result<PageCreationNavigationFailurePublication>>,
    ) -> RenderRuntimeDispatchOutcome {
        match self {
            Self::PublishToPageCreation(failure) => {
                match page_creation_publication
                    .expect("Page-creation failure disposition must publish before restoration")
                {
                    Ok(PageCreationNavigationFailurePublication::Recorded) => {
                        RenderRuntimeDispatchOutcome::PageCreationNavigationFailurePublished {
                            token,
                            failure,
                        }
                    }
                    Ok(PageCreationNavigationFailurePublication::AlreadyRecorded) => {
                        RenderRuntimeDispatchOutcome::BackgroundComplete(Ok(()))
                    }
                    Ok(PageCreationNavigationFailurePublication::NoActiveCreationObserver) => {
                        RenderRuntimeDispatchOutcome::BackgroundComplete(Err(anyhow!(
                            "unobserved background navigation failure: {failure}"
                        )))
                    }
                    Err(error) => RenderRuntimeDispatchOutcome::BackgroundComplete(Err(error)),
                }
            }
            Self::ReturnToInitiator(error) => Err(error).into(),
            Self::ReportBackground(failure) => {
                RenderRuntimeDispatchOutcome::BackgroundComplete(Err(anyhow!(failure.to_string())))
            }
        }
    }
}

pub(super) struct RenderRuntimePendingTurn {
    /// `None` means the pending turn is detached/background work (originated
    /// from an idle-tick) and no caller is waiting on a reply.
    reply_tx: Option<oneshot::Sender<Result<RendererOwnerReply>>>,
    turn: RenderRuntimeTurn,
    allow_command_overtake: bool,
    command_admission_output_predecessor: Option<RendererOutputFence>,
}

impl RenderRuntimePendingTurn {
    const fn is_page_owner_turn(&self) -> bool {
        matches!(&self.turn, RenderRuntimeTurn::RunPageTurn { .. })
    }

    const fn page_owner_token(&self) -> Option<RendererPageToken> {
        match &self.turn {
            RenderRuntimeTurn::RunPageTurn { token } => Some(*token),
            _ => None,
        }
    }

    const fn is_owner_maintenance_turn(&self) -> bool {
        matches!(&self.turn, RenderRuntimeTurn::RunOwnerMaintenance { .. })
    }

    const fn is_worker_service_lane_turn(&self) -> bool {
        matches!(
            &self.turn,
            RenderRuntimeTurn::DrainSharedWorkerServiceLane
                | RenderRuntimeTurn::DrainServiceWorkerServiceLane
        )
    }

    /// A worker lane carries no client commands, so input can go before it while
    /// it waits behind a page task. Once at the front, it runs without yielding.
    const fn can_wait_for_input(&self) -> bool {
        self.is_worker_service_lane_turn()
            || (self.allow_command_overtake
                && (self.is_page_owner_turn() || self.is_owner_maintenance_turn()))
    }
}

#[derive(Default)]
struct RenderRuntimePendingTurnQueue {
    turns: VecDeque<RenderRuntimePendingTurn>,
    page_owner_turn_count: usize,
    owner_maintenance_turn_count: usize,
}

impl RenderRuntimePendingTurnQueue {
    fn push_back(&mut self, turn: RenderRuntimePendingTurn) {
        self.page_owner_turn_count += usize::from(turn.is_page_owner_turn());
        self.owner_maintenance_turn_count += usize::from(turn.is_owner_maintenance_turn());
        self.turns.push_back(turn);
    }

    fn push_front(&mut self, turn: RenderRuntimePendingTurn) {
        self.page_owner_turn_count += usize::from(turn.is_page_owner_turn());
        self.owner_maintenance_turn_count += usize::from(turn.is_owner_maintenance_turn());
        self.turns.push_front(turn);
    }

    fn pop_front(&mut self) -> Option<RenderRuntimePendingTurn> {
        let turn = self.turns.pop_front()?;
        self.page_owner_turn_count -= usize::from(turn.is_page_owner_turn());
        self.owner_maintenance_turn_count -= usize::from(turn.is_owner_maintenance_turn());
        Some(turn)
    }

    fn can_all_wait_for_input(&self) -> bool {
        self.turns
            .iter()
            .all(RenderRuntimePendingTurn::can_wait_for_input)
    }

    /// Puts the turns that were added behind the first `waiting_turn_count`
    /// ones before them.
    fn move_added_turns_to_front(&mut self, waiting_turn_count: usize) {
        self.turns
            .rotate_left(waiting_turn_count.min(self.turns.len()));
    }

    fn promote_phase_one_parser_continuation(&mut self, token: RendererPageToken) -> bool {
        let Some(index) = self
            .turns
            .iter()
            .position(|pending| pending.turn.is_phase_one_continuation_for(token))
        else {
            return false;
        };
        let mut pending = self
            .turns
            .remove(index)
            .expect("selected phase-one continuation must remain pending");
        self.page_owner_turn_count -= usize::from(pending.is_page_owner_turn());
        self.owner_maintenance_turn_count -= usize::from(pending.is_owner_maintenance_turn());
        pending.allow_command_overtake = false;
        self.push_front(pending);
        true
    }

    const fn has_page_owner_turn(&self) -> bool {
        self.page_owner_turn_count != 0
    }

    const fn has_owner_maintenance_turn(&self) -> bool {
        self.owner_maintenance_turn_count != 0
    }

    fn has_shared_worker_service_lane_turn(&self) -> bool {
        self.turns.iter().any(|pending| {
            matches!(
                pending.turn,
                RenderRuntimeTurn::DrainSharedWorkerServiceLane
            )
        })
    }

    fn has_service_worker_service_lane_turn(&self) -> bool {
        self.turns.iter().any(|pending| {
            matches!(
                pending.turn,
                RenderRuntimeTurn::DrainServiceWorkerServiceLane
            )
        })
    }
}

struct RenderRuntimeParkedTurn {
    reply_tx: Option<oneshot::Sender<Result<RendererOwnerReply>>>,
    turn: RenderRuntimeTurn,
    wake_token: RendererPageToken,
    ready_at: Option<Instant>,
    condition: RenderRuntimeParkCondition,
    command_admission_output_predecessor: Option<RendererOutputFence>,
}

impl RenderRuntimeParkedTurn {
    fn observer_deadline(&self) -> Option<Instant> {
        match &self.turn {
            RenderRuntimeTurn::CompleteLocationNavigation { completion, .. } => {
                completion.wait_deadline().map(|(deadline, _)| deadline)
            }
            _ => self.ready_at,
        }
    }

    /// An expired wait or a dropped command observer cannot make response
    /// data ready. Detach just the observer and leave the load parked.
    fn release_navigation_observer(&mut self, now: Instant) {
        let RenderRuntimeTurn::CompleteLocationNavigation { completion, .. } = &mut self.turn
        else {
            return;
        };
        if matches!(
            completion,
            LivePagePendingNavigationCompletion::CompletePageCreation { .. }
        ) {
            // The caller is still the sole owner of an unpublished Page.
            return;
        }
        let expired = completion
            .wait_deadline()
            .filter(|(deadline, _)| *deadline <= now);
        if expired.is_none()
            && !self
                .reply_tx
                .as_ref()
                .is_some_and(oneshot::Sender::is_closed)
        {
            return;
        }
        let previous =
            std::mem::replace(completion, LivePagePendingNavigationCompletion::Background);
        *completion = previous.detach_command_observer().0;
        self.command_admission_output_predecessor = None;
        if let Some(tx) = self.reply_tx.take()
            && let Some((_, label)) = expired
        {
            let _ = tx.send(Err(anyhow!("timed out waiting for {label}")));
        }
    }

    fn reply_observer_cancelled(&self) -> bool {
        self.turn.reply_observer_cancelled(self.reply_tx.as_ref())
    }
}

fn take_matching_parked_turn(
    parked_turns: &mut VecDeque<RenderRuntimeParkedTurn>,
    token: RendererPageToken,
    condition: RenderRuntimeParkCondition,
) -> Option<RenderRuntimeParkedTurn> {
    let index = parked_turns
        .iter()
        .position(|turn| turn.wake_token == token && turn.condition == condition)?;
    parked_turns.remove(index)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RenderRuntimeParkCondition {
    PageActivity,
    RuntimeEvaluate {
        pending_call: PendingRuntimeEvaluateCall,
    },
    LocationNavigation {
        key: LocationNavigationKey,
    },
    CommittedDocumentParserContinuation {
        parser_unblocked: bool,
    },
    ReplacementDocumentViewSettlement {
        expected_vm_creation_id: u64,
    },
}

impl RenderRuntimeParkCondition {
    const fn admits_page_activity(self) -> bool {
        matches!(
            self,
            Self::PageActivity
                | Self::CommittedDocumentParserContinuation {
                    parser_unblocked: true
                }
        )
    }

    const fn blocks_page_activity_until_parser_unblocked(self) -> bool {
        matches!(
            self,
            Self::CommittedDocumentParserContinuation {
                parser_unblocked: false
            }
        )
    }

    const fn allows_command_overtake(self) -> bool {
        !matches!(self, Self::CommittedDocumentParserContinuation { .. })
    }

    const fn is_unblocked_committed_document_parser_continuation(self) -> bool {
        matches!(
            self,
            Self::CommittedDocumentParserContinuation {
                parser_unblocked: true
            }
        )
    }

    fn unblock_committed_document_parser(&mut self) -> bool {
        let Self::CommittedDocumentParserContinuation { parser_unblocked } = self else {
            return false;
        };
        if *parser_unblocked {
            return false;
        }
        *parser_unblocked = true;
        true
    }

    const fn admits_replacement_view_settlement(self, vm_creation_id: u64) -> bool {
        matches!(
            self,
            Self::ReplacementDocumentViewSettlement {
                expected_vm_creation_id
            } if expected_vm_creation_id == vm_creation_id
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PageTurnAdmissionPreference {
    ProducerWake,
    Deadline,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReadyPageTurnAdmission {
    Admitted,
    NoneReady,
    WakeChannelClosed,
}

const LIVE_PAGE_COMMAND_WAIT_TURN_SLICE: std::time::Duration =
    std::time::Duration::from_millis(100);
const LIVE_PAGE_RUNTIME_EXPRESSION_AWAIT_TIMEOUT_MS: u64 = 30_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PageCommandNavigationPolicy {
    DoNotFollow,
    Follow,
}

impl PageCommandNavigationPolicy {
    const fn follows_pending_navigation(self) -> bool {
        matches!(self, Self::Follow)
    }
}

struct RuntimeExpressionAwaitSpec {
    execution_context_id: Option<i64>,
    expression: String,
    result_mode: RuntimeEvaluateResultMode,
    navigation_policy: PageCommandNavigationPolicy,
}

struct RendererPostResponseOwnerWork {
    document_lifecycle: Option<RendererDocumentLifecycleIdentity>,
    navigation_handoff: Option<RendererTopLevelNavigationHandoff>,
}

impl RendererPostResponseOwnerWork {
    const fn is_empty(&self) -> bool {
        self.document_lifecycle.is_none() && self.navigation_handoff.is_none()
    }
}

fn checked_live_page_wait_deadline(
    now: Instant,
    timeout_ms: u64,
    operation: &str,
) -> Result<Instant> {
    let timeout = std::time::Duration::from_millis(timeout_ms);
    now.checked_add(timeout)
        .ok_or_else(|| anyhow!("{operation} timeout is too large"))
}

enum RenderRuntimeTurn {
    FinishHtmlCreatePage {
        requested_url: Url,
        navigation_initiator_url: Option<Url>,
        navigation_redirected: bool,
        navigation_redirect_count: usize,
        response_status: u16,
        response_headers: Vec<(String, Vec<u8>)>,
        page_vm: Box<PageVm>,
        page_tasks: Vec<PostParsePageOwnedWork>,
        stage: PageVmInitStage,
        started: Instant,
        reply_boundary: crate::RendererReplyBoundary,
        lifecycle_decider: Option<RendererLifecycleDecider>,
        top_level_navigation_dispatch: RendererTopLevelNavigationDispatch,
        navigation_reply_policy: NavigationReplyPolicy,
    },
    ContinueAttachedPageCreationLifecycle {
        pending: RendererPendingPageCreation,
        document: RendererDocumentLifecycleIdentity,
        target_stage: PageVmInitStage,
        navigation_reply_policy: NavigationReplyPolicy,
    },
    DrainSharedWorkerServiceLane,
    DrainServiceWorkerServiceLane,
    RunPageTurn {
        token: RendererPageToken,
    },
    /// Browser housekeeping for one stable Page slot. This turn is owner-local
    /// and V8-thread-affine, but it is not admitted through the HTML Page task
    /// scheduler and does not create a microtask checkpoint.
    RunOwnerMaintenance {
        task: RendererOwnerMaintenanceTask,
    },
    /// One task posted by the Main DevTools receiver. The command remains
    /// unclaimed until this turn actually runs, so a nested debugger loop can
    /// pump the same receiver while an earlier Page turn is paused in V8.
    #[cfg(feature = "devtools")]
    RunInspectorMainReceiver {
        wake: RendererInspectorMainOwnerWake,
    },
    /// An owner-claimed Main command carrying its ingress permit until the
    /// concrete Page agent first-dispatch boundary.
    #[cfg(feature = "devtools")]
    RunDevToolsMainCommand {
        token: RendererPageToken,
        command: RendererPageCommand,
        first_dispatch: RendererInspectorMainFirstDispatchGuard,
        capture_policy: super::RendererPageStateCapturePolicy,
    },
    RunLivePageCommand {
        token: RendererPageToken,
        command: RendererPageCommand,
        capture_policy: super::RendererPageStateCapturePolicy,
    },
    ContinueLivePageRuntimeCommandLifecycle {
        token: RendererPageToken,
        scope_id: PageVmRuntimeCommandOutputScopeId,
        reply: Box<RendererPageReply>,
        should_follow_pending_navigation: bool,
        command_output_cursor: Option<RendererOutputCursor>,
        capture_policy: super::RendererPageStateCapturePolicy,
    },
    ResumeLivePageDocumentLifecycleAfterReply {
        token: RendererPageToken,
        document: RendererDocumentLifecycleIdentity,
    },
    WaitLivePageIdle {
        token: RendererPageToken,
        state: PageVmIdleWaitState,
        deadline: Instant,
        loader: ResourceRequestClient,
    },
    WaitLivePageDomStable {
        token: RendererPageToken,
        state: PageVmDomStableWaitState,
        deadline: Instant,
        loader: ResourceRequestClient,
    },
    WaitLifecycleNavigation(PendingLifecycleNavigation),
    WaitLivePageSelector {
        token: RendererPageToken,
        selector: String,
        deadline: Instant,
        loader: ResourceRequestClient,
        capture_policy: super::RendererPageStateCapturePolicy,
    },
    WaitLivePageScriptTruthy {
        token: RendererPageToken,
        expression: String,
        pending_call: Option<PendingRuntimeEvaluateCall>,
        deadline: Instant,
        loader: ResourceRequestClient,
        capture_policy: super::RendererPageStateCapturePolicy,
    },
    WaitLivePageRuntimeExpressionAwait {
        token: RendererPageToken,
        execution_context_id: Option<i64>,
        expression: String,
        pending_call: Option<PendingRuntimeEvaluateCall>,
        deadline: Instant,
        result_mode: RuntimeEvaluateResultMode,
        navigation_policy: PageCommandNavigationPolicy,
        capture_policy: super::RendererPageStateCapturePolicy,
    },
    WaitLivePageSubresourceResponse {
        token: RendererPageToken,
        criteria: SubresourceResponseWaitCriteria,
        deadline: Instant,
        loader: ResourceRequestClient,
        capture_policy: super::RendererPageStateCapturePolicy,
    },
    WaitLivePageChildFrameLifecycle {
        token: RendererPageToken,
        deadline: Instant,
        capture_policy: super::RendererPageStateCapturePolicy,
    },
    ClaimLivePageTopLevelNavigationHandoff {
        token: RendererPageToken,
        handoff: RendererTopLevelNavigationHandoff,
    },
    LocationNavigationReady {
        token: RendererPageToken,
        key: LocationNavigationKey,
    },
    CompleteLocationNavigation {
        token: RendererPageToken,
        key: LocationNavigationKey,
        completion: LivePagePendingNavigationCompletion,
    },
    FollowLivePagePendingLocationNavigation {
        token: RendererPageToken,
        expected: Option<LocationNavigationKey>,
        stage: PageVmInitStage,
        follow_count: usize,
        completion: LivePagePendingNavigationCompletion,
    },
    ContinueLivePagePendingLocationNavigationPhaseOne {
        token: RendererPageToken,
        vm_creation_id: u64,
        follow_count: usize,
        completion: LivePagePendingNavigationCompletion,
    },
    ContinueLivePageNavigationPostParseLifecycle {
        token: RendererPageToken,
        document: RendererDocumentLifecycleIdentity,
        target_stage: PageVmInitStage,
        follow_count: usize,
        completion: LivePagePendingNavigationCompletion,
    },
}

impl RenderRuntimeTurn {
    fn reply_observer_cancelled(
        &self,
        reply_tx: Option<&oneshot::Sender<Result<RendererOwnerReply>>>,
    ) -> bool {
        if !reply_tx.is_some_and(oneshot::Sender::is_closed) {
            return false;
        }
        // An admitted browser policy update must finish even after its command
        // observer has gone away. The exact Page residence still gates dispatch.
        match self {
            // A published Page owns the fetch even if its command observer
            // goes away. An unpublished popup still belongs to its creator.
            Self::CompleteLocationNavigation { completion, .. } => {
                matches!(
                    completion,
                    LivePagePendingNavigationCompletion::CompletePageCreation { .. }
                )
            }
            #[cfg(feature = "devtools")]
            Self::RunDevToolsMainCommand { first_dispatch, .. } => {
                !first_dispatch.is_target_owned()
            }
            Self::RunLivePageCommand {
                command: RendererPageCommand::SetPermissionOverrides(_),
                ..
            } => false,
            _ => true,
        }
    }

    fn page_turn_should_yield_to_ready_command(&self) -> bool {
        !matches!(
            self,
            Self::DrainSharedWorkerServiceLane | Self::DrainServiceWorkerServiceLane
        )
    }

    /// Return the Page whose committed view this host-facing command needs.
    ///
    /// A same-Page cross-document navigation installs its replacement PageVm
    /// before publishing the matching `RendererPageState`. Commands must wait
    /// for that publication instead of running against the replacement VM and
    /// then trying to commit from the stale previous view.
    fn committed_page_view_command_token(&self) -> Option<RendererPageToken> {
        match self {
            #[cfg(feature = "devtools")]
            Self::RunDevToolsMainCommand { token, .. } => Some(*token),
            Self::RunLivePageCommand { token, .. }
            | Self::ContinueLivePageRuntimeCommandLifecycle { token, .. }
            | Self::WaitLivePageIdle { token, .. }
            | Self::WaitLivePageDomStable { token, .. }
            | Self::WaitLivePageSelector { token, .. }
            | Self::WaitLivePageScriptTruthy { token, .. }
            | Self::WaitLivePageRuntimeExpressionAwait { token, .. }
            | Self::WaitLivePageSubresourceResponse { token, .. }
            | Self::WaitLivePageChildFrameLifecycle { token, .. } => Some(*token),
            _ => None,
        }
    }

    /// Return the Page whose parked `PageActivity` waiters should be rechecked
    /// when this turn completes with `Reply` or `BackgroundComplete`.
    ///
    /// Ordinary Page scheduler turns (`RunPageTurn`) are handled separately on
    /// `PageTurnComplete` so spent wakes and retired-page exits do not wake
    /// waiters, and `RunOwnerMaintenance` housekeeping must never wake waiters.
    fn page_activity_wake_token(&self) -> Option<RendererPageToken> {
        match self {
            #[cfg(feature = "devtools")]
            Self::RunDevToolsMainCommand { token, .. } => Some(*token),
            Self::LocationNavigationReady { token, .. }
            | Self::CompleteLocationNavigation { token, .. }
            | Self::RunLivePageCommand { token, .. }
            | Self::ContinueLivePageRuntimeCommandLifecycle { token, .. }
            | Self::WaitLivePageIdle { token, .. }
            | Self::WaitLivePageDomStable { token, .. }
            | Self::WaitLivePageSelector { token, .. }
            | Self::WaitLivePageScriptTruthy { token, .. }
            | Self::WaitLivePageRuntimeExpressionAwait { token, .. }
            | Self::WaitLivePageSubresourceResponse { token, .. }
            | Self::WaitLivePageChildFrameLifecycle { token, .. }
            | Self::ClaimLivePageTopLevelNavigationHandoff { token, .. }
            | Self::FollowLivePagePendingLocationNavigation { token, .. }
            | Self::ContinueLivePagePendingLocationNavigationPhaseOne { token, .. }
            | Self::ContinueLivePageNavigationPostParseLifecycle { token, .. } => Some(*token),
            Self::ContinueAttachedPageCreationLifecycle { pending, .. } => Some(pending.token),
            Self::WaitLifecycleNavigation(wait) => Some(wait.token()),
            Self::FinishHtmlCreatePage { .. }
            | Self::DrainSharedWorkerServiceLane
            | Self::DrainServiceWorkerServiceLane
            | Self::RunPageTurn { .. }
            | Self::RunOwnerMaintenance { .. }
            | Self::ResumeLivePageDocumentLifecycleAfterReply { .. } => None,
            #[cfg(feature = "devtools")]
            Self::RunInspectorMainReceiver { .. } => None,
        }
    }

    fn committed_page_view_deadline(&self) -> Option<Instant> {
        match self {
            Self::WaitLivePageIdle { deadline, .. }
            | Self::WaitLivePageDomStable { deadline, .. }
            | Self::WaitLivePageSelector { deadline, .. }
            | Self::WaitLivePageScriptTruthy { deadline, .. }
            | Self::WaitLivePageRuntimeExpressionAwait { deadline, .. }
            | Self::WaitLivePageSubresourceResponse { deadline, .. }
            | Self::WaitLivePageChildFrameLifecycle { deadline, .. } => Some(*deadline),
            _ => None,
        }
    }

    fn is_page_creation_lifecycle_observer_for(&self, token: RendererPageToken) -> bool {
        match self {
            Self::ContinueAttachedPageCreationLifecycle { pending, .. } => pending.token == token,
            Self::WaitLifecycleNavigation(wait) => wait.token() == token,
            Self::ContinueLivePageNavigationPostParseLifecycle {
                token: observer_token,
                completion:
                    LivePagePendingNavigationCompletion::CompletePageCreation { .. }
                    | LivePagePendingNavigationCompletion::CompletePageReplacement { .. },
                ..
            } => *observer_token == token,
            _ => false,
        }
    }

    fn phase_one_vm_creation_id(&self) -> Option<u64> {
        match self {
            Self::ContinueLivePagePendingLocationNavigationPhaseOne { vm_creation_id, .. } => {
                Some(*vm_creation_id)
            }
            _ => None,
        }
    }

    fn is_phase_one_continuation_for(&self, token: RendererPageToken) -> bool {
        matches!(
            self,
            Self::ContinueLivePagePendingLocationNavigationPhaseOne {
                token: continuation_token,
                ..
            } if *continuation_token == token
        )
    }

    fn detach_navigation_command_observer(self) -> (Self, bool) {
        match self {
            Self::FollowLivePagePendingLocationNavigation {
                token,
                expected,
                stage,
                follow_count,
                completion,
            } => {
                let (completion, detached) = completion.detach_command_observer();
                (
                    Self::FollowLivePagePendingLocationNavigation {
                        token,
                        expected,
                        stage,
                        follow_count,
                        completion,
                    },
                    detached,
                )
            }
            Self::ContinueLivePagePendingLocationNavigationPhaseOne {
                token,
                vm_creation_id,
                follow_count,
                completion,
            } => {
                let (completion, detached) = completion.detach_command_observer();
                (
                    Self::ContinueLivePagePendingLocationNavigationPhaseOne {
                        token,
                        vm_creation_id,
                        follow_count,
                        completion,
                    },
                    detached,
                )
            }
            Self::ContinueLivePageNavigationPostParseLifecycle {
                token,
                document,
                target_stage,
                follow_count,
                completion,
            } => {
                let (completion, detached) = completion.detach_command_observer();
                (
                    Self::ContinueLivePageNavigationPostParseLifecycle {
                        token,
                        document,
                        target_stage,
                        follow_count,
                        completion,
                    },
                    detached,
                )
            }
            other => (other, false),
        }
    }
}

fn live_page_command_navigation_policy(
    command: &RendererPageCommand,
) -> PageCommandNavigationPolicy {
    // High-level Page evaluations adopt the destination document even when
    // they return a value serialized in the source document. CDP Runtime.evaluate
    // and input dispatch leave navigation to the browser's protocol pipeline.
    match command {
        RendererPageCommand::EvaluateExpressionByValue { .. }
        | RendererPageCommand::EvaluateExpressionAndFollowPendingNavigation { .. }
        | RendererPageCommand::EvaluateExpressionInExecutionContextAndFollowPendingNavigation {
            ..
        } => PageCommandNavigationPolicy::Follow,
        #[cfg(feature = "molio")]
        RendererPageCommand::NavigateViewport(..)
        | RendererPageCommand::OpenViewportResource { .. }
        | RendererPageCommand::TraverseViewportHistory(..) => PageCommandNavigationPolicy::Follow,
        _ => PageCommandNavigationPolicy::DoNotFollow,
    }
}

fn live_page_command_requires_materialized_child_realms(command: &RendererPageCommand) -> bool {
    match command {
        #[cfg(feature = "devtools")]
        RendererPageCommand::DevTools(RendererDevToolsPageCommand::Native(command)) => {
            live_page_command_requires_materialized_child_realms(&command.operation.command)
        }
        #[cfg(feature = "devtools")]
        RendererPageCommand::DevTools(RendererDevToolsPageCommand::Inspector(envelope)) => {
            envelope.requires_materialized_child_realms()
        }
        _ => false,
    }
}

const fn page_creation_navigation_reply_policy(
    dispatch: RendererTopLevelNavigationDispatch,
) -> NavigationReplyPolicy {
    match dispatch {
        RendererTopLevelNavigationDispatch::DelegateToBrowser => {
            NavigationReplyPolicy::ReturnWithPendingNavigation
        }
        RendererTopLevelNavigationDispatch::FollowInStandaloneAdapter => {
            NavigationReplyPolicy::FollowBeforeReply
        }
    }
}

fn renderer_page_command_timing_label(command: &RendererPageCommand) -> Option<&'static str> {
    command.cdp_nav_timing_label()
}

fn runtime_command_output_scope_owned_by_dispatch(
    scope_before_dispatch: Option<PageVmRuntimeCommandOutputScopeId>,
    scope_after_dispatch: Option<PageVmRuntimeCommandOutputScopeId>,
) -> Option<PageVmRuntimeCommandOutputScopeId> {
    scope_after_dispatch.filter(|scope_id| Some(*scope_id) != scope_before_dispatch)
}

fn owner_command_timing_label(command: &RendererOwnerCommand) -> Option<&'static str> {
    match command {
        RendererOwnerCommand::RunAsyncPageCommand { command, .. }
        | RendererOwnerCommand::RunProtocolPageCommand { command, .. } => {
            renderer_page_command_timing_label(command)
        }
        _ => None,
    }
}

impl From<Result<RendererOwnerReply>> for RenderRuntimeDispatchOutcome {
    fn from(value: Result<RendererOwnerReply>) -> Self {
        Self::Reply(Box::new(value))
    }
}

fn renderer_command_admission_page_token(
    command: &RendererOwnerCommand,
) -> Option<RendererPageToken> {
    match command {
        RendererOwnerCommand::RunAsyncPageCommand { token, .. }
        | RendererOwnerCommand::RunProtocolPageCommand { token, .. }
        | RendererOwnerCommand::WaitForIdle { token, .. }
        | RendererOwnerCommand::WaitForDomStable { token, .. } => Some(*token),
        _ => None,
    }
}

fn merge_command_admission_output_predecessor(
    mut result: Result<RendererOwnerReply>,
    predecessor: Option<RendererOutputFence>,
) -> Result<RendererOwnerReply> {
    if let (Some(predecessor), Ok(RendererOwnerReply::AsyncPageCommandRan(output))) =
        (predecessor, &mut result)
    {
        output.merge_renderer_output_predecessor(predecessor);
    }
    result
}

#[derive(Debug)]
pub(super) struct RendererOwnerState {
    pub(super) page_table: RendererPageTable,
    pub(super) local_executor: JsLocalExecutor,
    pub(super) next_page_id: Arc<AtomicU64>,
    pub(super) page_wake_tx: mpsc::UnboundedSender<RendererOwnerWake>,
    pub(super) render_runtime_admission: std::sync::OnceLock<RenderRuntimeHandle>,
    pub(super) runtime_handle: std::sync::OnceLock<super::page::RendererProducerShutdownHandle>,
    pub(super) inspector_io_wake_tx: mpsc::UnboundedSender<RendererInspectorIoOwnerWake>,
    pub(super) browser_context_runtime: RendererBrowserContextRuntime,
    pub(super) devtools_target_shutdown_registry:
        crate::devtools::target::RendererDevToolsTargetShutdownRegistry,
    pub(super) owner_local_host_id: RendererOwnerLocalHostId,
    layout_configuration: Mutex<Option<moli_page_types::LayoutConfiguration>>,
    context_shutdown_notify: tokio::sync::Notify,
    #[cfg(test)]
    command_dispatch_gate: Mutex<Option<RendererCommandDispatchGateForTesting>>,
    #[cfg(test)]
    phase_one_restore_gate: Mutex<Option<RendererCommandDispatchGateForTesting>>,
    #[cfg(test)]
    publish_next_command_output_before_settlement: std::sync::atomic::AtomicBool,
    #[cfg(debug_assertions)]
    pub(super) owner_local_thread_id: Mutex<Option<ThreadId>>,
}

#[cfg(test)]
#[derive(Debug)]
struct RendererCommandDispatchGateForTesting {
    entered_tx: crossbeam_channel::Sender<()>,
    release_rx: crossbeam_channel::Receiver<()>,
}

impl Drop for RendererOwnerState {
    fn drop(&mut self) {
        self.page_table
            .terminate_and_cancel_all_contexts(RendererPageContextCancelReason::ContextDropped);
    }
}

#[derive(Clone, Debug)]
pub struct RendererOwnerHandle {
    pub(super) state: Arc<RendererOwnerState>,
    render_runtime: RenderRuntimeHandle,
}

fn page_turn_trigger_log_label(trigger: PageTurnTrigger) -> &'static str {
    match trigger.producer_source() {
        Some(RendererOwnerWakeSource::SchedulerContinuation) => "scheduler-continuation",
        Some(RendererOwnerWakeSource::NetworkingTask) => "page-networking-task-wake",
        Some(RendererOwnerWakeSource::ParseTimeDocumentScriptWork) => {
            "parse-time-document-script-task-wake"
        }
        Some(RendererOwnerWakeSource::DomManipulationTask) => "dom-manipulation-task-wake",
        Some(RendererOwnerWakeSource::UserInteractionTask) => "user-interaction-task-wake",
        Some(RendererOwnerWakeSource::FileReadingTask) => "file-reading-task-wake",
        Some(RendererOwnerWakeSource::MiscPlatformApiTask) => "misc-platform-api-task-wake",
        Some(RendererOwnerWakeSource::IntersectionObserverTask) => {
            "intersection-observer-task-wake"
        }
        Some(RendererOwnerWakeSource::FontLoadingTask) => "font-loading-task-wake",
        Some(RendererOwnerWakeSource::NavigationAndTraversalTask) => {
            "navigation-and-traversal-task-wake"
        }
        Some(RendererOwnerWakeSource::DedicatedWorkerClientEvent) => {
            "dedicated-worker-client-event-wake"
        }
        Some(RendererOwnerWakeSource::SharedWorkerClientEvent) => "shared-worker-client-event-wake",
        Some(RendererOwnerWakeSource::ServiceWorkerInternalTask) => {
            "service-worker-internal-task-wake"
        }
        Some(RendererOwnerWakeSource::ServiceWorkerClientMessage) => {
            "service-worker-client-message-wake"
        }
        Some(RendererOwnerWakeSource::WebCryptoTask) => "webcrypto-task-wake",
        Some(RendererOwnerWakeSource::IndexedDbTask) => "indexed-db-task-wake",
        Some(RendererOwnerWakeSource::StorageTask) => "opfs-task-wake",
        Some(RendererOwnerWakeSource::InternalLoadingTask) => "internal-loading-task-wake",
        Some(RendererOwnerWakeSource::MainDocumentRuntimeTask) => "main-document-runtime-task-wake",
        Some(RendererOwnerWakeSource::ChildModuleDependencyFetchStart) => {
            "child-module-dependency-fetch-start-wake"
        }
        Some(RendererOwnerWakeSource::ChildModuleScriptTerminal) => {
            "child-module-script-terminal-wake"
        }
        Some(RendererOwnerWakeSource::ChildModulepreloadEventAction) => {
            "child-modulepreload-event-action-wake"
        }
        Some(RendererOwnerWakeSource::ChildFrameTask) => "child-frame-task-wake",
        Some(RendererOwnerWakeSource::V8ForegroundTask) => "v8-foreground-task-wake",
        Some(RendererOwnerWakeSource::ModuleReaction) => "module-reaction-wake",
        Some(RendererOwnerWakeSource::WindowMessageTask) => "window-message-task-wake",
        Some(RendererOwnerWakeSource::MessagePortDelivery) => "message-port-delivery-wake",
        Some(RendererOwnerWakeSource::RenderingUpdateTask) => "rendering-update-task-wake",
        Some(RendererOwnerWakeSource::MediaElementEventTask) => "media-element-event-task-wake",
        Some(RendererOwnerWakeSource::DynamicImportOwnerAction) => {
            "child-dynamic-import-owner-action-wake"
        }
        Some(RendererOwnerWakeSource::Runtime(
            RendererOwnerRuntimeActivitySource::SelectedTaskOutput,
        )) => "selected-task-output-wake",
        Some(RendererOwnerWakeSource::ModulepreloadStart) => "child-modulepreload-start-wake",
        Some(RendererOwnerWakeSource::Runtime(RendererOwnerRuntimeActivitySource::Timer)) => {
            "timer-wake"
        }
        Some(RendererOwnerWakeSource::Runtime(
            RendererOwnerRuntimeActivitySource::NavigationAndTraversal,
        )) => "navigation-and-traversal-output-wake",
        Some(RendererOwnerWakeSource::Runtime(
            RendererOwnerRuntimeActivitySource::RenderingUpdate,
        )) => "rendering-update-output-wake",
        Some(RendererOwnerWakeSource::Runtime(
            RendererOwnerRuntimeActivitySource::MediaElementEvent,
        )) => "media-element-event-output-wake",
        Some(RendererOwnerWakeSource::Runtime(
            RendererOwnerRuntimeActivitySource::DomManipulation,
        )) => "dom-manipulation-output-wake",
        Some(RendererOwnerWakeSource::Runtime(RendererOwnerRuntimeActivitySource::Networking)) => {
            "networking-output-wake"
        }
        Some(RendererOwnerWakeSource::Runtime(
            RendererOwnerRuntimeActivitySource::UserInteraction,
        )) => "user-interaction-output-wake",
        Some(RendererOwnerWakeSource::Runtime(RendererOwnerRuntimeActivitySource::FileReading)) => {
            "file-reading-output-wake"
        }
        Some(RendererOwnerWakeSource::Runtime(
            RendererOwnerRuntimeActivitySource::MiscPlatformApi,
        )) => "misc-platform-api-output-wake",
        Some(RendererOwnerWakeSource::Runtime(
            RendererOwnerRuntimeActivitySource::IntersectionObserver,
        )) => "intersection-observer-output-wake",
        Some(RendererOwnerWakeSource::Runtime(
            RendererOwnerRuntimeActivitySource::WindowMessage,
        )) => "window-message-wake",
        Some(RendererOwnerWakeSource::Runtime(RendererOwnerRuntimeActivitySource::IndexedDb)) => {
            "indexed-db-wake"
        }
        Some(RendererOwnerWakeSource::Runtime(
            RendererOwnerRuntimeActivitySource::InternalLoading,
        )) => "internal-loading-wake",
        Some(RendererOwnerWakeSource::Runtime(
            RendererOwnerRuntimeActivitySource::DocumentReplacement,
        )) => "document-replacement-wake",
        Some(RendererOwnerWakeSource::Runtime(
            RendererOwnerRuntimeActivitySource::ModuleReaction,
        )) => "module-reaction-wake",
        Some(RendererOwnerWakeSource::Runtime(
            RendererOwnerRuntimeActivitySource::V8ForegroundTask,
        )) => "v8-foreground-task-wake",
        Some(RendererOwnerWakeSource::Runtime(
            RendererOwnerRuntimeActivitySource::DocumentLifecycleTurn,
        )) => "document-lifecycle-turn-wake",
        Some(RendererOwnerWakeSource::Runtime(
            RendererOwnerRuntimeActivitySource::ChildRealmMaterialization,
        )) => "child-realm-materialization-wake",
        None => "deadline",
    }
}

fn loader_for_new_document(
    loader: &ResourceRequestClient,
    extra_http_headers: &moli_fetch::RequestHeaders,
    network_offline: bool,
    blocked_url_patterns: &[String],
) -> ResourceRequestClient {
    // The NavigationEngine already supplies a target-owned loader. A new
    // Document isolates mutable request policy while retaining that stable
    // target's renderer memory-cache partition across navigation.
    let document_loader = loader.fork_with_isolated_document_network_policy();
    document_loader.set_extra_http_headers(extra_http_headers);
    document_loader.set_network_offline(network_offline);
    document_loader.set_blocked_url_patterns(blocked_url_patterns);
    document_loader
}

impl RendererOwnerHandle {}

async fn sleep_until_or_forever(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
        None => std::future::pending::<()>().await,
    }
}

use super::earliest_deadline;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::owner_maintenance::RendererPageOwnerMaintenanceResidence;

    #[test]
    fn live_page_wait_deadline_does_not_convert_huge_timeout_to_now() {
        let before = Instant::now();
        let result = checked_live_page_wait_deadline(before, u64::MAX, "selector");

        match result {
            Ok(deadline) => assert!(
                deadline > before,
                "huge timeout must not become an already-expired deadline"
            ),
            Err(error) => assert_eq!(error.to_string(), "selector timeout is too large"),
        }
    }

    #[test]
    fn live_page_wait_deadline_accepts_regular_timeout() {
        let now = Instant::now();
        let deadline = checked_live_page_wait_deadline(now, 1, "selector")
            .expect("small timeout should fit in Instant range");

        assert!(deadline > now);
        assert_eq!(
            deadline.duration_since(now),
            std::time::Duration::from_millis(1)
        );
    }

    #[test]
    fn shared_worker_service_lane_turn_does_not_yield_to_ready_commands() {
        assert!(
            !RenderRuntimeTurn::DrainSharedWorkerServiceLane
                .page_turn_should_yield_to_ready_command(),
            "SharedWorker load completions can make page commands ready, so the service lane must not be starved by command polling"
        );
    }

    #[test]
    fn page_turn_allows_one_ready_command_overtake() {
        let turn = RenderRuntimeTurn::RunPageTurn {
            token: RendererPageToken::new_for_testing(PageId::new_for_testing(7)),
        };

        assert!(
            turn.page_turn_should_yield_to_ready_command(),
            "ordinary detached page activity should still let ready commands run between turns"
        );
    }

    #[test]
    fn selected_parser_admission_precedes_an_ordinary_same_page_turn() {
        let parser_token = RendererPageToken::new_for_testing(PageId::new_for_testing(8));
        let unrelated_token = RendererPageToken::new_for_testing(PageId::new_for_testing(9));
        let mut pending = RenderRuntimePendingTurnQueue::default();
        pending.push_back(RenderRuntimePendingTurn {
            reply_tx: None,
            turn: RenderRuntimeTurn::RunPageTurn {
                token: parser_token,
            },
            allow_command_overtake: true,
            command_admission_output_predecessor: None,
        });
        pending.push_back(RenderRuntimePendingTurn {
            reply_tx: None,
            turn: RenderRuntimeTurn::RunPageTurn {
                token: unrelated_token,
            },
            allow_command_overtake: true,
            command_admission_output_predecessor: None,
        });
        pending.push_back(RenderRuntimePendingTurn {
            reply_tx: None,
            turn: RenderRuntimeTurn::ContinueLivePagePendingLocationNavigationPhaseOne {
                token: parser_token,
                vm_creation_id: 1,
                follow_count: 0,
                completion: LivePagePendingNavigationCompletion::Background,
            },
            allow_command_overtake: true,
            command_admission_output_predecessor: None,
        });

        assert!(pending.promote_phase_one_parser_continuation(parser_token));
        let promoted = pending
            .pop_front()
            .expect("admitted parser must retain its logical driver");
        assert!(promoted.turn.is_phase_one_continuation_for(parser_token));
        assert!(
            !promoted.allow_command_overtake,
            "no command or unrelated Page turn may split a selected parser task from its phase-one consumer"
        );
        assert_eq!(
            pending
                .pop_front()
                .and_then(|pending| pending.page_owner_token()),
            Some(parser_token),
            "ordinary Networking work for the same Page must remain behind the admitted parser driver"
        );
        assert_eq!(
            pending
                .pop_front()
                .and_then(|pending| pending.page_owner_token()),
            Some(unrelated_token)
        );
    }

    #[test]
    fn replacement_view_waiter_ignores_generic_activity_and_wrong_document_settlement() {
        let condition = RenderRuntimeParkCondition::ReplacementDocumentViewSettlement {
            expected_vm_creation_id: 41,
        };

        assert!(!condition.admits_page_activity());
        assert!(!condition.admits_replacement_view_settlement(40));
        assert!(condition.admits_replacement_view_settlement(41));
        assert!(RenderRuntimeParkCondition::PageActivity.admits_page_activity());
    }

    #[test]
    fn navigation_ready_requires_the_page_document_and_request() {
        let page = PageId::new_for_testing(1);
        let token = RendererPageToken::new_for_testing(page);
        let document = RendererDocumentLifecycleJournalHandle::new_initial(page).identity();
        let key = LocationNavigationKey {
            document,
            handoff: RendererTopLevelNavigationHandoff::new(1),
        };
        let condition = RenderRuntimeParkCondition::LocationNavigation { key };
        let mut parked = VecDeque::from([RenderRuntimeParkedTurn {
            reply_tx: None,
            turn: RenderRuntimeTurn::CompleteLocationNavigation {
                token,
                key,
                completion: LivePagePendingNavigationCompletion::Background,
            },
            wake_token: token,
            ready_at: None,
            condition,
            command_admission_output_predecessor: None,
        }]);
        assert!(!condition.admits_page_activity());
        let other = RendererPageToken::new_for_testing(PageId::new_for_testing(2));
        assert!(take_matching_parked_turn(&mut parked, other, condition).is_none());
        for stale in [
            LocationNavigationKey {
                handoff: RendererTopLevelNavigationHandoff::new(2),
                ..key
            },
            LocationNavigationKey {
                document: RendererDocumentLifecycleIdentity {
                    document: document.document.successor_for_testing(),
                    ..document
                },
                ..key
            },
        ] {
            assert!(
                take_matching_parked_turn(
                    &mut parked,
                    token,
                    RenderRuntimeParkCondition::LocationNavigation { key: stale },
                )
                .is_none()
            );
        }
        assert!(take_matching_parked_turn(&mut parked, token, condition).is_some());
        assert!(take_matching_parked_turn(&mut parked, token, condition).is_none());
    }

    #[tokio::test]
    async fn navigation_wait_deadline_releases_only_the_observer() {
        let page = PageId::new_for_testing(1);
        let token = RendererPageToken::new_for_testing(page);
        let key = LocationNavigationKey {
            document: RendererDocumentLifecycleJournalHandle::new_initial(page).identity(),
            handoff: RendererTopLevelNavigationHandoff::new(1),
        };
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        let now = Instant::now();
        let deadline = now + std::time::Duration::from_secs(5);
        for completion in [
            LivePagePendingNavigationCompletion::ContinueIdle {
                state: PageVmIdleWaitState::default(),
                deadline,
                loader: loader.clone(),
            },
            LivePagePendingNavigationCompletion::ContinueDomStable {
                deadline,
                loader: loader.clone(),
            },
            LivePagePendingNavigationCompletion::ContinueSubresourceResponse {
                criteria: Default::default(),
                deadline,
                loader: loader.clone(),
                capture_policy: RendererPageStateCapturePolicy::FullReport,
            },
        ] {
            let (tx, mut rx) = oneshot::channel();
            let mut parked = RenderRuntimeParkedTurn {
                reply_tx: Some(tx),
                turn: RenderRuntimeTurn::CompleteLocationNavigation {
                    token,
                    key,
                    completion,
                },
                wake_token: token,
                ready_at: None,
                condition: RenderRuntimeParkCondition::LocationNavigation { key },
                command_admission_output_predecessor: None,
            };
            parked.release_navigation_observer(now);
            assert_eq!(parked.observer_deadline(), Some(deadline));
            assert!(matches!(
                rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
            parked.release_navigation_observer(deadline);
            assert!(rx.try_recv().unwrap().is_err());
            assert_eq!(parked.observer_deadline(), None);
            assert!(matches!(
                parked.turn,
                RenderRuntimeTurn::CompleteLocationNavigation {
                    completion: LivePagePendingNavigationCompletion::Background,
                    ..
                }
            ));
        }
    }

    #[test]
    fn runtime_evaluate_ready_takes_only_the_exact_parked_call() {
        use crate::resource_owner::ResourceOwnerId;

        let token = RendererPageToken::new_for_testing(PageId::new_for_testing(1));
        let other_page = RendererPageToken::new_for_testing(PageId::new_for_testing(2));
        let owner = ResourceOwnerId::new();
        let expected = PendingRuntimeEvaluateCall::new(owner, 1);
        let condition = RenderRuntimeParkCondition::RuntimeEvaluate {
            pending_call: expected,
        };
        let mut parked = VecDeque::from(
            [
                (token, RenderRuntimeParkCondition::PageActivity),
                (other_page, condition),
                (
                    token,
                    RenderRuntimeParkCondition::RuntimeEvaluate {
                        pending_call: PendingRuntimeEvaluateCall::new(ResourceOwnerId::new(), 1),
                    },
                ),
                (
                    token,
                    RenderRuntimeParkCondition::RuntimeEvaluate {
                        pending_call: PendingRuntimeEvaluateCall::new(owner, 2),
                    },
                ),
                (token, condition),
            ]
            .map(|(wake_token, condition)| RenderRuntimeParkedTurn {
                reply_tx: None,
                turn: RenderRuntimeTurn::RunPageTurn { token: wake_token },
                wake_token,
                ready_at: None,
                condition,
                command_admission_output_predecessor: None,
            }),
        );

        assert!(!condition.admits_page_activity());
        assert_eq!(
            take_matching_parked_turn(&mut parked, token, condition)
                .unwrap()
                .condition,
            condition
        );
        assert_eq!(parked.len(), 4);
        assert!(take_matching_parked_turn(&mut parked, token, condition).is_none());
    }

    #[test]
    fn owner_maintenance_turn_has_a_bounded_pending_lane() {
        let now = Instant::now();
        let token = RendererPageToken::new_for_testing(PageId::new_for_testing(9));
        let mut residence = RendererPageOwnerMaintenanceResidence::new(now);
        let deadline = residence
            .indexed_deadline()
            .expect("maintenance residence should publish a deadline");
        let task = residence
            .claim_if_due(token, deadline)
            .expect("maintenance deadline should be claimable");
        let mut pending = RenderRuntimePendingTurnQueue::default();

        pending.push_back(RenderRuntimePendingTurn {
            reply_tx: None,
            turn: RenderRuntimeTurn::RunOwnerMaintenance { task },
            allow_command_overtake: true,
            command_admission_output_predecessor: None,
        });

        assert!(pending.has_owner_maintenance_turn());
        let turn = pending
            .pop_front()
            .expect("maintenance lane should retain its admitted turn");
        assert!(turn.is_owner_maintenance_turn());
        assert!(
            turn.turn.page_turn_should_yield_to_ready_command(),
            "housekeeping may let one ready command overtake before it runs"
        );
        assert!(!pending.has_owner_maintenance_turn());
    }

    #[test]
    fn input_goes_before_waiting_turns_and_keeps_their_order() {
        let now = Instant::now();
        let token = RendererPageToken::new_for_testing(PageId::new_for_testing(9));
        let pending_turn = |turn, allow_command_overtake| RenderRuntimePendingTurn {
            reply_tx: None,
            turn,
            allow_command_overtake,
            command_admission_output_predecessor: None,
        };

        for first_turn in 0..4 {
            let task = RendererPageOwnerMaintenanceResidence::new(now)
                .claim_if_due(token, now)
                .expect("maintenance deadline should be claimable");
            let mut waiting = [
                pending_turn(RenderRuntimeTurn::RunPageTurn { token }, true),
                pending_turn(RenderRuntimeTurn::RunOwnerMaintenance { task }, true),
                pending_turn(RenderRuntimeTurn::DrainSharedWorkerServiceLane, false),
                pending_turn(RenderRuntimeTurn::DrainServiceWorkerServiceLane, false),
            ];
            waiting.rotate_left(first_turn);
            let waiting_kinds = waiting
                .each_ref()
                .map(|pending| std::mem::discriminant(&pending.turn));

            let mut pending = RenderRuntimePendingTurnQueue::default();
            for turn in waiting {
                pending.push_back(turn);
            }
            assert!(pending.can_all_wait_for_input());

            let input = test_live_page_command_turn(token);
            let input_kind = std::mem::discriminant(&input);
            pending.push_back(pending_turn(input, true));
            assert!(
                !pending.can_all_wait_for_input(),
                "a command that arrived earlier stays first"
            );
            pending.move_added_turns_to_front(waiting_kinds.len());

            let kinds = std::iter::from_fn(|| pending.pop_front())
                .map(|pending| std::mem::discriminant(&pending.turn))
                .collect::<Vec<_>>();
            assert_eq!(kinds[0], input_kind);
            assert_eq!(kinds[1..], waiting_kinds);
        }
    }

    #[test]
    fn runtime_command_lifecycle_scope_is_owned_only_by_its_creating_dispatch() {
        let existing = PageVmRuntimeCommandOutputScopeId(11);
        let created = PageVmRuntimeCommandOutputScopeId(12);

        assert_eq!(
            runtime_command_output_scope_owned_by_dispatch(None, Some(created)),
            Some(created)
        );
        assert_eq!(
            runtime_command_output_scope_owned_by_dispatch(Some(existing), Some(existing)),
            None,
            "an unrelated page command must not inherit an existing Runtime lifecycle scope"
        );
        assert_eq!(
            runtime_command_output_scope_owned_by_dispatch(Some(existing), Some(created)),
            Some(created),
            "a newly installed scope must remain attributable to the dispatch that replaced it"
        );
    }

    fn test_live_page_command_turn(token: RendererPageToken) -> RenderRuntimeTurn {
        RenderRuntimeTurn::RunLivePageCommand {
            token,
            command: RendererPageCommand::EvaluateExpression {
                expression: String::new(),
                await_promise: false,
            },
            capture_policy: super::RendererPageStateCapturePolicy::FullReport,
        }
    }

    fn test_pending_navigation_turn(token: RendererPageToken) -> RenderRuntimeTurn {
        RenderRuntimeTurn::FollowLivePagePendingLocationNavigation {
            token,
            expected: None,
            stage: PageVmInitStage::Load,
            follow_count: 0,
            completion: LivePagePendingNavigationCompletion::Background,
        }
    }

    fn test_phase_one_continuation_turn(token: RendererPageToken) -> RenderRuntimeTurn {
        RenderRuntimeTurn::ContinueLivePagePendingLocationNavigationPhaseOne {
            token,
            vm_creation_id: 1,
            follow_count: 0,
            completion: LivePagePendingNavigationCompletion::Background,
        }
    }

    #[test]
    fn page_activity_wake_token_covers_commands_and_navigations() {
        let now = Instant::now();
        let token = RendererPageToken::new_for_testing(PageId::new_for_testing(12));
        let mut residence = RendererPageOwnerMaintenanceResidence::new(now);
        let deadline = residence
            .indexed_deadline()
            .expect("maintenance residence should publish a deadline");
        let task = residence
            .claim_if_due(token, deadline)
            .expect("maintenance deadline should be claimable");

        assert_eq!(
            test_live_page_command_turn(token).page_activity_wake_token(),
            Some(token)
        );
        assert_eq!(
            test_pending_navigation_turn(token).page_activity_wake_token(),
            Some(token)
        );
        assert_eq!(
            test_phase_one_continuation_turn(token).page_activity_wake_token(),
            Some(token)
        );
        assert_eq!(
            RenderRuntimeTurn::RunPageTurn { token }.page_activity_wake_token(),
            None
        );
        assert_eq!(
            RenderRuntimeTurn::RunOwnerMaintenance { task }.page_activity_wake_token(),
            None
        );
        assert_eq!(
            RenderRuntimeTurn::DrainSharedWorkerServiceLane.page_activity_wake_token(),
            None
        );
        assert_eq!(
            RenderRuntimeTurn::DrainServiceWorkerServiceLane.page_activity_wake_token(),
            None
        );
    }

    #[test]
    fn drain_parked_page_activity_turns_wakes_only_eligible_waiters() {
        let token_a = RendererPageToken::new_for_testing(PageId::new_for_testing(21));
        let token_b = RendererPageToken::new_for_testing(PageId::new_for_testing(22));
        let (closed_tx, closed_rx) = oneshot::channel();
        drop(closed_rx);
        let (open_tx, _open_rx) = oneshot::channel();
        let mut parked_turns = VecDeque::from([
            RenderRuntimeParkedTurn {
                reply_tx: Some(open_tx),
                turn: test_live_page_command_turn(token_a),
                wake_token: token_a,
                ready_at: None,
                condition: RenderRuntimeParkCondition::PageActivity,
                command_admission_output_predecessor: None,
            },
            RenderRuntimeParkedTurn {
                reply_tx: None,
                turn: test_live_page_command_turn(token_b),
                wake_token: token_b,
                ready_at: None,
                condition: RenderRuntimeParkCondition::PageActivity,
                command_admission_output_predecessor: None,
            },
            RenderRuntimeParkedTurn {
                reply_tx: None,
                turn: test_live_page_command_turn(token_a),
                wake_token: token_a,
                ready_at: None,
                condition: RenderRuntimeParkCondition::ReplacementDocumentViewSettlement {
                    expected_vm_creation_id: 9,
                },
                command_admission_output_predecessor: None,
            },
            RenderRuntimeParkedTurn {
                reply_tx: Some(closed_tx),
                turn: test_live_page_command_turn(token_b),
                wake_token: token_b,
                ready_at: None,
                condition: RenderRuntimeParkCondition::PageActivity,
                command_admission_output_predecessor: None,
            },
        ]);

        let mut woken = Vec::new();
        scheduler::drain_parked_page_activity_turns(token_a, &mut parked_turns, |turn| {
            woken.push((
                turn.wake_token,
                turn.reply_tx.as_ref().is_some_and(|tx| tx.is_closed()),
            ));
        });

        assert_eq!(woken, vec![(token_a, false), (token_b, true)]);
        assert_eq!(parked_turns.len(), 2);
        assert_eq!(parked_turns[0].wake_token, token_b);
        assert_eq!(
            parked_turns[1].condition,
            RenderRuntimeParkCondition::ReplacementDocumentViewSettlement {
                expected_vm_creation_id: 9,
            }
        );
    }

    #[test]
    fn drain_parked_page_activity_turns_respects_committed_document_parser_barriers() {
        let token = RendererPageToken::new_for_testing(PageId::new_for_testing(31));

        // While the committed-Document parser response barrier is blocked,
        // neither commands nor non-command PageActivity waiters may wake.
        let mut blocked_parked = VecDeque::from([
            RenderRuntimeParkedTurn {
                reply_tx: None,
                turn: test_phase_one_continuation_turn(token),
                wake_token: token,
                ready_at: None,
                condition: RenderRuntimeParkCondition::CommittedDocumentParserContinuation {
                    parser_unblocked: false,
                },
                command_admission_output_predecessor: None,
            },
            RenderRuntimeParkedTurn {
                reply_tx: None,
                turn: test_live_page_command_turn(token),
                wake_token: token,
                ready_at: None,
                condition: RenderRuntimeParkCondition::PageActivity,
                command_admission_output_predecessor: None,
            },
            RenderRuntimeParkedTurn {
                reply_tx: None,
                turn: test_pending_navigation_turn(token),
                wake_token: token,
                ready_at: None,
                condition: RenderRuntimeParkCondition::PageActivity,
                command_admission_output_predecessor: None,
            },
        ]);
        let mut blocked_woken = 0usize;
        scheduler::drain_parked_page_activity_turns(token, &mut blocked_parked, |_| {
            blocked_woken += 1;
        });
        assert_eq!(blocked_woken, 0);
        assert_eq!(blocked_parked.len(), 3);

        // Once parser_unblocked is true, committed-view commands stay parked
        // so they do not wake only to bounce back behind the parser
        // continuation, while non-command PageActivity turns still wake.
        let mut unblocked_parked = VecDeque::from([
            RenderRuntimeParkedTurn {
                reply_tx: None,
                turn: test_phase_one_continuation_turn(token),
                wake_token: token,
                ready_at: None,
                condition: RenderRuntimeParkCondition::CommittedDocumentParserContinuation {
                    parser_unblocked: true,
                },
                command_admission_output_predecessor: None,
            },
            RenderRuntimeParkedTurn {
                reply_tx: None,
                turn: test_live_page_command_turn(token),
                wake_token: token,
                ready_at: None,
                condition: RenderRuntimeParkCondition::PageActivity,
                command_admission_output_predecessor: None,
            },
            RenderRuntimeParkedTurn {
                reply_tx: None,
                turn: test_pending_navigation_turn(token),
                wake_token: token,
                ready_at: None,
                condition: RenderRuntimeParkCondition::PageActivity,
                command_admission_output_predecessor: None,
            },
        ]);
        let mut unblocked_woken = Vec::new();
        scheduler::drain_parked_page_activity_turns(token, &mut unblocked_parked, |turn| {
            unblocked_woken.push(turn.turn.committed_page_view_command_token().is_some());
        });
        assert_eq!(unblocked_woken, vec![false]);
        assert_eq!(unblocked_parked.len(), 2);
        assert!(
            unblocked_parked[1]
                .turn
                .committed_page_view_command_token()
                .is_some()
        );
    }
}
