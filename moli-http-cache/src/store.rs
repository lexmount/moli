use std::{
    collections::HashMap,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Weak},
};

use anyhow::{Context, Result, anyhow};
use parking_lot::Mutex;
use url::Url;

use crate::{
    eviction::prune_cache_to_max_bytes,
    metadata::{
        HttpCacheEntryMetadata, META_FILE, ReadMetadataError, read_metadata_file,
        touch_metadata_last_used_if_body_matches, write_metadata_file,
    },
    path_safety::{safe_body_file_name, safe_entry_key},
    time::{stable_cache_hash, unique_suffix, unix_now_ms},
    writer::HttpCacheBodyWriter,
};

/// A completed cache entry loaded from disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpCachedEntry {
    pub metadata: HttpCacheEntryMetadata,
    pub body: Vec<u8>,
}

/// Identity of one cache publication. This does not pin an entry, hold an
/// open file, or allow a later response with the same cache key to stand in.
#[derive(Debug, Clone)]
pub struct HttpCacheBodyRef(pub(crate) Arc<PathBuf>);

impl HttpCacheBodyRef {
    /// Only read a complete, still published body. Never initiates a fetch,
    /// refreshes freshness metadata or writes to the cache.
    pub fn read(&self, limit: usize) -> Result<Option<HttpCachedEntry>> {
        let Some(dir) = self.0.parent() else {
            return Ok(None);
        };
        let Ok(metadata) = read_metadata_file(&dir.join(META_FILE)) else {
            return Ok(None);
        };
        if !safe_body_file_name(&metadata.body_file)
            || self.0.file_name() != Some(metadata.body_file.as_ref())
        {
            return Ok(None);
        }
        let Ok(file) = File::open(self.0.as_path()) else {
            return Ok(None);
        };
        HttpCachedEntryReader {
            metadata,
            body: BufReader::new(file),
        }
        .try_into_bytes(limit)
    }
}

/// A completed cache entry whose body can be consumed incrementally.
#[derive(Debug)]
pub struct HttpCachedEntryReader {
    pub metadata: HttpCacheEntryMetadata,
    pub body: BufReader<File>,
}

/// Lightweight metadata for one readable cache entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpCacheEntryInfo {
    pub key: String,
    pub metadata: HttpCacheEntryMetadata,
    pub body_len: u64,
    pub entry_size_bytes: u64,
}

/// Size and readability summary for a cache root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HttpCacheStats {
    pub entry_count: usize,
    pub unreadable_entry_count: usize,
    pub total_bytes: u64,
    pub readable_body_bytes: u64,
}

impl HttpCachedEntryReader {
    /// Returns the current on-disk body length without reading the body.
    pub fn body_len(&self) -> io::Result<u64> {
        self.body
            .get_ref()
            .metadata()
            .map(|metadata| metadata.len())
    }

    /// Materializes a cached body only up to an explicit caller-owned limit.
    pub fn try_into_bytes(mut self, max_body_bytes: usize) -> Result<Option<HttpCachedEntry>> {
        if self
            .body_len()
            .ok()
            .is_some_and(|body_len| body_len > max_body_bytes as u64)
        {
            return Ok(None);
        }
        let mut body = Vec::new();
        let mut limited = (&mut self.body).take(max_body_bytes.saturating_add(1) as u64);
        limited
            .read_to_end(&mut body)
            .context("failed to read HTTP cache body")?;
        if body.len() > max_body_bytes {
            return Ok(None);
        }

        Ok(Some(HttpCachedEntry {
            metadata: self.metadata,
            body,
        }))
    }
}

/// Directory-backed cache store.
///
/// Stores in this process share quota accounting and invalidation for each
/// directory. Concurrent processes must use separate cache directories.
#[derive(Debug, Clone)]
pub struct HttpCacheStore {
    root: Arc<Path>,
    max_bytes: Option<u64>,
    pub(crate) usage: SharedCacheUsage,
}

type SharedCacheUsage = Arc<Mutex<CacheUsage>>;
type CacheUsageByRoot = HashMap<PathBuf, Weak<Mutex<CacheUsage>>>;
static CACHE_USAGE_BY_ROOT: LazyLock<Mutex<CacheUsageByRoot>> = LazyLock::new(Mutex::default);

#[derive(Debug)]
pub(crate) struct CacheUsage {
    root: PathBuf,
    pub(crate) generation: u64,
    bytes: Option<u64>,
    active_writers: HashMap<OsString, usize>,
    deferred_trim_limit: Option<u64>,
    #[cfg(test)]
    pub(crate) write_scans: usize,
}

