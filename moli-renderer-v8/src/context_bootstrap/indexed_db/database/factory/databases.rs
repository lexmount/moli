use super::*;
use crate::context_bootstrap::indexed_db::{
    IndexedDbDatabasesSettlement, runtime::indexed_db_sql_completion_wake,
};
use crate::util::RealmValueHandle;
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
        let _ = moli_v8_util::js::pending::reject(scope, resolver, exception);
        return;
    };
    let storage_scope = idb_factory_effective_storage_scope(scope, args.this(), owner);
    let task = v8::Object::new(scope);
    let service = match &storage_scope {
        Some(storage) => validate_storage_bucket_scope(scope, storage)
            .and_then(|_| super::factory_sql_service(scope))
            .map(|service| (service, storage.storage_key().as_bytes().to_vec()))
            .map_err(|error| request_error_object(scope, &error)),
        None => Err(dom_exception_value(
            scope,
            "Failed to execute 'databases' on 'IDBFactory': access to the Indexed Database API is denied in this context.",
            "SecurityError",
        )),
    };
    let ready = std::sync::Arc::new(std::sync::OnceLock::new());
    let settlement = match service {
        Ok(_) => IndexedDbDatabasesSettlement::List(ready.clone()),
        Err(error) => IndexedDbDatabasesSettlement::Rejected(RealmValueHandle::new(scope, error)),
    };
    let id = register_indexed_db_databases_settle_task(
        scope,
        task,
        owner,
        storage_scope,
        resolver,
        settlement,
    );
    if let Ok((service, key)) = service {
        let wake = indexed_db_sql_completion_wake(scope, owner, id);
        let result = ready.clone();
        if let Err(error) = service.request_databases(key, move |outcome| {
            let _ = result.set(outcome);
            wake();
        }) {
            let _ = ready.set(Err(IndexedDbError::Resource(error.to_string())));
        }
    }
    enqueue_indexed_db_task(scope, task);
}

pub(in crate::context_bootstrap::indexed_db) fn flush_databases_settle_task<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    task: v8::Local<'s, v8::Object>,
) {
    let Some((resolver, settlement)) = indexed_db_databases_settle_task_payload(scope, task) else {
        return;
    };
    let error = match settlement {
        IndexedDbDatabasesSettlement::Rejected(error) => error.to_local(scope),
        IndexedDbDatabasesSettlement::List(ready) => {
            match ready.get().expect("ready database list") {
                Ok(snapshot) => {
                    let array = info_array(
                        scope,
                        snapshot.iter().map(|info| (&info.name, info.version)),
                    );
                    let _ = moli_v8_util::js::pending::resolve(scope, resolver, array.into());
                    return;
                }
                Err(error) => request_error_object(scope, error),
            }
        }
    };
    let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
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
