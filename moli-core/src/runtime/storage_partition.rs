use std::{fmt, path::Path, sync::Arc};

#[cfg(test)]
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow};
use moli_browser_profile::{
    BrowserProfile, COOKIE_DATABASE_RELATIVE_PATH, LOCAL_STORAGE_DATABASE_RELATIVE_PATH,
};
use moli_cookie_jar::{CookieSource, SharedBrowserCookieStore, StoredCookie};
use moli_disk_pool::DiskPool;
use moli_renderer_v8::{
    RendererServiceWorkerStorage, ServiceWorkerResourceStore, SharedIndexedDbManager,
    downgrade_indexed_db_manager,
};
use moli_sqlite::DatabaseLifetime;
use moli_storage_service::{
    SharedStorageBucketStore, SharedStorageService, StorageService,
    new_partition_storage_bucket_store,
};

use crate::{network::SharedWebStorageStore, storage::WeakIndexedDbManager};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoragePartitionPersistence {
    Ephemeral,
    ProfileBacked,
}

pub struct StoragePartitionState {
    persistence: StoragePartitionPersistence,
    id: &'static str,
    cookie_store: SharedBrowserCookieStore,
    cookie_database: moli_cookie_db::CookieDatabase,
    local_storage_database: moli_web_storage::SqliteWebStorageOwner,
    shutdown_result: parking_lot::Mutex<Option<std::result::Result<(), String>>>,
    web_storage_store: SharedWebStorageStore,
    session_storage: moli_web_storage::SqliteWebStorageNamespaces,
    indexed_db_manager: SharedIndexedDbManager,
    storage_service: SharedStorageService,
    storage_bucket_store: SharedStorageBucketStore,
    service_worker_resource_store: ServiceWorkerResourceStore,
    http_cache: moli_fetch::HttpCacheStore,
    disk_pool: Option<DiskPool>,
    // Private partitions inherit the scratch policy, never the persistent databases.
    require_disk_pool: bool,
    sqlite_runtime: parking_lot::Mutex<Option<moli_sqlite::Runtime>>,
    // Drop after storage handles: temporary disk backing has partition scope,
    // while an explicit profile keeps its files after the partition closes.
    temporary_directory: tempfile::TempDir,
    profile: Option<Arc<BrowserProfile>>,
}

#[derive(Clone)]
pub struct StoragePartitionSharedStorageHandles {
    cookie_store: SharedBrowserCookieStore,
    web_storage_store: SharedWebStorageStore,
    indexed_db_manager: SharedIndexedDbManager,
    storage_bucket_store: SharedStorageBucketStore,
}

impl StoragePartitionSharedStorageHandles {
    pub fn cookie_store(&self) -> SharedBrowserCookieStore {
        self.cookie_store.clone()
    }
    pub fn web_storage_store(&self) -> SharedWebStorageStore {
        self.web_storage_store.clone()
    }

    pub fn indexed_db_manager(&self) -> SharedIndexedDbManager {
        self.indexed_db_manager.clone()
    }

    pub fn storage_bucket_store(&self) -> SharedStorageBucketStore {
        self.storage_bucket_store.clone()
    }
}

impl fmt::Debug for StoragePartitionState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoragePartitionState")
            .field("persistence", &self.persistence)
            .field("id", &self.id)
            .field(
                "indexed_db_manager_strong_count",
                &Arc::strong_count(&self.indexed_db_manager),
            )
            .field(
                "storage_service_strong_count",
                &Arc::strong_count(&self.storage_service),
            )
            .field("http_cache_root", &self.http_cache_directory())
            .field("profile_backed", &self.profile.is_some())
            .field("temporary_root", &self.temporary_directory.path())
            .finish()
    }
}

impl StoragePartitionState {
    pub fn open(profile_dir: Option<&Path>) -> Result<Self> {
        let profile = profile_dir.map(BrowserProfile::open).transpose()?;
        let directory = Self::create_temporary_directory(profile_dir)?;
        Self::initialize(profile.map(Arc::new), directory, profile_dir.is_some())
    }

    /// Give a private browsing context its own disposable databases and pool
    /// on the same filesystem, without opening the default profile a second time.
    pub fn new_ephemeral_partition(&self) -> Result<Self> {
        let parent = self
            .temporary_directory
            .path()
            .parent()
            .context("missing parent of partition directory")?;
        let directory = Self::create_temporary_directory(Some(parent))?;
        Self::initialize(None, directory, self.require_disk_pool)
    }

