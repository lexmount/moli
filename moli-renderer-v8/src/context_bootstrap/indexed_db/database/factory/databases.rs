use super::*;
use crate::context_bootstrap::indexed_db::{
    IndexedDbDatabasesSettlement, runtime::indexed_db_sql_completion_wake,
    unregister_indexed_db_task,
};
use crate::util::RealmValueHandle;
use moli_indexeddb::sqlite::service::ServiceClient;
use moli_webapi_declare::ObjectLiteralDeclaration;

pub(in crate::context_bootstrap::indexed_db) fn idb_factory_databases_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    // The binding validates the receiver in the callee realm. Once it is valid,
    // keep the promise and settlement task in the factory's owning realm, just
    // like open/delete requests, including when a foreign method is borrowed.
    let Some(relevant_context) = args.this().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, relevant_context);
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        rv.set_undefined();
        return;
    };
    let promise = resolver.get_promise(scope);
    rv.set(promise.into());

    let Some(owner) = idb_factory_effective_execution_owner(scope, args.this()) else {
        let exception = dom_exception_value(
            scope,
            "Failed to execute 'databases' on 'IDBFactory': access to the Indexed Database API is denied in this context.",
            "SecurityError",
        );
        let _ = resolver.reject(scope, exception);
        return;
    };
    let Some(storage_scope) = idb_factory_effective_storage_scope(scope, args.this(), owner) else {
        let exception = dom_exception_value(
            scope,
            "Failed to execute 'databases' on 'IDBFactory': access to the Indexed Database API is denied in this context.",
            "SecurityError",
        );
        schedule_databases_promise_settlement(scope, owner, None, resolver, exception, true);
        return;
    };
    if let Err(error) = validate_storage_bucket_scope(scope, &storage_scope) {
        let error = request_error_object(scope, &error);
        schedule_databases_promise_settlement(
            scope,
            owner,
            Some(storage_scope.clone()),
            resolver,
            error,
            true,
        );
        return;
    }

    let service = match super::factory_sql_service(scope) {
        Ok(service) => service,
        Err(error) => {
            let error = request_error_object(scope, &error);
            schedule_databases_promise_settlement(
                scope,
                owner,
                Some(storage_scope),
                resolver,
                error,
                true,
            );
            return;
        }
    };
    if !service.discovered(storage_scope.storage_key().as_bytes(), None) {
        let task = v8::Object::new(scope);
        let storage_key = storage_scope.storage_key().to_owned();
        let ready = std::sync::Arc::new(std::sync::OnceLock::new());
        let id = register_indexed_db_databases_settle_task(
            scope,
            task,
            owner,
            Some(storage_scope),
            resolver,
            IndexedDbDatabasesSettlement::AfterRecovery {
                ready: ready.clone(),
                service: service.clone(),
                storage_key: storage_key.clone(),
            },
        );
        let wake = indexed_db_sql_completion_wake(scope, owner, id);
        if let Err(error) =
            service.request_discovery(storage_key.into_bytes(), None, move |outcome| {
                let _ = ready.set(outcome);
                wake();
            })
        {
            unregister_indexed_db_task(scope, task);
            let error = request_error_object(scope, &IndexedDbError::Resource(error.to_string()));
            let _ = resolver.reject(scope, error);
        } else {
            enqueue_indexed_db_task(scope, task);
        }
        return;
    }
    let array = match database_info_array(scope, &service, storage_scope.storage_key()) {
        Ok(array) => array,
        Err(error) => {
            let error = request_error_object(scope, &error);
            schedule_databases_promise_settlement(
                scope,
                owner,
                Some(storage_scope),
                resolver,
                error,
                true,
            );
            return;
        }
    };
    schedule_databases_promise_settlement(
        scope,
        owner,
        Some(storage_scope),
        resolver,
        array.into(),
        false,
    );
}

fn schedule_databases_promise_settlement<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: IndexedDbExecutionOwner,
    storage_scope: Option<IndexedDbStorageScope>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    value: v8::Local<'s, v8::Value>,
    reject: bool,
) {
    let task = v8::Object::new(scope);
    let settlement =
        IndexedDbDatabasesSettlement::Ready(RealmValueHandle::new(scope, value), reject);
    register_indexed_db_databases_settle_task(
        scope,
        task,
        owner,
        storage_scope,
        resolver,
        settlement,
    );
    enqueue_indexed_db_task(scope, task);
}

pub(in crate::context_bootstrap::indexed_db) fn flush_databases_settle_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    task: v8::Local<'s, v8::Object>,
) {
    let Some((resolver, settlement)) = indexed_db_databases_settle_task_payload(scope, task) else {
        return;
    };
    match settlement {
        IndexedDbDatabasesSettlement::Ready(value, reject) => {
            let value = value.to_local(scope);
            if reject {
                let _ = resolver.reject(scope, value);
            } else {
                let _ = resolver.resolve(scope, value);
            }
        }
        IndexedDbDatabasesSettlement::AfterRecovery {
            ready,
            service,
            storage_key,
        } => match ready
            .get()
            .expect("settled discovery")
            .clone()
            .and_then(|()| database_info_array(scope, &service, &storage_key))
        {
            Ok(array) => {
                let _ = resolver.resolve(scope, array.into());
            }
            Err(error) => {
                let error = request_error_object(scope, &error);
                let _ = resolver.reject(scope, error);
            }
        },
    }
}

fn database_info_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    service: &ServiceClient,
    storage_key: &str,
) -> Result<v8::Local<'s, v8::Array>, IndexedDbError> {
    let snapshot = service.discovered_databases(storage_key.as_bytes())?;
    Ok(info_array(
        scope,
        snapshot.iter().map(|info| (&info.name, info.version)),
    ))
}

fn info_array<'s, 'a>(
    scope: &mut v8::PinScope<'s, '_>,
    infos: impl ExactSizeIterator<Item = (&'a IndexedDbName, u64)>,
) -> v8::Local<'s, v8::Array> {
    let array = v8::Array::new(scope, infos.len() as i32);
    for (index, (name, version)) in infos.enumerate() {
        let object = ObjectLiteralDeclaration::bind(scope);
        if let Some(name) =
            v8::String::new_from_two_byte(scope, name.as_utf16(), v8::NewStringType::Normal)
        {
            object.set_string_property(scope, "name", name.into());
        }
        let version = v8::Number::new(scope, version as f64);
        object.set_string_property(scope, "version", version.into());
        let _ = array.set_index(scope, index as u32, object.into_value());
    }
    array
}
