//! One-time import of CacheStorage files created by older profiles.

use super::*;
use std::{
    ffi::OsString,
    io::{BufReader, Read},
};

#[cfg(test)]
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;

use serde::de::{DeserializeSeed, Error as _, MapAccess, SeqAccess, Visitor};

pub(super) const STORAGE_BUCKET_CACHE_JSON_VERSION: u32 = 1;

#[cfg(test)]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StorageBucketCacheJson {
    version: u32,
    entries: BTreeMap<String, StorageBucketCacheJsonEntry>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(rename_all = "camelCase")]
struct StorageBucketCacheJsonEntry {
    usage_bytes: u64,
    #[serde(default = "default_cache_request_method")]
    request_method: String,
    #[serde(default)]
    request_headers: Vec<(String, String)>,
    #[serde(default)]
    request_metadata: StorageBucketCachedRequestMetadata,
    #[serde(default)]
    cors_exposed_header_names: Option<Vec<String>>,
    #[serde(default = "default_cached_response_credentials")]
    request_include_credentials: bool,
    #[serde(default)]
    body_is_null: Option<bool>,
    #[serde(default)]
    insertion_order: u64,
    #[serde(default)]
    response_type: moli_fetch_types::FetchResponseType,
    #[serde(default)]
    timing_allow_passed: Option<bool>,
    #[serde(default)]
    url_list: Option<Vec<String>>,
    #[serde(default)]
    url: String,
    #[serde(default)]
    redirected: bool,
    status: u16,
    status_text: String,
    #[serde(deserialize_with = "moli_header_field::deserialize_headers")]
    headers: Vec<(String, Vec<u8>)>,
    body_base64: String,
}

fn default_cached_response_credentials() -> bool {
    true
}

#[derive(Default, Clone, Copy)]
pub(super) struct LegacyCacheLayout {
    pub by_bucket_id: bool,
    pub shared_default: bool,
}

pub(super) fn migrate(
    root: &Path,
    database: &mut BucketDatabase,
    catalog: &Path,
    legacy_layout: impl FnOnce() -> Result<LegacyCacheLayout>,
) -> Result<()> {
    let import = database.needs_cache_import()?;
    if import {
        recover_storage_bucket_cache_root(root)?;
    }
    let has_legacy_caches = storage_bucket_cache_path_exists(root)?;
    if import {
        if has_legacy_caches {
            let layout = if storage_bucket_cache_path_exists(&root.join(CACHE_LAYOUT_MARKER))? {
                LegacyCacheLayout {
                    by_bucket_id: true,
                    shared_default: false,
                }
            } else {
                legacy_layout()?
            };
            let mut cache = super::database::CacheDatabase::cache_for_import(catalog)?;
            import_legacy_caches(root, database, &mut cache, layout)?;
            cache.close()?;
        }
        database.finish_cache_import()?;
    }
    if has_legacy_caches {
        remove_storage_bucket_cache_path_if_exists(root, "imported")?;
        sync_storage_bucket_cache_parent(root)?;
    }
    Ok(())
}

fn import_legacy_caches(
    directory: &Path,
    catalog: &mut BucketDatabase,
    database: &mut super::database::CacheDatabase,
    layout: LegacyCacheLayout,
) -> Result<()> {
    for origin in fs::read_dir(directory)? {
        let origin = origin?;
        let name = origin.file_name();
        let Some(name) = name.to_str().filter(|name| !name.starts_with('.')) else {
            continue;
        };
        if !origin.file_type()?.is_dir() {
            continue;
        }
        let storage_key = decode_storage_bucket_cache_component(name)?;
        for bucket in fs::read_dir(origin.path())? {
            let bucket = bucket?;
            if !bucket.file_type()?.is_dir() {
                continue;
            }
            let name = bucket.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some(identity) = find_bucket(catalog, &storage_key, name, layout)? else {
                continue;
            };
            let mut cache_files = Vec::new();
            for file in fs::read_dir(bucket.path())? {
                let file = file?;
                if !file.file_type()?.is_file() {
                    continue;
                }
                let path = file.path();
                if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|name| name.to_str()) else {
                    continue;
                };
                let name = StorageBucketCacheName::from_file_component(stem)?;
                let order: LegacyCacheOrder =
                    serde_json::from_reader(BufReader::new(fs::File::open(&path)?)).with_context(
                        || format!("could not read CacheStorage file order {}", path.display()),
                    )?;
                cache_files.push((order.cache_order.unwrap_or(u64::MAX), name, path));
            }
            cache_files.sort_by(|left, right| (&left.0, &left.1).cmp(&(&right.0, &right.1)));
            for (_, name, path) in cache_files {
                let cache = database.cache_open(identity.bucket_id(), name)?;
                let mut parser =
                    serde_json::Deserializer::from_reader(BufReader::new(fs::File::open(&path)?));
                let importer = CacheFileImporter {
                    database,
                    bucket: identity.bucket_id(),
                    cache,
                };
                importer.deserialize(&mut parser).with_context(|| {
                    format!("could not import CacheStorage file {}", path.display())
                })?;
                parser.end().with_context(|| {
                    format!("trailing content in CacheStorage file {}", path.display())
                })?;
            }
        }
    }
    Ok(())
}

