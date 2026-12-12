//! A connection and its per-database state pass between accepted operations
//! in submission order. Only the current operation occupies a blocking thread.

use crate::{ConnectionError, ConnectionOptions, OpenMode, RuntimeError, RuntimeHandle, open_disk};
use parking_lot::Mutex;
use rusqlite::Connection;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::oneshot;

type Open<E, S> = Box<dyn FnMut(OpenMode) -> Result<Option<S>, E> + Send>;

enum Slot<E, S> {
    Deferred { absent: bool, open: Open<E, S> },
    Open(S),
}

impl<E, S> Slot<E, S> {
    fn run<T>(
        &mut self,
        if_absent: Option<T>,
        operation: impl FnOnce(&mut S) -> Result<T, E>,
    ) -> Result<T, E> {
        if let Self::Deferred { absent, open } = self {
            let mode = if if_absent.is_some() {
                OpenMode::Existing
            } else {
                // Even a failed migration may have created the file.
                *absent = false;
                OpenMode::Create
            };
            let Some(state) = open(mode)? else {
                *absent = true;
                return Ok(if_absent.expect("only an existing-file read may skip opening"));
            };
            *self = Self::Open(state);
        }
        let Self::Open(state) = self else {
            unreachable!()
        };
        operation(state)
    }
}

struct Queue<E, S> {
    tail: Mutex<Option<oneshot::Receiver<Slot<E, S>>>>,
    closing: Mutex<()>,
}

/// Clones share FIFO admission and retirement. A store can keep connection-local
/// state (leases, statements or transactions) with the connection in `S`.
pub struct Database<E, S = Connection> {
    runtime: RuntimeHandle,
    queue: Arc<Queue<E, S>>,
}

impl<E, S> Clone for Database<E, S> {
    fn clone(&self) -> Self {
        Self {
            runtime: self.runtime.clone(),
            queue: self.queue.clone(),
        }
    }
}

