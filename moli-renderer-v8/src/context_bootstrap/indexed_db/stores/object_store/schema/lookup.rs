use super::*;
use crate::context_bootstrap::indexed_db::{
    indexed_db_object_store_is_deleted, indexed_db_transaction_status,
};

use crate::webidl;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "IDBObjectStore.index")]
struct IdbObjectStoreIndexArgs {
    #[webidl(required, converter = "raw")]
    index_name: webidl::DomString16,
}

pub(in crate::context_bootstrap::indexed_db) fn idb_object_store_index_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<IdbObjectStoreIndexArgs>(scope, &args) else {
        return;
    };
    let index_name = moli_indexeddb::IndexedDbName::from_utf16(parsed.index_name.0);
    let store = instance.target();
    let Some(transaction) =
        indexed_db_object_store_transaction(scope, store).filter(|transaction| {
            !indexed_db_object_store_is_deleted(scope, store)
                && !indexed_db_transaction_status(scope, *transaction)
                    .is_some_and(|state| state.finished || state.aborted)
        })
    else {
        let error = dom_exception_value(
            scope,
            "The object store has been deleted or its transaction has finished.",
            "InvalidStateError",
        );
        scope.throw_exception(error);
        return;
    };
    let Some(metadata) = indexed_db_index_metadata(scope, store, &index_name) else {
        let error =
            dom_exception_value(scope, "The requested index was not found.", "NotFoundError");
        scope.throw_exception(error);
        return;
    };
    if let Some(index) = create_index_object(scope, transaction, store, metadata) {
        rv.set(index.into());
    } else {
        rv.set_undefined();
    }
}