    fn create_temporary_directory(parent: Option<&Path>) -> Result<tempfile::TempDir> {
        let mut builder = tempfile::Builder::new();
        builder.prefix("moli-storage-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        match parent {
            Some(parent) => builder.tempdir_in(parent),
            None => builder.tempdir(),
        }
        .context("failed to create temporary browser storage directory")
    }

    fn initialize(
        profile: Option<Arc<BrowserProfile>>,
        temporary_directory: tempfile::TempDir,
        require_disk_pool: bool,
    ) -> Result<Self> {
        let disk_pool = DiskPool::new_in(temporary_directory.path(), None);
        let disk_pool = if require_disk_pool {
            Some(disk_pool.context("failed to create profile disk pool")?)
        } else {
            disk_pool.ok()
        };
        let sqlite_runtime = moli_sqlite::Runtime::new()?;
        let (root, lifetime) = match &profile {
            Some(profile) => (
                profile.default_partition().partition_root(),
                DatabaseLifetime::Persistent,
            ),
            None => (temporary_directory.path(), DatabaseLifetime::Temporary),
        };
        let mode = moli_sqlite::OpenMode::Create;
        let (cookie_store, cookie_database) = moli_cookie_db::CookieDatabase::deferred(
            root.join(COOKIE_DATABASE_RELATIVE_PATH),
            mode,
            lifetime,
            sqlite_runtime.handle(),
        )
        .context("failed to initialize partition Cookie database")?;
        let (web_storage_store, local_storage_database) =
            moli_web_storage::new_lazy_sqlite_web_storage_store(
                root.join(LOCAL_STORAGE_DATABASE_RELATIVE_PATH),
                mode,
                lifetime,
                sqlite_runtime.handle(),
            )
            .context("failed to initialize partition localStorage database")?;
        let session_storage = moli_web_storage::SqliteWebStorageNamespaces::new(
            temporary_directory.path().join("sessionstorage.sqlite"),
            sqlite_runtime.handle(),
        )
        .context("failed to initialize partition sessionStorage database")?;
        let service_worker_resource_store = ServiceWorkerResourceStore::deferred(
            root.join("service-worker-resources.sqlite"),
            sqlite_runtime.handle(),
            lifetime,
        );
        let indexed_db_config = moli_sqlite::ConnectionOptions {
            lifetime,
            ..Default::default()
        }
        .into();
        let (
            persistence,
            id,
            indexed_db_manager,
            storage_service,
            storage_bucket_store,
            http_cache_root,
        ) = if let Some(profile) = profile.as_ref() {
            let partition = profile.default_partition();
            partition.ensure_directory()?;
            let indexed_db_root = partition.indexed_db_root();
            let indexed_db_manager = moli_renderer_v8::new_sqlite_indexed_db_manager_with_runtime(
                indexed_db_root.to_path_buf(),
                indexed_db_config,
                sqlite_runtime.handle(),
                false,
            )
            .map_err(|error| anyhow!(error))
            .with_context(|| {
                anyhow!(
                    "failed to initialize browser profile IndexedDB `{}`",
                    indexed_db_root.display()
                )
            })?;
            let storage_buckets_path = partition.storage_buckets_path();
            let opfs_root = partition.opfs_root();
            let storage_service = StorageService::on_partition(
                opfs_root.to_path_buf(),
                lifetime,
                sqlite_runtime.handle(),
            )
            .map_err(|error| anyhow!(error))
            .with_context(|| {
                anyhow!(
                    "failed to initialize browser profile OPFS `{}`",
                    opfs_root.display()
                )
            })?;
            let storage_bucket_store = new_partition_storage_bucket_store(
                storage_buckets_path,
                &indexed_db_manager,
                storage_service.clone(),
                sqlite_runtime.handle(),
                lifetime,
            );
            (
                StoragePartitionPersistence::ProfileBacked,
                partition.id(),
                indexed_db_manager,
                storage_service,
                storage_bucket_store,
                partition.http_cache_root().to_path_buf(),
            )
        } else {
            let root = temporary_directory.path();
            let indexed_db_manager = moli_renderer_v8::new_sqlite_indexed_db_manager_with_runtime(
                root.join("idb-lite"),
                indexed_db_config,
                sqlite_runtime.handle(),
                true,
            )
            .map_err(|error| anyhow!(error))
            .context("failed to initialize temporary IndexedDB")?;
            let storage_service =
                StorageService::on_partition(root.join("opfs"), lifetime, sqlite_runtime.handle())
                    .map_err(|error| anyhow!(error))
                    .context("failed to initialize temporary OPFS")?;
            let storage_bucket_store = new_partition_storage_bucket_store(
                &root.join("storage-buckets-v4.sqlite"),
                &indexed_db_manager,
                storage_service.clone(),
                sqlite_runtime.handle(),
                lifetime,
            );
            (
                StoragePartitionPersistence::Ephemeral,
                "default",
                indexed_db_manager,
                storage_service,
                storage_bucket_store,
                root.join("http-cache"),
            )
        };
        Ok(Self {
            persistence,
            id,
            cookie_store,
            cookie_database,
            local_storage_database,
            shutdown_result: parking_lot::Mutex::new(None),
            web_storage_store,
            session_storage,
            indexed_db_manager,
            storage_service,
            storage_bucket_store,
            service_worker_resource_store,
            http_cache: moli_fetch::HttpCacheStore::new(http_cache_root),
            disk_pool,
            require_disk_pool,
            profile,
            sqlite_runtime: parking_lot::Mutex::new(Some(sqlite_runtime)),
            temporary_directory,
        })
    }

