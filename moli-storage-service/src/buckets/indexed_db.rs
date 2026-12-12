//! SQL submissions retain the shared bucket reservation through publication.
//! Quota contention occupies no worker; usage sampling is off V8 and SQL.

use super::*;
use moli_indexeddb::{
    IndexedDbError,
    sqlite::{
        QuotaCheck,
        service::{Command, Completion, DatabaseClient},
    },
};

#[cfg(test)]
mod tests;

type IndexedDbReply = Result<Completion, IndexedDbError>;
type SharedIndexedDbCompletion<F> = Arc<Mutex<Option<F>>>;

fn complete_indexed_db(
    completion: &SharedIndexedDbCompletion<impl FnOnce(IndexedDbReply)>,
    result: IndexedDbReply,
) {
    let completion = completion.lock().take();
    if let Some(completion) = completion {
        completion(result);
    }
}

impl StorageBucketQuotaOwner {
    pub fn dispatch_indexed_db(
        &self,
        client: DatabaseClient,
        command: Command,
        completion: impl FnOnce(IndexedDbReply) + Send + 'static,
    ) -> Result<(), crate::StorageServiceDispatchError> {
        if client.is_closed() {
            completion(Err(IndexedDbError::InvalidState(
                "IndexedDB database is closed".into(),
            )));
            return Ok(());
        }
        let submission = self.storage_service.admit()?;
        let completion = move |reply| {
            drop(submission);
            completion(reply);
        };
        let completion = Arc::new(Mutex::new(Some(completion)));
        if !command.has_deferred_blob_bytes() {
            return self.dispatch_prepared_indexed_db(client, command, completion);
        }

        let owner = self.clone();
        // Read a lazy attachment before taking quota or submitting a write
        // to the destination SQL owner. The submission is already tracked.
        command.prepare_blob_bytes(move |command, prepared| {
            if let Err(error) = prepared {
                submit_indexed_db_checked(client, command, None, Err(error), completion);
            } else if let Err(error) =
                owner.dispatch_prepared_indexed_db(client, command, completion.clone())
            {
                complete_indexed_db(&completion, Err(IndexedDbError::Io(error.to_string())));
            }
        });
        Ok(())
    }

    fn dispatch_prepared_indexed_db(
        &self,
        client: DatabaseClient,
        command: Command,
        completion: SharedIndexedDbCompletion<impl FnOnce(IndexedDbReply) + Send + 'static>,
    ) -> Result<(), crate::StorageServiceDispatchError> {
        let quota = self
            .storage_service
            .reserve_quota_commit_async(self.locator.clone());
        let owner = self.clone();
        self.store.spawn(async move {
            let (reservation, check) = match quota.await {
                Ok(token) => (Some(token), owner.indexed_db_quota_check(&client).await),
                Err(error) => (None, Err(IndexedDbError::Io(error.to_string()))),
            };
            submit_indexed_db_checked(client, command, reservation, check, completion);
        })
    }

    async fn indexed_db_quota_check(
        &self,
        client: &DatabaseClient,
    ) -> Result<QuotaCheck, IndexedDbError> {
        if client.is_closed() {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB database is closed".into(),
            ));
        }
        let storage_key = self.indexed_db_key();
        if client.identity().owner_key != storage_key.as_bytes() {
            return Err(IndexedDbError::InvalidState(
                "IndexedDB quota owner belongs to another bucket".into(),
            ));
        }
        let (quota, other_backends) = self
            .quota_and_non_indexed_db_usage()
            .await
            .map_err(|error| IndexedDbError::InvalidState(error.to_string()))?;
        let all_databases = self
            .indexed_db_usage()
            .await
            .map_err(|error| IndexedDbError::InvalidState(error.to_string()))?;
        let own = client
            .committed()
            .ok_or_else(|| {
                IndexedDbError::InvalidState("IndexedDB committed usage is unavailable".into())
            })?
            .usage;
        let other_databases = all_databases.checked_sub(own).ok_or_else(|| {
            IndexedDbError::Corruption(
                "IndexedDB aggregate usage is smaller than this database".into(),
            )
        })?;
        Ok(QuotaCheck {
            quota,
            other_usage: other_backends.saturating_add(other_databases),
        })
    }
}

fn submit_indexed_db_checked(
    client: DatabaseClient,
    mut command: Command,
    reservation: Option<crate::StorageQuotaReservation>,
    check: Result<QuotaCheck, IndexedDbError>,
    completion: SharedIndexedDbCompletion<impl FnOnce(IndexedDbReply) + Send + 'static>,
) {
    let is_write = matches!(command, Command::Write { .. } | Command::FinishWrite { .. });
    if let Ok(check) = &check {
        match &mut command {
            Command::Write { quota, .. } | Command::FinishWrite { quota, .. } => {
                *quota = Some(check.database_limit());
            }
            Command::Commit { quota, .. } => *quota = Some(*check),
            _ => {}
        }
    }
    let preflight = check.as_ref().map(|_| ()).map_err(Clone::clone);
    // A submit failure has no SQL rollback receipt. Keep it separate from
    // a preflight failure that the SQL owner has reconciled.
    let delivered = completion.clone();
    let submitted = client.submit_checked(command, preflight, move |mut reply| {
        if is_write
            && let Ok(check) = check
            && let Err(IndexedDbError::QuotaExceeded { requested, .. }) = &reply.result
        {
            reply.result = Err(IndexedDbError::QuotaExceeded {
                quota: check.quota,
                requested: check.other_usage.saturating_add(*requested),
            });
        }
        // Native metadata and admission have been published. Release quota
        // and the submission before waking the renderer owner.
        drop(reservation);
        complete_indexed_db(&delivered, Ok(reply));
    });
    if let Err(error) = submitted {
        complete_indexed_db(
            &completion,
            Err(IndexedDbError::Resource(error.to_string())),
        );
    }
}
