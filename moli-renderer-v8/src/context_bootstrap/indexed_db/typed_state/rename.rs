use super::*;

pub(in crate::context_bootstrap::indexed_db) fn rename_indexed_db_object_store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    database: v8::Local<'s, v8::Object>,
    transaction: v8::Local<'s, v8::Object>,
    store: v8::Local<'s, v8::Object>,
    new_name: &moli_indexeddb::IndexedDbName,
) -> Result<(), IndexedDbError> {
    update_indexed_db_store_metadata(scope, database, store, |metadata| {
        Ok(metadata.with_name(new_name))
    })?;
    sync_transaction_scope_from_database(scope, transaction, database);
    Ok(())
}

pub(in crate::context_bootstrap::indexed_db) fn rename_indexed_db_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    database: v8::Local<'s, v8::Object>,
    store: v8::Local<'s, v8::Object>,
    index: v8::Local<'s, v8::Object>,
    new_name: &moli_indexeddb::IndexedDbName,
) -> Result<(), IndexedDbError> {
    let state = index_native_state(scope, index).ok_or_else(missing_mirror)?;
    update_indexed_db_store_metadata(scope, database, store, |metadata| {
        let mut index = state.borrow_mut();
        let old_name = &index.metadata.info.name;
        if metadata.index_id(old_name) != Some(index.metadata.id) {
            return Err(missing_mirror());
        }
        let updated = metadata.with_renamed_index(old_name, new_name);
        index.metadata = updated
            .index_metadata(new_name)
            .expect("renamed index exists")
            .clone();
        Ok(updated)
    })
}