    pub(crate) fn persistence(&self) -> StoragePartitionPersistence {
        self.persistence
    }

    pub(crate) fn id(&self) -> &'static str {
        self.id
    }

    pub(crate) fn cookie_store(&self) -> SharedBrowserCookieStore {
        self.cookie_store.clone()
    }

    /// Root for transient files owned by this partition. Removed when the partition drops.
    pub fn temporary_directory(&self) -> &Path {
        self.temporary_directory.path()
    }

    /// Anonymous backing shared by resource runtimes and body captures in this partition.
    pub fn disk_pool(&self) -> Option<DiskPool> {
        self.disk_pool.clone()
    }

    pub(crate) fn web_storage_store(&self) -> SharedWebStorageStore {
        self.web_storage_store.clone()
    }

    /// Allocate the namespace of one top-level browsing context.
    pub fn new_session_storage_namespace(&self) -> SharedWebStorageStore {
        self.session_storage.create_store()
    }

    pub(crate) fn indexed_db_manager(&self) -> &SharedIndexedDbManager {
        &self.indexed_db_manager
    }

    pub(crate) fn weak_indexed_db_manager(&self) -> WeakIndexedDbManager {
        downgrade_indexed_db_manager(&self.indexed_db_manager)
    }

    pub fn shared_storage_handles(&self) -> StoragePartitionSharedStorageHandles {
        StoragePartitionSharedStorageHandles {
            cookie_store: self.cookie_store.clone(),
            web_storage_store: self.web_storage_store.clone(),
            indexed_db_manager: self.indexed_db_manager.clone(),
            storage_bucket_store: self.storage_bucket_store.clone(),
        }
    }

    pub(crate) fn storage_bucket_store(&self) -> SharedStorageBucketStore {
        self.storage_bucket_store.clone()
    }

    pub fn renderer_service_worker_storage(&self) -> RendererServiceWorkerStorage {
        RendererServiceWorkerStorage::new(
            self.service_worker_resource_store.clone(),
            self.weak_indexed_db_manager(),
            self.storage_bucket_store(),
        )
    }

    /// The partition's default cache directory, temporary without a profile.
    pub fn http_cache_directory(&self) -> &Path {
        self.http_cache.root()
    }

    /// Resolve browser cache policy before constructing its network runtime.
    pub fn configure_http_cache(&self, fetch: &mut moli_fetch::FetchConfig) {
        fetch.set_partition_http_cache_store(&self.http_cache);
    }

    #[cfg(test)]
    fn cookie_database_path(&self) -> PathBuf {
        self.profile
            .as_ref()
            .map(|profile| profile.paths().cookies_path.clone())
            .unwrap_or_else(|| {
                self.temporary_directory
                    .path()
                    .join(COOKIE_DATABASE_RELATIVE_PATH)
            })
    }
    #[cfg(test)]
    fn local_storage_database_path(&self) -> PathBuf {
        self.profile
            .as_ref()
            .map(|profile| profile.paths().local_storage_path.clone())
            .unwrap_or_else(|| {
                self.temporary_directory
                    .path()
                    .join(LOCAL_STORAGE_DATABASE_RELATIVE_PATH)
            })
    }

    pub fn cookies(&self) -> Result<Vec<StoredCookie>> {
        snapshot_cookie_store(&self.cookie_store)
    }

    pub fn import_cookies(&self, cookies: impl IntoIterator<Item = StoredCookie>) -> Result<usize> {
        import_cookies_into_store(&self.cookie_store, cookies)
    }

    pub fn flush(&self) -> Result<()> {
        let closed = self.shutdown_result.lock();
        if let Some(result) = closed.as_ref() {
            return result.clone().map_err(anyhow::Error::msg);
        }
        self.flush_open_services()
    }
    fn flush_open_services(&self) -> Result<()> {
        let cookies = self.cookie_database.flush().map_err(anyhow::Error::new);
        let local = self.local_storage_database.flush();
        let session = self.session_storage.flush();
        cookies.and(local).and(session)
    }

    /// Called after renderer and network producers have joined. All accepted
    /// bucket cleanup and SQL rollback/commit must finish before profile unlock.
    pub fn shutdown(&self) -> Result<()> {
        self.shutdown_with_indexed_db_check(|| {})
    }

    fn shutdown_with_indexed_db_check(
        &self,
        before_indexed_db_shutdown: impl FnOnce(),
    ) -> Result<()> {
        let mut closed = self.shutdown_result.lock();
        if let Some(result) = closed.as_ref() {
            return result.clone().map_err(anyhow::Error::msg);
        }
        // Run every stage even when an earlier stage reports failure. In
        // particular, a failed storage barrier must not skip SQL retirement.
        let before_sql = self.storage_bucket_store.drain_before_indexed_db_shutdown();
        before_indexed_db_shutdown();
        let sql = self
            .indexed_db_manager
            .lock()
            .shutdown_sqlite()
            .map_err(anyhow::Error::new);
        let after_sql = self
            .storage_service
            .drain_after_indexed_db_shutdown()
            .map_err(anyhow::Error::new);
        let cookies = self.cookie_database.close().map_err(anyhow::Error::new);
        let local = self.local_storage_database.close();
        let buckets = self.storage_bucket_store.close();
        let session = self.session_storage.close();
        let workers = self.service_worker_resource_store.close();
        let runtime = self
            .sqlite_runtime
            .lock()
            .take()
            .map_or(Ok(()), |mut runtime| {
                runtime.shutdown().map_err(anyhow::Error::new)
            });
        let result = before_sql
            .and(sql)
            .and(after_sql)
            .and(cookies)
            .and(local)
            .and(buckets)
            .and(session)
            .and(workers)
            .and(runtime);
        *closed = Some(
            result
                .as_ref()
                .map(|_| ())
                .map_err(|error| format!("{error:#}")),
        );
        result
    }
}

