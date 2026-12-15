use super::super::open::enqueue_committed_upgrade_open;
use super::*;
use crate::context_bootstrap::indexed_db::{
    IndexedDbRequestValue, finish_transaction_abort, indexed_db_transaction_can_commit,
    indexed_db_transaction_database, indexed_db_transaction_has_pending_errors,
    indexed_db_transaction_is_committing, set_indexed_db_database_upgrade_transaction,
    set_request_value, take_indexed_db_upgrade_open, update_indexed_db_transaction_status,
};

pub(in crate::context_bootstrap::indexed_db) fn flush_transaction_commit_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    task: v8::Local<'s, v8::Object>,
) {
    let Some(transaction) = indexed_db_object_task_target(scope, task) else {
        return;
    };
    if crate::context_bootstrap::indexed_db::finish_canceled_transaction(scope, transaction) {
        return;
    }
    let _ = update_indexed_db_transaction_status(scope, transaction, |state| {
        state.commit_scheduled = false
    });

    if !indexed_db_transaction_can_commit(scope, transaction) {
        return;
    }

    let Some(handle) = transaction_handle_from_value(scope, transaction.into()) else {
        return;
    };
    crate::context_bootstrap::indexed_db::mark_indexed_db_transaction_committing(
        scope,
        transaction,
    );
    if indexed_db_transaction_is_committing(scope, transaction)
        && indexed_db_transaction_has_pending_errors(scope, transaction)
    {
        let error = dom_exception_value(
            scope,
            "A request failed while the transaction was committing.",
            "AbortError",
        );
        finish_transaction_abort(scope, transaction, error);
        return;
    }
    if let Some(client) =
        crate::context_bootstrap::indexed_db::typed_state::sql::indexed_db_request_sql_client(
            scope,
            transaction,
        )
    {
        use crate::context_bootstrap::indexed_db::typed_state::sql::{
            abort_sql_dispatch, disarm_sql_transaction_rollback, submit_indexed_db_sql_quota_task,
        };
        let _ = update_indexed_db_transaction_status(scope, transaction, |state| {
            state.commit_scheduled = true
        });
        let result = submit_indexed_db_sql_quota_task(
            scope,
            transaction,
            &client,
            moli_indexeddb::sqlite::service::Command::Commit {
                transaction: handle,
                quota: None,
            },
            |scope, transaction, reply| {
                let reply = match reply {
                    Ok(reply) => reply,
                    Err(error) => {
                        abort_sql_dispatch(scope, transaction, error);
                        return;
                    }
                };
                // The native receipt is sent only after COMMIT (or rollback on
                // failure), committed metadata publication, and admission release.
                disarm_sql_transaction_rollback(scope, transaction);
                match reply.result {
                    Ok(moli_indexeddb::sqlite::service::CommandResult::Metadata(metadata)) => {
                        crate::context_bootstrap::indexed_db::promote_indexed_db_sql_schema(
                            scope,
                            transaction,
                            &metadata.stores,
                        );
                        finish_committed_transaction(scope, transaction)
                    }
                    Err(error) => {
                        // The commit checks the projected usage of the entire bucket.
                        let error = match &error {
                            IndexedDbError::QuotaExceeded { .. } => {
                                crate::context_bootstrap::new_quota_exceeded_error_value(
                                    scope,
                                    "The transaction would exceed the storage quota.",
                                    None,
                                    None,
                                )
                            }
                            _ => request_error_object(scope, &error),
                        };
                        crate::context_bootstrap::indexed_db::finish_transaction_abort_after_rollback(scope, transaction, error);
                    }
                    _ => {
                        let error = dom_exception_value(
                            scope,
                            "Invalid SQL COMMIT response",
                            "UnknownError",
                        );
                        crate::context_bootstrap::indexed_db::finish_transaction_abort_after_rollback(scope, transaction, error);
                    }
                }
            },
        );
        if let Err(error) = result {
            let error = request_error_object(scope, &error);
            finish_transaction_abort(scope, transaction, error);
        }
    }
}

fn finish_committed_transaction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transaction: v8::Local<'s, v8::Object>,
) {
    finish_transaction(scope, transaction);
    if let Some(db) = indexed_db_transaction_database(scope, transaction) {
        let _ = refresh_database_surface(scope, db);
    }
    let upgrade_open = take_indexed_db_upgrade_open(scope, transaction);
    crate::context_bootstrap::indexed_db::clear_indexed_db_upgrade_transaction(scope, transaction);
    if let Some((request, database)) = upgrade_open {
        set_indexed_db_database_upgrade_transaction(scope, database, None);
        // Reserve the open result before complete listeners can enqueue
        // regular transaction results. Delivery still checks for close().
        enqueue_committed_upgrade_open(scope, request, database);
    }
    let _ = dispatch_idb_named_event(scope, transaction, "complete", |_, _| {});
    release_indexed_db_transaction_dispatch_refs(scope, transaction);
    if let Some((request, _)) = upgrade_open {
        set_request_value(
            scope,
            request,
            IndexedDbRequestValue::Transaction,
            v8::null(scope).into(),
        );
    }
}

fn finish_transaction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transaction: v8::Local<'s, v8::Object>,
) {
    let _ = update_indexed_db_transaction_status(scope, transaction, |state| {
        state.active = false;
        state.finished = true;
    });
    unregister_regular_transaction(scope, transaction);
    enqueue_ready_transaction_starts(scope);
}
