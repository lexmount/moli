use crate::worker::WorkerScriptResource;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

use url::Url;

use crate::{
    runtime::RendererServiceWorkerRunIdentity,
    worker::{WorkerBootstrapFailure, WorkerScriptKind},
};

use super::{
    events::{
        ServiceWorkerFetchEvent, ServiceWorkerLifecycleEvent, ServiceWorkerMessageEvent,
        ServiceWorkerNotificationEvent, ServiceWorkerPeriodicSyncEvent, ServiceWorkerPushEvent,
        ServiceWorkerSyncEvent,
    },
    host::SharedRendererServiceWorkerHost,
    ids::{ServiceWorkerEventId, ServiceWorkerRegistrationId, ServiceWorkerVersionId},
    jobs::ServiceWorkerVersionLaunchConfig,
    run_owner::ServiceWorkerRunOwner,
};

#[derive(Clone, Debug)]
pub(super) struct ServiceWorkerIdleTimeout {
    pub(super) owner: ServiceWorkerRunOwner,
    pub(super) token: ServiceWorkerIdleTimeoutToken,
}

#[derive(Clone, Debug)]
pub(super) struct ServiceWorkerIdleTimeoutToken(Arc<()>);

impl ServiceWorkerIdleTimeoutToken {
    pub(super) fn fresh() -> Self {
        Self(Arc::new(()))
    }
}

impl PartialEq for ServiceWorkerIdleTimeoutToken {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ServiceWorkerIdleTimeoutToken {}

#[derive(Debug)]
pub(super) struct ServiceWorkerVersion {
    pub(super) router_rules: Vec<super::static_router::RouterRule>,
    pub(super) id: ServiceWorkerVersionId,
    pub(super) registration_id: ServiceWorkerRegistrationId,
    pub(super) script_url: Url,
    pub(super) final_script_url: Option<Url>,
    pub(super) main_script_resource: Option<WorkerScriptResource>,
    pub(super) imported_script_resources: BTreeMap<String, WorkerScriptResource>,
    pub(super) allow_identical_script_update: bool,
    pub(super) should_pause_on_start_for_devtools: bool,
    pub(super) script_kind: WorkerScriptKind,
    pub(super) fetch_handler_existence: ServiceWorkerFetchHandlerExistence,
    pub(super) fetch_handler_type: ServiceWorkerFetchHandlerType,
    pub(super) launch_config: ServiceWorkerVersionLaunchConfig,
    pub(super) lifecycle_state: ServiceWorkerVersionLifecycleState,
    pub(super) running_state: ServiceWorkerVersionRunningState,
    /// Events waiting for worker bootstrap or for activate to finish.
    pub(super) pending_start_events: VecDeque<ServiceWorkerPendingStartEvent>,
    pub(super) pending_activation_fetch_events: VecDeque<ServiceWorkerFetchEvent>,
    pub(super) in_flight_event_count: usize,
    // A submitted lifecycle write outlives the worker run that dispatched the event.
    pub(super) pending_commit: Option<ServiceWorkerEventId>,
    pub(super) run: RendererServiceWorkerRunIdentity,
    pub(super) idle_timeout_token: Option<ServiceWorkerIdleTimeoutToken>,
    pub(super) skip_waiting_requested: bool,
    pub(super) last_start_error: Option<String>,
}

impl ServiceWorkerVersion {
    pub(super) fn new(
        registration_id: ServiceWorkerRegistrationId,
        owner: ServiceWorkerRunOwner,
        script_url: Url,
        script_kind: WorkerScriptKind,
        launch_config: ServiceWorkerVersionLaunchConfig,
        lifecycle_state: ServiceWorkerVersionLifecycleState,
    ) -> Self {
        let (id, run) = owner.into_parts();
        Self {
            id,
            registration_id,
            script_url,
            final_script_url: None,
            main_script_resource: None,
            imported_script_resources: BTreeMap::new(),
            router_rules: Vec::new(),
            allow_identical_script_update: true,
            should_pause_on_start_for_devtools: false,
            script_kind,
            fetch_handler_existence: ServiceWorkerFetchHandlerExistence::Unknown,
            fetch_handler_type: ServiceWorkerFetchHandlerType::NoHandler,
            launch_config,
            lifecycle_state,
            running_state: ServiceWorkerVersionRunningState::Stopped,
            pending_start_events: VecDeque::new(),
            pending_activation_fetch_events: VecDeque::new(),
            in_flight_event_count: 0,
            pending_commit: None,
            run,
            idle_timeout_token: None,
            skip_waiting_requested: false,
            last_start_error: None,
        }
    }

    pub(super) fn has_pending_events(&self) -> bool {
        self.in_flight_event_count != 0
            || !self.pending_start_events.is_empty()
            || !self.pending_activation_fetch_events.is_empty()
    }

