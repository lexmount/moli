use super::*;
use crate::context_bootstrap::indexed_db::{
    IndexedDbRequestReadyState, IndexedDbRequestValue, associate_indexed_db_upgrade_open,
    dispatch_version_change_event_with_result, finish_transaction_abort,
    indexed_db_transaction_status,
    schedule_indexed_db_transaction_deactivation_after_microtask_checkpoint,
    set_indexed_db_request_ready_state, set_request_value,
};

mod abort;
mod success;
pub(in crate::context_bootstrap::indexed_db::tasks::dispatch) use abort::finish_aborted_upgrade_open;
pub(in crate::context_bootstrap::indexed_db::tasks::dispatch) use success::{
    enqueue_committed_upgrade_open, flush_open_success_task,
};

pub(in crate::context_bootstrap::indexed_db) fn flush_open_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    task: v8::Local<'s, v8::Object>,
) {
    let Some((request, database, transaction, old_version, new_version)) =
        indexed_db_open_task_payload(scope, task)
    else {
        return;
    };

    set_request_value(
        scope,
        request,
        IndexedDbRequestValue::Result,
        database.into(),
    );
    set_request_value(
        scope,
        request,
        IndexedDbRequestValue::Transaction,
        transaction.into(),
    );

    set_indexed_db_request_ready_state(scope, request, IndexedDbRequestReadyState::Done);
    associate_indexed_db_upgrade_open(scope, transaction, request);
    let cancel =
        crate::context_bootstrap::indexed_db::typed_state::factory::upgrade_event_cancellation(
            scope,
            database,
            transaction,
        );
    let outcome = dispatch_version_change_event_with_result(
        scope,
        request,
        "upgradeneeded",
        old_version,
        Some(new_version),
    );

    if moli_v8_util::js::is_stopping(scope) {
        cancel();
        return;
    }
    if outcome.did_listeners_throw
        && indexed_db_transaction_status(scope, transaction).is_some_and(|state| state.active)
    {
        let error = dom_exception_value(
            scope,
            "An IndexedDB upgrade listener threw an exception.",
            "AbortError",
        );
        finish_transaction_abort(scope, transaction, error);
        return;
    }

    // Use the same pending-request and microtask lifetime as ordinary transactions.
    // Request callbacks (including their microtasks) may enqueue more work or abort.
    schedule_indexed_db_transaction_deactivation_after_microtask_checkpoint(scope, transaction);
}
