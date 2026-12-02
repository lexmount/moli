use std::time::Instant;

use moli_time::{TaskQueueKind, next_task_enqueue_order};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum PageTaskPriority {
    #[cfg(any(test, feature = "devtools"))]
    Control,
    Normal,
}

#[derive(Clone, Copy)]
pub(crate) struct PageTaskSchedulingInfo {
    pub(crate) priority: PageTaskPriority,
    pub(crate) order: u64,
    pub(crate) kind: TaskQueueKind,
}

impl PageTaskSchedulingInfo {
    pub(crate) const fn order_key(self) -> (PageTaskPriority, u64) {
        (self.priority, self.order)
    }
}

#[derive(Debug)]
pub(crate) struct ReadyPageTask<T> {
    pub(crate) ready_at: Instant,
    order: Option<u64>,
    pub(crate) value: T,
    kind: TaskQueueKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RendererPageTaskReadyMetadata {
    pub(crate) ready_at: Instant,
    pub(crate) order: u64,
    pub(crate) kind: TaskQueueKind,
}

impl RendererPageTaskReadyMetadata {
    pub(crate) fn at(ready_at: Instant) -> Self {
        Self {
            ready_at,
            order: next_task_enqueue_order(),
            kind: TaskQueueKind::Immediate,
        }
    }
}

impl<T> ReadyPageTask<T> {
    pub(crate) fn new(value: T) -> Self {
        Self::with_ready_metadata(value, RendererPageTaskReadyMetadata::at(Instant::now()))
    }

    pub(crate) fn with_ready_metadata(value: T, ready: RendererPageTaskReadyMetadata) -> Self {
        Self {
            ready_at: ready.ready_at,
            order: Some(ready.order),
            value,
            kind: ready.kind,
        }
    }

    /// Store the deadline without reserving a position in the ready queue.
    pub(crate) fn scheduled_at(value: T, deadline: Instant) -> Self {
        Self {
            ready_at: deadline,
            order: None,
            value,
            kind: TaskQueueKind::Delayed,
        }
    }

    /// Assign runnable order once at the owner boundary, keeping the deadline
    /// unchanged for the owner's wake index.
    pub(crate) fn admit_if_due(&mut self, now: Instant) -> bool {
        if self.order.is_none() && self.ready_at <= now {
            self.order = Some(next_task_enqueue_order());
        }
        self.order.is_some()
    }

    pub(crate) fn metadata(&self) -> RendererPageTaskReadyMetadata {
        RendererPageTaskReadyMetadata {
            ready_at: self.ready_at,
            order: self.order.expect("task has entered a ready queue"),
            kind: self.kind,
        }
    }

    pub(crate) fn value(&self) -> &T {
        &self.value
    }

    pub(crate) fn into_parts(self) -> (RendererPageTaskReadyMetadata, T) {
        (self.metadata(), self.value)
    }
}
