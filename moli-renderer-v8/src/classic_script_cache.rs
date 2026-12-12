//! Process-local compilation metadata for external classic scripts. Fetch,
//! decoding and request policy checks have already completed at this point.
//! V8 handles and execution state always belong to the current isolate.
use std::{collections::HashSet, sync::Arc};

use hashlink::LinkedHashMap;
use moli_crypto::sha256_digest;
use parking_lot::Mutex;
use v8::script_compiler::{self as compiler, CompileOptions, NoCacheReason, Source};

use crate::{
    runtime::RendererBrowserContextRuntimeId, script_provenance::CompiledStringProvenance,
};

const MAX_ENTRIES: usize = 128;
const MAX_BYTES: usize = 8 * 1024 * 1024;
// Eagerly executed functions can produce about four bytes of metadata
// per byte of script. Leave room for at least two large bundles.
const MAX_ENTRY_BYTES: usize = MAX_BYTES / 2;

pub(crate) fn eligible_size(bytes: usize) -> bool {
    (64 * 1024..=1024 * 1024).contains(&bytes)
}

// Hash variable-length fields separately. No source text, nonce or unbounded
// URL is retained. The API only accepts the classic, zero-column-offset
// ScriptOrigin constructed by the main document script runner.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct OriginKey {
    context: RendererBrowserContextRuntimeId,
    storage: [u8; 32],
    url: [u8; 32],
    base: [u8; 32],
    nonce: Option<[u8; 32]>,
    line_offset: i32,
    version: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    origin: OriginKey,
    source_len: usize,
    source: [u8; 32],
}

/// Each URL can participate in host caching at most once per isolate.
/// V8 already caches repeated loads locally. A repeat or a full set only
/// skips an optimization, so this decision needs no source fingerprint.
/// All actual bytecode lookups still require a matching full Key.
#[derive(Default)]
struct ObservedUrls(HashSet<[u8; 32]>);

impl ObservedUrls {
    fn first_load(scope: &mut v8::PinScope<'_, '_>, url: [u8; 32]) -> bool {
        if scope.get_slot::<Self>().is_none() {
            scope.set_slot(Self::default());
        }
        let urls = &mut scope.get_slot_mut::<Self>().expect("initialized above").0;
        urls.len() < MAX_ENTRIES && urls.insert(url)
    }
}

enum Entry {
    Seen,
    Ready(Arc<[u8]>),
    Oversized,
}

#[derive(Default)]
struct Entries {
    lru: LinkedHashMap<Key, Entry>,
    bytes: usize,
}

enum Lookup {
    Cold,
    Produce,
    Consume(Arc<[u8]>),
}

impl Entries {
    fn lookup(&mut self, key: Key) -> Lookup {
        match self.lru.to_back(&key) {
            Some(Entry::Ready(data)) => Lookup::Consume(data.clone()),
            Some(Entry::Seen) => Lookup::Produce,
            Some(Entry::Oversized) => Lookup::Cold,
            None => {
                if self.lru.len() == MAX_ENTRIES {
                    self.evict();
                }
                self.lru.insert(key, Entry::Seen);
                Lookup::Cold
            }
        }
    }

    fn evict(&mut self) {
        if let Some((_, Entry::Ready(data))) = self.lru.pop_front() {
            self.bytes -= data.len();
        }
    }

    fn publish(&mut self, key: Key, bytes: &[u8]) {
        // Compilation runs without the lock. Other Pages may have populated
        // or evicted this entry while the script was executing.
        if !matches!(self.lru.to_back(&key), Some(Entry::Seen)) {
            return;
        }
        if bytes.len() > MAX_ENTRY_BYTES {
            self.lru.insert(key, Entry::Oversized);
            return;
        }
        while self.bytes + bytes.len() > MAX_BYTES {
            self.evict();
        }
        self.bytes += bytes.len();
        self.lru.insert(key, Entry::Ready(Arc::from(bytes)));
    }

    fn reject(&mut self, key: Key, rejected: &Arc<[u8]>) {
        if let Some(Entry::Ready(current)) = self.lru.get(&key)
            && Arc::ptr_eq(current, rejected)
        {
            self.bytes -= rejected.len();
            self.lru.remove(&key);
        }
    }
}

#[derive(Default)]
pub(crate) struct ClassicScriptCache(Mutex<Entries>);

pub(crate) struct CacheRequest {
    cache: Arc<ClassicScriptCache>,
    origin: OriginKey,
}

pub(crate) struct CacheCandidate {
    cache: Arc<ClassicScriptCache>,
    key: Key,
}

