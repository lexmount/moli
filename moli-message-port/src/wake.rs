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
    pub(crate) messages_delivered: u64,
    pub(crate) task: MessagePortTask,
}

impl<O> MessagePortWake<O> {
    /// The work covered by a normal wake.
    pub fn task(&self) -> MessagePortTask {
        self.task
    }

    /// Publish an individual task for each event exposed by starting a queue.
    pub fn tasks(&self) -> impl Iterator<Item = MessagePortTask> + '_ {
        (self.messages_delivered + 1..=self.task.through_message)
            .map(|through_message| MessagePortTask {
                through_message,
                includes_close: false,
                ..self.task
            })
            .chain(self.task.includes_close.then_some(self.task))
    }
}
