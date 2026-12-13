//! The partition SQL FIFO owns one IndexedDB generation. Idle eviction can
//! release its physical SQLite connection without retiring that generation.
use super::*;
use std::collections::VecDeque;
use tokio::sync::oneshot;

mod commit;

type WaitingTurn = Box<dyn FnOnce(&mut DatabaseOwner) + Send>;

pub(super) struct Owner {
    database: moli_sqlite::Database<DispatchError, DatabaseOwner>,
    #[cfg(test)]
    maintenance_submitted: AtomicU64,
}

pub(super) struct DatabaseOwner {
    pub(super) id: DatabaseId,
    pub(super) config: ServiceConfig,
    pub(super) entry: Option<Entry>,
    state: Arc<Published>,
    terminal_failure: Option<IndexedDbError>,
    streaming: Option<commit::PendingCommit>,
    waiting: VecDeque<WaitingTurn>,
}

fn dispatch_error(error: RuntimeError) -> DispatchError {
    match error {
        RuntimeError::Closed => DispatchError::Closed,
        error => DispatchError::Runtime(error),
    }
}

fn storage_error(error: DispatchError) -> IndexedDbError {
    match error {
        DispatchError::Storage(error) => error,
        error => IndexedDbError::Io(error.to_string()),
    }
}

impl Owner {
    pub(super) fn start(
        runtime: RuntimeHandle,
        id: DatabaseId,
        config: ServiceConfig,
        state: Arc<Published>,
        entry: impl FnOnce(std::sync::Weak<Self>) -> Entry,
    ) -> Arc<Self> {
        Arc::new_cyclic(move |endpoint| {
            let database = DatabaseOwner {
                id,
                config,
                state,
                entry: Some(entry(endpoint.clone())),
                terminal_failure: None,
                streaming: None,
                waiting: VecDeque::new(),
            };
            Self {
                database: moli_sqlite::Database::from_state(runtime, database),
                #[cfg(test)]
                maintenance_submitted: AtomicU64::new(0),
            }
        })
    }