impl PartialEq for HttpCacheStore {
    fn eq(&self, other: &Self) -> bool {
        self.root == other.root && self.max_bytes == other.max_bytes
    }
}

impl HttpCacheStore {
    /// Creates a store rooted at `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self::with_max_bytes(root, None)
    }

    /// Creates a store with a maximum on-disk size.
    pub fn with_max_bytes(root: impl Into<PathBuf>, max_bytes: Option<u64>) -> Self {
        let root = root.into();
        Self {
            usage: shared_cache_usage(&root),
            root: root.into(),
            max_bytes,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Configured byte limit for this cache.
    pub fn max_bytes(&self) -> Option<u64> {
        self.max_bytes
    }

    /// Change this handle's quota without reopening the directory.
    pub fn set_max_bytes(&mut self, max_bytes: Option<u64>) {
        self.max_bytes = max_bytes;
    }

    /// Capture before sending a request, including requests that bypass reads.
    pub fn write_generation(&self) -> u64 {
        self.usage.lock().generation
    }

    fn account_write(&self, usage: &mut CacheUsage, entry_dir: &Path, bytes: u64) {
        // Charge the whole write. The next scan reclaims replaced and deleted
        // bytes, including files removed outside this process.
        usage.bytes = usage.bytes.map(|used| used.saturating_add(bytes));
        let Some(limit) = self
            .max_bytes
            .into_iter()
            .chain(usage.deferred_trim_limit)
            .min()
        else {
            return;
        };
        if usage.bytes.is_some_and(|used| used <= limit) {
            return;
        }
        // Leave room for subsequent writes when eviction is needed. A cache
        // near its limit would otherwise need a directory scan after every entry.
        #[cfg(test)]
        {
            usage.write_scans += 1;
        }
        usage.trim(
            limit,
            limit - limit / 8,
            (bytes <= limit).then_some(entry_dir),
        );
        if usage.deferred_trim_limit.is_some() && usage.active_writers.is_empty() {
            // Metadata can push a single entry over the limit. Once there are
            // no active writers, allow eviction of the entry we just published.
            usage.trim(limit, limit, None);
        }
    }

    pub(crate) fn release_writer(
        &self,
        usage: &mut CacheUsage,
        entry_dir: &Path,
        published_bytes: Option<u64>,
    ) {
        let name = entry_dir.file_name().expect("cache entry directory name");
        let writers = usage
            .active_writers
            .get_mut(name)
            .expect("registered cache writer");
        *writers -= 1;
        let last_for_entry = *writers == 0;
        if last_for_entry {
            usage.active_writers.remove(name);
        }
        if let Some(bytes) = published_bytes {
            self.account_write(usage, entry_dir, bytes);
        }
        // Cancellation can leave a previously published body behind. Retry
        // a blocked trim once its directory is evictable.
        if published_bytes.is_none()
            && last_for_entry
            && let Some(limit) = usage.deferred_trim_limit
        {
            usage.trim(limit, limit, None);
        }
    }

    /// Returns the stable cache key used for a request URL.
    pub fn key_for_url(url: &str) -> String {
        format!("{:016x}", stable_cache_hash(url))
    }

    /// Returns true when the store can address an entry for `key`.
    pub fn contains_entry_path(&self, key: &str) -> bool {
        self.try_entry_dir(key).is_some_and(|path| path.is_dir())
    }

    /// Refer to the exact body selected by a cache hit, including a 304.
    pub fn body_reference(
        &self,
        key: &str,
        metadata: &HttpCacheEntryMetadata,
    ) -> Option<HttpCacheBodyRef> {
        let dir = self.try_entry_dir(key)?;
        safe_body_file_name(&metadata.body_file)
            .then(|| HttpCacheBodyRef(Arc::new(dir.join(&metadata.body_file))))
    }

    /// Loads a completed cache entry and opens its body for incremental reads.
    pub fn load_reader(&self, key: &str) -> Result<Option<HttpCachedEntryReader>> {
        let Some((_, metadata, body_path)) = self.load_metadata_and_body_path(key)? else {
            return Ok(None);
        };
        let body = match File::open(&body_path) {
            Ok(body) => BufReader::new(body),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let _ = fs::remove_file(body_path.with_file_name(META_FILE));
                return Ok(None);
            }
            Err(_) => return Ok(None),
        };

        Ok(Some(HttpCachedEntryReader { metadata, body }))
    }

    fn load_metadata_and_body_path(
        &self,
        key: &str,
    ) -> Result<Option<(PathBuf, HttpCacheEntryMetadata, PathBuf)>> {
        let Some(entry_dir) = self.try_entry_dir(key) else {
            return Ok(None);
        };
        let meta_path = entry_dir.join(META_FILE);
        if !meta_path.exists() {
            return Ok(None);
        }

        let metadata: HttpCacheEntryMetadata = match read_metadata_file(&meta_path) {
            Ok(metadata) => metadata,
            Err(ReadMetadataError::Missing) => return Ok(None),
            Err(ReadMetadataError::Invalid) => {
                let _ = fs::remove_file(&meta_path);
                return Ok(None);
            }
            Err(ReadMetadataError::Io) => return Ok(None),
        };
        if !safe_body_file_name(&metadata.body_file) {
            let _ = fs::remove_file(&meta_path);
            return Ok(None);
        }

        let body_path = entry_dir.join(&metadata.body_file);
        Ok(Some((entry_dir, metadata, body_path)))
    }

    /// Best-effort touch for an entry after the caller has accepted a cache hit.
    pub fn touch_loaded_entry(&self, key: &str, metadata: &HttpCacheEntryMetadata) -> Result<()> {
        let Some(entry_dir) = self.try_entry_dir(key) else {
            return Ok(());
        };
        let mut usage = self.usage.lock();
        let growth = touch_metadata_last_used_if_body_matches(
            &entry_dir,
            &metadata.body_file,
            unix_now_ms(),
        )?;
        if growth != 0 {
            self.account_write(&mut usage, &entry_dir, growth);
        }
        Ok(())
    }

    /// Replaces metadata for a loaded entry only if it still points at the same body file.
    ///
    /// This is used by 304 revalidation: the response metadata can become
    /// fresher while the cached body stream remains valid. The body-file guard
    /// prevents an old cache hit from overwriting metadata published by a newer
    /// writer for the same key.
    pub fn refresh_loaded_entry_metadata(
        &self,
        key: &str,
        metadata: &HttpCacheEntryMetadata,
    ) -> Result<()> {
        let Some(entry_dir) = self.try_entry_dir(key) else {
            return Ok(());
        };
        let mut usage = self.usage.lock();
        let current =
            read_metadata_file(&entry_dir.join(META_FILE)).map_err(|error| match error {
                ReadMetadataError::Missing => {
                    anyhow!("HTTP cache metadata disappeared before refresh")
                }
                ReadMetadataError::Invalid => {
                    anyhow!("HTTP cache metadata became invalid before refresh")
                }
                ReadMetadataError::Io => {
                    anyhow!("failed to read HTTP cache metadata before refresh")
                }
            })?;
        if current.body_file != metadata.body_file {
            return Ok(());
        }
        let meta_path = entry_dir.join(META_FILE);
        let previous_bytes = file_size(&meta_path);
        write_metadata_file(&entry_dir, metadata)?;
        let growth = file_size(&meta_path).saturating_sub(previous_bytes);
        if growth != 0 {
            self.account_write(&mut usage, &entry_dir, growth);
        }
        Ok(())
    }

    /// Removes one cache entry directory if `key` maps to a valid cache path.
    pub fn remove_entry(&self, key: &str) -> Result<()> {
        let Some(entry_dir) = self.try_entry_dir(key) else {
            return Ok(());
        };
        match fs::remove_dir_all(&entry_dir) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).with_context(|| {
                anyhow!(
                    "failed to remove HTTP cache entry directory `{}`",
                    entry_dir.display()
                )
            }),
        }
    }

    /// Clears all cache entry directories managed by this store.
    pub fn clear(&self) -> Result<()> {
        let mut usage = self.usage.lock();
        usage.generation = usage.generation.wrapping_add(1);
        for entry_path in Self::cache_entry_dirs(&usage.root)? {
            match fs::remove_dir_all(&entry_path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error).with_context(|| {
                        anyhow!(
                            "failed to remove HTTP cache entry directory `{}`",
                            entry_path.display()
                        )
                    });
                }
            }
        }
        usage.bytes = Some(0);
        usage.deferred_trim_limit = None;
        Ok(())
    }

    /// Returns all readable cache entries currently published under this root.
    pub fn entries(&self) -> Result<Vec<HttpCacheEntryInfo>> {
        let mut out = Vec::new();
        for entry_dir in Self::cache_entry_dirs(&self.root)? {
            if let Some(info) = self.entry_info_from_dir(&entry_dir)? {
                out.push(info);
            }
        }
        Ok(out)
    }

    /// Returns cache size statistics, including unreadable entry directories.
    pub fn stats(&self) -> Result<HttpCacheStats> {
        let mut stats = HttpCacheStats::default();
        for entry_dir in Self::cache_entry_dirs(&self.root)? {
            let entry_size_bytes = directory_size(&entry_dir);
            stats.total_bytes = stats.total_bytes.saturating_add(entry_size_bytes);
            if let Some(info) = self.entry_info_from_dir(&entry_dir)? {
                stats.entry_count += 1;
                stats.readable_body_bytes = stats.readable_body_bytes.saturating_add(info.body_len);
            } else {
                stats.unreadable_entry_count += 1;
            }
        }
        Ok(stats)
    }

    /// Removes readable cache entries accepted by `predicate`.
    pub fn remove_entries_matching(
        &self,
        mut predicate: impl FnMut(&HttpCacheEntryInfo) -> bool,
    ) -> Result<usize> {
        let mut removed = 0usize;
        for info in self.entries()? {
            if !predicate(&info) {
                continue;
            }
            self.remove_entry(&info.key)?;
            removed += 1;
        }
        Ok(removed)
    }

    /// Removes readable cache entries whose request or final URL matches `url`'s origin.
    pub fn remove_entries_for_origin(&self, url: &Url) -> Result<usize> {
        let origin = url.origin().ascii_serialization();
        self.remove_entries_matching(|info| {
            metadata_url_origin_matches(&info.metadata.request_url, &origin)
                || metadata_url_origin_matches(&info.metadata.final_url, &origin)
        })
    }

    /// Removes entries addressed by a scope hash followed by a request hash,
    /// including unpublished bodies still being written.
    pub fn remove_entries_with_key_scope(&self, scope: &str) -> Result<()> {
        anyhow::ensure!(safe_entry_key(scope), "invalid HTTP cache scope");
        for entry_dir in Self::cache_entry_dirs(&self.root)? {
            let Some(key) = cache_key_from_entry_dir(&entry_dir) else {
                continue;
            };
            if !key
                .strip_prefix(scope)
                .is_some_and(|request_key| !request_key.is_empty())
            {
                continue;
            }
            // Detach the old files before removal. A concurrent replacement
            // can then use the live entry path without being removed with them.
            let detached = self.root.join(format!(".cleared-{}", unique_suffix()));
            match fs::rename(&entry_dir, &detached) {
                Ok(()) => fs::remove_dir_all(detached)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    /// Stores a complete response body in one step.
    #[cfg(test)]
    pub fn store_body(
        &self,
        key: &str,
        metadata: HttpCacheEntryMetadata,
        body: &[u8],
    ) -> Result<()> {
        let mut writer = self.create_body_writer(key)?;
        writer.write_all(body)?;
        writer.finish(metadata)
    }

    /// Best-effort trim of existing entries to the configured cache size.
    pub fn trim_to_max_bytes(&self) {
        if let Some(max_bytes) = self.max_bytes {
            let mut usage = self.usage.lock();
            let limit = usage
                .deferred_trim_limit
                .map_or(max_bytes, |pending| pending.min(max_bytes));
            usage.trim(limit, limit, None);
        }
    }

    /// Starts a streaming write for an entry body.
    pub fn create_body_writer(&self, key: &str) -> Result<HttpCacheBodyWriter> {
        self.create_body_writer_for_generation(key, self.write_generation())?
            .context("HTTP cache was cleared before the write started")
    }

    /// Returns no writer if the response belongs to a request preceding a clear.
    pub fn create_body_writer_for_generation(
        &self,
        key: &str,
        generation: u64,
    ) -> Result<Option<HttpCacheBodyWriter>> {
        let entry_dir = self
            .try_entry_dir(key)
            .ok_or_else(|| anyhow!("invalid HTTP cache key `{key}`; keys must be lowercase hex"))?;
        let mut usage = self.usage.lock();
        if generation != usage.generation {
            return Ok(None);
        }
        fs::create_dir_all(&entry_dir).with_context(|| {
            anyhow!(
                "failed to create HTTP cache entry directory `{}`",
                entry_dir.display()
            )
        })?;

        let unique = unique_suffix();
        let body_name = format!("body.{unique}.bin");
        let body_path = entry_dir.join(&body_name);
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&body_path)
            .with_context(|| {
                anyhow!(
                    "failed to create HTTP cache body file `{}`",
                    body_path.display()
                )
            })?;

        let name = entry_dir.file_name().expect("cache entry directory name");
        *usage.active_writers.entry(name.to_owned()).or_default() += 1;
        Ok(Some(HttpCacheBodyWriter {
            store: self.clone(),
            generation: usage.generation,
            entry_dir,
            body_path,
            body_name,
            file: Some(file),
            body_bytes_written: 0,
            finished: false,
        }))
    }

    pub(crate) fn entry_dir(&self, key: &str) -> PathBuf {
        self.root.join(format!("{key}.entry"))
    }

    fn try_entry_dir(&self, key: &str) -> Option<PathBuf> {
        if safe_entry_key(key) {
            Some(self.entry_dir(key))
        } else {
            None
        }
    }

    fn cache_entry_dirs(root: &Path) -> Result<Vec<PathBuf>> {
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(error).with_context(|| {
                    anyhow!(
                        "failed to read HTTP cache root directory `{}`",
                        root.display()
                    )
                });
            }
        };

        let mut out = Vec::new();
        for entry in entries {
            let entry = entry.with_context(|| {
                anyhow!(
                    "failed to read HTTP cache root entry under `{}`",
                    root.display()
                )
            })?;
            if is_cache_entry_directory(&entry)? {
                out.push(entry.path());
            }
        }
        Ok(out)
    }

    fn entry_info_from_dir(&self, entry_dir: &Path) -> Result<Option<HttpCacheEntryInfo>> {
        let Some(key) = cache_key_from_entry_dir(entry_dir) else {
            return Ok(None);
        };
        let Some((_, metadata, body_path)) = self.load_metadata_and_body_path(&key)? else {
            return Ok(None);
        };
        let body_len = match fs::metadata(&body_path) {
            Ok(metadata) if metadata.is_file() => metadata.len(),
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).with_context(|| {
                    anyhow!(
                        "failed to inspect HTTP cache body file `{}`",
                        body_path.display()
                    )
                });
            }
        };

        Ok(Some(HttpCacheEntryInfo {
            key,
            metadata,
            body_len,
            entry_size_bytes: directory_size(entry_dir),
        }))
    }
}