impl<E> Database<E>
where
    E: From<RuntimeError>
        + From<ConnectionError>
        + From<rusqlite::Error>
        + From<std::io::Error>
        + Send
        + 'static,
{
    pub fn deferred(
        runtime: RuntimeHandle,
        path: PathBuf,
        options: ConnectionOptions,
        fresh: bool,
        mut initialize: impl FnMut(&mut Connection) -> Result<(), E> + Send + 'static,
    ) -> Self {
        Self::deferred_with(runtime, path, options, fresh, move |mut connection| {
            initialize(&mut connection)?;
            Ok(connection)
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn from_connection_for_test(runtime: RuntimeHandle, connection: Connection) -> Self {
        Self::from_state(runtime, connection)
    }

    pub fn close(&self) -> Result<(), E> {
        self.close_with(|_| Ok(()))
    }

    /// Final maintenance runs on an opened database only. Even on error the
    /// connection is closed before the caller can release the profile.
    pub fn close_with(
        &self,
        finish: impl FnOnce(&mut Connection) -> Result<(), E> + Send + 'static,
    ) -> Result<(), E> {
        self.close_state(move |mut connection| {
            let result = finish(&mut connection);
            result.and(connection.close().map_err(|(_, error)| E::from(error)))
        })
    }
}

impl<E: From<RuntimeError> + Send + 'static, S: Send + 'static> Database<E, S> {
    /// Initialize the SQL state lazily and retry on subsequent access if opening
    /// failed. A known fresh partition can skip the initial existence check.
    pub fn deferred_with(
        runtime: RuntimeHandle,
        path: PathBuf,
        options: ConnectionOptions,
        fresh: bool,
        mut initialize: impl FnMut(Connection) -> Result<S, E> + Send + 'static,
    ) -> Self
    where
        E: From<ConnectionError> + From<std::io::Error>,
    {
        Self::new(
            runtime,
            Slot::Deferred {
                absent: fresh,
                open: Box::new(move |mode| {
                    if matches!(mode, OpenMode::Existing) && !path.try_exists()? {
                        return Ok(None);
                    }
                    let connection = open_file::<E>(&path, mode, options)?;
                    initialize(connection).map(Some)
                }),
            },
        )
    }

    /// For one-shot initializers, an empty barrier can skip an unused store.
    /// After an attempt, every caller observes the same state or open error.
    pub(crate) fn once(
        runtime: RuntimeHandle,
        open: impl FnOnce() -> Result<S, E> + Send + 'static,
    ) -> Self
    where
        E: Clone,
    {
        let mut open = Some(open);
        let mut failure = None;
        Self::new(
            runtime,
            Slot::Deferred {
                absent: true,
                open: Box::new(move |_| {
                    let Some(open) = open.take() else {
                        return Err(failure.clone().expect("failed initializer"));
                    };
                    open()
                        .map(Some)
                        .inspect_err(|error| failure = Some(error.clone()))
                }),
            },
        )
    }

    /// Adopt a state that already owns its connection policy. For example an
    /// IndexedDB generation may evict its physical connection while idle.
    pub fn from_state(runtime: RuntimeHandle, state: S) -> Self {
        Self::new(runtime, Slot::Open(state))
    }

    fn new(runtime: RuntimeHandle, slot: Slot<E, S>) -> Self {
        let (send, receive) = oneshot::channel();
        let _ = send.send(slot);
        Self {
            runtime,
            queue: Arc::new(Queue {
                tail: Mutex::new(Some(receive)),
                closing: Mutex::new(()),
            }),
        }
    }

    /// Wait for previously accepted SQL turns without opening an unused
    /// database or preventing later cleanup from using the connection.
    /// Follow-up work must be enqueued in the turn, not in its reply.
    pub fn drain(&self) -> Result<(), RuntimeError> {
        let (send, receive) = oneshot::channel();
        let _ = send.send(self.take_turn(receive)?);
        Ok(())
    }

    fn take_turn(&self, next: oneshot::Receiver<Slot<E, S>>) -> Result<Slot<E, S>, RuntimeError> {
        if self.runtime.is_current() {
            return Err(RuntimeError::OwnRuntime);
        }
        let previous = {
            let mut tail = self.queue.tail.lock();
            let previous = tail.take().ok_or(RuntimeError::Closed)?;
            *tail = Some(next);
            previous
        };
        self.runtime
            .wait(previous)?
            .map_err(|_| RuntimeError::Stopped)
    }

    /// Accept an operation now. A supplied fallback lets reads of a missing
    /// file complete without opening it. The check is ordered behind writes.
    /// Completion runs on the SQLite scheduler and should only post a reply.
    pub fn submit<T: Send + 'static>(
        &self,
        if_absent: Option<T>,
        operation: impl FnOnce(&mut S) -> Result<T, E> + Send + 'static,
        complete: impl FnOnce(Result<T, E>) + Send + 'static,
    ) -> Result<(), RuntimeError> {
        let mut tail = self.queue.tail.lock();
        let previous = tail.take().ok_or(RuntimeError::Closed)?;
        let (send, receive) = oneshot::channel();
        let worker = self.runtime.clone();
        let task = async move {
            let result = async {
                let mut slot = previous.await.map_err(|_| RuntimeError::Stopped)?;
                if matches!(slot, Slot::Deferred { absent: true, .. })
                    && let Some(empty) = if_absent
                {
                    let _ = send.send(slot);
                    return Ok(empty);
                }
                let (slot, result) = worker
                    .blocking(move || {
                        let result = slot.run(if_absent, operation);
                        (slot, result)
                    })
                    .await?;
                let _ = send.send(slot);
                result
            }
            .await;
            complete(result);
        };
        // Linearize admission before another clone can submit or seal the queue.
        self.runtime.spawn(task)?;
        *tail = Some(receive);
        Ok(())
    }

    /// Dropping the future abandons only the reply. A mutation stays ordered
    /// with all later operations and retirement.
    pub fn execute<T, F>(
        &self,
        operation: F,
    ) -> impl Future<Output = Result<T, E>> + Send + use<E, S, T, F>
    where
        T: Send + 'static,
        F: FnOnce(&mut S) -> Result<T, E> + Send + 'static,
    {
        let (send, receive) = oneshot::channel();
        let admitted = self.submit(None, operation, move |result| {
            let _ = send.send(result);
        });
        async move {
            admitted?;
            receive.await.map_err(|_| RuntimeError::Stopped)?
        }
    }

    /// Synchronous native bridge. Never wait on the executor from itself.
    pub fn execute_blocking<T: Send + 'static>(
        &self,
        if_absent: Option<T>,
        operation: impl FnOnce(&mut S) -> Result<T, E> + Send + 'static,
    ) -> Result<T, E> {
        if self.runtime.is_current() {
            return Err(RuntimeError::OwnRuntime.into());
        }
        let (send, receive) = std::sync::mpsc::channel();
        self.submit(if_absent, operation, move |result| {
            let _ = send.send(result);
        })?;
        receive.recv().map_err(|_| RuntimeError::Stopped)?
    }

    /// Seal admission immediately. The owning task awaits this fence even when
    /// all clients have dropped their replies.
    pub fn retire(
        &self,
        finish: impl FnOnce(S) -> Result<(), E> + Send + 'static,
    ) -> impl Future<Output = Result<(), E>> + Send + 'static {
        let previous = self.queue.tail.lock().take();
        let worker = self.runtime.clone();
        async move {
            let Some(previous) = previous else {
                return Ok(());
            };
            let Slot::Open(state) = previous.await.map_err(|_| RuntimeError::Stopped)? else {
                return Ok(());
            };
            worker.blocking(move || finish(state)).await?
        }
    }

    pub fn close_state(
        &self,
        finish: impl FnOnce(S) -> Result<(), E> + Send + 'static,
    ) -> Result<(), E> {
        if self.runtime.is_current() {
            return Err(RuntimeError::OwnRuntime.into());
        }
        let _closing = self.queue.closing.lock();
        self.runtime.wait(self.retire(finish))?
    }
}

