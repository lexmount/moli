//! A file owns one FIFO; the partition owns the executor. Logical mutation
//! acceptance never waits for SQLite. Pending data is moved, not copied, into
//! an immutable commit, so its acknowledgement cannot clear newer changes.
use crate::{
    CloseReceipt, ConnectionError, ConnectionOptions, Database, DatabaseLifetime, OpenMode,
    RuntimeError, RuntimeHandle,
};
use parking_lot::Mutex;
use rusqlite::Connection;
use std::{
    fmt,
    path::PathBuf,
    sync::{Arc, mpsc},
    time::Duration,
};
use tokio::sync::{mpsc as async_mpsc, oneshot};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WritebackError {
    message: Arc<str>,
    corruption: bool,
}
impl WritebackError {
    pub fn new(message: impl fmt::Display) -> Self {
        Self {
            message: message.to_string().into(),
            corruption: false,
        }
    }
}
impl fmt::Display for WritebackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for WritebackError {}
impl From<rusqlite::Error> for WritebackError {
    fn from(error: rusqlite::Error) -> Self {
        Self {
            corruption: crate::classify_error(&error) == crate::ErrorClass::Corruption,
            ..Self::new(error)
        }
    }
}
impl From<RuntimeError> for WritebackError {
    fn from(error: RuntimeError) -> Self {
        Self::new(error)
    }
}
impl From<ConnectionError> for WritebackError {
    fn from(error: ConnectionError) -> Self {
        match error {
            ConnectionError::Sqlite(error) => Self::from(error),
            other => Self::new(other),
        }
    }
}
impl From<std::io::Error> for WritebackError {
    fn from(error: std::io::Error) -> Self {
        Self::new(error)
    }
}
type Result<T> = std::result::Result<T, WritebackError>;

pub trait WriteBatch: Default + Send + 'static {
    fn is_empty(&self) -> bool;
    /// Compose chronological deltas: self happened before newer.
    fn merge(&mut self, newer: Self);
    /// Commit atomically.
    fn write(&self, connection: &mut Connection) -> Result<()>;
}
#[derive(Clone, Copy)]
pub struct WritebackPolicy {
    pub delay: Duration,
    pub early_commit_operations: Option<usize>,
}
struct Pending<B> {
    batch: B,
    operations: usize,
    first_dirty: Option<tokio::time::Instant>,
    closed: bool,
}

// Only the SQL FIFO touches failed edits. Their order relative to a new
// batch or a snapshot follows directly from admission to that FIFO.
struct Writer<B> {
    connection: Connection,
    retained: Option<B>,
}
impl<B: WriteBatch> Writer<B> {
    fn commit(&mut self, newer: B) -> Result<()> {
        let batch = match self.retained.take() {
            Some(mut older) => {
                older.merge(newer);
                older
            }
            None => newer,
        };
        if batch.is_empty() {
            return Ok(());
        }
        let result = batch.write(&mut self.connection);
        if let Err(error) = &result {
            // Keep the accepted edits ahead of newer ones. The next batch,
            // ordered query, flush or close retries them without an idle loop.
            tracing::warn!(%error, batch = std::any::type_name::<B>(), "SQLite persistence batch retained");
            self.retained = Some(batch);
        }
        result
    }
}
// An initializer can fail before the FIFO invokes the commit closure. The
// closure is dropped before the next turn receives the unopened slot. Keep
// its batch in that slot's initializer until the first successful open.
struct Sealed<B: WriteBatch> {
    batch: Option<B>,
    unopened: Arc<Mutex<Option<B>>>,
}
impl<B: WriteBatch> Sealed<B> {
    fn commit(mut self, writer: &mut Writer<B>) -> Result<()> {
        writer.commit(self.batch.take().expect("commit once"))
    }
}
impl<B: WriteBatch> Drop for Sealed<B> {
    fn drop(&mut self) {
        if let Some(batch) = self.batch.take()
            && !batch.is_empty()
        {
            self.unopened
                .lock()
                .get_or_insert_with(B::default)
                .merge(batch);
        }
    }
}