impl CacheUsage {
    fn trim(&mut self, limit: u64, target: u64, keep: Option<&Path>) {
        let keep_name = keep.and_then(Path::file_name);
        self.bytes = prune_cache_to_max_bytes(&self.root, limit, target, |path| {
            path.file_name().is_some_and(|name| {
                Some(name) == keep_name || self.active_writers.contains_key(name)
            })
        });
        if let Some(bytes) = self.bytes {
            self.deferred_trim_limit = (bytes > limit).then_some(limit);
        }
    }
}

// Independent opens, including clear-by-path, share the same in-process state.
fn shared_cache_usage(root: &Path) -> SharedCacheUsage {
    let root = if root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        root
    };
    // Resolve the whole directory before indexing it. Cache I/O is best
    // effort, so an unavailable directory reports errors on use.
    let root = fs::create_dir_all(root)
        .and_then(|()| root.canonicalize())
        .unwrap_or_else(|_| root.to_owned());
    let mut roots = CACHE_USAGE_BY_ROOT.lock();
    if let Some(usage) = roots.get(&root).and_then(Weak::upgrade) {
        return usage;
    }
    let usage = Arc::new(Mutex::new(CacheUsage {
        root: root.clone(),
        generation: 0,
        bytes: None,
        active_writers: HashMap::new(),
        deferred_trim_limit: None,
        #[cfg(test)]
        write_scans: 0,
    }));
    roots.retain(|_, usage| usage.strong_count() > 0);
    roots.insert(root, Arc::downgrade(&usage));
    usage
}

