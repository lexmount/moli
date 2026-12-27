use super::*;

pub(super) struct IndexedDbUpgradeMetadata {
    version: u64,
    pub(super) stores: Rc<StoreMap>,
}

pub(in crate::context_bootstrap::indexed_db) fn sync_transaction_scope_from_database<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transaction: v8::Local<'s, v8::Object>,
    database: v8::Local<'s, v8::Object>,
) {
    let store_names = indexed_db_database_store_names(scope, database);
    set_indexed_db_transaction_store_names(scope, transaction, &store_names);
}

pub(in crate::context_bootstrap::indexed_db) fn associate_indexed_db_upgrade_open<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transaction: v8::Local<'s, v8::Object>,
    request: v8::Local<'s, v8::Object>,
) {
    let Some(id) = indexed_db_typed_state_id(scope, transaction) else {
        return;
    };
    let table = indexed_db_runtime_state_table_for_object(scope, transaction);
    if let Some(state) = table.borrow_mut().transactions.get_mut(&id) {
        state.upgrade_open_request = Some(RealmValueHandle::new(scope, request.into()));
    }
}

pub(in crate::context_bootstrap::indexed_db) fn take_indexed_db_upgrade_open<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transaction: v8::Local<'s, v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>)> {
    let id = indexed_db_typed_state_id(scope, transaction)?;
    let table = indexed_db_runtime_state_table_for_object(scope, transaction);
    let mut table = table.borrow_mut();
    let state = table.transactions.get_mut(&id)?;
    let request = state.upgrade_open_request.take()?;
    Some((
        v8::Local::<v8::Object>::try_from(request.to_local(scope)).ok()?,
        v8::Local::<v8::Object>::try_from(state.database.as_ref()?.to_local(scope)).ok()?,
    ))
}

pub(in crate::context_bootstrap::indexed_db) fn save_indexed_db_upgrade_metadata(
    scope: &mut v8::PinScope<'_, '_>,
    database: v8::Local<'_, v8::Object>,
    old_version: u64,
) {
    let Some(id) = indexed_db_typed_state_id(scope, database) else {
        return;
    };
    let table = indexed_db_runtime_state_table_for_object(scope, database);
    let mut table = table.borrow_mut();
    let Some(database) = table.databases.get_mut(&id) else {
        return;
    };
    let Some(mirror) = database.mirror.upgrade() else {
        return;
    };
    let mut mirror = mirror.borrow_mut();
    mirror.upgrade_metadata = Some(IndexedDbUpgradeMetadata {
        version: old_version,
        stores: mirror
            .metadata
            .as_ref()
            .expect("open database has schema")
            .clone(),
    });
}

pub(in crate::context_bootstrap::indexed_db) fn restore_indexed_db_upgrade_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transaction: v8::Local<'s, v8::Object>,
) {
    let Some(database) = indexed_db_transaction_database(scope, transaction) else {
        return;
    };
    if indexed_db_database_upgrade_transaction(scope, database) != Some(transaction) {
        return;
    }
    let snapshot = {
        let Some(mirror) = indexed_db_database_mirror(scope, database) else {
            return;
        };
        let mut mirror = mirror.borrow_mut();
        let Some(snapshot) = mirror.upgrade_metadata.take() else {
            return;
        };
        mirror.metadata = Some(snapshot.stores.clone());
        snapshot
    };
    let version = snapshot.version;
    let names = snapshot.stores.keys().cloned().collect::<Vec<_>>();
    // IDs are never reused. A handle absent from the pre-upgrade snapshot
    // was created during the upgrade and keeps its last name after abort.
    let stores = snapshot
        .stores
        .values()
        .map(|store| (store.id, store))
        .collect::<std::collections::HashMap<_, _>>();
    let mut indexes = std::collections::HashMap::new();
    schema_handles::visit(
        scope,
        transaction,
        schema_handles::STORES,
        |scope, store| {
            let Some(state) = object_store_native_state(scope, store) else {
                return;
            };
            let mut store = state.borrow_mut();
            let original = stores.get(&store.metadata.id).copied();
            store.deleted = original.is_none();
            if let Some(original) = original {
                store.metadata = original.clone();
                // deleteIndex can run without materializing an IDBIndex in
                // this transaction. Restore the shared flag even in that case.
                for index in original.indexes.values() {
                    index.deleted.set(false);
                    indexes.insert(index.id, index);
                }
            } else {
                store.metadata = store.metadata.without_indexes();
            }
        },
    );
    schema_handles::visit(
        scope,
        transaction,
        schema_handles::INDEXES,
        |scope, index| {
            let Some(state) = index_native_state(scope, index) else {
                return;
            };
            let mut index = state.borrow_mut();
            let original = indexes.get(&index.metadata.id).copied();
            if let Some(original) = original {
                index.metadata = original.clone();
            } else {
                index.metadata.deleted.set(true);
            }
        },
    );
    set_indexed_db_database_version(scope, database, version);
    set_indexed_db_transaction_store_names(scope, transaction, &names);
}

pub(in crate::context_bootstrap::indexed_db) fn indexed_db_object_store_is_deleted(
    scope: &mut v8::PinScope<'_, '_>,
    store: v8::Local<'_, v8::Object>,
) -> bool {
    object_store_native_state(scope, store).is_none_or(|state| state.borrow().deleted)
}

pub(in crate::context_bootstrap::indexed_db) fn indexed_db_index_is_deleted(
    scope: &mut v8::PinScope<'_, '_>,
    index: v8::Local<'_, v8::Object>,
) -> bool {
    let Some(state) = index_native_state(scope, index) else {
        return true;
    };
    let (deleted, store) = {
        let index = state.borrow();
        let Some(store) = index.object_store.to_local(scope) else {
            return true;
        };
        (index.metadata.deleted.get(), store)
    };
    deleted || indexed_db_object_store_is_deleted(scope, store)
}

pub(in crate::context_bootstrap::indexed_db) fn clear_indexed_db_upgrade_transaction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transaction: v8::Local<'s, v8::Object>,
) {
    let Some(database) = indexed_db_transaction_database(scope, transaction) else {
        return;
    };
    let Some(id) = indexed_db_typed_state_id(scope, database) else {
        return;
    };
    let table = indexed_db_runtime_state_table_for_object(scope, database);
    let mut table = table.borrow_mut();
    if let Some(state) = table.databases.get_mut(&id)
        && state
            .upgrade_transaction
            .as_ref()
            .is_some_and(|owner| owner.to_local(scope) == transaction)
    {
        state.upgrade_transaction = None;
        if let Some(mirror) = state.mirror.upgrade() {
            mirror.borrow_mut().upgrade_metadata = None;
        }
    }
}
