//! Only open disk connections need idle probes. Recheck under the owning FIFO.

use std::sync::Weak;
use tokio::sync::oneshot;

use super::*;

pub(super) const IDLE_GRACE: Duration = Duration::from_secs(2);
const ROUND_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct Candidates {
    open: Mutex<BTreeMap<DatabaseId, Weak<Owner>>>,
    changed: tokio::sync::Notify,
}

// Keep the candidate index independent of the catalog lock. Entries can
// disappear on idle close, generation retirement or a failed SQL turn.
pub(super) struct Candidate {
    set: Arc<Candidates>,
    id: DatabaseId,
    target: Weak<Owner>,
}

impl Candidate {
    pub(super) fn new(set: &Arc<Candidates>, id: DatabaseId, owner: Weak<Owner>) -> Self {
        Self {
            set: set.clone(),
            id,
            target: owner,
        }
    }

    pub(super) fn insert(&self) {
        let mut open = self.set.open.lock();
        let wake = open.is_empty();
        open.insert(self.id, self.target.clone());
        if wake {
            self.set.changed.notify_one();
        }
    }

    pub(super) fn remove(&self) {
        self.set.open.lock().remove(&self.id);
    }
}

impl Drop for Candidate {
    fn drop(&mut self) {
        self.remove();
    }
}

pub(super) struct Maintenance {
    stop: oneshot::Sender<()>,
    finished: oneshot::Receiver<()>,
}

impl Maintenance {
    pub(super) fn start(
        runtime: RuntimeHandle,
        registry: Weak<Mutex<Registry>>,
    ) -> Result<Self, DispatchError> {
        let (stop, stopping) = oneshot::channel();
        let (completed, finished) = oneshot::channel();
        runtime.spawn(async move {
            run(registry, stopping).await;
            let _ = completed.send(());
        })?;
        Ok(Self { stop, finished })
    }

    pub(super) fn stop(self, runtime: &RuntimeHandle) -> Result<(), IndexedDbError> {
        let _ = self.stop.send(());
        runtime
            .wait(async move {
                self.finished.await.map_err(|_| {
                    IndexedDbError::Io("SQLite maintenance stopped without finishing".into())
                })
            })
            .map_err(|error| IndexedDbError::Io(error.to_string()))?
    }
}

pub(super) type PendingChecks = BTreeMap<DatabaseId, oneshot::Receiver<Result<(), IndexedDbError>>>;

#[cfg(test)]
pub(super) fn submit_round(registry: &Mutex<Registry>, now: Instant, pending: &mut PendingChecks) {
    let candidates = registry.lock().candidates.clone();
    candidates.submit_round(now, pending);
}

impl Candidates {
    fn submit_round(&self, now: Instant, pending: &mut PendingChecks) {
        pending.retain(|_, receipt| {
            matches!(receipt.try_recv(), Err(oneshot::error::TryRecvError::Empty))
        });
        let targets = self
            .open
            .lock()
            .iter()
            .map(|(&id, target)| (id, target.clone()))
            .collect::<Vec<_>>();
        for (id, target) in targets {
            let std::collections::btree_map::Entry::Vacant(slot) = pending.entry(id) else {
                continue;
            };
            let receipt = target.upgrade().and_then(|owner| owner.maintain(now).ok());
            if let Some(receipt) = receipt {
                slot.insert(receipt);
            }
        }
    }
}

async fn run(registry: Weak<Mutex<Registry>>, mut stopping: oneshot::Receiver<()>) {
    let Some(candidates) = registry
        .upgrade()
        .map(|registry| registry.lock().candidates.clone())
    else {
        return;
    };
    let mut pending = PendingChecks::new();
    loop {
        while candidates.open.lock().is_empty() && pending.is_empty() {
            tokio::select! {
                _ = &mut stopping => return,
                _ = candidates.changed.notified() => (),
            }
        }
        tokio::select! {
            _ = &mut stopping => return,
            _ = tokio::time::sleep(ROUND_INTERVAL) => (),
        }
        // Keep at most one outstanding check for each owner. A slow database
        // cannot delay new rounds for databases that became idle afterward.
        candidates.submit_round(Instant::now(), &mut pending);
    }
}
