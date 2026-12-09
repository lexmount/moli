use std::{fmt, fs::File, io::BufReader, path::Path};

use anyhow::{Result, anyhow, bail};
use rusqlite::Connection;
use serde::{
    Deserialize,
    de::{DeserializeSeed, Error as _, MapAccess, Visitor},
};

use crate::worker::WorkerScriptMetadata;

use super::{
    sqlite::{next_version_id, write_registration},
    *,
};

pub(super) fn import(connection: &Connection, path: &Path) -> Result<()> {
    let reader = BufReader::new(File::open(path)?);
    let mut deserializer = serde_json::Deserializer::from_reader(reader);
    LegacyFile(connection).deserialize(&mut deserializer)?;
    deserializer.end()?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyRegistration {
    storage_key: Option<String>,
    scope_url: Url,
    script_url: Url,
    script_kind: String,
    update_via_cache: String,
    lifecycle_state: String,
    fetch_handler_existence: Option<ServiceWorkerFetchHandlerExistence>,
    fetch_handler_type: Option<ServiceWorkerFetchHandlerType>,
    last_update_check_time_ms: Option<u64>,
    navigation_preload_state: Option<ServiceWorkerNavigationPreloadState>,
    main_script_resource: WorkerScriptMetadata,
    imported_script_resources: BTreeMap<String, WorkerScriptMetadata>,
}

impl LegacyRegistration {
    fn into_stored_registration(
        self,
        version_id: ServiceWorkerVersionId,
    ) -> Result<ServiceWorkerStoredRegistration> {
        let storage_key = self
            .storage_key
            .filter(|key| *key != moli_url::origin_ascii_serialization(&self.scope_url))
            .unwrap_or_else(|| {
                ServiceWorkerRegistrationKey::storage_key_for_scope_url(&self.scope_url)
            });
        let fetch_handler_existence = self
            .fetch_handler_existence
            .unwrap_or(ServiceWorkerFetchHandlerExistence::Unknown);
        let fetch_handler_type = self
            .fetch_handler_type
            .unwrap_or(match fetch_handler_existence {
                ServiceWorkerFetchHandlerExistence::Exists => {
                    ServiceWorkerFetchHandlerType::NotSkippable
                }
                _ => ServiceWorkerFetchHandlerType::NoHandler,
            });
        let lifecycle_state = match self.lifecycle_state.as_str() {
            "installed" => ServiceWorkerVersionLifecycleState::Installed,
            "activated" => ServiceWorkerVersionLifecycleState::Activated,
            state => bail!("unsupported legacy Service Worker lifecycle state `{state}`"),
        };
        Ok(ServiceWorkerStoredRegistration {
            version_id,
            storage_key,
            scope_url: self.scope_url,
            script_url: self.script_url,
            script_kind: self.script_kind.parse()?,
            update_via_cache: ServiceWorkerUpdateViaCache::parse_webidl_token(
                &self.update_via_cache,
            )
            .ok_or_else(|| {
                anyhow!(
                    "invalid legacy Service Worker updateViaCache `{}`",
                    self.update_via_cache
                )
            })?,
            lifecycle_state,
            fetch_handler_existence,
            fetch_handler_type,
            last_update_check_time_ms: self.last_update_check_time_ms,
            navigation_preload_state: self.navigation_preload_state.unwrap_or_default(),
            main_script_resource: WorkerScriptResource::new(self.main_script_resource),
            imported_script_resources: self
                .imported_script_resources
                .into_iter()
                .map(|(key, resource)| (key, WorkerScriptResource::new(resource)))
                .collect(),
        })
    }
}

struct LegacyFile<'a>(&'a Connection);
struct LegacyRegistrations<'a>(&'a Connection);

impl<'de> DeserializeSeed<'de> for LegacyFile<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for LegacyFile<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a legacy Service Worker registration file")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut version = None;
        let mut registrations = false;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "version" if version.is_none() => version = Some(map.next_value::<u32>()?),
                "registrations" if !registrations => {
                    map.next_value_seed(LegacyRegistrations(self.0))?;
                    registrations = true;
                }
                "version" | "registrations" => {
                    return Err(A::Error::custom("duplicate legacy resource store field"));
                }
                _ => {
                    map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
        }
        if !matches!(version, Some(1 | 2)) {
            return Err(A::Error::custom(
                "unsupported legacy Service Worker resource store version",
            ));
        }
        if !registrations {
            return Err(A::Error::missing_field("registrations"));
        }
        Ok(())
    }
}

impl<'de> DeserializeSeed<'de> for LegacyRegistrations<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for LegacyRegistrations<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Service Worker registrations")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut next = next_version_id(self.0).map_err(A::Error::custom)?;
        while let Some((_, registration)) =
            map.next_entry::<serde::de::IgnoredAny, LegacyRegistration>()?
        {
            let registration = registration
                .into_stored_registration(ServiceWorkerVersionId(next))
                .map_err(A::Error::custom)?;
            write_registration(self.0, &registration, true).map_err(A::Error::custom)?;
            next += 1;
        }
        Ok(())
    }
}
