use super::*;
use crate::context_bootstrap::indexed_db::{
    schedule_schema_failure, schedule_schema_operation,
    typed_state::sql::indexed_db_request_sql_client,
};
use crate::webidl;
use moli_indexeddb::sqlite::service::Command;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "IDBObjectStore.deleteIndex")]
struct IdbObjectStoreDeleteIndexArgs {
    #[webidl(required, converter = "raw")]
    index_name: webidl::DomString16,
}

pub(in crate::context_bootstrap::indexed_db) fn idb_object_store_delete_index_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<IdbObjectStoreDeleteIndexArgs>(scope, &args) else {
        return;
    };
    let index_name = moli_indexeddb::IndexedDbName::from_utf16(parsed.index_name.0);
    let store = instance.target();
    let (transaction, database, handle, metadata) =
        match object_store_versionchange_common(scope, store) {
            Ok(values) => values,
            Err(error) => {
                let error = request_error_object(scope, &error);
                scope.throw_exception(error);
                return;
            }
        };
    let store_id = metadata.id();
    let Some(client) = indexed_db_request_sql_client(scope, transaction) else {
        return;
    };
    let result = if let Some(index_id) = metadata.index_id(&index_name) {
        schedule_schema_operation(
            scope,
            transaction,
            client,
            Command::DeleteIndex {
                transaction: handle,
                store: store_id,
                index: index_id,
            },
            None,
        )
    } else {
        Err(moli_indexeddb::IndexedDbError::NotFound(
            "The index was not found".into(),
        ))
    };
    match result {
        Ok(()) => {
            if let Err(error) =
                remove_indexed_db_database_index_metadata(scope, database, store, &index_name)
            {
                schedule_schema_failure(scope, transaction, error);
                return;
            }
            rv.set_undefined();
        }
        Err(error) => {
            let error = request_error_object(scope, &error);
            scope.throw_exception(error);
        }
    }
}
