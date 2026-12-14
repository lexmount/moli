//! Process-local compilation metadata for external classic scripts. Fetch,
//! decoding and request policy checks have already completed at this point.
//! V8 handles and execution state always belong to the current isolate.
use std::{
    collections::HashSet,
    sync::{Arc, Weak},
};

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

// The storage partition includes its nonce. The script's CSP nonce belongs
// to this execution's ScriptOrigin host options, which V8 rebinds on load.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct OriginKey {
    context: RendererBrowserContextRuntimeId,
    storage: [u8; 32],
    url: [u8; 32],
    base: [u8; 32],
    line_offset: i32,
    version: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    origin: OriginKey,
    source_len: usize,
    source: [u8; 32],
}

/// Each URL can participate once per isolate and cache generation.
/// V8 already caches repeated loads locally. A repeat or a full set only
/// skips an optimization, so this decision needs no source fingerprint.
/// All actual bytecode lookups still require a matching full Key.
#[derive(Default)]
struct ObservedUrls {
    generation: Weak<ClassicScriptCache>,
    urls: HashSet<[u8; 32]>,
}

impl ObservedUrls {
    fn first_load(
        scope: &mut v8::PinScope<'_, '_>,
        cache: &Weak<ClassicScriptCache>,
        url: [u8; 32],
    ) -> bool {
        if scope.get_slot::<Self>().is_none() {
            scope.set_slot(Self::default());
        }
        let seen = scope.get_slot_mut::<Self>().expect("initialized above");
        if !seen.generation.ptr_eq(cache) {
            seen.generation = cache.clone();
            seen.urls.clear();
        }
        seen.urls.len() < MAX_ENTRIES && seen.urls.insert(url)
    }
}

enum Entry {
    // The executing Page owns the reservation. Failed compilation, exceptions
    // and abandoned turns all release it without a separate cancellation path.
    Seen(Weak<CacheCandidate>),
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
    Produce(Arc<CacheCandidate>),
    Consume(Arc<[u8]>),
}

impl Entries {
    fn lookup(&mut self, candidate: &CacheCandidate) -> Lookup {
        let key = candidate.key;
        match self.lru.to_back(&key) {
            Some(Entry::Ready(data)) => Lookup::Consume(data.clone()),
            Some(Entry::Seen(producer)) if producer.strong_count() == 0 => {
                let ticket = Arc::new(candidate.clone());
                *producer = Arc::downgrade(&ticket);
                Lookup::Produce(ticket)
            }
            Some(Entry::Seen(_) | Entry::Oversized) => Lookup::Cold,
            None => {
                if self.lru.len() == MAX_ENTRIES {
                    self.evict();
                }
                self.lru.insert(key, Entry::Seen(Weak::new()));
                Lookup::Cold
            }
        }
    }

    fn evict(&mut self) {
        if let Some((_, Entry::Ready(data))) = self.lru.pop_front() {
            self.bytes -= data.len();
        }
    }

