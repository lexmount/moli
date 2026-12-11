//! One connection passes between accepted operations in submission order.
//! Waiting for a predecessor is asynchronous. Only an operation holding the
//! connection occupies a blocking thread, and an idle database owns no task.

use std::{path::PathBuf, sync::Arc};

use parking_lot::Mutex;
use rusqlite::Connection;
use tokio::sync::oneshot;

use crate::{ConnectionError, ConnectionOptions, OpenMode, RuntimeError, RuntimeHandle, open_disk};

type Initialize<E> = Box<dyn FnMut(&mut Connection) -> Result<(), E> + Send>;

enum Slot<E> {
    Deferred {
        path: PathBuf,
        options: ConnectionOptions,
        absent: bool,
        initialize: Initialize<E>,
    },
    Open(Connection),
}

impl<E: From<ConnectionError> + From<std::io::Error>> Slot<E> {
    fn run<T>(
        &mut self,
        if_absent: Option<T>,
        operation: impl FnOnce(&mut Connection) -> Result<T, E>,
    ) -> Result<T, E> {
        if let Self::Deferred {
            path,
            options,
            absent,
            initialize,
        } = self
        {
            let mode = if let Some(empty) = if_absent {
                if !path.try_exists()? {
                    *absent = true;
                    return Ok(empty);
                }
                OpenMode::Existing
            } else {
                if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                    std::fs::create_dir_all(parent)?;
                }
                // A failed migration can still have created the file.
                *absent = false;
                OpenMode::Create
            };
            let mut connection = open_disk(path, mode, *options)?;
            initialize(&mut connection)?;
            *self = Self::Open(connection);
        }
        let Self::Open(connection) = self else {
            unreachable!()
        };
        operation(connection)
    }
}

struct Queue<E> {
    tail: Mutex<Option<oneshot::Receiver<Slot<E>>>>,
    closing: Mutex<()>,
}

/// A partition-owned, lazy SQLite database. Clones share admission and close.
/// Schema initialization may run again after an error and must be retryable.
pub struct Database<E> {
    runtime: RuntimeHandle,
    queue: Arc<Queue<E>>,
}

impl<E> Clone for Database<E> {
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
    /// A fresh partition guarantees the file is absent. Otherwise the first
    /// read checks its existence on the blocking pool.
    pub fn deferred(
        runtime: RuntimeHandle,
        path: PathBuf,
        options: ConnectionOptions,
        fresh: bool,
        initialize: impl FnMut(&mut Connection) -> Result<(), E> + Send + 'static,
    ) -> Self {
        Self::new(
            runtime,
            Slot::Deferred {
                path,
                options,
                absent: fresh,
                initialize: Box::new(initialize),
            },
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn from_connection_for_test(runtime: RuntimeHandle, connection: Connection) -> Self {
        Self::new(runtime, Slot::Open(connection))
    }

    fn new(runtime: RuntimeHandle, slot: Slot<E>) -> Self {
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

    /// Accept an operation now. A supplied fallback lets reads of a missing
    /// file complete without opening it. The check is ordered behind writes.
    /// Completion runs on the SQLite scheduler and should only post a reply.
    pub fn submit<T: Send + 'static>(
        &self,
        if_absent: Option<T>,
        operation: impl FnOnce(&mut Connection) -> Result<T, E> + Send + 'static,
        complete: impl FnOnce(Result<T, E>) + Send + 'static,
    ) -> Result<(), RuntimeError> {
        let mut tail = self.queue.tail.lock();
        let previous = tail.take().ok_or(RuntimeError::Closed)?;
        let (send, receive) = oneshot::channel();
        let worker = self.runtime.clone();
        // Install the successor under the same gate as runtime admission.
        // A failed spawn seals the database along with its runtime.
        self.runtime.spawn(async move {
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
        })?;
        *tail = Some(receive);
        Ok(())
    }

    /// Dropping the returned future abandons only the reply. Once submitted,
    /// a mutation stays ordered with later work and shutdown.
    pub fn execute<T, F>(
        &self,
        operation: F,
    ) -> impl Future<Output = Result<T, E>> + Send + use<E, T, F>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, E> + Send + 'static,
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
        operation: impl FnOnce(&mut Connection) -> Result<T, E> + Send + 'static,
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

    pub fn close(&self) -> Result<(), E> {
        self.close_with(|_| Ok(()))
    }

    /// Seal admission before waiting for accepted work. Run final maintenance
    /// only on an opened database, and close it even on maintenance failure.
    pub fn close_with(
        &self,
        finish: impl FnOnce(&mut Connection) -> Result<(), E> + Send + 'static,
    ) -> Result<(), E> {
        if self.runtime.is_current() {
            return Err(RuntimeError::OwnRuntime.into());
        }
        let _closing = self.queue.closing.lock();
        let Some(previous) = self.queue.tail.lock().take() else {
            return Ok(());
        };
        let worker = self.runtime.clone();
        self.runtime.wait(async move {
            let Slot::Open(mut connection) = previous.await.map_err(|_| RuntimeError::Stopped)?
            else {
                return Ok(());
            };
            worker
                .blocking(move || {
                    let result = finish(&mut connection);
                    let closed = connection.close().map_err(|(_, error)| E::from(error));
                    result.and(closed)
                })
                .await?
        })?
    }
}

#[cfg(test)]
mod tests;
