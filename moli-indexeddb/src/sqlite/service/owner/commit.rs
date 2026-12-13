//! A commit is one logical turn. Between writes we release the physical SQL
//! worker and connection lock so even a slice of this database can feed it.
use super::*;
use moli_file_api::{BlobData, body_data::read_body_on_worker};
use std::sync::Weak;

type Outcome = (
    Result<CommandResult, IndexedDbError>,
    Option<TransactionHandle>,
);
type Reply = Box<dyn FnOnce(Result<Outcome, IndexedDbError>) + Send>;

pub(super) struct PendingCommit {
    transaction: TransactionHandle,
    quota: Option<QuotaCheck>,
    inputs: VecDeque<(i64, BlobData)>,
    offset: usize,
    complete: Reply,
}

impl Owner {
    pub(in crate::sqlite::service) fn submit_commit(
        self: &Arc<Self>,
        transaction: TransactionHandle,
        quota: Option<QuotaCheck>,
        complete: impl FnOnce(Result<Outcome, IndexedDbError>) + Send + 'static,
    ) -> Result<(), DispatchError> {
        let endpoint = Arc::downgrade(self);
        let reply = Arc::new(Mutex::new(Some(complete)));
        let delayed = reply.clone();
        self.submit(
            move |owner| {
                let command = Command::Commit { transaction, quota };
                let connection = owner.entry()?.database.clone();
                if let Some(connection) = connection
                    && let mut database = connection.lock()
                    && database.active_transaction() == Some(transaction)
                    && database.ready(transaction).is_ok()
                {
                    let inputs = database
                        .active
                        .as_mut()
                        .expect("writer")
                        .blobs
                        .take_deferred();
                    if !inputs.is_empty() {
                        // Reject a stream that cannot possibly fit even with full
                        // page reuse. The final check includes every written chunk.
                        if let Some(check) = quota {
                            let payload = inputs.iter().fold(0u64, |total, (_, data)| {
                                total.saturating_add(data.len() as u64)
                            });
                            if let Err(error) =
                                check.check(payload.saturating_sub(database.committed_bytes))
                            {
                                drop(database);
                                return Ok(Some(owner.run(command, None, Err(error))));
                            }
                        }
                        owner.streaming = Some(PendingCommit {
                            transaction,
                            quota,
                            inputs,
                            offset: 0,
                            complete: Box::new(delayed.lock().take().expect("commit reply")),
                        });
                        owner.pull_chunk(endpoint);
                        return Ok(None);
                    }
                }
                Ok(Some(owner.run(command, None, Ok(()))))
            },
            move |result| {
                if let Some(complete) = reply.lock().take() {
                    complete(result.map(|outcome| outcome.expect("immediate commit")));
                }
            },
        )
    }

    fn accept_chunk(self: &Arc<Self>, bytes: Result<Vec<u8>, IndexedDbError>) {
        let endpoint = Arc::downgrade(self);
        // A sealed queue settles the pending commit in the finalizer.
        let _ = self.schedule(
            true,
            move |owner| {
                owner.consume_chunk(endpoint, bytes);
                Ok(())
            },
            |_| {},
        );
    }
}

impl DatabaseOwner {
    fn pull_chunk(&self, endpoint: Weak<Owner>) {
        let pending = self.streaming.as_ref().expect("streaming commit");
        let data = &pending.inputs.front().expect("pending input").1;
        let end = pending.offset.saturating_add(CHUNK_BYTES).min(data.len());
        let piece = data.slice(pending.offset..end);
        let mut reply = ChunkReply(Some(endpoint));
        read_body_on_worker(move || {
            piece.read_all(Box::new(move |bytes| {
                if let Some(owner) = reply.0.take().and_then(|owner| owner.upgrade()) {
                    owner
                        .accept_chunk(bytes.map_err(|error| IndexedDbError::Io(error.to_string())));
                }
            }));
        });
    }

    fn consume_chunk(&mut self, endpoint: Weak<Owner>, bytes: Result<Vec<u8>, IndexedDbError>) {
        let pending = self.streaming.as_mut().expect("streaming commit");
        let (id, input) = pending.inputs.front().expect("pending input");
        let result = bytes.and_then(|bytes| {
            let database = self
                .entry
                .as_ref()
                .and_then(|entry| entry.database.as_ref())
                .expect("writer owns a connection");
            database
                .lock()
                .write_blob_chunk(*id, pending.offset, &bytes)?;
            pending.offset += bytes.len();
            Ok(())
        });
        if result.is_ok() {
            if pending.offset == input.len() {
                pending.inputs.pop_front();
                pending.offset = 0;
            }
            if !pending.inputs.is_empty() {
                self.pull_chunk(endpoint);
                return;
            }
        }
        // Use the ordinary publication and abort paths for admission, quota,
        // schema metadata and cleanup of any already-written chunks.
        let command = Command::Commit {
            transaction: pending.transaction,
            quota: pending.quota,
        };
        let result = self.run(command, None, result);
        let pending = self.streaming.take().expect("streaming commit");
        (pending.complete)(Ok(result));
    }

    pub(super) fn cancel_stream(&mut self) {
        if let Some(pending) = self.streaming.take() {
            let error = IndexedDbError::Io("IndexedDB closed during Blob commit".into());
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (pending.complete)(Err(error));
            }));
        }
    }
}

// Dropping a callback without invoking it must not strand the transaction.
struct ChunkReply(Option<Weak<Owner>>);

impl Drop for ChunkReply {
    fn drop(&mut self) {
        if let Some(owner) = self.0.take().and_then(|owner| owner.upgrade()) {
            owner.accept_chunk(Err(IndexedDbError::Io("Blob read cancelled".into())));
        }
    }
}