    pub(super) fn submit<T: Send + 'static>(
        self: &Arc<Self>,
        run: impl FnOnce(&mut DatabaseOwner) -> Result<T, IndexedDbError> + Send + 'static,
        completion: impl FnOnce(Result<T, IndexedDbError>) + Send + 'static,
    ) -> Result<(), DispatchError> {
        self.schedule(false, run, completion)
    }

    fn schedule<T: Send + 'static>(
        self: &Arc<Self>,
        during_commit: bool,
        run: impl FnOnce(&mut DatabaseOwner) -> Result<T, IndexedDbError> + Send + 'static,
        completion: impl FnOnce(Result<T, IndexedDbError>) + Send + 'static,
    ) -> Result<(), DispatchError> {
        let endpoint = self.clone();
        // Completion normally runs on the blocking worker, before advancing
        // the FIFO. A lost predecessor or a failed executor can bypass that
        // worker entirely, so keep one fallback for the accepted request.
        let reply = Arc::new(Mutex::new(Some(completion)));
        let running = reply.clone();
        let fallback = self.clone();
        let turn = move |owner: &mut DatabaseOwner| {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if owner.entry.is_none() {
                    return Err(owner.state.failure.lock().clone().unwrap_or_else(|| {
                        IndexedDbError::InvalidState("IndexedDB database owner is closed".into())
                    }));
                }
                let result = run(owner);
                if let Some(entry) = owner.entry.as_mut() {
                    if let Some(connection) = &entry.database {
                        let mut db = connection.lock();
                        if db.connection.is_autocommit() {
                            let _ = db.sync_blob_refs();
                        }
                    }
                    entry.update_idle(Instant::now());
                }
                result
            }))
            .unwrap_or_else(|_| Err(owner.fail_command()));
            let complete = running.lock().take().expect("pending IndexedDB command");
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| complete(result))).is_err()
            {
                owner.fail_command();
            }
            if owner.entry.is_none() {
                endpoint.stop();
            }
        };
        self.database
            .submit(
                None,
                move |owner| {
                    if owner.streaming.is_some() && !during_commit {
                        owner.waiting.push_back(Box::new(turn));
                    } else {
                        turn(owner);
                        owner.drain_waiting();
                    }
                    Ok(())
                },
                move |result| {
                    if let Err(error) = result {
                        fallback.stop();
                        let complete = reply.lock().take();
                        if let Some(complete) = complete {
                            complete(Err(storage_error(error)));
                        }
                    }
                },
            )
            .map_err(dispatch_error)
    }

    pub(super) fn maintain(
        &self,
        now: Instant,
    ) -> Result<oneshot::Receiver<Result<(), IndexedDbError>>, DispatchError> {
        #[cfg(test)]
        self.maintenance_submitted.fetch_add(1, Ordering::Release);
        let (send, receive) = oneshot::channel();
        self.database
            .maintain(
                move |owner| {
                    owner
                        .entry
                        .as_mut()
                        .is_some_and(|entry| entry.idle_expired(now))
                },
                move |owner| {
                    owner
                        .entry()
                        .and_then(|entry| entry.close_if_idle(now))
                        .map_err(DispatchError::Storage)
                },
                move |result| {
                    let _ = send.send(result.map_err(storage_error));
                },
            )
            .map_err(dispatch_error)?;
        Ok(receive)
    }

    pub(super) fn stop(&self) -> moli_sqlite::CloseReceipt {
        self.database.retire(|mut owner| {
            if owner.entry.is_some() {
                owner.close().map_err(DispatchError::Storage)
            } else {
                owner
                    .terminal_failure
                    .take()
                    .map_or(Ok(()), |error| Err(DispatchError::Storage(error)))
            }
        })
    }

    #[cfg(test)]
    pub(super) fn lose_executor_slot(&self) {
        self.database
            .submit::<()>(
                None,
                |_| panic!("injected executor panic"),
                |reply| assert!(reply.is_err()),
            )
            .unwrap();
    }

    #[cfg(test)]
    pub(super) fn maintenance_submitted(&self) -> u64 {
        self.maintenance_submitted.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn is_stopping(&self) -> bool {
        self.database.is_retiring()
    }
}

impl DatabaseOwner {
    fn drain_waiting(&mut self) {
        while self.streaming.is_none()
            && let Some(turn) = self.waiting.pop_front()
        {
            turn(self);
        }
    }

    pub(super) fn entry(&mut self) -> Result<&mut Entry, IndexedDbError> {
        self.entry
            .as_mut()
            .ok_or_else(|| IndexedDbError::InvalidState("stale IndexedDB database client".into()))
    }

    pub(super) fn load_metadata(&mut self) -> Result<CommandResult, IndexedDbError> {
        let config = self.config;
        let entry = self.entry()?;
        let result = entry.metadata(config);
        if matches!(result, Err(IndexedDbError::Corruption(_)))
            && entry.is_cold_generation()
            && let (Some(catalog), Location::Disk { path, .. }) = (&entry.catalog, &entry.location)
            && catalog::inspect_header(path, config.connection, catalog, false)?
                .is_some_and(|probe| probe.identity == *entry.identity)
        {
            // The failed connection has dropped. Keep the name fenced while
            // the normal delete path retires the exact generation. Queued
            // requests on this owner must never open the replacement.
            entry.state.deleting.store(true, Ordering::Release);
            self.run_command(Command::DeleteDatabase, None, Ok(()))?;
        }
        result
    }

