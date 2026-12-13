//! An owner fence spans preparation, worker cleanup and FIFO retirement.
//! Only the synchronous bridges wait on the calling thread.

use super::*;
use tokio::task::JoinSet;

pub(super) struct ClearingOwner {
    active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ClearScope {
    Owner(Vec<u8>),
    Prefix(Vec<u8>),
}

impl ClearScope {
    fn bytes(&self) -> &Vec<u8> {
        match self {
            Self::Owner(bytes) | Self::Prefix(bytes) => bytes,
        }
    }

    pub(super) fn matches(&self, owner: &[u8]) -> bool {
        match self {
            Self::Owner(bytes) => bytes == owner,
            Self::Prefix(bytes) => owner.starts_with(bytes),
        }
    }

    pub(super) fn overlaps_prefix(&self, prefix: &[u8]) -> bool {
        match self {
            Self::Owner(bytes) => bytes.starts_with(prefix),
            Self::Prefix(bytes) => bytes.starts_with(prefix) || prefix.starts_with(bytes),
        }
    }

    fn covers(&self, other: &Self) -> bool {
        match self {
            Self::Owner(_) => self == other,
            Self::Prefix(bytes) => other.bytes().starts_with(bytes),
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        match other {
            Self::Owner(bytes) => self.matches(bytes),
            Self::Prefix(bytes) => self.overlaps_prefix(bytes),
        }
    }
}

impl Registry {
    pub(super) fn check_owner(&self, owner: &[u8]) -> Result<(), IndexedDbError> {
        if self.clearing.keys().any(|scope| scope.matches(owner)) {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB owner is being cleared".into(),
            ));
        }
        Ok(())
    }
}

struct Targets {
    scope: ClearScope,
    fifo_owner: String,
    clients: Vec<DatabaseClient>,
}

/// Fenced after catalog recovery. The blocking bridge is for native callers
/// outside the SQL runtime.
///
/// Dropping an unfinished clear keeps the owner fenced. Retrying the same
/// owner can finish it; failed or canceled cleanup never silently permits reopen.
pub struct OwnerClear {
    service: ServiceClient,
    targets: Targets,
    finished: bool,
}

/// A queued maintenance request owns its payload without fencing yet.
/// The storage owner can discard an already-completed duplicate before prepare.
pub struct OwnerClearRequest {
    service: ServiceClient,
    scope: ClearScope,
}

impl OwnerClearRequest {
    pub fn execute(self) -> Result<(), IndexedDbError> {
        wait_for_clear(&self.service.runtime.clone(), self.run())
    }

    /// The service owns an accepted clear through retirement, even if the
    /// caller stops waiting while a blocking catalog operation is in flight.
    pub async fn execute_async(self) -> Result<(), IndexedDbError> {
        let (send, receive) = tokio::sync::oneshot::channel();
        let runtime = self.service.runtime.clone();
        runtime
            .spawn(async move {
                let _ = send.send(self.run().await);
            })
            .map_err(|error| IndexedDbError::Io(error.to_string()))?;
        receive
            .await
            .map_err(|error| IndexedDbError::Io(error.to_string()))?
    }

    async fn run(self) -> Result<(), IndexedDbError> {
        self.service.recover_catalog().await?;
        self.service.fence_clear_scope(self.scope)?.run().await
    }
}

fn wait_for_clear(
    runtime: &RuntimeHandle,
    clear: impl std::future::Future<Output = Result<(), IndexedDbError>> + Send + 'static,
) -> Result<(), IndexedDbError> {
    if runtime.is_current() {
        return Err(IndexedDbError::InvalidState(
            "IndexedDB clear cannot run on a SQL worker".into(),
        ));
    }
    runtime
        .wait(clear)
        .map_err(|error| IndexedDbError::Io(error.to_string()))?
}

impl ServiceClient {
    pub fn request_clear_owner(&self, owner: Vec<u8>) -> Result<OwnerClearRequest, IndexedDbError> {
        self.request_clear_scope(ClearScope::Owner(owner))
    }

    fn request_clear_scope(&self, scope: ClearScope) -> Result<OwnerClearRequest, IndexedDbError> {
        if matches!(&scope, ClearScope::Owner(owner) if owner.is_empty()) {
            return Err(IndexedDbError::Data(
                "empty IndexedDB owner identity".into(),
            ));
        }
        if self.registry.lock().closed {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB service is closed".into(),
            ));
        }
        Ok(OwnerClearRequest {
            service: self.clone(),
            scope,
        })
    }

    pub fn prepare_clear_owner(&self, owner: Vec<u8>) -> Result<OwnerClear, IndexedDbError> {
        let request = self.request_clear_owner(owner)?;
        self.prepare_clear_scope(request.scope)
    }

    pub fn prepare_clear_owners_with_prefix(
        &self,
        prefix: Vec<u8>,
    ) -> Result<OwnerClear, IndexedDbError> {
        let request = self.request_clear_scope(ClearScope::Prefix(prefix))?;
        self.prepare_clear_scope(request.scope)
    }

    fn prepare_clear_scope(&self, scope: ClearScope) -> Result<OwnerClear, IndexedDbError> {
        if self.runtime.is_current() {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB clear cannot run on a SQL worker".into(),
            ));
        }
        self.ensure_catalog()?;
        self.fence_clear_scope(scope)
    }

    fn fence_clear_scope(&self, scope: ClearScope) -> Result<OwnerClear, IndexedDbError> {
        let mut registry = self.registry.lock();
        if registry.closed {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB service is closed".into(),
            ));
        }
        if registry.clearing.iter().any(|(existing, state)| {
            scope.overlaps(existing) && (state.active || !scope.covers(existing))
        }) {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB overlapping owner clear is already active or requires a broader retry"
                    .into(),
            ));
        }
        registry.reap_closed();
        let mut clients = Vec::new();
        for ((key, _), client) in &registry.entries {
            if !scope.matches(key) {
                continue;
            }
            if client.location.disk_path().is_some() && client.catalog.is_none() {
                return Err(IndexedDbError::InvalidState(
                    "only catalog generations can be cleared".into(),
                ));
            }
            clients.push(client.clone());
        }
        let fifo_owner = connections::request_owner_key(scope.bytes())?;
        // A broader retry replaces abandoned, fully covered fences atomically.
        registry
            .clearing
            .retain(|existing, _| existing == &scope || !scope.covers(existing));
        registry
            .clearing
            .insert(scope.clone(), ClearingOwner { active: true });
        drop(registry);
        // Do not hold the registry while ordering against native admissions.
        for client in &clients {
            let _gate = client.state.admission_gate.lock();
            client.state.deleting.store(true, Ordering::Release);
        }
        Ok(OwnerClear {
            service: self.clone(),
            targets: Targets {
                scope,
                fifo_owner,
                clients,
            },
            finished: false,
        })
    }
}

