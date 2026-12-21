use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

use anyhow::{Context, Result, bail};
use moli_core::runtime::{NavigationRuntimeConfig, storage_partition::StoragePartitionState};
use moli_protocol::CdpInitialStoragePartition;
use parking_lot::Mutex;
use tokio::sync::{Notify, oneshot};

use crate::{
    cdp_frontend::{CdpFrontendEndpoint, CdpFrontendReceivers, cdp_frontend_channel},
    cdp_frontend_router::CdpFrontendRouter,
    cdp_scheduler::{
        CdpOwnerActorLifecycle, CdpScheduler, CdpTargetHostIntegration, spawn_cdp_scheduler_actor,
    },
};

use super::{
    BrowserInstanceControl, cdp_agent_host::SharedCdpAgentHostDirectory,
    protocol_local_executor::spawn_protocol_local_task,
};

#[derive(Clone)]
pub(super) struct SharedCdpOwnerRegistry {
    inner: Arc<CdpOwnerRegistryInner>,
}

struct CdpOwnerRegistryInner {
    config: CdpOwnerRuntimeConfig,
    state: Mutex<CdpOwnerRegistryState>,
    shared_owner: Mutex<Option<(u64, CdpFrontendEndpoint)>>,
    owner_finished: Notify,
}

#[derive(Default)]
struct CdpOwnerRegistryState {
    owners: HashMap<u64, CdpOwnerRecord>,
    shutting_down: bool,
}

struct CdpOwnerRecord {
    endpoint: CdpFrontendEndpoint,
}

#[derive(Clone)]
struct CdpOwnerRuntimeConfig {
    directory: SharedCdpAgentHostDirectory,
    storage_partition: Arc<StoragePartitionState>,
    navigation_runtime_config: NavigationRuntimeConfig,
    screencast_interval_ms: u32,
    timeout_secs: u32,
    instance_control: BrowserInstanceControl,
}

impl SharedCdpOwnerRegistry {
    /// An embedded browser runs the actor on its existing LocalSet. All
    /// discovery requests and browser sockets must reach that exact actor.
    #[cfg(feature = "molio")]
    pub(super) fn install_desktop_owner(&self, owner_id: u64, endpoint: CdpFrontendEndpoint) {
        let previous = self.inner.shared_owner.lock().replace((owner_id, endpoint));
        assert!(previous.is_none());
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        directory: SharedCdpAgentHostDirectory,
        storage_partition: Arc<StoragePartitionState>,
        navigation_runtime_config: NavigationRuntimeConfig,
        screencast_interval_ms: u32,
        timeout_secs: u32,
        instance_control: BrowserInstanceControl,
    ) -> Self {
        Self {
            inner: Arc::new(CdpOwnerRegistryInner {
                config: CdpOwnerRuntimeConfig {
                    directory,
                    storage_partition,
                    navigation_runtime_config,
                    screencast_interval_ms,
                    timeout_secs,
                    instance_control,
                },
                state: Mutex::new(CdpOwnerRegistryState::default()),
                shared_owner: Mutex::new(None),
                owner_finished: Notify::new(),
            }),
        }
    }

    pub(super) fn shared_owner(&self) -> Result<CdpFrontendEndpoint> {
        let mut shared_owner = self.inner.shared_owner.lock();
        if let Some((_, endpoint)) = shared_owner.as_ref() {
            return Ok(endpoint.clone());
        }
        let (owner_id, endpoint) = self
            .spawn_owner()
            .context("failed to spawn shared CDP owner")?;
        *shared_owner = Some((owner_id, endpoint.clone()));
        Ok(endpoint)
    }