fn is_cache_entry_directory(entry: &fs::DirEntry) -> Result<bool> {
    let Some(file_name) = entry.file_name().to_str().map(str::to_owned) else {
        return Ok(false);
    };
    if !file_name.ends_with(".entry") {
        return Ok(false);
    }
    // DirEntry::file_type does not follow symlinks on supported platforms, so
    // a malicious `<name>.entry` symlink cannot make clear() recurse outside
    // the configured cache root.
    entry
        .file_type()
        .map(|file_type| file_type.is_dir())
        .with_context(|| {
            anyhow!(
                "failed to inspect HTTP cache root entry `{}`",
                entry.path().display()
            )
        })
}

fn cache_key_from_entry_dir(entry_dir: &Path) -> Option<String> {
    let file_name = entry_dir.file_name()?.to_str()?;
    let key = file_name.strip_suffix(".entry")?;
    safe_entry_key(key).then(|| key.to_owned())
}

pub(crate) fn file_size(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |metadata| metadata.len())
}

pub(super) fn directory_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .filter_map(|entry| entry.metadata().ok())
        .filter(|metadata| metadata.is_file())
        .map(|metadata| metadata.len())
        .sum()
}

fn metadata_url_origin_matches(raw_url: &str, origin: &str) -> bool {
    Url::parse(raw_url)
        .ok()
        .is_some_and(|url| url.origin().ascii_serialization() == origin)
}