pub(crate) fn open_file<E: From<std::io::Error> + From<ConnectionError>>(
    path: &std::path::Path,
    mode: OpenMode,
    options: ConnectionOptions,
) -> Result<Connection, E> {
    if matches!(mode, OpenMode::Create)
        && let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    Ok(open_disk(path, mode, options)?)
}

// Direct SQL assertions in storage fixtures take the same FIFO position as
// an ordinary operation. Dropping the guard publishes the state to its successor.
#[cfg(feature = "test-support")]
mod fixture {
    use super::*;
    use std::ops::{Deref, DerefMut};

    struct Guard<E, S> {
        lease: Option<(S, oneshot::Sender<Slot<E, S>>)>,
    }
    impl<E, S> Deref for Guard<E, S> {
        type Target = S;
        fn deref(&self) -> &S {
            &self.lease.as_ref().unwrap().0
        }
    }
    impl<E, S> DerefMut for Guard<E, S> {
        fn deref_mut(&mut self) -> &mut S {
            &mut self.lease.as_mut().unwrap().0
        }
    }
    impl<E, S> Drop for Guard<E, S> {
        fn drop(&mut self) {
            let (state, send) = self.lease.take().unwrap();
            let _ = send.send(Slot::Open(state));
        }
    }

    impl<E: From<RuntimeError> + Send + 'static, S: Send + 'static> Database<E, S> {
        pub fn borrow_for_test(&self) -> Result<impl DerefMut<Target = S> + use<E, S>, E> {
            self.execute_blocking(None, |_| Ok(()))?;
            let (send, receive) = oneshot::channel();
            let Slot::Open(state) = self.take_turn(receive)? else {
                unreachable!()
            };
            Ok(Guard {
                lease: Some((state, send)),
            })
        }
    }
}

#[cfg(test)]
mod tests;