    fn spawn_owner(&self) -> Result<(u64, CdpFrontendEndpoint)> {
        let owner_id = self.inner.config.directory.allocate_owner_id();
        let (endpoint, receivers) = cdp_frontend_channel();
        let lifecycle_observer = self
            .inner
            .config
            .directory
            .lifecycle_observer(owner_id, endpoint.clone());
        {
            let mut state = self.inner.state.lock();
            if state.shutting_down {
                bail!("CDP owner registry is shutting down");
            }
            state.owners.insert(
                owner_id,
                CdpOwnerRecord {
                    endpoint: endpoint.clone(),
                },
            );
        }

        let initial_storage_partition = CdpInitialStoragePartition::from_storage_partition(
            &self.inner.config.storage_partition,
        );
        let owner_finished_rx = spawn_owner_task(
            receivers,
            initial_storage_partition,
            self.inner.config.navigation_runtime_config.clone(),
            self.inner.config.screencast_interval_ms,
            self.inner.config.timeout_secs,
            Some(CdpTargetHostIntegration::new(lifecycle_observer)),
            Some(CdpOwnerActorLifecycle {
                instance_control: self.inner.config.instance_control.clone(),
            }),
        );
        let weak_registry = Arc::downgrade(&self.inner);
        let directory = self.inner.config.directory.clone();
        tokio::spawn(async move {
            if owner_finished_rx.await.is_err() {
                tracing::warn!(owner_id, "CDP owner task stopped without completion");
            }
            directory.remove_owner(owner_id);
            finish_owner(&weak_registry, owner_id);
        });
        Ok((owner_id, endpoint))
    }

    pub(super) async fn shutdown(&self) {
        let endpoints = {
            let mut state = self.inner.state.lock();
            state.shutting_down = true;
            state
                .owners
                .values()
                .map(|owner| owner.endpoint.clone())
                .collect::<Vec<_>>()
        };
        for endpoint in endpoints {
            endpoint.shutdown();
        }
        loop {
            let owner_finished = self.inner.owner_finished.notified();
            if self.inner.state.lock().owners.is_empty() {
                return;
            }
            owner_finished.await;
        }
    }

    #[cfg(test)]
    pub(super) fn owner_count(&self) -> usize {
        self.inner.state.lock().owners.len()
    }
}

impl Drop for CdpOwnerRegistryInner {
    fn drop(&mut self) {
        let state = self.state.get_mut();
        for owner in state.owners.values() {
            owner.endpoint.shutdown();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_owner_task(
    receivers: CdpFrontendReceivers,
    initial_storage_partition: CdpInitialStoragePartition,
    navigation_runtime_config: NavigationRuntimeConfig,
    screencast_interval_ms: u32,
    timeout_secs: u32,
    target_host_integration: Option<CdpTargetHostIntegration>,
    owner_lifecycle: Option<CdpOwnerActorLifecycle>,
) -> oneshot::Receiver<()> {
    spawn_protocol_local_task("cdp-owner", move || async move {
        let (scheduler, scheduler_receivers) =
            CdpScheduler::new_with_deferred_default_target_runtime_and_screencast_interval(
                initial_storage_partition,
                navigation_runtime_config,
                target_host_integration,
                screencast_interval_ms,
            );
        let scheduler = scheduler
            .with_navigation_load_timeout(crate::config::navigation_load_timeout(timeout_secs));
        let actor = spawn_cdp_scheduler_actor(
            scheduler,
            scheduler_receivers,
            CdpFrontendRouter::new(),
            receivers,
            owner_lifecycle,
        );
        let _ = actor.await;
    })
}

fn finish_owner(registry: &Weak<CdpOwnerRegistryInner>, owner_id: u64) {
    let Some(registry) = registry.upgrade() else {
        return;
    };
    if let Some(owner) = registry.state.lock().owners.remove(&owner_id) {
        owner.endpoint.shutdown();
    }
    let mut shared_owner = registry.shared_owner.lock();
    if shared_owner
        .as_ref()
        .is_some_and(|(shared_owner_id, _)| *shared_owner_id == owner_id)
    {
        *shared_owner = None;
    }
    registry.owner_finished.notify_waiters();
}