impl CacheRequest {
    pub(crate) fn new(
        cache: Arc<ClassicScriptCache>,
        context: RendererBrowserContextRuntimeId,
        storage: &str,
        provenance: &CompiledStringProvenance,
        nonce: Option<&str>,
        line_offset: i32,
    ) -> Self {
        Self {
            cache,
            origin: OriginKey {
                context,
                storage: sha256_digest(storage),
                url: sha256_digest(provenance.source_url().as_str()),
                base: sha256_digest(provenance.module_base_url().as_str()),
                nonce: nonce.map(sha256_digest),
                line_offset,
                version: compiler::cached_data_version_tag(),
            },
        }
    }

    fn key(&self, source: &str) -> Key {
        Key {
            origin: self.origin,
            source_len: source.len(),
            source: sha256_digest(source),
        }
    }

    pub(crate) fn admit(
        self,
        scope: &mut v8::PinScope<'_, '_>,
        source: &str,
    ) -> Option<CacheCandidate> {
        ObservedUrls::first_load(scope, self.origin.url).then(|| CacheCandidate {
            key: self.key(source),
            cache: self.cache,
        })
    }
}

impl CacheCandidate {
    pub(crate) fn produce(self, scope: &v8::PinScope<'_, '_>, script: v8::Local<v8::Script>) {
        if let Some(data) = script.get_unbound_script(scope).create_code_cache() {
            self.cache.0.lock().publish(self.key, &data);
        }
    }
}

/// A producer needs a previous observation in another isolate. Serialize
/// after successful execution to include functions compiled during startup.
pub(crate) fn compile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    text: v8::Local<'s, v8::String>,
    origin: Option<&v8::ScriptOrigin>,
    request: Option<CacheCandidate>,
) -> Option<(v8::Local<'s, v8::Script>, Option<CacheCandidate>)> {
    let Some(request) = request else {
        return v8::Script::compile(scope, text, origin).map(|script| (script, None));
    };
    let lookup = request.cache.0.lock().lookup(request.key);
    match lookup {
        Lookup::Cold => Some((v8::Script::compile(scope, text, origin)?, None)),
        Lookup::Produce => Some((v8::Script::compile(scope, text, origin)?, Some(request))),
        Lookup::Consume(bytes) => {
            // The Arc outlives Source, which borrows its buffer. V8 compiles
            // the provided text on rejection in the very same call.
            let mut source =
                Source::new_with_cached_data(text, origin, v8::CachedData::new(&bytes));
            let script = compiler::compile(
                scope,
                &mut source,
                CompileOptions::ConsumeCodeCache,
                NoCacheReason::NoReason,
            );
            if source.get_cached_data().is_some_and(|data| data.rejected()) {
                request.cache.0.lock().reject(request.key, &bytes);
            }
            script.map(|script| (script, None))
        }
    }
}

