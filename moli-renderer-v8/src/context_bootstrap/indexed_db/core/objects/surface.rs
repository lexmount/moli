use super::*;
use crate::util::{get_private_value, set_private_value};

const STORE_CACHES_BY_REALM_SLOT: &str = "moli.IndexedDb.storeCachesByRealm";
const INDEX_CACHE_SLOT: &str = "moli.IndexedDb.indexHandles";

// Cache on the JS owner so handles are traced together. A rename preserves the
// native schema ID, while reusing a name need not identify the same object.
fn schema_handle_cache<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> v8::Local<'s, v8::Map> {
    get_private_value(scope, owner, slot)
        .and_then(|value| v8::Local::<v8::Map>::try_from(value).ok())
        .unwrap_or_else(|| {
            let cache = v8::Map::new(scope);
            set_private_value(scope, owner, slot, cache.into());
            cache
        })
}

// Calling a borrowed objectStore method creates wrappers in its own realm.
// Keep the per-realm prototypes while sharing the transaction's native metadata.
fn object_store_handle_cache<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transaction: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Map>> {
    let realms = schema_handle_cache(scope, transaction, STORE_CACHES_BY_REALM_SLOT);
    let global = scope.get_current_context().global(scope);
    if let Some(cache) = realms
        .get(scope, global.into())
        .and_then(|value| v8::Local::<v8::Map>::try_from(value).ok())
    {
        return Some(cache);
    }
    let stores = v8::Map::new(scope);
    realms.set(scope, global.into(), stores.into())?;
    Some(stores)
}

pub(in crate::context_bootstrap::indexed_db) fn release_schema_handle_caches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transaction: v8::Local<'s, v8::Object>,
) {
    let Some(realms) = get_private_value(scope, transaction, STORE_CACHES_BY_REALM_SLOT)
        .and_then(|value| v8::Local::<v8::Map>::try_from(value).ok())
    else {
        return;
    };
    let entries = realms.as_array(scope);
    for index in (1..entries.length()).step_by(2) {
        if let Some(stores) = entries
            .get_index(scope, index)
            .and_then(|value| v8::Local::<v8::Map>::try_from(value).ok())
        {
            release_store_handles(scope, stores);
        }
    }
    realms.clear();
}

fn release_store_handles<'s>(scope: &mut v8::PinScope<'s, '_>, stores: v8::Local<'s, v8::Map>) {
    let entries = stores.as_array(scope);
    for index in (1..entries.length()).step_by(2) {
        if let Some(store) = entries
            .get_index(scope, index)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
            && let Some(indexes) = get_private_value(scope, store, INDEX_CACHE_SLOT)
                .and_then(|value| v8::Local::<v8::Map>::try_from(value).ok())
        {
            indexes.clear();
        }
    }
    // A terminal transaction cannot expose these handles through lookup again.
    // Existing author references keep their own native metadata alive.
    stores.clear();
}

mod database;
mod index;
mod object_store;

pub(in crate::context_bootstrap::indexed_db) use self::database::*;
pub(in crate::context_bootstrap::indexed_db) use self::index::*;
pub(in crate::context_bootstrap::indexed_db) use self::object_store::*;