fn find_bucket(
    database: &mut BucketDatabase,
    storage_key: &str,
    directory: &str,
    layout: LegacyCacheLayout,
) -> Result<Option<StorageBucketIdentity>> {
    let original_name = if let Some(id) = directory
        .strip_prefix("bucket-")
        .and_then(|id| id.parse().ok())
        .and_then(StorageBucketId::new)
    {
        database
            .by_id(id)?
            .map(|(identity, _)| identity)
            .filter(|identity| identity.storage_key() == storage_key)
            .map(|identity| identity.name().to_owned())
    } else if !layout.by_bucket_id {
        Some(decode_storage_bucket_cache_component(directory)?)
    } else {
        None
    };
    let Some(name) = original_name else {
        return Ok(None);
    };
    let Some((id, _)) = database.by_name(storage_key, &name)? else {
        return Ok(None);
    };
    if layout.shared_default && name == "default" {
        let (implicit, _) = database.open_bucket(
            storage_key,
            IMPLICIT_DEFAULT_BUCKET_INTERNAL_NAME,
            BucketOptions::default(),
        )?;
        return Ok(Some(implicit));
    }
    Ok(Some(StorageBucketIdentity::new(storage_key, &name, id)))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyCacheOrder {
    cache_order: Option<u64>,
}

struct CacheFileImporter<'db> {
    database: &'db mut super::database::CacheDatabase,
    bucket: StorageBucketId,
    cache: StorageBucketCacheId,
}

impl<'de> DeserializeSeed<'de> for CacheFileImporter<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for CacheFileImporter<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a legacy CacheStorage file")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut version = None;
        let mut imported_entries = false;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "version" if version.is_none() => {
                    let parsed = map.next_value::<u32>()?;
                    if !matches!(parsed, STORAGE_BUCKET_CACHE_JSON_VERSION | 2) {
                        return Err(A::Error::custom("unsupported legacy CacheStorage version"));
                    }
                    version = Some(parsed);
                }
                "entries" if !imported_entries => {
                    map.next_value_seed(CacheEntriesImporter {
                        database: &mut *self.database,
                        bucket: self.bucket,
                        cache: self.cache,
                    })?;
                    imported_entries = true;
                }
                "version" | "entries" => {
                    return Err(A::Error::custom("duplicate CacheStorage file field"));
                }
                _ => {
                    map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
        }
        if version.is_none() {
            return Err(A::Error::missing_field("version"));
        }
        if !imported_entries {
            return Err(A::Error::missing_field("entries"));
        }
        Ok(())
    }
}

struct CacheEntriesImporter<'db> {
    database: &'db mut super::database::CacheDatabase,
    bucket: StorageBucketId,
    cache: StorageBucketCacheId,
}

impl<'de> DeserializeSeed<'de> for CacheEntriesImporter<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for CacheEntriesImporter<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("cached request URL and response records")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut position = 0u64;
        while let Some((url, value)) = map.next_entry::<String, StorageBucketCacheJsonEntry>()? {
            position = position.saturating_add(1);
            let default = position;
            import_entry(self.database, self.bucket, self.cache, &url, value, default)
                .map_err(A::Error::custom)?;
        }
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let mut position = 0u64;
        while let Some(record) = seq.next_element::<OrderedCacheRecord>()? {
            position = position.saturating_add(1);
            import_entry(
                self.database,
                self.bucket,
                self.cache,
                &record.request_url,
                record.entry,
                position,
            )
            .map_err(A::Error::custom)?;
        }
        Ok(())
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrderedCacheRecord {
    request_url: String,
    #[serde(flatten)]
    entry: StorageBucketCacheJsonEntry,
}

fn import_entry(
    database: &mut super::database::CacheDatabase,
    bucket: StorageBucketId,
    cache: StorageBucketCacheId,
    url: &str,
    entry: StorageBucketCacheJsonEntry,
    fallback_position: u64,
) -> Result<()> {
    let usage_bytes = entry.usage_bytes;
    let position = if entry.insertion_order == 0 {
        fallback_position
    } else {
        entry.insertion_order
    };
    let (request, head, body_base64) = legacy_cache_entry_parts(entry)?;
    let mut decoder = base64::read::DecoderReader::new(body_base64.as_bytes(), &BASE64_STANDARD);
    let mut chunk = vec![0; 256 * 1024];
    let body = database.begin_cache_body(bucket)?;
    loop {
        let count = decoder.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        database.append_cache_body(body, std::iter::once(&chunk[..count]))?;
    }
    let retired = database.publish_imported_cache_entry(
        database::StagedCacheEntry {
            cache,
            body,
            url,
            url_without_fragment: cache_request_key_without_fragment(url),
            url_without_search: cache_request_key_without_search_or_fragment(url),
            request: &request,
            response_head: &head,
            usage_bytes,
        },
        position,
    )?;
    if let Some(id) = retired {
        database.reap_cache_body(id)?;
    }
    Ok(())
}

