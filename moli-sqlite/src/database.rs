//! A connection and its per-database state pass between accepted operations
//! in submission order. Only the current operation occupies a blocking thread.

use crate::{ConnectionError, ConnectionOptions, OpenMode, RuntimeError, RuntimeHandle, open_disk};
use parking_lot::Mutex;
use rusqlite::Connection;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::{oneshot, watch};

type Open<E, S> = Box<dyn FnMut(OpenMode) -> Result<Option<S>, E> + Send>;

pub(crate) enum Slot<E, S> {
    Deferred { absent: bool, open: Open<E, S> },
    Open(S),
}

impl<E, S> Slot<E, S> {
    pub(crate) fn lazy(mut open: impl FnMut() -> Result<S, E> + Send + 'static) -> Self {
        Self::Deferred {
            absent: true,
            open: Box::new(move |_| open().map(Some)),
        }
    }

    pub(crate) fn is_absent(&self) -> bool {
        matches!(self, Self::Deferred { absent: true, .. })
    }

    pub(crate) fn run<T>(
        &mut self,
        if_absent: Option<T>,
        operation: impl FnOnce(&mut S) -> Result<T, E>,
    ) -> Result<T, E> {
        if let Self::Deferred { absent, open } = self {
            let mode = if if_absent.is_some() {
                OpenMode::Existing
            } else {
                // Even a failed initialization may have created the file.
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

type CloseError = Arc<dyn std::error::Error + Send + Sync>;

/// A shared observation of an already scheduled close. Dropping every receipt
/// cannot cancel the finalizer. A late observer sees the original failure too.
#[derive(Clone)]
pub struct CloseReceipt(watch::Receiver<Option<Result<(), CloseError>>>);

impl CloseReceipt {
    pub(crate) fn spawn<E: Into<Box<dyn std::error::Error + Send + Sync>>>(
        runtime: &RuntimeHandle,
        finish: impl Future<Output = Result<(), E>> + Send + 'static,
    ) -> Result<Self, RuntimeError> {
        let (send, receipt) = watch::channel(None);
        runtime.spawn(async move {
            let result = finish.await.map_err(|error| CloseError::from(error.into()));
            send.send_replace(Some(result));
        })?;
        Ok(Self(receipt))
    }

    pub fn result(&self) -> Option<Result<(), RuntimeError>> {
        self.0
            .borrow()
            .clone()
            .map(|result| result.map_err(RuntimeError::Retirement))
    }

    pub async fn wait(mut self) -> Result<(), RuntimeError> {
        loop {
            if let Some(result) = self.result() {
                return result;
            }
            self.0.changed().await.map_err(|_| RuntimeError::Stopped)?;
        }
    }

    pub(crate) fn wait_blocking(&self, runtime: &RuntimeHandle) -> Result<(), RuntimeError> {
        if let Some(result) = self.result() {
            return result;
        }
        runtime.wait(self.clone().wait())?
    }
}

struct Queue<E, S> {
    tail: Mutex<Option<oneshot::Receiver<Slot<E, S>>>>,
    closing: Mutex<Option<CloseReceipt>>,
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
    ) -> Self
    where
        E: AsRef<dyn std::error::Error + Send + Sync>,
    {
        Self::deferred_with(runtime, path, options, fresh, move |mut connection| {
            initialize(&mut connection)?;
            Ok(connection)
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn from_connection_for_test(runtime: RuntimeHandle, connection: Connection) -> Self {
        Self::from_state(runtime, connection)
    }

    pub fn close(&self) -> Result<(), E>
    where
        E: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        self.close_with(|_| Ok(()))
    }

    /// Final maintenance runs on an opened database only. Even on error the
    /// connection is closed before the caller can release the profile.
    pub fn close_with(
        &self,
        finish: impl FnOnce(&mut Connection) -> Result<(), E> + Send + 'static,
    ) -> Result<(), E>
    where
        E: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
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
        E: From<ConnectionError>
            + From<std::io::Error>
            + AsRef<dyn std::error::Error + Send + Sync>,
    {
        Self::new(
            runtime,
            Slot::Deferred {
                absent: fresh,
                open: Box::new(move |mode| {
                    if matches!(mode, OpenMode::Existing) && !path.try_exists()? {
                        return Ok(None);
                    }
                    open_owned(&path, mode, options, &mut initialize, |error| {
                        is_sqlite_corruption(error.as_ref())
                    })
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
                closing: Mutex::new(None),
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
    /// Normally completion posts a reply on the scheduler after passing the
    /// slot on. A lost slot is settled on a blocking worker before retirement.
    pub fn submit<T: Send + 'static>(
        &self,
        if_absent: Option<T>,
        operation: impl FnOnce(&mut S) -> Result<T, E> + Send + 'static,
        complete: impl FnOnce(Result<T, E>) + Send + 'static,
    ) -> Result<(), RuntimeError> {
        self.submit_inner(if_absent, |_| None, operation, complete)
    }

    /// Check an open database in FIFO order without waking a cold store.
    /// The check must be short, perform no I/O and never enter SQLite.
    /// Only dispatch a blocking operation when maintenance is needed.
    pub fn maintain(
        &self,
        needed: impl FnOnce(&mut S) -> bool + Send + 'static,
        operation: impl FnOnce(&mut S) -> Result<(), E> + Send + 'static,
        complete: impl FnOnce(Result<(), E>) + Send + 'static,
    ) -> Result<(), RuntimeError> {
        self.submit_inner(
            Some(()),
            move |state| (!state.is_some_and(needed)).then_some(()),
            operation,
            complete,
        )
    }

    fn submit_inner<T: Send + 'static>(
        &self,
        if_absent: Option<T>,
        skip: impl FnOnce(Option<&mut S>) -> Option<T> + Send + 'static,
        operation: impl FnOnce(&mut S) -> Result<T, E> + Send + 'static,
        complete: impl FnOnce(Result<T, E>) + Send + 'static,
    ) -> Result<(), RuntimeError> {
        let mut tail = self.queue.tail.lock();
        let previous = tail.take().ok_or(RuntimeError::Closed)?;
        let (send, receive) = oneshot::channel();
        let worker = self.runtime.clone();
        let task = async move {
            let outcome = if let Ok(mut slot) = previous.await {
                let state = match &mut slot {
                    Slot::Open(state) => Some(state),
                    Slot::Deferred { .. } => None,
                };
                if let Some(result) = skip(state) {
                    Ok((slot, Ok(result)))
                } else if slot.is_absent()
                    && let Some(empty) = if_absent
                {
                    Ok((slot, Ok(empty)))
                } else {
                    worker
                        .blocking(move || {
                            let result = slot.run(if_absent, operation);
                            (slot, result)
                        })
                        .await
                        .map_err(|error| (error, None))
                }
            } else {
                Err((RuntimeError::Stopped, Some((skip, if_absent, operation))))
            };
            match outcome {
                Ok((slot, result)) => {
                    let _ = send.send(slot);
                    complete(result);
                }
                Err((error, unused)) => {
                    // Dropping the sender advances a broken FIFO too. Keep it
                    // until the rejected payload and its callback are both done.
                    // Only erase the rejected job. All payloads can share
                    // one blocking cleanup task without boxing successful SQL.
                    let cleanup: Box<dyn FnOnce() + Send> = Box::new(move || {
                        complete(Err(error.into()));
                        drop(unused);
                    });
                    worker
                        .blocking(cleanup)
                        .await
                        .expect("database rejection cleanup panicked");
                    drop(send);
                }
            }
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
        self.execute_or(None, operation)
    }

    /// The same eager admission as execute, with an optional result for a
    /// missing database. Cleanup and sampling must not create an empty store.
    pub fn execute_or<T, F>(
        &self,
        if_absent: Option<T>,
        operation: F,
    ) -> impl Future<Output = Result<T, E>> + Send + use<E, S, T, F>
    where
        T: Send + 'static,
        F: FnOnce(&mut S) -> Result<T, E> + Send + 'static,
    {
        let (send, receive) = oneshot::channel();
        let admitted = self.submit(if_absent, operation, move |result| {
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

    pub fn is_retiring(&self) -> bool {
        self.queue.closing.lock().is_some()
    }
}

impl<E, S> Database<E, S>
where
    E: From<RuntimeError> + Into<Box<dyn std::error::Error + Send + Sync>> + Send + 'static,
    S: Send + 'static,
{
    /// Seal admission once. The partition runtime owns the drain and finalizer,
    /// even if the caller drops the receipt without waiting.
    pub fn retire(&self, finish: impl FnOnce(S) -> Result<(), E> + Send + 'static) -> CloseReceipt {
        self.queue
            .closing
            .lock()
            .get_or_insert_with(|| {
                let previous = self.queue.tail.lock().take();
                let worker = self.runtime.clone();
                CloseReceipt::spawn(&self.runtime, async move {
                    let previous = previous.ok_or(RuntimeError::Stopped)?;
                    let Slot::Open(state) = previous.await.map_err(|_| RuntimeError::Stopped)?
                    else {
                        return Ok(());
                    };
                    worker.blocking(move || finish(state)).await?
                })
                .unwrap_or_else(|error| {
                    CloseReceipt(watch::channel(Some(Err(Arc::new(error) as CloseError))).1)
                })
            })
            .clone()
    }

    pub fn close_state(
        &self,
        finish: impl FnOnce(S) -> Result<(), E> + Send + 'static,
    ) -> Result<(), E> {
        if self.runtime.is_current() {
            return Err(RuntimeError::OwnRuntime.into());
        }
        Ok(self.retire(finish).wait_blocking(&self.runtime)?)
    }
}

// Inspect the typed cause, including SQLite errors wrapped in a backend's
// initialization context. Schema, permission and transient errors propagate.
fn is_sqlite_corruption(mut error: &(dyn std::error::Error + 'static)) -> bool {
    loop {
        if let Some(sql) = error.downcast_ref::<rusqlite::Error>() {
            return crate::classify_error(sql) == crate::ErrorClass::Corruption;
        }
        let Some(source) = error.source() else {
            return false;
        };
        error = source;
    }
}

/// Only for an exclusively owned profile file, before publishing any handle.
/// Import sources and IDB generations use open_disk directly.
pub(crate) fn open_owned<S, E: From<std::io::Error> + From<ConnectionError>>(
    path: &std::path::Path,
    mode: OpenMode,
    options: ConnectionOptions,
    mut initialize: impl FnMut(Connection) -> Result<S, E>,
    is_corrupt: impl Fn(&E) -> bool,
) -> Result<Option<S>, E> {
    if matches!(mode, OpenMode::Create)
        && let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    // A valid header does not guarantee that the first index or table
    // touched by initialization can be read. Retry this whole step at most once.
    let mut open = || {
        open_disk(path, mode, options)
            .map_err(E::from)
            .and_then(&mut initialize)
    };
    match open() {
        Ok(state) => Ok(Some(state)),
        Err(error) if is_corrupt(&error) => {
            drop(error);
            // The failed connection has been dropped. Leave the main file in
            // place until all sidecars are gone, so a failed reset is retryable.
            if !std::fs::symlink_metadata(path)?.is_file() {
                return Err(std::io::Error::other("expected an owned database file").into());
            }
            tracing::warn!(path = %path.display(), "Discarding corrupt profile database");
            for suffix in ["-wal", "-shm", "-journal"] {
                let mut file = path.as_os_str().to_owned();
                file.push(suffix);
                if let Err(error) = std::fs::remove_file(file)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    return Err(error.into());
                }
            }
            std::fs::remove_file(path)?;
            match mode {
                OpenMode::Existing => Ok(None),
                OpenMode::Create => open().map(Some),
            }
        }
        Err(error) => Err(error),
    }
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
