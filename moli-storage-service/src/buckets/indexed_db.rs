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
        if client.is_closed() || client.identity().owner_key != self.indexed_db_key().as_bytes() {
            completion(Err(IndexedDbError::InvalidState(
                "IndexedDB database is closed or belongs to another bucket".into(),
            )));
            return Ok(());
        }
        let submission = self.storage_service.admit()?;
        let completion = move |reply| {
            drop(submission);
            completion(reply);
        };
        let completion = Arc::new(Mutex::new(Some(completion)));
        let Command::Commit { transaction, .. } = command else {
            // The SQL transaction is still private. Resolve Blob inputs now,
            // then perform a single cross-backend check at commit.
            if command.has_deferred_blob_bytes() {
                command.prepare_blob_bytes(move |command, prepared| {
                    submit_indexed_db_checked(client, command, None, prepared, completion);
                });
            } else {
                submit_indexed_db_checked(client, command, None, Ok(()), completion);
            }
            return Ok(());
        };
        let quota = self
            .storage_service
            .reserve_quota_commit_async(self.locator.clone());
        let owner = self.clone();
        self.store.spawn(async move {
            let (reservation, check) = match quota.await {
                Ok(token) => (Some(token), owner.indexed_db_quota_check(&client).await),
                Err(error) => (None, Err(IndexedDbError::Io(error.to_string()))),
            };
            let preflight = check.as_ref().map(|_| ()).map_err(Clone::clone);
            let command = Command::Commit {
                transaction,
                quota: check.ok(),
            };
            submit_indexed_db_checked(client, command, reservation, preflight, completion);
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
        let (quota, other_backends) = self
            .quota_and_non_indexed_db_usage()
            .await
            .map_err(|error| IndexedDbError::InvalidState(error.to_string()))?;
        let all_databases = self
            .indexed_db_usage()
            .await
            .map_err(|error| IndexedDbError::InvalidState(error.to_string()))?;
        Ok(QuotaCheck {
            quota,
            committed_usage: other_backends.saturating_add(all_databases),
        })
    }
}

fn submit_indexed_db_checked(
    client: DatabaseClient,
    command: Command,
    reservation: Option<crate::StorageQuotaReservation>,
    preflight: Result<(), IndexedDbError>,
    completion: SharedIndexedDbCompletion<impl FnOnce(IndexedDbReply) + Send + 'static>,
) {
    // A submit failure has no SQL rollback receipt. Keep it separate from
    // a preflight failure that the SQL owner has reconciled.
    let delivered = completion.clone();
    let submitted = client.submit_checked(command, preflight, move |reply| {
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