fn legacy_cache_entry_parts(
    entry: StorageBucketCacheJsonEntry,
) -> Result<(
    StorageBucketCachedRequest,
    moli_fetch_types::FetchResponseHead,
    String,
)> {
    let response_type = entry.response_type;
    let metadata = moli_fetch_types::FetchResponseMetadata {
        request_include_credentials: entry.request_include_credentials,
        response_type,
        timing_allow_passed: entry
            .timing_allow_passed
            .unwrap_or_else(|| response_type.default_timing_allow_passed()),
        url_list: entry
            .url_list
            .unwrap_or_else(|| {
                if entry.url.is_empty() {
                    Vec::new()
                } else {
                    vec![entry.url]
                }
            })
            .into_iter()
            .map(|url| url.parse())
            .collect::<std::result::Result<_, _>>()?,
        redirected: entry.redirected,
        cors_exposed_header_names: entry.cors_exposed_header_names,
    };
    let request = StorageBucketCachedRequest {
        method: entry.request_method,
        headers: entry.request_headers,
        metadata: entry.request_metadata,
    };
    let head = moli_fetch_types::FetchResponseHead {
        body_is_null: entry
            .body_is_null
            .unwrap_or(matches!(entry.status, 204 | 205 | 304)),
        metadata,
        status: entry.status,
        status_text: entry.status_text,
        headers: entry.headers,
    };
    Ok((request, head, entry.body_base64))
}

#[cfg(test)]
pub(super) fn storage_bucket_cache_file_path(
    root: &Path,
    storage_key: &str,
    bucket_id: StorageBucketId,
    cache_name: impl Into<StorageBucketCacheName>,
) -> PathBuf {
    let component = cache_name.into().file_component();
    storage_bucket_cache_bucket_dir(root, storage_key, bucket_id).join(format!("{component}.json"))
}

#[cfg(test)]
pub(super) fn storage_bucket_cache_bucket_dir(
    root: &Path,
    storage_key: &str,
    bucket_id: StorageBucketId,
) -> PathBuf {
    root.join(encode_storage_bucket_cache_component(storage_key))
        .join(format!("bucket-{}", bucket_id.get()))
}

#[cfg(test)]
pub(super) fn legacy_storage_bucket_cache_bucket_dir(
    root: &Path,
    storage_key: &str,
    bucket_name: &str,
) -> PathBuf {
    root.join(encode_storage_bucket_cache_component(storage_key))
        .join(encode_storage_bucket_cache_component(bucket_name))
}

pub(super) fn storage_bucket_cache_replacement_paths(root: &Path) -> Result<(PathBuf, PathBuf)> {
    Ok((
        storage_bucket_cache_sibling_path(root, ".next")?,
        storage_bucket_cache_sibling_path(root, ".previous")?,
    ))
}

fn storage_bucket_cache_sibling_path(root: &Path, suffix: &str) -> Result<PathBuf> {
    let file_name = root.file_name().ok_or_else(|| {
        anyhow!(
            "StorageBucket CacheStorage root `{}` must have a file name",
            root.display()
        )
    })?;
    let mut sibling_name = OsString::from(".");
    sibling_name.push(file_name);
    sibling_name.push(suffix);
    Ok(root.with_file_name(sibling_name))
}

fn storage_bucket_cache_path_exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| {
            format!(
                "failed to inspect StorageBucket CacheStorage path `{}`",
                path.display()
            )
        }),
    }
}

fn remove_storage_bucket_cache_path_if_exists(path: &Path, label: &str) -> Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| {
                format!(
                    "failed to inspect {label} StorageBucket CacheStorage path `{}`",
                    path.display()
                )
            });
        }
    };
    if metadata.is_dir() {
        fs::remove_dir_all(path).with_context(|| {
            format!(
                "failed to remove {label} StorageBucket CacheStorage dir `{}`",
                path.display()
            )
        })?;
    } else {
        fs::remove_file(path).with_context(|| {
            format!(
                "failed to remove {label} StorageBucket CacheStorage file `{}`",
                path.display()
            )
        })?;
    }
    Ok(())
}

