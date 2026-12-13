//! One-time upgrade of pre-SQLite bucket identities and pending deletions.
//! Cache import has a separate durable checkpoint and can resume independently.

use super::cache_migration::LegacyCacheLayout;
use super::*;
use std::collections::BTreeSet;

const STORAGE_BUCKETS_JSON_VERSION: u32 = 5;
#[derive(Debug, Default)]
struct LegacyBucketSnapshot {
    origins: BTreeMap<String, BTreeMap<String, StorageBucketMetadata>>,
    pending_deletions: Vec<StorageBucketIdentity>,
    next_bucket_id: u64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageBucketMetadata {
    bucket_id: Option<StorageBucketId>,
    expires: Option<f64>,
    #[serde(default)]
    durability: StorageBucketDurability,
    quota: Option<u64>,
    #[serde(default)]
    persisted: bool,
}

impl StorageBucketMetadata {
    fn record(&self) -> BucketRecord {
        BucketRecord {
            expires: self.expires,
            durability: self.durability,
            quota: self.quota,
            persisted: self.persisted,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageBucketsJson {
    #[serde(default = "default_next_bucket_id")]
    next_bucket_id: u64,
    #[serde(default)]
    cache_paths_use_bucket_ids: bool,
    #[serde(default)]
    pending_deletions: Vec<StorageBucketIdentity>,
    origins: BTreeMap<String, BTreeMap<String, StorageBucketMetadata>>,
}

const fn default_next_bucket_id() -> u64 {
    1
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageBucketsV1Json {
    origins: BTreeMap<String, Vec<String>>,
}

pub(super) fn initialize_bucket_database(
    connection: rusqlite::Connection,
    path: &Path,
    root: Option<&Path>,
    lifetime: DatabaseLifetime,
) -> Result<BucketDatabase> {
    let mut database = BucketDatabase::on_disk(connection, lifetime)?;
    if lifetime == DatabaseLifetime::Temporary {
        return Ok(database);
    }

    let legacy_path = path.with_extension("json");
    let mut layout = None;
    if database.needs_import()? {
        let (snapshot, legacy_layout) = read_legacy_snapshot(&legacy_path)?;
        let records = snapshot.origins.iter().flat_map(|(storage_key, buckets)| {
            buckets.iter().map(|(name, metadata)| {
                (
                    StorageBucketIdentity::new(
                        storage_key,
                        name,
                        metadata.bucket_id.expect("import assigned all bucket IDs"),
                    ),
                    metadata.record(),
                )
            })
        });
        database.import(
            snapshot.next_bucket_id,
            records,
            snapshot.pending_deletions.iter().cloned(),
        )?;
        layout = Some(legacy_layout);
    }
    if let Some(root) = root {
        cache_migration::migrate(root, &mut database, path, || {
            layout.map_or_else(
                || read_legacy_snapshot(&legacy_path).map(|(_, layout)| layout),
                Ok,
            )
        })?;
    }
    Ok(database)
}

fn read_legacy_snapshot(path: &Path) -> Result<(LegacyBucketSnapshot, LegacyCacheLayout)> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok((
                LegacyBucketSnapshot::default(),
                LegacyCacheLayout::default(),
            ));
        }
        Err(error) => {
            return Err(error).with_context(|| {
                format!("failed to read legacy bucket metadata `{}`", path.display())
            });
        }
    };
    let version = storage_buckets_json_version(&bytes, path)?;
    let (mut snapshot, cache_paths_use_bucket_ids) = match version {
        1 => {
            let json: StorageBucketsV1Json = serde_json::from_slice(&bytes)?;
            (
                LegacyBucketSnapshot {
                    origins: json
                        .origins
                        .into_iter()
                        .map(|(storage_key, names)| {
                            (
                                storage_key,
                                names
                                    .into_iter()
                                    .map(|name| (name, StorageBucketMetadata::default()))
                                    .collect(),
                            )
                        })
                        .collect(),
                    ..Default::default()
                },
                false,
            )
        }
        2..=STORAGE_BUCKETS_JSON_VERSION => {
            let json: StorageBucketsJson = serde_json::from_slice(&bytes).with_context(|| {
                format!("failed to parse storage bucket store `{}`", path.display())
            })?;
            (
                LegacyBucketSnapshot {
                    origins: json.origins,
                    pending_deletions: json.pending_deletions,
                    next_bucket_id: json.next_bucket_id,
                },
                version >= 5 && json.cache_paths_use_bucket_ids,
            )
        }
        _ => bail!(
            "unsupported legacy bucket metadata version {version} in `{}`",
            path.display()
        ),
    };
    snapshot.assign_missing_bucket_ids()?;
    let layout = LegacyCacheLayout {
        by_bucket_id: cache_paths_use_bucket_ids,
        shared_default: version <= 3,
    };
    Ok((snapshot, layout))
}

impl LegacyBucketSnapshot {
    fn assign_missing_bucket_ids(&mut self) -> Result<bool> {
        let mut next_bucket_id = self.next_bucket_id.max(1);
        let mut seen_bucket_ids = BTreeSet::new();
        let mut pending_slots = BTreeSet::new();
        for identity in &self.pending_deletions {
            if !pending_slots.insert((identity.storage_key.clone(), identity.name.clone())) {
                bail!(
                    "duplicate pending storage bucket deletion for `{}` / `{}`",
                    identity.storage_key,
                    identity.name
                );
            }
            if !seen_bucket_ids.insert(identity.bucket_id) {
                bail!(
                    "duplicate persistent storage bucket ID {}",
                    identity.bucket_id.get()
                );
            }
            let after_bucket_id = identity
                .bucket_id
                .get()
                .checked_add(1)
                .context("storage bucket ID space is exhausted")?;
            next_bucket_id = next_bucket_id.max(after_bucket_id);
        }
        for (storage_key, buckets) in &self.origins {
            for name in buckets.keys() {
                if pending_slots.contains(&(storage_key.clone(), name.clone())) {
                    bail!(
                        "storage bucket `{name}` is both live and pending deletion for `{storage_key}`"
                    );
                }
            }
        }
        for bucket_id in self
            .origins
            .values()
            .flat_map(|buckets| buckets.values())
            .filter_map(|metadata| metadata.bucket_id)
        {
            if !seen_bucket_ids.insert(bucket_id) {
                bail!("duplicate persistent storage bucket ID {}", bucket_id.get());
            }
            let after_bucket_id = bucket_id
                .get()
                .checked_add(1)
                .context("storage bucket ID space is exhausted")?;
            next_bucket_id = next_bucket_id.max(after_bucket_id);
        }

        let mut changed = self.next_bucket_id != next_bucket_id;
        for metadata in self
            .origins
            .values_mut()
            .flat_map(|buckets| buckets.values_mut())
        {
            if metadata.bucket_id.is_some() {
                continue;
            }
            let bucket_id = StorageBucketId::new(next_bucket_id)
                .context("storage bucket ID allocator produced the reserved zero ID")?;
            next_bucket_id = next_bucket_id
                .checked_add(1)
                .context("storage bucket ID space is exhausted")?;
            metadata.bucket_id = Some(bucket_id);
            changed = true;
        }
        if self.next_bucket_id != next_bucket_id {
            self.next_bucket_id = next_bucket_id;
            changed = true;
        }
        Ok(changed)
    }
}

fn storage_buckets_json_version(bytes: &[u8], path: &Path) -> Result<u32> {
    #[derive(Deserialize)]
    struct VersionOnly {
        version: u32,
    }

    let version: VersionOnly = serde_json::from_slice(bytes).with_context(|| {
        format!(
            "failed to parse storage bucket store version `{}`",
            path.display()
        )
    })?;
    Ok(version.version)
}
