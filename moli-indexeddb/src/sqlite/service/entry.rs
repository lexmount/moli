//! Operations on one database, independent of worker routing.

use super::*;

impl Entry {
    pub(super) fn metadata(
        &mut self,
        config: ServiceConfig,
    ) -> Result<CommandResult, IndexedDbError> {
        self.check_live()?;
        self.idle_since = None;
        if self.initialized
            && let Some(metadata) = self.state.metadata.read().as_ref()
        {
            return Ok(CommandResult::Metadata(metadata.clone()));
        }
        self.connect(config)?;
        Ok(CommandResult::Metadata(self.publish()))
    }

    fn check_live(&self) -> Result<(), IndexedDbError> {
        if self.state.closed.load(Ordering::Acquire) {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB database is retired".into(),
            ));
        }
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        Ok(())
    }

    pub(super) fn is_cold_generation(&self) -> bool {
        !self.initialized && self.state.discovered.is_some() && self.state.metadata.read().is_none()
    }

    pub(super) fn connect(&mut self, config: ServiceConfig) -> Result<(), IndexedDbError> {
        self.check_live()?;
        self.idle_since = None;
        if self.database.is_some() {
            return Ok(());
        }
        let entry = self;
        let result = (|| {
            if let Some(probe) = entry.probed.take() {
                let mut db = Database::from_verified_connection(
                    probe,
                    entry.identity.clone(),
                    entry.state.schema_ids.clone(),
                )?;
                db.sweep_objects()?;
                return Ok(ConnectionOwner::new(db, &entry.location));
            }
            if let Some(path) = entry.location.disk_path()
                && let Some(connection) =
                    ConnectionOwner::resume(path, &entry.identity, entry.state.schema_ids.clone())?
            {
                return Ok(connection);
            }
            let (connection, create) = match &entry.location {
                #[cfg(any(test, feature = "test-support"))]
                Location::Memory if !entry.initialized => {
                    (moli_sqlite::open_private_memory(config.connection), true)
                }
                #[cfg(any(test, feature = "test-support"))]
                Location::Memory => {
                    return Err(IndexedDbError::InvalidState(
                        "private memory database cannot be recreated".into(),
                    ));
                }
                Location::Disk { path, mode } => {
                    #[cfg(test)]
                    if let Some(catalog) = &entry.catalog {
                        catalog.boundary(super::catalog::Boundary::Opening)?;
                    }
                    if let Some(catalog) = &entry.catalog
                        && !entry.initialized
                        && matches!(mode, OpenMode::Create)
                    {
                        catalog.prepare(path, &entry.identity, entry.path_prepared)?;
                        entry.path_prepared = true;
                        entry.charge.set(0);
                    }
                    let mode = if entry.initialized {
                        OpenMode::Existing
                    } else {
                        *mode
                    };
                    (
                        moli_sqlite::open_disk(path, mode, config.connection),
                        matches!(mode, OpenMode::Create),
                    )
                }
            };
            let mut connection = connection.map_err(|error| match error {
                moli_sqlite::ConnectionError::Sqlite(error) => IndexedDbError::from(error),
                other => IndexedDbError::Io(other.to_string()),
            })?;
            if create {
                #[cfg(test)]
                if let Some(catalog) = &entry.catalog
                    && catalog.take_fault(super::catalog::Boundary::SchemaFull)
                {
                    connection.pragma_update(None, "max_page_count", 1)?;
                }
                Database::initialize(&mut connection, &entry.identity)?;
                // Loading schema can fail after the creating schema was
                // committed. A retry must open that disk generation, not try
                // to create a second schema over it. Unpublished private memory
                // is disposable until its first successful open.
                if entry.location.disk_path().is_some() {
                    entry.initialized = true;
                }
            }
            let mut db = Database::open_shared(
                connection,
                entry.identity.clone(),
                entry.state.schema_ids.clone(),
            )?;
            if entry.is_cold_generation() {
                db.sweep_objects()?;
            }
            Ok(ConnectionOwner::new(db, &entry.location))
        })();
        match result {
            Ok(owner) => {
                let mut database = owner.lock();
                if let Some(previous) = entry.state.metadata.read().as_ref() {
                    if previous.as_ref() != database.committed().as_ref() {
                        let error = corruption("IndexedDB changed outside its database owner");
                        entry.failure = Some(error.clone());
                        *entry.state.failure.lock() = Some(error.clone());
                        drop(database);
                        owner.close()?;
                        return Err(error);
                    }
                    // Reopening a file does not change its published schema.
                    database.committed = previous.clone();
                }
                entry.charge.set(database.committed_bytes);
                database.charge = Some(entry.charge.clone());
                drop(database);
                entry.database = Some(owner);
                if entry.location.disk_path().is_some() {
                    entry.candidate.insert();
                }
                entry.initialized = true;
                entry.publish();
                Ok(())
            }
            Err(error) => {
                // The owner will retire this generation in the current turn.
                // Keep charging its file until retirement succeeds.
                if matches!(error, IndexedDbError::Corruption(_)) && entry.is_cold_generation() {
                    return Err(error);
                }
                // A missing known generation is data loss, not temporary FD
                // pressure. Keep it terminal and never replace it with a new DB.
                let missing_existing = match &entry.location {
                    Location::Disk { path, mode }
                        if entry.initialized || matches!(mode, OpenMode::Existing) =>
                    {
                        std::fs::symlink_metadata(path)
                            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                    }
                    _ => false,
                };
                if missing_existing
                    || !matches!(error, IndexedDbError::Resource(_) | IndexedDbError::Io(_))
                {
                    entry.failure = Some(error.clone());
                    *entry.state.failure.lock() = Some(error.clone());
                }
                Err(error)
            }
        }
    }

    pub(super) fn run_command(
        &mut self,
        id: DatabaseId,
        command: Command,
        config: ServiceConfig,
        connection: Option<crate::DatabaseHandle>,
        preflight: Result<(), IndexedDbError>,
    ) -> Result<CommandResult, IndexedDbError> {
        self.connect(config)?;
        let entry = self;
        let mut database = entry.database.as_ref().expect("connected owner").lock();
        if let Err(error) = preflight {
            match command {
                Command::Write { transaction, .. } => {
                    database.ready(transaction)?;
                }
                Command::FinishWrite {
                    transaction,
                    request,
                    ..
                } => {
                    database.cancel_write(transaction, request)?;
                }
                Command::Commit { transaction, .. } => {
                    database.abort(transaction)?;
                }
                _ => {
                    return Err(IndexedDbError::InvalidState(
                        "unsupported SQL preflight rejection".into(),
                    ));
                }
            }
            return Err(error);
        }
        match command {
            Command::Begin {
                transaction,
                mode,
                stores,
                version,
                admission,
            } => {
                if let Some(connection) = connection
                    && !entry.state.connections.lock().contains_key(&connection)
                {
                    return Err(IndexedDbError::InvalidState(
                        "SQL connection is closed".into(),
                    ));
                }
                if mode != TransactionMode::VersionChange {
                    let key = queue_key(id);
                    let Some(request) = admission.as_ref() else {
                        return Err(IndexedDbError::InvalidState(
                            "regular SQL transactions require admission".into(),
                        ));
                    };
                    if !request.belongs_to(&entry.admissions)
                        || !request.matches_key(&key.0, &key.1)
                        || request.mode() != mode
                        || request
                            .stores()
                            .into_iter()
                            .collect::<std::collections::BTreeSet<_>>()
                            != stores
                        || !request.claim_start()
                    {
                        return Err(IndexedDbError::InvalidState(
                            "invalid or unready transaction admission".into(),
                        ));
                    }
                } else if admission.is_some() {
                    return Err(IndexedDbError::InvalidState(
                        "upgrade transaction cannot reuse regular admission".into(),
                    ));
                }
                match database.begin(transaction, mode, stores, version) {
                    Ok(()) => {
                        entry.transactions.insert(
                            transaction,
                            StartedTransaction {
                                connection: connection.or_else(|| {
                                    admission.as_ref().map(TransactionRequestHandle::database)
                                }),
                                admission,
                            },
                        );
                        Ok(CommandResult::Unit)
                    }
                    Err(error) => {
                        if let Some(admission) = admission {
                            admission.finish();
                        }
                        Err(error)
                    }
                }
            }
            Command::CreateStore {
                transaction,
                store,
                name,
                options,
            } => database
                .create_object_store(transaction, store, &name, options)
                .map(|_| CommandResult::Unit),
            Command::DeleteStore { transaction, store } => database
                .delete_object_store(transaction, store)
                .map(|_| CommandResult::Unit),
            Command::RenameStore {
                transaction,
                store,
                new_name,
            } => database
                .rename_object_store(transaction, store, &new_name)
                .map(|_| CommandResult::Unit),
            Command::CreateIndex {
                transaction,
                store,
                index,
                name,
                options,
            } => database
                .create_index(transaction, store, index, &name, options)
                .map(|_| CommandResult::Unit),
            Command::DeleteIndex {
                transaction,
                store,
                index,
            } => database
                .delete_index(transaction, store, index)
                .map(|_| CommandResult::Unit),
            Command::RenameIndex {
                transaction,
                store,
                index,
                new_name,
            } => database
                .rename_index(transaction, store, index, &new_name)
                .map(|_| CommandResult::Unit),
            Command::PrepareWrite {
                transaction,
                store,
                add_only,
            } => database
                .prepare_write(transaction, store, None, add_only)
                .map(CommandResult::Prepared),
            Command::Write {
                transaction,
                store,
                key,
                value,
                indexes,
                add_only,
            } => database
                .write(
                    transaction,
                    store,
                    RecordWrite {
                        key,
                        value,
                        indexes,
                        add_only,
                    },
                )
                .map(CommandResult::Key),
            Command::FinishWrite {
                transaction,
                request,
                value,
                indexes,
            } => database
                .finish_write(transaction, request, value, indexes)
                .map(CommandResult::Key),
            Command::CancelWrite {
                transaction,
                request,
            } => database
                .cancel_write(transaction, request)
                .map(|_| CommandResult::Unit),
            Command::BackfillIndex {
                transaction,
                store,
                index,
                primary_key,
                keys,
            } => database
                .backfill_index_record(transaction, store, index, &primary_key, keys)
                .map(|_| CommandResult::Unit),
            Command::Query {
                transaction,
                store,
                query,
            } => database
                .query(transaction, store, &query)
                .map(CommandResult::Records),
            Command::QueryPage {
                transaction,
                store,
                query,
            } => database
                .query_page(transaction, store, &query)
                .map(CommandResult::RecordPage),
            Command::Count {
                transaction,
                store,
                source,
                range,
            } => database
                .query_count(transaction, store, &source, &range)
                .map(CommandResult::Count),
            Command::Delete {
                transaction,
                store,
                range,
            } => database
                .delete_range(transaction, store, &range)
                .map(|_| CommandResult::Unit),
            Command::Commit { transaction, quota } => {
                let before = database.committed_bytes;
                let result = database
                    .commit_with_quota(transaction, quota)
                    .map(|_| CommandResult::Unit);
                if result.is_ok() && before != database.committed_bytes {
                    entry.charge.set(database.committed_bytes);
                }
                if result.is_err() && database.is_transaction_active() {
                    let _ = database.abort(transaction);
                }
                result
            }
            Command::Abort { transaction } => {
                database.abort(transaction).map(|_| CommandResult::Unit)
            }
            Command::Close | Command::DeleteDatabase => {
                unreachable!("close handled without reopening")
            }
        }
    }
}
