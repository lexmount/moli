use std::sync::{Arc, Weak};

use moli_storage_key::MoliStorageKey;
use moli_storage_service::{
    SharedStorageBucketStore, StorageBucketLocator, complete_storage_bucket_deletion,
};
use moli_web_storage::{
    SharedWebStorageStore, WebStorageAreaKind, WebStorageEventData, WebStorageEventSource,
    WebStorageStore,
};
use parking_lot::Mutex;

use crate::context_bootstrap::{
    SharedIndexedDbManager, WeakIndexedDbManager, clear_indexed_db_origin,
    downgrade_indexed_db_manager,
};

use super::RendererBrowserContextRuntime;

#[derive(Debug, Default)]
pub(super) struct BrowserSiteStorage {
    web_storage: Mutex<Vec<(Weak<WebStorageStore>, WebStorageAreaKind)>>,
    backends: Mutex<Option<SiteStorageBackends>>,
}

#[derive(Clone, Debug)]
struct SiteStorageBackends {
    indexed_db: WeakIndexedDbManager,
    buckets: SharedStorageBucketStore,
}

impl BrowserSiteStorage {
    fn track_web_storage(&self, store: &SharedWebStorageStore, kind: WebStorageAreaKind) {
        let store = Arc::downgrade(store);
        let mut stores = self.web_storage.lock();
        stores.retain(|(existing, _)| existing.strong_count() > 0);
        if !stores
            .iter()
            .any(|(existing, existing_kind)| existing.ptr_eq(&store) && *existing_kind == kind)
        {
            stores.push((store, kind));
        }
    }

    fn clear(&self, origin: &str, storage_key: &str) {
        let web_storage = self
            .web_storage
            .lock()
            .iter()
            .filter_map(|(store, kind)| store.upgrade().map(|store| (store, *kind)))
            .collect::<Vec<_>>();
        let source = WebStorageEventSource::new(Arc::new(()));
        for (store, kind) in web_storage {
            match store.try_clear_change(storage_key) {
                Ok(Some(_)) => {
                    let data = WebStorageEventData::new(
                        String::new(),
                        kind == WebStorageAreaKind::Session,
                        None,
                        None,
                        None,
                    );
                    store.queue_remote_storage_events(&source, origin, storage_key, &data);
                }
                Ok(None) => (),
                Err(error) => tracing::warn!(%error, "failed to clear Web Storage"),
            }
        }

        let Some(backends) = self.backends.lock().clone() else {
            return;
        };
        if let Some(indexed_db) = backends.indexed_db.upgrade()
            && let Err(error) = clear_indexed_db_origin(&indexed_db, storage_key)
        {
            tracing::warn!(%error, "failed to clear IndexedDB");
        }
        let (storage, deletions) = {
            let mut buckets = backends.buckets.lock();
            (buckets.storage_service(), buckets.clear_origin(storage_key))
        };
        match deletions {
            Ok(deletions) => {
                for identity in deletions {
                    if let Err(error) =
                        complete_storage_bucket_deletion(&backends.buckets, &identity)
                    {
                        tracing::warn!(%error, "failed to clear storage bucket");
                    }
                }
            }
            Err(error) => tracing::warn!(%error, "failed to revoke storage buckets"),
        }
        if let Err(error) =
            storage.clear_opfs_bucket(&StorageBucketLocator::default_bucket(storage_key))
        {
            tracing::warn!(%error, "failed to clear the default OPFS bucket");
        }
    }
}

impl RendererBrowserContextRuntime {
    pub fn bind_site_storage(
        &self,
        local_storage: &SharedWebStorageStore,
        indexed_db: &SharedIndexedDbManager,
        buckets: SharedStorageBucketStore,
    ) {
        self.inner
            .site_storage
            .track_web_storage(local_storage, WebStorageAreaKind::Local);
        *self.inner.site_storage.backends.lock() = Some(SiteStorageBackends {
            indexed_db: downgrade_indexed_db_manager(indexed_db),
            buckets: buckets.clone(),
        });
        self.bind_storage_bucket_store(buckets);
    }

    pub(crate) fn track_web_storage(
        &self,
        store: &SharedWebStorageStore,
        kind: WebStorageAreaKind,
    ) {
        self.inner.site_storage.track_web_storage(store, kind);
    }

    pub(super) fn clear_site_storage_handler(
        &self,
    ) -> impl Fn(&MoliStorageKey) + Send + Sync + 'static + use<> {
        // The network runtimes are owned by this context. In-flight requests
        // can keep a retired network runtime alive without retaining the context.
        let context = Arc::downgrade(&self.inner);
        move |key| {
            if let Some(context) = context.upgrade() {
                let storage_key = key.serialized_storage_key();
                if let Some(workers) = context.service_worker_runtime.get_or_init_for_navigation() {
                    workers.clear_registrations_for_storage_key(&storage_key);
                }
                context.site_storage.clear(key.origin(), &storage_key);
            }
        }
    }
}
