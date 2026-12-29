use super::*;
use moli_storage_service::{
    SqlBucketOperationResult, SqlBucketOperationValue, prepare_sql_bucket_maintenance,
};

pub(super) fn execute_storage_bucket_operation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    operation: SqlBucketOperation,
    method: &str,
) {
    let Some(store) = current_storage_bucket_store(scope) else {
        reject_type_error(
            scope,
            resolver,
            &format!("{method} storage bucket store is unavailable."),
        );
        return;
    };
    match prepare_sql_bucket_maintenance(&store, operation) {
        Ok(operation) if operation.needs_background_dispatch() => {
            crate::context_bootstrap::storage_tasks::dispatch_storage_promise(
                scope,
                resolver,
                operation.locator(),
                |sink| {
                    operation.dispatch(move |result| {
                        sink.send(crate::storage_task::StorageTaskResult::StorageBucket(
                            result,
                        ));
                    })
                },
                "The storage operation has no active asynchronous owner.",
                "Failed to dispatch storage bucket operation.",
            );
        }
        Ok(operation) => settle_storage_bucket_operation(scope, resolver, operation.execute()),
        Err(error) => reject_type_error(scope, resolver, &error.to_string()),
    }
}

/// Expired handles fail immediately when cleanup goes onto the maintenance
/// sequence. A standalone caller can check the identity again after cleanup.
pub(super) fn expire_storage_bucket_handle(
    scope: &mut v8::PinScope<'_, '_>,
    identity: &StorageBucketIdentity,
) -> Result<bool, String> {
    let Some(store) = current_storage_bucket_store(scope) else {
        return Err("Storage bucket store is unavailable.".to_owned());
    };
    match prepare_sql_bucket_maintenance(
        &store,
        SqlBucketOperation::Expire {
            identity: identity.clone(),
        },
    ) {
        Ok(operation) if operation.needs_background_dispatch() => {
            if let Err(error) = operation.dispatch(|_| {}) {
                tracing::warn!(error = %error, "failed to schedule expired storage bucket cleanup");
            }
            Ok(false)
        }
        Ok(operation) => {
            operation.execute().result?;
            Ok(store.storage_service().bucket_identity_is_live(identity))
        }
        Err(error) => {
            tracing::warn!(error = %error, "failed to schedule expired storage bucket cleanup");
            Ok(false)
        }
    }
}

pub(in crate::context_bootstrap) fn settle_storage_bucket_operation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    result: SqlBucketOperationResult,
) {
    match &result.result {
        Ok(SqlBucketOperationValue::Opened(identity)) => {
            let bucket = build_storage_bucket_object(scope, identity.clone());
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, bucket.into());
        }
        Ok(SqlBucketOperationValue::Keys { names, .. }) => {
            let array = strings_to_array(scope, names);
            let _ = moli_v8_util::js::pending::resolve(scope, resolver, array.into());
        }
        Ok(SqlBucketOperationValue::Complete) => {
            let _ =
                moli_v8_util::js::pending::resolve(scope, resolver, v8::undefined(scope).into());
        }
        Ok(SqlBucketOperationValue::Stale) => {
            reject_storage_bucket_unknown_error(scope, resolver, "setExpires");
        }
        Err(error) => reject_type_error(scope, resolver, error),
    }
}