impl OwnerClear {
    pub fn execute(self) -> Result<(), IndexedDbError> {
        wait_for_clear(&self.service.runtime.clone(), self.run())
    }

    // The scope was fenced before the first await. Finish any earlier probe
    // before renaming its files. No new matching probe can start or publish.
    async fn clear_cold(&self) -> Result<(), IndexedDbError> {
        let Some(catalog) = self.service.ready_catalog()? else {
            return Ok(());
        };
        let scope = self.targets.scope.clone();
        let mut skip = BTreeSet::new();
        let mut gates = Vec::new();
        {
            let registry = self.service.registry.lock();
            for (owner, index) in &registry.discovered {
                if scope.matches(owner) {
                    gates.push(index.gate.clone());
                } else if matches!(scope, ClearScope::Prefix(_)) {
                    skip.insert(catalog.owner_path(owner));
                }
            }
        }
        for gate in gates {
            drop(gate.lock().await);
        }
        let options = self.service.config.connection;
        self.service
            .runtime
            .blocking(move || {
                let owner = match &scope {
                    ClearScope::Owner(key) => Some(key.as_slice()),
                    ClearScope::Prefix(_) => None,
                };
                catalog.visit(owner, None, &skip, |path| {
                    if let Some(header) =
                        catalog::inspect_header(path.clone(), options, &catalog, owner.is_some())?
                        && scope.matches(&header.identity.owner_key)
                    {
                        catalog.retire(&path)?;
                    }
                    Ok(())
                })
            })
            .await
            .map_err(|error| IndexedDbError::Io(error.to_string()))?
    }

    async fn run(mut self) -> Result<(), IndexedDbError> {
        let runtime = &self.service.runtime;
        let mut pending = JoinSet::new();
        // Fan out before waiting: a slow database cannot prevent unrelated
        // owners from receiving their cleanup command.
        for client in &self.targets.clients {
            let client = client.clone();
            let worker = runtime.clone();
            pending.spawn(async move {
                // closed precedes catalog retirement inside a delete.
                // Only the final receipt proves that no owner lifecycle
                // work can still touch this generation directory.
                client
                    .owner
                    .stop()
                    .wait()
                    .await
                    .map_err(|error| IndexedDbError::Io(error.to_string()))?;
                worker
                    .blocking(move || finish_clear(&client))
                    .await
                    .map_err(|error| IndexedDbError::Io(error.to_string()))?
            });
        }
        let mut first_error = None;
        while let Some(result) = pending.join_next().await {
            if let Err(error) =
                result.unwrap_or_else(|error| Err(IndexedDbError::Io(error.to_string())))
            {
                first_error.get_or_insert(error);
            }
        }
        if first_error.is_none() {
            first_error = self.clear_cold().await.err();
        }
        match &self.targets.scope {
            ClearScope::Owner(_) => self
                .service
                .connection_requests
                .cancel_owner(&self.targets.fifo_owner),
            ClearScope::Prefix(_) => self
                .service
                .connection_requests
                .cancel_owner_prefix(&self.targets.fifo_owner),
        }
        let mut registry = self.service.registry.lock();
        if first_error.is_none() {
            registry
                .retain_clients(|client| !self.targets.scope.matches(&client.identity.owner_key));
            registry
                .discovered
                .retain(|owner, _| !self.targets.scope.matches(owner));
            registry.clearing.remove(&self.targets.scope);
        } else {
            registry
                .clearing
                .get_mut(&self.targets.scope)
                .expect("clear fence")
                .active = false;
        }
        self.finished = true;
        first_error.map_or(Ok(()), Err)
    }
}

impl Drop for OwnerClear {
    fn drop(&mut self) {
        if !self.finished
            && let Some(state) = self
                .service
                .registry
                .lock()
                .clearing
                .get_mut(&self.targets.scope)
        {
            state.active = false;
        }
    }
}

fn finish_clear(client: &DatabaseClient) -> Result<(), IndexedDbError> {
    if client.state.deleted.load(Ordering::Acquire) {
        return Ok(());
    }
    let result = (|| {
        if !client.is_retired() {
            return Err(corruption("IndexedDB clear lost its database owner"));
        }
        if let (Some(catalog), Location::Disk { path, .. }) = (&client.catalog, &client.location) {
            catalog.retire(path)?;
        }
        Ok(())
    })();
    match &result {
        Ok(()) => {
            *client.state.failure.lock() = None;
            client.state.deleted.store(true, Ordering::Release);
        }
        Err(error) => *client.state.failure.lock() = Some(error.clone()),
    }
    result
}