    fn publish(&mut self, ticket: &Arc<CacheCandidate>, bytes: &[u8]) {
        let key = ticket.key;
        // A new observation after eviction may have the same key.
        if !matches!(self.lru.get(&key), Some(Entry::Seen(owner)) if owner.ptr_eq(&Arc::downgrade(ticket)))
        {
            return;
        }
        if bytes.len() > MAX_ENTRY_BYTES {
            self.lru.insert(key, Entry::Oversized);
            return;
        }
        self.lru.to_back(&key);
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
    cache: Weak<ClassicScriptCache>,
    origin: OriginKey,
}

#[derive(Clone)]
pub(crate) struct CacheCandidate {
    cache: Weak<ClassicScriptCache>,
    key: Key,
}

impl CacheRequest {
    pub(crate) fn new(
        cache: &Arc<ClassicScriptCache>,
        context: RendererBrowserContextRuntimeId,
        storage: &str,
        provenance: &CompiledStringProvenance,
        line_offset: i32,
    ) -> Self {
        Self {
            cache: Arc::downgrade(cache),
            origin: OriginKey {
                context,
                storage: sha256_digest(storage),
                url: sha256_digest(provenance.source_url().as_str()),
                base: sha256_digest(provenance.module_base_url().as_str()),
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
        ObservedUrls::first_load(scope, &self.cache, self.origin.url).then(|| CacheCandidate {
            key: self.key(source),
            cache: self.cache,
        })
    }
}

impl CacheCandidate {
    pub(crate) fn produce(
        self: Arc<Self>,
        scope: &v8::PinScope<'_, '_>,
        script: v8::Local<v8::Script>,
    ) {
        if let Some(cache) = self.cache.upgrade()
            && let Some(data) = script.get_unbound_script(scope).create_code_cache()
        {
            cache.0.lock().publish(&self, &data);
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
) -> Option<(v8::Local<'s, v8::Script>, Option<Arc<CacheCandidate>>)> {
    let Some(request) = request else {
        return v8::Script::compile(scope, text, origin).map(|script| (script, None));
    };
    let lookup = request
        .cache
        .upgrade()
        .map_or(Lookup::Cold, |cache| cache.0.lock().lookup(&request));
    match lookup {
        Lookup::Cold => Some((v8::Script::compile(scope, text, origin)?, None)),
        Lookup::Produce(ticket) => Some((v8::Script::compile(scope, text, origin)?, Some(ticket))),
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
            if source.get_cached_data().is_some_and(|data| data.rejected())
                && let Some(cache) = request.cache.upgrade()
            {
                cache.0.lock().reject(request.key, &bytes);
            }
            script.map(|script| (script, None))
        }
    }
}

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
            cache,
            RendererBrowserContextRuntimeId::new_for_testing(1),
            "https://example.test",
            &CompiledStringProvenance::at_url(Url::parse("https://example.test/app.js").unwrap()),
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
        let change = |id, storage, origin: &CompiledStringProvenance, offset| {
            CacheRequest::new(
                &cache,
                RendererBrowserContextRuntimeId::new_for_testing(id),
                storage,
                origin,
                offset,
            )
            .key("one")
        };
        let storage = "https://example.test";
        assert!(key != request(&cache).key("two"));
        assert!(key != change(2, storage, &provenance, 0));
        assert!(key != change(1, "other", &provenance, 0));
        assert!(key != change(1, "https://example.test^partition-nonce", &provenance, 0));
        assert!(key != change(1, storage, &provenance, 1));
        let other = url.join("other.js").unwrap();
        assert!(
            key != change(
                1,
                storage,
                &CompiledStringProvenance::new(url.clone(), other.clone()),
                0
            )
        );
        assert!(key != change(1, storage, &CompiledStringProvenance::new(other, url), 0));
    }

    fn candidate(cache: &Arc<ClassicScriptCache>, source: &str) -> CacheCandidate {
        CacheCandidate {
            cache: Arc::downgrade(cache),
            key: request(cache).key(source),
        }
    }

    fn reserve(entries: &mut Entries, request: &CacheCandidate) -> Arc<CacheCandidate> {
        let Lookup::Produce(ticket) = entries.lookup(request) else {
            panic!("expected producer");
        };
        ticket
    }

    #[test]
    fn concurrent_pages_skip_production_and_abandoned_or_evicted_tickets_are_safe() {
        crate::ensure_v8_for_test();
        let cache = Arc::default();
        let script = candidate(&cache, "bundle");
        let mut entries = Entries::default();
        assert!(matches!(entries.lookup(&script), Lookup::Cold));
        let producer = reserve(&mut entries, &script);
        assert!(matches!(entries.lookup(&script), Lookup::Cold));
        drop(producer); // e.g. the producing script threw
        let retry = reserve(&mut entries, &script);
        entries.evict();
        assert!(matches!(entries.lookup(&script), Lookup::Cold));
        let replacement = reserve(&mut entries, &script);
        entries.publish(&retry, &[1, 2]);
        assert_eq!(entries.bytes, 0);
        entries.publish(&replacement, &[3]);
        assert!(matches!(entries.lookup(&script), Lookup::Consume(bytes) if *bytes == [3]));
    }

    #[test]
    fn clearing_during_execution_cannot_publish_into_a_new_observation_of_the_same_script() {
        crate::ensure_v8_for_test();
        let owner = crate::runtime::RendererBrowserContextRuntime::new();
        let runtime = owner.handle().browser_resource_runtime();
        let mut isolate = v8::Isolate::new(Default::default());
        let scope = std::pin::pin!(v8::HandleScope::new(&mut isolate));
        let scope = &mut scope.init();
        let context = v8::Context::new(scope, Default::default());
        let scope = &mut v8::ContextScope::new(scope, context);
        let code = "42";
        let text = v8::String::new(scope, code).unwrap();
        let old = runtime.classic_script_cache();
        let pending = request(&old).admit(scope, code).unwrap();
        assert!(matches!(old.0.lock().lookup(&pending), Lookup::Cold));
        let (script, producer) = compile(scope, text, None, Some(pending)).unwrap();
        drop(old);
        owner.clear_script_code_caches();
        let fresh = runtime.classic_script_cache();
        let new = request(&fresh).admit(scope, code).unwrap();
        assert!(matches!(fresh.0.lock().lookup(&new), Lookup::Cold));
        script.run(scope).unwrap();
        producer.unwrap().produce(scope, script);
        assert_eq!(fresh.retained_bytes(), 0);
        assert!(matches!(fresh.0.lock().lookup(&new), Lookup::Produce(_)));
    }

    #[test]
    fn bounds_cold_keys_and_hot_bytes_and_keeps_recent_entries() {
        crate::ensure_v8_for_test();
        let cache = Arc::default();
        let mut entries = Entries::default();
        let scripts: Vec<_> = (0..=MAX_ENTRIES)
            .map(|i| candidate(&cache, &i.to_string()))
            .collect();
        for script in &scripts {
            assert!(matches!(entries.lookup(script), Lookup::Cold));
        }
        assert_eq!(entries.lru.len(), MAX_ENTRIES);
        assert!(!entries.lru.contains_key(&scripts[0].key));
        let data = vec![0; MAX_ENTRY_BYTES + 1];
        let oversized = reserve(&mut entries, &scripts[1]);
        entries.publish(&oversized, &data);
        assert!(matches!(entries.lookup(&scripts[1]), Lookup::Cold));
        assert_eq!(entries.bytes, 0);
        let n = MAX_BYTES / MAX_ENTRY_BYTES;
        for script in &scripts[2..2 + n] {
            let producer = reserve(&mut entries, script);
            entries.publish(&producer, &data[1..]);
        }
        assert_eq!(entries.bytes, MAX_BYTES);
        let Lookup::Consume(old) = entries.lookup(&scripts[2]) else {
            panic!("expected bytes")
        };
        // Add a new key after the cold records so it survives eviction.
        let new = candidate(&cache, "new");
        entries.lookup(&new);
        let producer = reserve(&mut entries, &new);
        entries.publish(&producer, &data[1..]);
        assert_eq!(entries.bytes, MAX_BYTES);
        assert!(entries.lru.contains_key(&scripts[2].key));
        assert!(!entries.lru.contains_key(&scripts[3].key));
        entries.reject(scripts[2].key, &old);
        assert_eq!(entries.bytes, MAX_BYTES - MAX_ENTRY_BYTES);
        entries.lookup(&scripts[2]);
        let producer = reserve(&mut entries, &scripts[2]);
        entries.publish(&producer, &[1, 2, 3]);
        entries.reject(scripts[2].key, &old);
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
                &Arc::downgrade(&cache),
                sha256_digest(i.to_le_bytes())
            ));
        }
        assert!(!ObservedUrls::first_load(
            scope,
            &Arc::downgrade(&cache),
            sha256_digest("one more")
        ));
        assert_eq!(
            scope.get_slot::<ObservedUrls>().unwrap().urls.len(),
            MAX_ENTRIES
        );
        let fresh = Arc::default();
        assert!(request(&fresh).admit(scope, "one").is_some());
        assert!(request(&fresh).admit(scope, "two").is_none());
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