impl Drop for StoragePartitionState {
    fn drop(&mut self) {
        if let Err(error) = self.shutdown() {
            tracing::warn!(error = %error, "failed to close browser storage partition");
        }
    }
}

pub(crate) fn snapshot_cookie_store(
    cookie_store: &SharedBrowserCookieStore,
) -> Result<Vec<StoredCookie>> {
    let mut cookie_store = cookie_store.lock()?;
    Ok(cookie_store.cookies())
}

pub(crate) fn import_cookies_into_store(
    cookie_store: &SharedBrowserCookieStore,
    cookies: impl IntoIterator<Item = StoredCookie>,
) -> Result<usize> {
    let mut cookies = cookies.into_iter().peekable();
    if cookies.peek().is_none() {
        return Ok(0);
    }
    let mut cookie_store = cookie_store.lock()?;
    let mut accepted = 0usize;
    for cookie in cookies {
        let report = cookie_store.upsert_with_request_url_report(cookie, None, CookieSource::Cdp);
        if report.is_accepted() {
            accepted += 1;
        }
    }
    Ok(accepted)
}

#[cfg(test)]
mod tests {
    mod directory_tests;
    mod shutdown_tests;
    use std::{
        fs,
        path::PathBuf,
        sync::Arc,
        time::{SystemTime, UNIX_EPOCH},
    };

    use anyhow::Result;
    use moli_browser_profile::BrowserProfilePaths;
    use moli_cookie_jar::{
        CookieSource, StoredCookie, StoredCookieSameSite, StoredCookieSourceScheme,
    };
    use moli_storage_key::MoliStorageKey;
    use moli_storage_service::StorageBucketLocator;

    use super::{StoragePartitionPersistence, StoragePartitionState};

    struct TempProfileDir {
        path: PathBuf,
    }

