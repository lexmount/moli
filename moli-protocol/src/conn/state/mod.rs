mod attachment_identity;
mod bounds;
mod browser_context;
mod browser_identity;
mod dedicated_worker_target;
mod devtools_renderer_channel;
mod devtools_session;
mod document;
mod emulation;
mod fetch;
mod identity;
mod inspector;
mod javascript_dialog;
mod navigation;
mod navigation_outcome;
mod page_residence_token;
mod page_resource;
mod page_slot;
mod page_target_host;
mod pending_renderer_command;
mod profiler;
mod runtime_slot;
mod service_worker_lifetime;
mod service_worker_target;
mod session;
mod session_storage;
mod shared_worker_attachment;
mod shared_worker_target;
mod target_state;
#[cfg(test)]
mod tests;
mod worker_console;

// Re-export everything so `use super::state::*` paths continue to work.

pub(crate) use attachment_identity::{NavigationRequestId, TargetPageAttachmentId};
pub(crate) use browser_identity::BaseBrowserIdentityOverrideState;
pub use identity::DevToolsDocumentResidenceIdentity;
pub use identity::TargetPageResidenceIdentity as DevToolsPageResidenceIdentity;
pub use identity::URL_BASE;
pub use identity::WebDriverNodeReference;
pub(crate) use identity::{
    RendererPageResidenceIdentity, TargetPageProtocolAttachmentIdentity,
    TargetPageResidenceIdentity, TargetRootDocumentProtocolAttachmentIdentity,
};

pub(crate) use document::{
    TargetDocumentSecurityContext, TargetDocumentState, TargetInitialEmptyDocumentCreator,
};

pub(crate) use devtools_renderer_channel::{
    CommittedRendererAgentAttachment, DevToolsRendererChannelError,
    PreparedRendererAgentAttachment, RendererAgentAttachment,
};

pub(crate) use dedicated_worker_target::{
    DedicatedWorkerMainScriptOutcome, DedicatedWorkerMainScriptSnapshot, DedicatedWorkerTargetState,
};
pub(crate) use devtools_session::{
    DevToolsBrowserIdentityOverride, DevToolsConsoleOutputSessionState,
    DevToolsEmulationSessionState, DevToolsLogViolationThreshold, DevToolsNetworkSessionState,
    DevToolsSessionLifecycle, DevToolsSessionState, PreparedRendererCallReplacements,
    SessionRendererCallReplay, SessionRendererCallTermination,
};
pub(crate) use page_residence_token::{TargetPageResidenceObservation, TargetPageResidenceToken};

pub use bounds::BrowserWindowBounds;

pub(crate) use page_resource::MainDocumentResourceSnapshot;
#[cfg(test)]
pub(crate) use page_slot::TargetPageSlot;
pub(crate) use page_slot::{
    BackgroundNavigationClaimError, CommittedRendererDocumentBinding, DocumentNavigationToken,
    InitialAuxiliaryNavigation, InitialDocumentPageBuildWaiter, LoadPublicationState,
    PendingInitialNavigation, RendererDocumentLifecycleWaiterId, TargetPageAbsenceReason,
};
pub use page_slot::{DocumentStartScript, IsolatedWorldDefinition, RuntimeBindingDefinition};

pub(crate) use runtime_slot::{FinishedRendererDocumentNavigation, TargetRuntimeSlot};

pub use fetch::TargetFetchConfig;
pub(crate) use fetch::{
    DrainedFetchRequests, TargetFetchAuthRequiredSession, TargetFetchOwner,
    TargetFetchResponseStageSession, TargetFetchSubresourceInterceptionSnapshot,
};

pub(crate) use inspector::InspectorCommandDispatch;
pub(crate) use javascript_dialog::{
    TargetJavaScriptDialog, TargetJavaScriptDialogScope, TargetJavaScriptDialogScopeObserver,
    TargetJavaScriptDialogState, TargetPreparedJavaScriptDialog,
    TargetPreparedJavaScriptDialogRoute,
};
pub(crate) use moli_protocol_cdp_defs::actions::ProfilerAction;
pub(crate) use pending_renderer_command::{
    DuplicatePendingRendererCommand, PendingRendererCommandKey, PreparedRendererCallDispatch,
    PreparedRendererCallTermination, RegisterRendererCallError, RendererCommandCorrelation,
    RendererCommandDescriptor, RendererCommandReplay,
};
pub(crate) use profiler::ProfilerInspectorCommand;
pub(crate) use service_worker_lifetime::{
    TargetServiceWorkerProtocolAttachmentIdentity, TargetServiceWorkerProtocolAttachmentRetirement,
    TargetServiceWorkerRunIdentity, TargetServiceWorkerRunRetirement,
    TargetServiceWorkerRuntimeAttachmentIdentity, TargetServiceWorkerVersionIdentity,
    TargetServiceWorkerVersionRetirement,
};
pub(crate) use service_worker_target::{
    ServiceWorkerRuntimeExceptionSnapshot, ServiceWorkerTargetState,
};
#[cfg(test)]
pub(crate) use session::TargetPerformanceSessionState;
pub(crate) use session::{
    EffectiveTargetPolicy, PageScreencastConfig, PageScreencastFormat, PerformanceTimeDomain,
    TargetNetworkPolicyState, TargetPageSessionState, TargetRuntimeSessionState,
};
pub(crate) use session_storage::TargetSessionStorageNamespace;
pub(crate) use shared_worker_attachment::{
    TargetSharedWorkerProtocolAttachmentIdentity, TargetSharedWorkerProtocolAttachmentRetirement,
};
pub(crate) use shared_worker_target::SharedWorkerTargetState;

pub use browser_context::BrowserContext;
pub(crate) use browser_context::{
    BrowserContextPageStorageHandles, BrowserContextResourceStorageHandles,
    BrowserContextStoragePartitionHandles, SiteDataClearOptions,
};

pub(crate) use navigation::NavigationBrowsingContextGroup;
pub use navigation::{PageNavigationHistoryEntry, PendingNavigationHistoryUpdate};

pub(crate) use emulation::{
    EffectiveTargetEmulationState, EffectiveTargetEmulationStateDelta, EmulatedNetworkConditions,
    EmulatedViewportSurface,
};
pub use emulation::{
    EmulatedDeviceMetrics, EmulatedGeolocationOverride, EmulatedGeolocationOverrideState,
    EmulatedMediaOverrides,
};
pub use page_target_host::PageTargetHost;
pub(crate) use page_target_host::PageTargetHostIdentity;
pub(crate) use target_state::{
    PendingBidiChannelListener, PendingInspectorAwait, TargetDocumentStartScripts,
    TargetWindowSurfaceState,
};

pub(crate) use navigation_outcome::{CompletedDownloadBody, CompletedDownloadBodyArtifact};
pub use navigation_outcome::{
    DownloadNavigation, LoadedNavigation, NavigationDispatchState, NavigationLoadOutcome,
    NavigationRequestLoadPolicy, NoContentNavigation, TargetInfo,
};
pub(crate) use navigation_outcome::{
    NETWORK_ERROR_PAGE_URL, NavigationReplyTarget, NavigationResultProjection,
    NavigationSourceDocumentSecurityContext, NavigationTargetOwner, NetworkErrorPageNavigation,
    RendererMainDocumentCommitSeed,
};