#[cfg(test)]
impl ClassicScriptCache {
    pub(crate) fn retained_bytes(&self) -> usize {
        self.0.lock().bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use url::Url;

    fn request(cache: &Arc<ClassicScriptCache>) -> CacheRequest {
        CacheRequest::new(
            cache.clone(),
            RendererBrowserContextRuntimeId::new_for_testing(1),
            "https://example.test",
            &CompiledStringProvenance::at_url(Url::parse("https://example.test/app.js").unwrap()),
            None,
            0,
        )
    }

    #[test]
    fn uses_exact_source_and_origin_in_the_current_storage_partition() {
        crate::ensure_v8_for_test();
        let cache = Arc::default();
        let url = Url::parse("https://example.test/app.js").unwrap();
        let provenance = CompiledStringProvenance::at_url(url.clone());
        let key = request(&cache).key("one");
        let change = |id, storage, origin: &CompiledStringProvenance, nonce, offset| {
            CacheRequest::new(
                cache.clone(),
                RendererBrowserContextRuntimeId::new_for_testing(id),
                storage,
                origin,
                nonce,
                offset,
            )
            .key("one")
        };
        let storage = "https://example.test";
        assert!(key != request(&cache).key("two"));
        assert!(key != change(2, storage, &provenance, None, 0));
        assert!(key != change(1, "other", &provenance, None, 0));
        assert!(key != change(1, storage, &provenance, Some("nonce"), 0));
        assert!(key != change(1, storage, &provenance, None, 1));
        let other = url.join("other.js").unwrap();
        assert!(
            key != change(
                1,
                storage,
                &CompiledStringProvenance::new(url.clone(), other.clone()),
                None,
                0
            )
        );
        assert!(
            key != change(
                1,
                storage,
                &CompiledStringProvenance::new(other, url),
                None,
                0
            )
        );
    }

    #[test]
    fn bounds_cold_keys_and_hot_bytes_and_keeps_recent_entries() {
        crate::ensure_v8_for_test();
        let cache = Arc::default();
        let mut entries = Entries::default();
        let keys: Vec<_> = (0..=MAX_ENTRIES)
            .map(|i| request(&cache).key(&i.to_string()))
            .collect();
        for key in &keys {
            assert!(matches!(entries.lookup(*key), Lookup::Cold));
        }
        assert_eq!(entries.lru.len(), MAX_ENTRIES);
        assert!(!entries.lru.contains_key(&keys[0]));
        let data = vec![0; MAX_ENTRY_BYTES + 1];
        entries.publish(keys[1], &data);
        assert!(matches!(entries.lookup(keys[1]), Lookup::Cold));
        assert_eq!(entries.bytes, 0);
        let n = MAX_BYTES / MAX_ENTRY_BYTES;
        for key in &keys[2..2 + n] {
            entries.publish(*key, &data[1..]);
        }
        assert_eq!(entries.bytes, MAX_BYTES);
        let Lookup::Consume(old) = entries.lookup(keys[2]) else {
            panic!("expected bytes")
        };
        // Add a new key after the cold records so it survives eviction.
        let new = request(&cache).key("new");
        entries.lookup(new);
        entries.publish(new, &data[1..]);
        assert_eq!(entries.bytes, MAX_BYTES);
        assert!(entries.lru.contains_key(&keys[2]));
        assert!(!entries.lru.contains_key(&keys[3]));
        entries.reject(keys[2], &old);
        assert_eq!(entries.bytes, MAX_BYTES - MAX_ENTRY_BYTES);
        entries.lookup(keys[2]);
        entries.publish(keys[2], &[1, 2, 3]);
        entries.reject(keys[2], &old);
        assert_eq!(entries.bytes, MAX_BYTES - MAX_ENTRY_BYTES + 3);
    }

    #[test]
    fn only_first_url_loads_reach_the_shared_cache_and_observations_are_bounded() {
        crate::ensure_v8_for_test();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let cache = Arc::default();
        assert!(request(&cache).admit(scope, "one").is_some());
        // Even a new version uses normal compilation on a local repeat.
        assert!(request(&cache).admit(scope, "two").is_none());
        for i in 1..MAX_ENTRIES {
            assert!(ObservedUrls::first_load(
                scope,
                sha256_digest(i.to_le_bytes())
            ));
        }
        assert!(!ObservedUrls::first_load(scope, sha256_digest("one more")));
        assert_eq!(
            scope.get_slot::<ObservedUrls>().unwrap().0.len(),
            MAX_ENTRIES
        );
    }

    #[test]
    fn different_isolates_share_bytes_but_execute_once_in_their_own_realm() {
        crate::ensure_v8_for_test();
        let cache = Arc::<ClassicScriptCache>::default();
        let run = |isolate: &mut v8::OwnedIsolate, produce| {
            let scope = std::pin::pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            let scope = &mut v8::ContextScope::new(scope, context);
            let url = Url::parse("https://example.test/app.js").unwrap();
            let origin = crate::util::create_script_origin_with_base_url_and_nonce(
                scope,
                url.as_str(),
                0,
                Some(&url),
                None,
            );
            let code = "globalThis.calls = (globalThis.calls || 0) + 1; calls";
            let text = v8::String::new(scope, code).unwrap();
            let candidate = request(&cache).admit(scope, code);
            let (script, producer) = compile(scope, text, Some(&origin), candidate).unwrap();
            assert_eq!(producer.is_some(), produce);
            let result = script.run(scope).unwrap();
            assert_eq!(result.integer_value(scope), Some(1));
            if let Some(producer) = producer {
                producer.produce(scope, script);
            }
        };
        {
            let mut isolate = v8::Isolate::new(Default::default());
            run(&mut isolate, false);
            run(&mut isolate, false);
            assert_eq!(cache.0.lock().bytes, 0);
        }
        run(&mut v8::Isolate::new(Default::default()), true);
        let size = cache.0.lock().bytes;
        assert!(size > 0);
        run(&mut v8::Isolate::new(Default::default()), false);
        assert_eq!(cache.0.lock().bytes, size);
        // Alter just the header of our own V8 artifact to exercise V8's
        // rejection and source fallback without executing the script twice.
        {
            let mut entries = cache.0.lock();
            let Entry::Ready(bytes) = entries.lru.values_mut().next().unwrap() else {
                panic!("missing artifact")
            };
            Arc::make_mut(bytes)[0] ^= 1;
        }
        run(&mut v8::Isolate::new(Default::default()), false);
        assert_eq!(cache.0.lock().bytes, 0);
    }
}
