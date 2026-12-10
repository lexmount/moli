//! One-time import of CacheStorage files created by older profiles.

use super::*;
use std::io::{BufReader, Read};

use serde::de::{DeserializeSeed, Error as _, MapAccess, Visitor};

#[derive(Default, Clone, Copy)]
pub(super) struct LegacyCacheLayout {
    pub by_bucket_id: bool,
    pub shared_default: bool,
}

pub(super) fn import_legacy_caches(
    directory: &Path,
    database: &mut BucketDatabase,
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
            let Some(identity) = find_bucket(database, &storage_key, name, layout)? else {
                continue;
            };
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
                let name = decode_storage_bucket_cache_component(stem)?;
                let cache = database.cache_open(identity.bucket_id(), &name)?;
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

struct CacheFileImporter<'db> {
    database: &'db mut BucketDatabase,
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
        formatter.write_str("a version 1 CacheStorage file")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut version = None;
        let mut imported_entries = false;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "version" if version.is_none() => {
                    let parsed = map.next_value::<u32>()?;
                    if parsed != STORAGE_BUCKET_CACHE_JSON_VERSION {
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
    database: &'db mut BucketDatabase,
    bucket: StorageBucketId,
    cache: StorageBucketCacheId,
}

impl<'de> DeserializeSeed<'de> for CacheEntriesImporter<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(self)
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
}

fn import_entry(
    database: &mut BucketDatabase,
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

pub(super) fn legacy_cache_entry_parts(
    entry: StorageBucketCacheJsonEntry,
) -> Result<(
    StorageBucketCachedRequest,
    moli_fetch_types::FetchResponseHead,
    String,
)> {
    let response_type = entry.response_type;
    let metadata = moli_fetch_types::FetchResponseMetadata {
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
    };
    let request = StorageBucketCachedRequest {
        method: entry.request_method,
        headers: entry.request_headers,
    };
    let head = moli_fetch_types::FetchResponseHead {
        metadata,
        status: entry.status,
        status_text: entry.status_text,
        headers: entry.headers,
    };
    Ok((request, head, entry.body_base64))
}
