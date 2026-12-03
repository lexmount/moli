use crate::MessagePortId;

/// Work eligible for delivery when a worker task was scheduled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MessagePortTask {
    pub(crate) attachment: u64,
    pub(crate) through_message: u64,
    pub(crate) includes_close: bool,
}

impl MessagePortTask {
    /// A discarded endpoint only needs to retire its old wrapper.
    pub const DISCARDED: Self = Self {
        attachment: 0,
        through_message: 0,
        includes_close: false,
    };
}

/// Owner wake target for a port with pending work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessagePortWake<O> {
    /// Port whose owner should be scheduled.
    pub port_id: MessagePortId,
    /// Embedding-owned wake handle.
    pub owner: O,
    pub(crate) covered_through_message: u64,
    pub(crate) needs_close_task: bool,
    pub(crate) task: MessagePortTask,
}

impl<O> MessagePortWake<O> {
    /// The work covered by a normal wake.
    pub fn task(&self) -> MessagePortTask {
        self.task
    }

    /// Publish individual startup tasks for work that still needs a wake.
    /// Previously scheduled tasks cover work in the mailbox or parked at the worker.
    pub fn uncovered_tasks(&self) -> impl Iterator<Item = MessagePortTask> + '_ {
        (self.covered_through_message..self.task.through_message)
            .map(|through_message| MessagePortTask {
                through_message: through_message + 1,
                includes_close: false,
                ..self.task
            })
            .chain(self.needs_close_task.then_some(self.task))
    }
}