fn sync_storage_bucket_cache_directory(path: &Path) -> Result<()> {
    sync_storage_bucket_cache_directory_handle(path).with_context(|| {
        format!(
            "failed to sync StorageBucket CacheStorage directory `{}`",
            path.display()
        )
    })
}

#[cfg(not(windows))]
fn sync_storage_bucket_cache_directory_handle(path: &Path) -> io::Result<()> {
    fs::File::open(path)?.sync_all()
}

#[cfg(windows)]
fn sync_storage_bucket_cache_directory_handle(path: &Path) -> io::Result<()> {
    use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;

    OpenOptions::new()
        .access_mode(GENERIC_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?
        .sync_all()
}

fn sync_storage_bucket_cache_parent(path: &Path) -> Result<()> {
    let parent = path.parent().ok_or_else(|| {
        anyhow!(
            "StorageBucket CacheStorage path `{}` must have a parent",
            path.display()
        )
    })?;
    sync_storage_bucket_cache_directory(parent)
}

fn recover_storage_bucket_cache_root(root: &Path) -> Result<()> {
    let (next, previous) = storage_bucket_cache_replacement_paths(root)?;
    if storage_bucket_cache_path_exists(root)? {
        remove_storage_bucket_cache_path_if_exists(&next, "stale replacement")?;
        remove_storage_bucket_cache_path_if_exists(&previous, "stale previous")?;
        sync_storage_bucket_cache_parent(root)?;
        return Ok(());
    }
    if storage_bucket_cache_path_exists(&next)? {
        fs::rename(&next, root).with_context(|| {
            format!(
                "failed to promote StorageBucket CacheStorage replacement `{}` to `{}`",
                next.display(),
                root.display()
            )
        })?;
        remove_storage_bucket_cache_path_if_exists(&previous, "stale previous")?;
        sync_storage_bucket_cache_parent(root)?;
        return Ok(());
    }
    if storage_bucket_cache_path_exists(&previous)? {
        fs::rename(&previous, root).with_context(|| {
            format!(
                "failed to restore previous StorageBucket CacheStorage root `{}` to `{}`",
                previous.display(),
                root.display()
            )
        })?;
        sync_storage_bucket_cache_parent(root)?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn encode_storage_bucket_cache_component(value: &str) -> String {
    percent_encoding::percent_encode(value.as_bytes(), percent_encoding::NON_ALPHANUMERIC)
        .to_string()
}

pub(super) fn decode_storage_bucket_cache_component(value: &str) -> Result<String> {
    percent_encoding::percent_decode_str(value)
        .decode_utf8()
        .map(|value| value.into_owned())
        .with_context(|| format!("failed to decode StorageBucket CacheStorage path `{value}`"))
}

#[cfg(test)]
pub(super) fn save_storage_bucket_cache_file(
    path: &Path,
    entries: &BTreeMap<String, StorageBucketCacheEntry>,
) -> Result<()> {
    let json = StorageBucketCacheJson {
        version: STORAGE_BUCKET_CACHE_JSON_VERSION,
        entries: entries
            .iter()
            .map(|(request_key, entry)| {
                (
                    request_key.clone(),
                    StorageBucketCacheJsonEntry {
                        usage_bytes: entry.usage_bytes,
                        request_method: entry.request.method.clone(),
                        request_headers: entry.request.headers.clone(),
                        request_metadata: entry.request.metadata.clone(),
                        cors_exposed_header_names: entry
                            .response
                            .head
                            .metadata
                            .cors_exposed_header_names
                            .clone(),
                        request_include_credentials: entry
                            .response
                            .head
                            .metadata
                            .request_include_credentials,
                        body_is_null: Some(entry.response.head.body_is_null),
                        insertion_order: entry.insertion_order,
                        response_type: entry.response.head.metadata.response_type,
                        timing_allow_passed: Some(entry.response.head.metadata.timing_allow_passed),
                        url_list: Some(
                            entry
                                .response
                                .head
                                .metadata
                                .url_list
                                .iter()
                                .map(ToString::to_string)
                                .collect(),
                        ),
                        url: entry
                            .response
                            .head
                            .metadata
                            .final_url()
                            .map(ToString::to_string)
                            .unwrap_or_default(),
                        redirected: entry.response.head.metadata.redirected,
                        status: entry.response.head.status,
                        status_text: entry.response.head.status_text.clone(),
                        headers: entry.response.head.headers.clone(),
                        body_base64: BASE64_STANDARD.encode(&entry.response.body),
                    },
                )
            })
            .collect(),
    };
    let bytes = serde_json::to_vec_pretty(&json)
        .context("failed to serialize StorageBucket CacheStorage")?;
    moli_browser_profile::write_profile_file(path, &bytes, "StorageBucket CacheStorage file")
}

const CACHE_LAYOUT_MARKER: &str = ".bucket-id-layout";