    pub(super) fn close(&mut self) -> Result<(), IndexedDbError> {
        let result = self
            .entry
            .as_mut()
            .map_or(Ok(()), |entry| entry.close(self.id));
        self.entry = None;
        if let Err(error) = &result {
            self.terminal_failure.get_or_insert(error.clone());
        }
        result
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Drop for DatabaseOwner {
    fn drop(&mut self) {
        // Losing a blocking task discards its slot. Publish terminal failure
        // and retire handles even when no later command can enter this state.
        if self.entry.is_some() {
            self.fail_command();
        }
        // A forced stop seals the physical queue. Outstanding reads cannot
        // enqueue another continuation. Settle accepted replies in order.
        self.cancel_stream();
        self.drain_waiting();
    }
}

impl DatabaseOwner {
    // A panic invalidates the logical owner. Roll back its transaction and
    // reject work already admitted behind it.
    fn fail_command(&mut self) -> IndexedDbError {
        let error = IndexedDbError::Io("IndexedDB database command panicked".into());
        *self.state.failure.lock() = Some(error.clone());
        self.terminal_failure = Some(error.clone());
        if let Some(mut entry) = self.entry.take() {
            if let Some(db) = entry.database.take() {
                let _ = db.close();
            }
            entry.retire_connections(self.id);
        }
        self.cancel_stream();
        error
    }

    pub(super) fn run(
        &mut self,
        command: Command,
        connection: Option<crate::DatabaseHandle>,
        preflight: Result<(), IndexedDbError>,
    ) -> (
        Result<CommandResult, IndexedDbError>,
        Option<TransactionHandle>,
    ) {
        let transaction = command.transaction();
        let ends_transaction = matches!(
            command,
            Command::Commit { .. }
                | Command::Abort { .. }
                | Command::Close
                | Command::DeleteDatabase
        );
        let mut result = self.run_command(command, connection, preflight);
        let Some(database) = self
            .entry
            .as_mut()
            .and_then(|entry| entry.database.as_mut())
        else {
            return (result, None);
        };
        let reconciled = database.lock().reconcile_transaction();
        match reconciled {
            Ok(_) => (),
            Err(error) => {
                // No owned transaction remains, but SQLite could not confirm
                // rollback. Closing on this worker makes the outcome terminal;
                // never hand the same unowned connection to a new transaction.
                *self
                    .entry
                    .as_ref()
                    .expect("connected entry")
                    .state
                    .failure
                    .lock() = Some(error.clone());
                let _ = self.close();
                return (Err(error), None);
            }
        };
        let entry = self.entry.as_mut().expect("reconciled entry");
        let database = entry.database.as_ref().expect("reconciled owner").lock();
        let active = transaction.filter(|handle| database.transaction_is_active(*handle));
        let finished: Vec<_> = entry
            .transactions
            .keys()
            .copied()
            .filter(|handle| !database.transaction_is_active(*handle))
            .collect();
        if !ends_transaction && transaction.is_some() && active != transaction && result.is_ok() {
            result = Err(IndexedDbError::TransactionInactive(
                "SQL transaction ended while executing a request".into(),
            ));
        }
        drop(database);
        // Publish a writer's committed state before releasing any admissions.
        let metadata = entry.publish();
        for handle in finished {
            entry.finish_admission(handle);
        }
        if active.is_none() && matches!(result, Ok(CommandResult::Unit)) {
            result = Ok(CommandResult::Metadata(metadata));
        }
        (result, active)
    }

    fn run_command(
        &mut self,
        command: Command,
        connection: Option<crate::DatabaseHandle>,
        preflight: Result<(), IndexedDbError>,
    ) -> Result<CommandResult, IndexedDbError> {
        let id = self.id;
        let config = self.config;
        if matches!(command, Command::Close | Command::DeleteDatabase) {
            let deleting = matches!(command, Command::DeleteDatabase);
            let entry = self.entry()?;
            let state = entry.state.clone();
            let catalog = entry.catalog.clone();
            let location = entry.location.clone();
            let charge = entry.charge.clone();
            let result = self.close().and_then(|()| {
                if deleting
                    && let (Some(catalog), Location::Disk { path, .. }) = (catalog, location)
                {
                    *state.replacement.lock() = catalog.retire(&path)?;
                }
                Ok(())
            });
            if deleting {
                match &result {
                    Ok(()) => {
                        charge.set(0);
                        state.deleted.store(true, Ordering::Release);
                    }
                    Err(error) => *state.failure.lock() = Some(error.clone()),
                }
            }
            result?;
            return Ok(CommandResult::Unit);
        }
        self.entry()?
            .run_command(id, command, config, connection, preflight)
    }
}
