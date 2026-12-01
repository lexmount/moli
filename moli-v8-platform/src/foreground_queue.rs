use std::{collections::BTreeMap, sync::Arc};

use parking_lot::{Condvar, Mutex};

/// Immediate native tasks must remain claimable until isolate shutdown, even
/// after their Page source has closed. V8 posts collection requests here
/// before the background allocator waits for the isolate owner.
pub(super) struct ForegroundQueue {
    state: Mutex<Option<QueuedTasks>>,
    changed: Condvar,
}

#[derive(Default)]
struct QueuedTasks {
    next_id: u64,
    pending: BTreeMap<u64, v8::Task>,
}

impl ForegroundQueue {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(Some(QueuedTasks::default())),
            changed: Condvar::new(),
        })
    }

    pub(super) fn enqueue(self: &Arc<Self>, task: v8::Task) -> Option<QueuedForegroundTask> {
        let mut state = self.state.lock();
        let queued = state.as_mut()?;
        let id = queued.next_id;
        queued.next_id += 1;
        queued.pending.insert(id, task);
        self.changed.notify_one();
        Some(QueuedForegroundTask {
            queue: self.clone(),
            id,
        })
    }

    pub(super) fn drain_until(&self, finished: impl Fn() -> bool) {
        loop {
            let mut state = self.state.lock();
            let task = loop {
                if finished() {
                    return;
                }
                let queued = state
                    .as_mut()
                    .expect("foreground queue retired before drain");
                if let Some((_, task)) = queued.pending.pop_first() {
                    break task;
                }
                self.changed.wait(&mut state);
            };
            drop(state);
            task.run();
        }
    }

    pub(super) fn notify_progress(&self) {
        // Serialize with the draining owner's condition check. Publications
        // update their completion state before taking this lock.
        let _state = self.state.lock();
        self.changed.notify_one();
    }

    pub(super) fn close(&self) {
        // Native task destructors may reenter the platform.
        let pending = self.state.lock().take();
        drop(pending);
    }
}

pub(super) struct QueuedForegroundTask {
    queue: Arc<ForegroundQueue>,
    id: u64,
}

impl QueuedForegroundTask {
    pub(super) fn run(self) -> bool {
        let task = self
            .queue
            .state
            .lock()
            .as_mut()
            .and_then(|queued| queued.pending.remove(&self.id));
        if let Some(task) = task {
            task.run();
            true
        } else {
            false
        }
    }
}