    pub(super) fn collecting_scripts(&self) -> bool {
        self.lifecycle_state == ServiceWorkerVersionLifecycleState::Installing
            && self.pending_commit.is_none()
    }

    pub(super) fn finish_lifecycle_event(&mut self) {
        self.pending_commit = None;
        self.in_flight_event_count = self.in_flight_event_count.saturating_sub(1);
    }

    pub(super) fn cancel_pending_commit(&mut self) {
        if self.pending_commit.is_some() {
            self.finish_lifecycle_event();
        }
    }

    pub(super) fn run_owner(&self) -> ServiceWorkerRunOwner {
        ServiceWorkerRunOwner::new(self.id, self.run.clone())
    }

    pub(super) fn replace_run_owner(&mut self) -> ServiceWorkerRunOwner {
        self.run = RendererServiceWorkerRunIdentity::fresh();
        self.run_owner()
    }
}

#[derive(Clone, Debug)]
pub(super) enum ServiceWorkerPendingStartEvent {
    Fetch(ServiceWorkerFetchEvent),
    Lifecycle(ServiceWorkerLifecycleEvent),
    Message(ServiceWorkerMessageEvent),
    Notification(ServiceWorkerNotificationEvent),
    Push(ServiceWorkerPushEvent),
    Sync(ServiceWorkerSyncEvent),
    PeriodicSync(ServiceWorkerPeriodicSyncEvent),
}

/// A version advances through these phases until it becomes redundant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ServiceWorkerVersionLifecycleState {
    Installing,
    Installed,
    Activating,
    Activated,
    Redundant,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum ServiceWorkerFetchHandlerExistence {
    Unknown,
    Exists,
    DoesNotExist,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum ServiceWorkerFetchHandlerType {
    NoHandler,
    NotSkippable,
    EmptyFetchHandler,
}

impl ServiceWorkerFetchHandlerType {
    pub(super) fn allows_fetch_event_skip(self) -> bool {
        matches!(
            self,
            ServiceWorkerFetchHandlerType::NoHandler
                | ServiceWorkerFetchHandlerType::EmptyFetchHandler
        )
    }
}

pub(super) enum ServiceWorkerVersionRunningState {
    Stopped,
    Starting {
        host: SharedRendererServiceWorkerHost,
    },
    Running {
        host: SharedRendererServiceWorkerHost,
    },
}

pub(super) enum ServiceWorkerVersionStartFailure {
    HostThreadSpawn { message: String },
    ScriptLoad { message: String },
    Bootstrap { failure: WorkerBootstrapFailure },
    BootstrapChannelClosed,
}

impl std::fmt::Debug for ServiceWorkerVersionRunningState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Stopped => "Stopped",
            Self::Starting { .. } => "Starting",
            Self::Running { .. } => "Running",
        })
    }
}

impl ServiceWorkerVersionRunningState {
    pub(super) fn diagnostics(&self) -> (&'static str, bool) {
        match self {
            Self::Stopped => ("stopped", false),
            Self::Starting { host } => ("starting", host.has_running_worker()),
            Self::Running { host } => ("running", host.has_running_worker()),
        }
    }

    pub(super) fn take_host_for_shutdown(&mut self) -> Option<SharedRendererServiceWorkerHost> {
        match std::mem::replace(self, Self::Stopped) {
            Self::Stopped => None,
            Self::Starting { host } => Some(host),
            Self::Running { host } => Some(host),
        }
    }

    pub(super) fn into_host(self) -> Option<SharedRendererServiceWorkerHost> {
        match self {
            Self::Stopped => None,
            Self::Starting { host } | Self::Running { host } => Some(host),
        }
    }
}

impl ServiceWorkerVersionStartFailure {
    pub(super) fn to_diagnostic_message(&self) -> String {
        match self {
            Self::HostThreadSpawn { message } => {
                format!("failed to spawn service worker host thread: {message}")
            }
            Self::ScriptLoad { message } => message.clone(),
            Self::Bootstrap { failure } => {
                format!(
                    "service worker bootstrap failed: {} at {}:{}:{} event={:?} phase={:?} source={:?}",
                    failure.message,
                    failure.filename,
                    failure.lineno,
                    failure.colno,
                    failure.event_kind,
                    failure.phase,
                    failure.source
                )
            }
            Self::BootstrapChannelClosed => {
                "service worker bootstrap completion channel closed".to_owned()
            }
        }
    }
}

impl ServiceWorkerVersionLifecycleState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Installing => "installing",
            Self::Installed => "installed",
            Self::Activating => "activating",
            Self::Activated => "activated",
            Self::Redundant => "redundant",
        }
    }
}
