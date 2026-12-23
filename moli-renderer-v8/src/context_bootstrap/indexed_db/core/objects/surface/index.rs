use super::*;
use crate::context_bootstrap::indexed_db::indexed_db_object_store_transaction;
use crate::util::{get_private_value, set_private_value};
use crate::web_api_interfaces;
use moli_webapi_declare::WebApiObject;

const INDEX_CACHE_SLOT: &str = "moli.IndexedDb.indexHandles";

fn store_caches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transaction: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Map>> {
    v8::Local::<v8::Map>::try_from(get_private_value(scope, transaction, INDEX_CACHE_SLOT)?).ok()
}

pub(in crate::context_bootstrap::indexed_db) fn release_index_handles<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transaction: v8::Local<'s, v8::Object>,
) {
    if let Some(stores) = store_caches(scope, transaction) {
        stores.clear();
    }
}

pub(in crate::context_bootstrap::indexed_db) fn forget_index_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    store: v8::Local<'s, v8::Object>,
    id: moli_indexeddb::sqlite::IndexId,
) {
    if let Some(transaction) = indexed_db_object_store_transaction(scope, store)
        && let Some(stores) = store_caches(scope, transaction)
        && let Some(value) = stores.get(scope, store.into())
        && let Ok(indexes) = v8::Local::<v8::Map>::try_from(value)
    {
        let key = v8::BigInt::new_from_i64(scope, id.into_raw());
        indexes.delete(scope, key.into());
    }
}

fn index_cache<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    store: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Map>> {
    let transaction = indexed_db_object_store_transaction(scope, store)?;
    let context = store.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let stores = store_caches(scope, transaction).unwrap_or_else(|| {
        let stores = v8::Map::new(scope);
        set_private_value(scope, transaction, INDEX_CACHE_SLOT, stores.into());
        stores
    });
    if let Ok(cache) = v8::Local::<v8::Map>::try_from(stores.get(scope, store.into())?) {
        return Some(cache);
    }
    let cache = v8::Map::new(scope);
    stores.set(scope, store.into(), cache.into())?;
    Some(cache)
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::IDBIndex, require_prototype, scope_lifetime = 'scope)]
struct IdbIndexObjectDeclaration<'scope> {
    #[webapi(slot = SCHEMA_NAME_SLOT)]
    name: v8::Local<'scope, v8::String>,
    #[webapi(slot = SCHEMA_KEY_PATH_SLOT)]
    key_path: v8::Local<'scope, v8::Value>,
    #[webapi(slot = SCHEMA_UNIQUE_SLOT)]
    unique: bool,
    #[webapi(slot = SCHEMA_MULTI_ENTRY_SLOT)]
    multi_entry: bool,
    #[webapi(slot = INDEX_OBJECT_STORE)]
    object_store: v8::Local<'scope, v8::Object>,
}

pub(in crate::context_bootstrap::indexed_db) fn create_index_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    store: v8::Local<'s, v8::Object>,
    info: &IndexInfo,
) -> Option<v8::Local<'s, v8::Object>> {
    // A schema ID survives renames and changes when a deleted name is reused.
    let id = indexed_db_object_store_metadata(scope, store)?.index_id(&info.name)?;
    let key = v8::BigInt::new_from_i64(scope, id.into_raw());
    let cache = index_cache(scope, store)?;
    if let Ok(index) = v8::Local::<v8::Object>::try_from(cache.get(scope, key.into())?) {
        return Some(index);
    }
    let index = create_failed_index_object(scope, store, info)?;
    let storage_scope = indexed_db_typed_storage_scope(scope, store);
    let owner = indexed_db_typed_execution_owner(scope, store)
        .expect("IDBIndex should inherit typed owner from object store");
    register_indexed_db_wrapper_with_owner(
        scope,
        index,
        IndexedDbWrapperKind::Index,
        owner,
        storage_scope,
    );
    register_indexed_db_index_lifecycle(scope, index, store, info)?;
    cache.set(scope, key.into(), index.into())?;
    Some(index)
}

pub(in crate::context_bootstrap::indexed_db) fn create_failed_index_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    store: v8::Local<'s, v8::Object>,
    info: &IndexInfo,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = store.get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    let key_path_value = key_path_to_js_value(scope, &info.key_path)?;
    IdbIndexObjectDeclaration::new(
        crate::util::v8_string_from_utf16_units(scope, info.name.as_utf16())?,
        key_path_value,
        info.unique,
        info.multi_entry,
        store,
    )
    .bind(scope)
    .ok()
}