struct Shared<B> {
    unopened: Arc<Mutex<Option<B>>>,
    pending: Mutex<Pending<B>>,
    database: Database<WritebackError, Writer<B>>,
}
pub struct WritebackClient<B> {
    shared: Arc<Shared<B>>,
    // The timer only needs to know that its deadline may have changed.
    wake: async_mpsc::Sender<()>,
    runtime: RuntimeHandle,
}
impl<B> Clone for WritebackClient<B> {
    fn clone(&self) -> Self {
        Self {
            shared: self.shared.clone(),
            wake: self.wake.clone(),
            runtime: self.runtime.clone(),
        }
    }
}
pub struct WritebackOwner<B: WriteBatch> {
    client: WritebackClient<B>,
    finished: CloseReceipt,
}
impl<B: WriteBatch> WritebackOwner<B> {
    /// Open and validate immediately, for callers such as explicit imports.
    pub fn open(
        path: PathBuf,
        mode: OpenMode,
        runtime: RuntimeHandle,
        policy: WritebackPolicy,
        initialize: impl FnMut(&mut Connection) -> Result<()> + Send + 'static,
    ) -> Result<Self> {
        let owner = Self::deferred(
            path,
            mode,
            DatabaseLifetime::Persistent,
            runtime,
            policy,
            initialize,
        )?;
        owner.client.query(|_| Ok(()))?;
        Ok(owner)
    }
    /// Prepare a store without filesystem access. The first query or nonempty
    /// commit opens it; schema initialization and close also run in blocking work.
    pub fn deferred(
        path: PathBuf,
        mode: OpenMode,
        lifetime: DatabaseLifetime,
        runtime: RuntimeHandle,
        policy: WritebackPolicy,
        mut initialize: impl FnMut(&mut Connection) -> Result<()> + Send + 'static,
    ) -> Result<Self> {
        let (client, finished) = WritebackClient::start(runtime, policy, move || {
            let options = ConnectionOptions {
                lifetime,
                ..Default::default()
            };
            let mut prepare = |mut connection: Connection| {
                initialize(&mut connection)?;
                Ok(connection)
            };
            match mode {
                OpenMode::Create => Ok(crate::database::open_owned(
                    &path,
                    mode,
                    options,
                    prepare,
                    |error: &WritebackError| error.corruption,
                )?
                .expect("create opens a database")),
                OpenMode::Existing => prepare(crate::open_disk(&path, mode, options)?),
            }
        })?;
        Ok(Self { client, finished })
    }
    pub fn client(&self) -> WritebackClient<B> {
        self.client.clone()
    }
    pub fn close(&self) -> Result<()> {
        if self.client.runtime.is_current() {
            return Err(WritebackError::new(
                "cannot close a database from its SQL executor",
            ));
        }
        self.client.request_close();
        Ok(self.finished.wait_blocking(&self.client.runtime)?)
    }
}
impl<B: WriteBatch> Drop for WritebackOwner<B> {
    fn drop(&mut self) {
        // The native partition closes explicitly and observes the receipt.
        // Drop still seals admission if startup unwinds before that boundary.
        self.client.request_close();
        if !self.client.runtime.is_current() {
            let _ = self.finished.wait_blocking(&self.client.runtime);
        }
    }
}
impl<B: WriteBatch> WritebackClient<B> {
    /// A private SQLite database for test fixtures. Its connection follows its clients.
    #[cfg(feature = "test-support")]
    pub fn deferred_in_memory(
        runtime: RuntimeHandle,
        policy: WritebackPolicy,
        mut initialize: impl FnMut(&mut Connection) -> Result<()> + Send + 'static,
    ) -> Result<Self> {
        Self::start(runtime, policy, move || {
            let mut connection = crate::open_private_memory(ConnectionOptions::default())
                .map_err(WritebackError::new)?;
            initialize(&mut connection)?;
            Ok(connection)
        })
        .map(|(client, _)| client)
    }