    impl TempProfileDir {
        fn new(name: &str) -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock should be after epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "moli-storage-partition-{name}-{}-{nonce}",
                std::process::id()
            ));
            Self { path }
        }
    }

    impl Drop for TempProfileDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn stored_cookie(name: &str, value: &str) -> StoredCookie {
        StoredCookie {
            name: name.to_owned(),
            value: value.to_owned(),
            domain: "example.com".to_owned(),
            host_only: false,
            path: "/".to_owned(),
            secure: false,
            http_only: false,
            expires: None,
            same_site: StoredCookieSameSite::Unspecified,
            priority: None,
            partition_key: None,
            source_scheme: StoredCookieSourceScheme::NonSecure,
            source_port: -1,
            creation_index: 0,
            creation_time: None,
            last_access_index: 0,
        }
    }

    fn scoped_cookie(name: &str, value: &str, domain: &str, path: &str) -> StoredCookie {
        let mut cookie = stored_cookie(name, value);
        cookie.domain = domain.to_owned();
        cookie.path = path.to_owned();
        cookie
    }

    fn find_cookie<'a>(
        cookies: &'a [StoredCookie],
        name: &str,
        domain: &str,
        path: &str,
    ) -> Option<&'a StoredCookie> {
        cookies
            .iter()
            .find(|cookie| cookie.name == name && cookie.domain == domain && cookie.path == path)
    }

    #[test]
    fn ephemeral_partition_owns_temporary_stores() -> Result<()> {
        let partition = StoragePartitionState::open(None)?;
        let root = partition.temporary_directory.path().to_path_buf();

        assert_eq!(
            partition.persistence(),
            StoragePartitionPersistence::Ephemeral
        );
        assert_eq!(partition.id(), "default");
        assert_eq!(partition.http_cache_directory(), root.join("http-cache"));
        assert!(!partition.cookie_database_path().exists());
        assert!(!partition.local_storage_database_path().exists());
        assert!(!root.join("service-worker-resources.sqlite").exists());
        partition.flush_open_services()?;
        assert!(!partition.cookie_database_path().exists());
        assert!(!partition.local_storage_database_path().exists());
        let service = partition.storage_service.clone();
        let facade_service = partition.storage_bucket_store().storage_service();
        assert!(Arc::ptr_eq(&service, &facade_service));
        assert!(!root.join("idb-lite").exists());
        assert!(!root.join("opfs").exists(), "OPFS remains lazy");
        assert!(!root.join("storage-buckets-v4.sqlite").exists());

        drop(partition);
        assert!(
            !root.exists(),
            "normal partition teardown removes temporary data"
        );

        Ok(())
    }

    #[test]
    fn temporary_bucket_registry_opens_on_first_use_without_legacy_import() -> Result<()> {
        let partition = StoragePartitionState::open(None)?;
        let root = partition.temporary_directory.path();
        let database = root.join("storage-buckets-v4.sqlite");
        let legacy = database.with_extension("json");
        fs::write(&legacy, b"invalid legacy data in a fresh partition")?;
        assert!(!database.exists());

        let store = partition.storage_bucket_store();
        let operation = moli_storage_service::prepare_sql_bucket_maintenance(
            &store,
            moli_storage_service::SqlBucketOperation::Keys {
                storage_key: "owner".into(),
            },
        )?;
        let result = operation.execute().result.map_err(anyhow::Error::msg)?;
        assert!(
            matches!(result, moli_storage_service::SqlBucketOperationValue::Keys { names } if names.is_empty())
        );
        assert!(database.is_file());
        assert!(legacy.is_file());
        Ok(())
    }

    #[test]
    fn ephemeral_partition_opfs_is_disk_backed_and_partition_isolated() -> Result<()> {
        let first = StoragePartitionState::open(None)?;
        let second = StoragePartitionState::open(None)?;
        let root = first.temporary_directory.path();
        assert_ne!(root, second.temporary_directory.path());
        let locator = StorageBucketLocator::default_bucket("https://temporary-opfs.test");
        let key = moli_storage_service::StorageService::opfs_bucket_key(&locator)?;
        let directory = first.storage_service.ensure_opfs_root(&locator)?;
        let file = first.storage_service.with_opfs(|opfs| {
            let file = opfs.get_file(&key, &directory, "entry.txt", true)?;
            opfs.write_file(&key, &file, b"temporary bytes", None)?;
            Ok::<_, moli_storage_service::OpfsError>(file)
        })?;
        first
            .storage_service
            .with_opfs(|opfs| assert!(!opfs.release_idle(std::time::Duration::ZERO)));
        // A separate backend must see the bytes through the host filesystem,
        // without sharing the first service's in-memory namespace.
        let reopened = moli_storage_service::StorageService::on_disk(root.join("opfs"))?;
        assert_eq!(
            reopened
                .with_opfs(|opfs| opfs.read_file(&key, &file))?
                .bytes,
            b"temporary bytes",
        );
        let other_directory = second.storage_service.ensure_opfs_root(&locator)?;
        assert!(
            second
                .storage_service
                .with_opfs(|opfs| { opfs.get_file(&key, &other_directory, "entry.txt", false) })
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn ephemeral_partition_flush_uses_disk_files_without_wal() -> Result<()> {
        let partition = StoragePartitionState::open(None)?;

        partition.import_cookies(vec![stored_cookie("sid", "temporary")])?;
        partition
            .web_storage_store()
            .try_set_item("https://temporary.test", "key", "value")?;
        partition.flush()?;

        assert_eq!(partition.cookies()?.len(), 1);
        for path in [
            partition.cookie_database_path(),
            partition.local_storage_database_path(),
        ] {
            assert!(path.is_file());
            assert!(!path.with_extension("sqlite-wal").exists());
        }
        Ok(())
    }

    #[test]
    fn default_http_cache_uses_partition_lifetime_and_respects_explicit_path() -> Result<()> {
        let partition = StoragePartitionState::open(None)?;
        let mut config = moli_fetch::FetchConfig::default();
        config.set_http_cache_max_bytes(Some(1024));
        partition.configure_http_cache(&mut config);
        let temporary_root = partition.temporary_directory.path().join("http-cache");
        assert_eq!(config.http_cache_dir(), temporary_root.to_str());

        let cache = config.http_cache_store().unwrap();
        let pending = cache.write_generation();
        let mut peer = moli_fetch::FetchConfig::default();
        partition.configure_http_cache(&mut peer);
        peer.set_http_cache_max_bytes(Some(2048));
        let peer_cache = peer.http_cache_store().unwrap();
        assert_eq!(cache.max_bytes(), Some(1024));
        assert_eq!(peer_cache.max_bytes(), Some(2048));
        peer_cache.clear()?;
        assert_ne!(cache.write_generation(), pending);
        assert!(fs::read_dir(&temporary_root)?.next().is_none());

        let other = StoragePartitionState::open(None)?;
        let mut other_config = config.clone();
        other.configure_http_cache(&mut other_config);
        let other_root = other.http_cache_directory();
        assert_ne!(other_root, temporary_root);
        assert_eq!(other_config.http_cache_dir(), other_root.to_str());
        assert_eq!(config.http_cache_dir(), temporary_root.to_str());
        fs::write(temporary_root.join("sentinel"), b"partition data")?;
        drop(partition);
        assert!(!temporary_root.exists());
        assert!(other_root.exists());

        let profile = TempProfileDir::new("temporary-cache-policy");
        let persistent = StoragePartitionState::open(Some(&profile.path))?;
        persistent.configure_http_cache(&mut config);
        assert_eq!(
            config.http_cache_dir(),
            persistent.http_cache_directory().to_str()
        );
        other.configure_http_cache(&mut config);
        assert_eq!(config.http_cache_dir(), other_root.to_str());

        let custom = profile.path.join("custom-cache");
        config.set_http_cache_dir(Some(custom.display().to_string()));
        persistent.configure_http_cache(&mut config);
        assert_eq!(config.http_cache_dir(), custom.to_str());
        other.configure_http_cache(&mut config);
        assert_eq!(config.http_cache_dir(), custom.to_str());
        Ok(())
    }

    #[test]
    fn profile_scratch_is_private_to_each_partition_and_removed_on_close() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let sentinel = profile.path().join("moli-storage-keep");
        fs::create_dir(&sentinel)?;
        let partition = StoragePartitionState::open(Some(profile.path()))?;
        let private = partition.new_ephemeral_partition()?;
        let first = partition.temporary_directory.path().to_owned();
        let second = private.temporary_directory.path().to_owned();
        assert_eq!(first.parent(), Some(profile.path()));
        assert_eq!(second.parent(), Some(profile.path()));
        assert_ne!(first, second);
        assert!(private.http_cache_directory().starts_with(&second));
        assert_eq!(
            private.persistence(),
            StoragePartitionPersistence::Ephemeral
        );
        assert!(private.disk_pool().is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(first.metadata()?.permissions().mode() & 0o077, 0);
        }
        drop(private);
        assert!(!second.exists());
        assert!(first.is_dir());
        drop(partition);
        assert!(!first.exists());
        assert!(sentinel.is_dir());
        Ok(())
    }

    #[test]
    fn profile_private_partition_requires_a_disk_pool_even_without_persistence() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let partition = StoragePartitionState::open(Some(profile.path()))?;
        let private = partition.new_ephemeral_partition()?;
        // Lose the scratch directory between allocating it and opening the anonymous
        // file. This works even when the test user can bypass file permissions.
        let directory = tempfile::tempdir_in(profile.path())?;
        fs::remove_dir(directory.path())?;
        let error = StoragePartitionState::initialize(None, directory, private.require_disk_pool)
            .expect_err("a profile must not silently lose disk backing");
        assert_eq!(error.to_string(), "failed to create profile disk pool");
        Ok(())
    }

    #[test]
    fn profile_partition_owns_lock_and_default_paths() -> Result<()> {
        let profile_dir = TempProfileDir::new("profile-backed");
        let paths = BrowserProfilePaths::new(&profile_dir.path);

        let partition = StoragePartitionState::open(Some(&profile_dir.path))?;

        assert_eq!(
            partition.persistence(),
            StoragePartitionPersistence::ProfileBacked
        );
        assert_eq!(partition.id(), "default");
        assert_eq!(partition.http_cache_directory(), paths.http_cache_root);
        assert_eq!(partition.cookie_database_path(), paths.cookies_path.clone());
        assert!(paths.lock_path.exists());
        assert!(!paths.root.join("profile.json").exists());
        assert!(
            !paths.opfs_root.exists(),
            "opening a profile partition must not eagerly create its OPFS root"
        );
        let service = partition.storage_service.clone();
        let facade_service = partition.storage_bucket_store().storage_service();
        assert!(Arc::ptr_eq(&service, &facade_service));
        let storage_key = MoliStorageKey::first_party_from_url(
            &url::Url::parse("https://partition-opfs-lazy.test/")?,
            None,
        );
        let locator = StorageBucketLocator::default_bucket(storage_key.serialized_storage_key());
        service.ensure_opfs_root(&locator)?;
        assert!(
            paths.opfs_root.is_dir(),
            "the first actual OPFS operation must create the configured root"
        );

        drop(partition);
        let _reopened = StoragePartitionState::open(Some(&profile_dir.path))?;
        Ok(())
    }

    #[test]
    fn profile_partition_flush_persists_cookies() -> Result<()> {
        let profile_dir = TempProfileDir::new("flush");
        let partition = StoragePartitionState::open(Some(&profile_dir.path))?;

        partition.import_cookies(vec![stored_cookie("sid", "persisted")])?;
        partition.flush()?;

        drop(partition);
        let cookies = StoragePartitionState::open(Some(&profile_dir.path))?.cookies()?;
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0].name, "sid");
        assert_eq!(cookies[0].value, "persisted");
        Ok(())
    }

    #[test]
    fn profile_partition_flush_preserves_cookie_scope_metadata() -> Result<()> {
        let profile_dir = TempProfileDir::new("flush-cookie-scope");
        let mut scoped = scoped_cookie("scoped", "value", "example.com", "/app");
        scoped.host_only = true;
        scoped.secure = true;
        scoped.http_only = true;
        scoped.same_site = StoredCookieSameSite::Strict;
        scoped.source_scheme = StoredCookieSourceScheme::Secure;
        scoped.source_port = 443;

        {
            let partition = StoragePartitionState::open(Some(&profile_dir.path))?;
            partition.import_cookies(vec![scoped])?;
            partition.flush()?;
        }

        let persisted = StoragePartitionState::open(Some(&profile_dir.path))?.cookies()?;
        let persisted_cookie = find_cookie(&persisted, "scoped", "example.com", "/app")
            .expect("profile cookie cache should preserve scoped cookie");
        assert_eq!(persisted_cookie.value, "value");
        assert!(persisted_cookie.host_only);
        assert!(persisted_cookie.secure);
        assert!(persisted_cookie.http_only);
        assert_eq!(persisted_cookie.same_site, StoredCookieSameSite::Strict);
        assert_eq!(
            persisted_cookie.source_scheme,
            StoredCookieSourceScheme::Secure
        );
        assert_eq!(persisted_cookie.source_port, 443);

        let reopened = StoragePartitionState::open(Some(&profile_dir.path))?;
        let reopened_cookies = reopened.cookies()?;
        let reopened_cookie = find_cookie(&reopened_cookies, "scoped", "example.com", "/app")
            .expect("reopened partition should restore scoped cookie");
        assert_eq!(reopened_cookie.value, "value");
        assert!(reopened_cookie.host_only);
        assert!(reopened_cookie.secure);
        assert!(reopened_cookie.http_only);
        assert_eq!(reopened_cookie.same_site, StoredCookieSameSite::Strict);
        assert_eq!(
            reopened_cookie.source_scheme,
            StoredCookieSourceScheme::Secure
        );
        assert_eq!(reopened_cookie.source_port, 443);
        Ok(())
    }

    #[test]
    fn profile_partition_reopen_discards_temporary_session_storage() -> Result<()> {
        let profile_dir = TempProfileDir::new("session-storage");
        let origin = "https://profile-session-storage.test";

        let session_database = {
            let partition = StoragePartitionState::open(Some(&profile_dir.path))?;
            let local_store = partition.web_storage_store();
            local_store.try_set_item(origin, "local", "profile-backed")?;
            let session_store = partition.new_session_storage_namespace();
            session_store.try_set_item(origin, "session", "temporary")?;
            partition.flush()?;
            let session_database = partition
                .temporary_directory
                .path()
                .join("sessionstorage.sqlite");
            assert!(session_database.is_file());
            assert!(!session_database.with_extension("sqlite-wal").exists());
            assert!(
                partition
                    .local_storage_database_path()
                    .with_extension("sqlite-wal")
                    .is_file()
            );
            let paths = BrowserProfilePaths::new(&profile_dir.path);
            assert!(session_database.starts_with(&paths.root));
            assert!(!session_database.starts_with(&paths.partition_root));
            session_database
        };
        assert!(!session_database.exists());

        let reopened = StoragePartitionState::open(Some(&profile_dir.path))?;
        let local_store = reopened.web_storage_store();
        let session_store = reopened.new_session_storage_namespace();
        assert_eq!(
            local_store.get_item(origin, "local").as_deref(),
            Some("profile-backed")
        );
        assert_eq!(session_store.get_item(origin, "session"), None);
        Ok(())
    }

    #[test]
    fn profile_partition_live_cookie_deletions_persist() -> Result<()> {
        let profile_dir = TempProfileDir::new("live-delete");
        let partition = StoragePartitionState::open(Some(&profile_dir.path))?;
        partition.import_cookies([stored_cookie("sid", "old"), stored_cookie("theme", "dark")])?;
        partition
            .cookie_store()
            .lock()?
            .delete_cookies(Some("sid"), None, None, None);
        partition.flush()?;
        drop(partition);
        let cookies = StoragePartitionState::open(Some(&profile_dir.path))?.cookies()?;
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0].name, "theme");
        assert_eq!(cookies[0].value, "dark");
        Ok(())
    }
    #[test]
    fn profile_partition_live_mutations_use_the_complete_cookie_identity() -> Result<()> {
        let profile_dir = TempProfileDir::new("live-cookie-key");
        let partition = StoragePartitionState::open(Some(&profile_dir.path))?;
        partition.import_cookies([
            scoped_cookie("sid", "root", "example.com", "/"),
            scoped_cookie("sid", "app", "example.com", "/app"),
            scoped_cookie("sid", "sub", "sub.example.com", "/"),
        ])?;
        partition
            .cookie_store()
            .lock()?
            .delete_cookies_matching(|cookie| {
                cookie.name == "sid" && cookie.domain == "example.com" && cookie.path == "/"
            });
        partition.import_cookies([scoped_cookie("sid", "sub-new", "sub.example.com", "/")])?;
        partition.flush()?;
        drop(partition);
        let cookies = StoragePartitionState::open(Some(&profile_dir.path))?.cookies()?;
        assert!(find_cookie(&cookies, "sid", "example.com", "/").is_none());
        assert_eq!(
            find_cookie(&cookies, "sid", "example.com", "/app").map(|c| c.value.as_str()),
            Some("app")
        );
        assert_eq!(
            find_cookie(&cookies, "sid", "sub.example.com", "/").map(|c| c.value.as_str()),
            Some("sub-new")
        );
        Ok(())
    }
    #[test]
    fn shared_partition_handles_use_the_live_cookie_store_and_shutdown_is_idempotent() -> Result<()>
    {
        let profile_dir = TempProfileDir::new("shared-live-cookie");
        let partition = StoragePartitionState::open(Some(&profile_dir.path))?;
        let handles = partition.shared_storage_handles();
        let shared = handles.cookie_store();
        assert!(Arc::ptr_eq(&shared, &partition.cookie_store()));
        partition.import_cookies([stored_cookie("sid", "old")])?;
        shared.lock()?.upsert_with_request_url_report(
            stored_cookie("sid", "newer"),
            None,
            CookieSource::Cdp,
        );
        partition.shutdown()?;
        partition.shutdown()?;
        partition.flush()?;
        drop(partition);
        let cookies = StoragePartitionState::open(Some(&profile_dir.path))?.cookies()?;
        assert_eq!(cookies.len(), 1);
        assert_eq!(cookies[0].value, "newer");
        Ok(())
    }
}
