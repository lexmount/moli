//! A transaction owns the canonical JS handles. Keep the maps on the V8
//! object so cycles through IDBIndex.objectStore and IDBObjectStore.transaction
//! remain visible to the collector.
use super::*;
use crate::util::get_private_value;

pub(super) const STORES: &str = "moli.IndexedDb.objectStoreHandles";
pub(super) const INDEXES: &str = "moli.IndexedDb.indexHandles";

// Store and index IDs each have their own database-wide namespace.
pub(in crate::context_bootstrap::indexed_db) enum SchemaHandleId {
    Store(StoreId),
    Index(IndexId),
}

impl SchemaHandleId {
    fn key<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> (&'static str, v8::Local<'s, v8::Value>) {
        let (slot, raw) = match self {
            Self::Store(id) => (STORES, id.into_raw()),
            Self::Index(id) => (INDEXES, id.into_raw()),
        };
        // Use small integers on the common path without rounding 64-bit IDs.
        let key = match u32::try_from(raw) {
            Ok(id) => v8::Integer::new_from_unsigned(scope, id).into(),
            Err(_) => v8::BigInt::new_from_i64(scope, raw).into(),
        };
        (slot, key)
    }

    pub(super) fn get<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        transaction: v8::Local<'s, v8::Object>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let (slot, key) = self.key(scope);
        map(scope, transaction, slot)?
            .get(scope, key)?
            .try_into()
            .ok()
    }

    pub(in crate::context_bootstrap::indexed_db) fn get_or_create<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        transaction: v8::Local<'s, v8::Object>,
        create: impl FnOnce(&mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let context = transaction.get_creation_context(scope)?;
        let scope = &mut v8::ContextScope::new(scope, context);
        let (slot, key) = self.key(scope);
        let cache = map(scope, transaction, slot).unwrap_or_else(|| {
            let cache = v8::Map::new(scope);
            set_private_value(scope, transaction, slot, cache.into());
            cache
        });
        if let Ok(handle) = v8::Local::<v8::Object>::try_from(cache.get(scope, key)?) {
            return Some(handle);
        }
        let handle = create(scope)?;
        cache.set(scope, key, handle.into())?;
        Some(handle)
    }
}

fn map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transaction: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<v8::Local<'s, v8::Map>> {
    get_private_value(scope, transaction, slot)?.try_into().ok()
}

// Only abort needs to revisit the individual handles, including deleted ones.
pub(super) fn visit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transaction: v8::Local<'s, v8::Object>,
    slot: &'static str,
    mut visit: impl FnMut(&mut v8::PinScope<'s, '_>, v8::Local<'s, v8::Object>),
) {
    let Some(cache) = map(scope, transaction, slot) else {
        return;
    };
    let entries = cache.as_array(scope);
    for i in (1..entries.length()).step_by(2) {
        if let Some(handle) = entries.get_index(scope, i).and_then(|v| v.try_into().ok()) {
            visit(scope, handle);
        }
    }
}

pub(super) fn release<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    transaction: v8::Local<'s, v8::Object>,
) {
    for slot in [STORES, INDEXES] {
        if let Some(key) = private_key(scope, slot) {
            let _ = transaction.delete_private(scope, key);
        }
    }
}

#[test]
fn schema_handles_keep_full_width_ids_separate_by_kind_and_transaction() {
    crate::ensure_v8_for_test();
    let mut isolate = v8::Isolate::new(v8::CreateParams::default());
    let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
    let scope = &mut scope.init();
    let context = v8::Context::new(scope, Default::default());
    let scope = &mut v8::ContextScope::new(scope, context);
    let tx = v8::Object::new(scope);
    let other = v8::Object::new(scope);
    // Adjacent integers that would collide as JS Numbers.
    let id = 1_i64 << 53;
    let store = |id| SchemaHandleId::Store(StoreId::from_raw(id));
    let index = || SchemaHandleId::Index(IndexId::from_raw(id));
    let a = store(id)
        .get_or_create(scope, tx, |s| Some(v8::Object::new(s)))
        .unwrap();
    let b = store(id + 1)
        .get_or_create(scope, tx, |s| Some(v8::Object::new(s)))
        .unwrap();
    let c = index()
        .get_or_create(scope, tx, |s| Some(v8::Object::new(s)))
        .unwrap();
    assert_ne!(a, b);
    assert_ne!(a, c);
    assert_eq!(store(id).get(scope, tx), Some(a));
    assert_eq!(store(id + 1).get(scope, tx), Some(b));
    assert_eq!(index().get(scope, tx), Some(c));
    assert_eq!(store(id).get(scope, other), None);
    release(scope, tx);
    assert_eq!(store(id).get(scope, tx), None);
    assert_eq!(index().get(scope, tx), None);
}