    fn start(
        runtime: RuntimeHandle,
        policy: WritebackPolicy,
        open: impl FnMut() -> Result<Connection> + Send + 'static,
    ) -> Result<(Self, CloseReceipt)> {
        if runtime.is_current() {
            return Err(WritebackError::new(
                "cannot open a database from its SQL executor",
            ));
        }
        let (client, receiver) = Self::pair(runtime.clone(), open);
        let shared = client.shared.clone();
        let finished = CloseReceipt::spawn(&runtime, async move {
            let result = run_timer(&shared, receiver, policy).await;
            shared.pending.lock().closed = true;
            result
        })?;
        Ok((client, finished))
    }

    fn pair(
        runtime: RuntimeHandle,
        mut open: impl FnMut() -> Result<Connection> + Send + 'static,
    ) -> (Self, async_mpsc::Receiver<()>) {
        let (wake, receiver) = async_mpsc::channel(1);
        let unopened = Arc::new(Mutex::new(None));
        let retry = unopened.clone();
        let database = Database::lazy(runtime.clone(), move || {
            Ok(Writer {
                connection: open()?,
                retained: retry.lock().take(),
            })
        });
        let shared = Arc::new(Shared {
            unopened,
            pending: Mutex::new(Pending {
                batch: B::default(),
                operations: 0,
                first_dirty: None,
                closed: false,
            }),
            database,
        });
        (
            Self {
                shared,
                wake,
                runtime,
            },
            receiver,
        )
    }

    /// Publish the native cache and accepted delta under the same admission
    /// gate. The closure never enters V8 or performs SQL.
    pub fn accept<T, E: From<WritebackError>>(
        &self,
        mutation: impl FnOnce() -> std::result::Result<(T, B), E>,
    ) -> std::result::Result<T, E> {
        let mut pending = self.shared.pending.lock();
        if pending.closed {
            return Err(WritebackError::new("database is closed").into());
        }
        let (result, batch) = mutation()?;
        if !batch.is_empty() {
            pending.batch.merge(batch);
            pending.operations = pending.operations.saturating_add(1);
            pending
                .first_dirty
                .get_or_insert_with(tokio::time::Instant::now);
            let _ = self.wake.try_send(());
        }
        Ok(result)
    }
    pub fn record(&self, batch: B) -> Result<()> {
        self.accept(|| Ok(((), batch)))
    }
    /// Only the cold-load native bridge uses this on a V8 owner. Completion
    /// comes directly from the SQL worker; it cannot depend on a JS task.
    pub fn query<T: Send + 'static>(
        &self,
        query: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        if self.runtime.is_current() {
            return Err(WritebackError::new(
                "cannot synchronously query the SQL executor from itself",
            ));
        }
        self.submit(false, query)?
            .recv()
            .map_err(|_| WritebackError::new("database stopped before its query reply"))?
    }

    pub fn flush(&self) -> Result<()> {
        if self.runtime.is_current() {
            return Err(WritebackError::new(
                "cannot synchronously flush the SQL executor from itself",
            ));
        }
        self.submit_flush()?
            .recv()
            .map_err(|_| WritebackError::new("database stopped before its flush receipt"))?
    }

    fn submit_flush(&self) -> Result<mpsc::Receiver<Result<()>>> {
        let (reply, receipt) = mpsc::channel();
        let mut pending = self.shared.pending.lock();
        if pending.closed {
            return Err(WritebackError::new("database is closed"));
        }
        self.shared.commit(&mut pending, move |result| {
            let _ = reply.send(result);
        })?;
        Ok(receipt)
    }

    fn request_close(&self) {
        self.shared.pending.lock().closed = true;
        let _ = self.wake.try_send(());
    }

    /// Enqueue SQL work after exactly the edits accepted before this call.
    /// Later writes may be admitted without waiting for the result.
    pub fn submit_after_writes<T: Send + 'static>(
        &self,
        query: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<mpsc::Receiver<Result<T>>> {
        self.submit(true, query)
    }

    fn submit<T: Send + 'static>(
        &self,
        include_writes: bool,
        query: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<mpsc::Receiver<Result<T>>> {
        let (reply, receipt) = mpsc::channel();
        let mut pending = self.shared.pending.lock();
        if pending.closed {
            return Err(WritebackError::new("database is closed"));
        }
        let writes = include_writes.then(|| self.shared.seal(&mut pending));
        // Seal and submit under one lock so a timer or another snapshot
        // cannot overtake the accepted edits. The query shares the SQL turn.
        self.shared.database.submit(
            None,
            move |writer| {
                if let Some(batch) = writes {
                    batch.commit(writer)?;
                }
                query(&mut writer.connection)
            },
            move |result| {
                let _ = reply.send(result);
            },
        )?;
        Ok(receipt)
    }

    pub fn ensure_open(&self) -> Result<()> {
        if self.shared.pending.lock().closed {
            Err(WritebackError::new("database is closed"))
        } else {
            Ok(())
        }
    }
}

fn take_batch<B: WriteBatch>(pending: &mut Pending<B>) -> B {
    pending.operations = 0;
    pending.first_dirty = None;
    std::mem::take(&mut pending.batch)
}

impl<B: WriteBatch> Shared<B> {
    fn seal(&self, pending: &mut Pending<B>) -> Sealed<B> {
        Sealed {
            batch: Some(take_batch(pending)),
            unopened: self.unopened.clone(),
        }
    }

    fn commit(
        &self,
        pending: &mut Pending<B>,
        reply: impl FnOnce(Result<()>) + Send + 'static,
    ) -> Result<()> {
        let batch = self.seal(pending);
        // An empty barrier still reports earlier errors and retries retained
        // writes, but it never opens a completely unused file.
        self.database.submit(
            batch
                .batch
                .as_ref()
                .is_none_or(WriteBatch::is_empty)
                .then_some(()),
            move |writer| batch.commit(writer),
            reply,
        )?;
        Ok(())
    }
}

async fn run_timer<B: WriteBatch>(
    shared: &Shared<B>,
    mut wake: async_mpsc::Receiver<()>,
    policy: WritebackPolicy,
) -> Result<()> {
    loop {
        let deadline = commit_deadline(&shared.pending.lock(), policy);
        let disconnected = tokio::select! {
            result = wake.recv() => result.is_none(),
            _ = async {match deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }} => false,
        };
        let (send, receive) = oneshot::channel();
        let closing = {
            let mut pending = shared.pending.lock();
            pending.closed |= disconnected;
            if !pending.closed
                && !commit_deadline(&pending, policy)
                    .is_some_and(|at| at <= tokio::time::Instant::now())
            {
                continue;
            }
            shared.commit(&mut pending, move |result| {
                let _ = send.send(result);
            })?;
            pending.closed
        };
        let committed = receive.await.map_err(|_| RuntimeError::Stopped)?;
        if closing {
            let closed = shared
                .database
                .retire(|writer| writer.connection.close().map_err(|(_, e)| e.into()))
                .wait()
                .await
                .map_err(WritebackError::from);
            return committed.and(closed);
        }
    }
}

fn commit_deadline<B>(
    pending: &Pending<B>,
    policy: WritebackPolicy,
) -> Option<tokio::time::Instant> {
    if pending.operations > 0
        && policy
            .early_commit_operations
            .is_some_and(|limit| pending.operations >= limit)
    {
        Some(tokio::time::Instant::now())
    } else {
        pending.first_dirty.map(|since| since + policy.delay)
    }
}

#[cfg(test)]
mod tests;
