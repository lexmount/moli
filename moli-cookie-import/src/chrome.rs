use std::{fs, path::Path};

#[cfg(target_os = "macos")]
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use moli_cookie_jar::{
    CookiePriority, StoredCookie, StoredCookiePartitionKey, StoredCookieSameSite,
    StoredCookieSourceScheme,
};
#[cfg(target_os = "macos")]
use moli_crypto::derive_pbkdf2_hmac_sha1;
use moli_crypto::{aes_128_cbc_pkcs7_decrypt, aes_256_gcm_decrypt, sha256_digest};
use rusqlite::Connection;
use time::OffsetDateTime;

use crate::{ChromeCryptoKey, sqlite::SqliteSnapshot, storage::LocalStorage};

pub(super) const CHROME_EPOCH_OFFSET_MICROS: i64 = 11_644_473_600_000_000;

pub(crate) fn import_cookies(
    profile: &Path,
    destination: &Path,
    key_source: &ChromeCryptoKey,
) -> Result<Vec<StoredCookie>> {
    let source = [profile.join("Network/Cookies"), profile.join("Cookies")]
        .into_iter()
        .find(|path| path.is_file())
        .ok_or_else(|| {
            anyhow!(
                "Chrome Cookies database was not found under `{}`",
                profile.display()
            )
        })?;
    let snapshot = SqliteSnapshot::open(&source, destination, "Chrome Cookies")?;
    let connection = &snapshot.connection;
    let schema_version = connection
        .query_row("SELECT value FROM meta WHERE key = 'version'", [], |row| {
            row.get::<_, String>(0)
        })
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0);
    let (partition_key_column, cross_site_column) = cookie_partition_columns(connection)?;
    let creation_column = if connection.column_exists(None, "cookies", "creation_utc")? {
        "creation_utc"
    } else {
        "NULL"
    };
    let sql = format!(
        "SELECT host_key,name,value,encrypted_value,path,expires_utc,is_secure,is_httponly,samesite,priority,source_scheme,source_port,{partition_key_column},{cross_site_column},{creation_column} FROM cookies"
    );
    let mut statement = connection
        .prepare(&sql)
        .context("Chrome Cookies database has an unsupported schema")?;
    let rows = statement.query_map([], |row| {
        Ok(ChromeCookieRow {
            host: row.get(0)?,
            name: row.get(1)?,
            value: row.get(2)?,
            encrypted_value: row.get(3)?,
            path: row.get(4)?,
            expires_utc: row.get(5)?,
            secure: row.get::<_, i64>(6)? != 0,
            http_only: row.get::<_, i64>(7)? != 0,
            same_site: row.get(8)?,
            priority: row.get(9)?,
            source_scheme: row.get(10)?,
            source_port: row.get(11)?,
            partition_key: row.get(12)?,
            has_cross_site_ancestor: row.get::<_, i64>(13)? != 0,
            creation_time: crate::creation_time::from_browser_micros(
                row.get_ref(14)?.as_i64().ok(),
                CHROME_EPOCH_OFFSET_MICROS,
            ),
        })
    })?;
    let mut cookies = Vec::new();
    let mut key = None;
    for row in rows {
        let mut row = row?;
        let value = if row.encrypted_value.is_empty() {
            std::mem::take(&mut row.value)
        } else {
            if key.is_none() {
                key = Some(resolve_crypto_key(key_source)?);
            }
            decrypt_cookie_value(
                &row.encrypted_value,
                key.as_deref().expect("key was resolved"),
                &row.host,
                schema_version,
            )
            .with_context(|| {
                format!(
                    "failed to decrypt Chrome cookie `{}` for `{}`",
                    row.name, row.host
                )
            })?
        };
        cookies.push(row.into_stored(value));
    }
    Ok(cookies)
}

struct ChromeCookieRow {
    host: String,
    name: String,
    value: String,
    encrypted_value: Vec<u8>,
    path: String,
    expires_utc: i64,
    secure: bool,
    http_only: bool,
    same_site: i64,
    priority: i64,
    source_scheme: i64,
    source_port: i32,
    partition_key: Option<String>,
    has_cross_site_ancestor: bool,
    creation_time: Option<OffsetDateTime>,
}

impl ChromeCookieRow {
    fn into_stored(self, value: String) -> StoredCookie {
        StoredCookie {
            name: self.name,
            value,
            host_only: !self.host.starts_with('.'),
            domain: self.host,
            path: self.path,
            secure: self.secure,
            http_only: self.http_only,
            expires: chrome_expiry(self.expires_utc),
            same_site: match self.same_site {
                0 => StoredCookieSameSite::None,
                1 => StoredCookieSameSite::Lax,
                2 => StoredCookieSameSite::Strict,
                _ => StoredCookieSameSite::Unspecified,
            },
            priority: Some(match self.priority {
                0 => CookiePriority::Low,
                2 => CookiePriority::High,
                _ => CookiePriority::Medium,
            }),
            partition_key: self
                .partition_key
                .filter(|key| !key.is_empty())
                .map(|key| StoredCookiePartitionKey::site(key, self.has_cross_site_ancestor)),
            source_scheme: match self.source_scheme {
                1 => StoredCookieSourceScheme::NonSecure,
                2 => StoredCookieSourceScheme::Secure,
                _ => StoredCookieSourceScheme::Unset,
            },
            source_port: self.source_port,
            creation_index: 0,
            creation_time: self.creation_time,
            last_access_index: 0,
        }
    }
}

fn cookie_partition_columns(connection: &Connection) -> Result<(&'static str, &'static str)> {
    let mut statement = connection.prepare("PRAGMA table_info(cookies)")?;
    let columns = statement.query_map([], |row| row.get::<_, String>(1))?;
    let mut partition_key = "NULL";
    let mut cross_site_ancestor = "0";
    for column in columns {
        match column?.as_str() {
            "top_frame_site_key" => partition_key = "top_frame_site_key",
            "has_cross_site_ancestor" => cross_site_ancestor = "has_cross_site_ancestor",
            _ => {}
        }
    }
    Ok((partition_key, cross_site_ancestor))
}

fn chrome_expiry(micros: i64) -> Option<OffsetDateTime> {
    if micros == 0 {
        return None;
    }
    let unix_micros = micros.checked_sub(CHROME_EPOCH_OFFSET_MICROS)?;
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(unix_micros) * 1_000).ok()
}

fn resolve_crypto_key(source: &ChromeCryptoKey) -> Result<Vec<u8>> {
    match source {
        ChromeCryptoKey::Base64(value) => STANDARD
            .decode(value)
            .context("--chrome-crypto-key base64 value is invalid"),
        ChromeCryptoKey::System => system_crypto_key(),
    }
}

#[cfg(target_os = "macos")]
fn system_crypto_key() -> Result<Vec<u8>> {
    let output = Command::new("security")
        .args(["find-generic-password", "-w", "-s", "Chrome Safe Storage"])
        .output()
        .context("failed to ask macOS Keychain for Chrome Safe Storage")?;
    if !output.status.success() {
        bail!("macOS Keychain did not grant access to Chrome Safe Storage");
    }
    let password =
        String::from_utf8(output.stdout).context("Chrome Safe Storage password was not UTF-8")?;
    let mut key = [0_u8; 16];
    derive_pbkdf2_hmac_sha1(
        password.trim_end().as_bytes(),
        b"saltysalt",
        std::num::NonZeroU32::new(1003).expect("Chrome iteration count is non-zero"),
        &mut key,
    );
    Ok(key.to_vec())
}

#[cfg(not(target_os = "macos"))]
fn system_crypto_key() -> Result<Vec<u8>> {
    bail!(
        "system Chrome key import is currently available on macOS; use --chrome-crypto-key base64:<raw-key> on this platform"
    )
}

const AES_256_GCM_NONCE_LEN: usize = 12;
const AES_256_GCM_TAG_LEN: usize = 16;

fn decrypt_cookie_value(
    encrypted: &[u8],
    key: &[u8],
    host: &str,
    schema_version: i64,
) -> Result<String> {
    let (payload, gcm_only) = if let Some(payload) = encrypted.strip_prefix(b"v20") {
        (payload, true)
    } else if let Some(payload) = encrypted
        .strip_prefix(b"v10")
        .or_else(|| encrypted.strip_prefix(b"v11"))
    {
        (payload, false)
    } else {
        bail!("unsupported encrypted cookie prefix");
    };
    let plaintext = match key.len() {
        32 => {
            if payload.len() < AES_256_GCM_NONCE_LEN + AES_256_GCM_TAG_LEN {
                bail!("encrypted Chrome cookie payload is truncated");
            }
            let (nonce, ciphertext_and_tag) = payload.split_at(AES_256_GCM_NONCE_LEN);
            aes_256_gcm_decrypt(key, nonce, ciphertext_and_tag)
                .map_err(|_| anyhow!("AES-GCM authentication failed"))?
        }
        16 if !gcm_only => aes_128_cbc_pkcs7_decrypt(key, &[b' '; 16], payload)
            .map_err(|_| anyhow!("AES-CBC decryption failed"))?,
        _ if gcm_only => bail!("v20 Chrome cookies require a 32-byte key"),
        _ => bail!("Chrome crypto key must decode to 16 or 32 bytes"),
    };
    let plaintext = if schema_version >= 24 {
        let digest = sha256_digest(host.as_bytes());
        plaintext
            .strip_prefix(&digest)
            .ok_or_else(|| anyhow!("decrypted cookie host digest does not match"))?
    } else {
        &plaintext
    };
    String::from_utf8(plaintext.to_vec()).context("decrypted cookie value is not UTF-8")
}

pub(crate) fn read_local_storage(profile: &Path, destination: &Path) -> Result<LocalStorage> {
    let source = profile.join("Local Storage/leveldb");
    if !source.is_dir() {
        return Ok(LocalStorage::new());
    }
    // A snapshot inside its own source would copy itself recursively.
    if destination
        .canonicalize()?
        .starts_with(source.canonicalize()?)
    {
        anyhow::bail!("destination profile is inside the source localStorage directory");
    }
    let snapshot = crate::snapshot_directory(destination)?;
    copy_dir(&source, snapshot.path())?;
    let entries = moli_leveldb_parser::read_snapshot(snapshot.path())
        .context("failed to read Chrome localStorage LevelDB snapshot")?;
    let mut origins = LocalStorage::new();
    for (key, value) in entries {
        let Some((origin, item_key)) = decode_local_storage_key(&key) else {
            continue;
        };
        let Some(item_value) = decode_chrome_string(&value) else {
            continue;
        };
        origins
            .entry(origin)
            .or_default()
            .insert(item_key, item_value.into());
    }
    Ok(origins)
}

fn decode_local_storage_key(key: &[u8]) -> Option<(String, Vec<u16>)> {
    let key = key.strip_prefix(b"_")?;
    let separator = key.iter().position(|byte| *byte == 0)?;
    let origin = std::str::from_utf8(&key[..separator]).ok()?.to_owned();
    let item = decode_chrome_string(&key[separator + 1..])?;
    Some((origin, item))
}

fn decode_chrome_string(value: &[u8]) -> Option<Vec<u16>> {
    let (&encoding, bytes) = value.split_first()?;
    match encoding {
        0 => {
            if bytes.len() % 2 != 0 {
                return None;
            }
            Some(
                bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                    .collect(),
            )
        }
        1 => Some(bytes.iter().map(|byte| u16::from(*byte)).collect()),
        _ => None,
    }
}

fn copy_dir(source: &Path, destination: &Path) -> Result<()> {
    for entry in
        fs::read_dir(source).with_context(|| format!("failed to read `{}`", source.display()))?
    {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name();
        if file_type.is_file() && name == "LOCK" {
            continue;
        }
        let target = destination.join(name);
        if file_type.is_dir() {
            fs::create_dir_all(&target)?;
            copy_dir(&entry.path(), &target)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), target)?;
        } else {
            bail!(
                "unsupported entry `{}` in Chrome localStorage",
                entry.path().display()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_chrome_local_storage_from_tables_and_wal_without_resurrecting_deleted_keys()
    -> Result<()> {
        let profile = tempfile::tempdir()?;
        let source = profile.path().join("Local Storage/leveldb");
        fs::create_dir_all(&source)?;
        let mut database = rusty_leveldb::DB::open(
            &source,
            rusty_leveldb::Options {
                compressor: 1,
                ..rusty_leveldb::Options::default()
            },
        )?;
        let token = b"_https://example.com\0\x01token";
        let deleted = b"_https://example.com\0\x01deleted";
        let surrogate = b"_https://example.com\0\x00\x00\xd8";
        database.put(b"VERSION", b"1")?;
        database.put(token, b"\x01old")?;
        database.put(deleted, b"\x01removed")?;
        database.put(surrogate, b"\x00\x00\xdc")?;
        database.compact_range(b"", b"\xff")?;
        database.put(token, b"\x01v\xff")?;
        database.delete(deleted)?;
        database.flush()?;

        let destination = profile.path().join("moli-profile");
        let request = crate::ImportRequest {
            profile_dir: &destination,
            includes: "storage".parse().unwrap(),
            chrome_profile_dir: Some(profile.path()),
            chrome_crypto_key: None,
            firefox_profile_dir: None,
            cookie_jars: &[],
        };
        assert_eq!(crate::import_session_state(&request)?.storage, 2);
        let storage_path =
            moli_browser_profile::BrowserProfilePaths::new(&destination).local_storage_path;
        let bytes = fs::read(&storage_path)?;
        assert_eq!(
            crate::tests::read_local_items(&destination, "https://example.com")?,
            vec![
                (
                    "token".encode_utf16().collect::<Vec<_>>(),
                    "vÿ".encode_utf16().collect::<Vec<_>>()
                ),
                (vec![0xd800], vec![0xdc00])
            ],
        );

        // An unreadable live SST must fail the import before replacing a
        // previously imported profile with partial data.
        let table = fs::read_dir(&source)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<std::io::Result<Vec<_>>>()?
            .into_iter()
            .find(|path| path.extension().is_some_and(|extension| extension == "ldb"))
            .unwrap();
        let mut corrupt = fs::read(&table)?;
        corrupt[0] ^= 1;
        fs::write(table, corrupt)?;
        assert!(crate::import_session_state(&request).is_err());
        assert_eq!(fs::read(storage_path)?, bytes);
        Ok(())
    }

    #[test]
    fn imports_chrome_cookies_with_and_without_partition_columns() -> Result<()> {
        check_chrome_cookie_imports("DELETE")
    }

    #[test]
    fn imports_chrome_cookies_from_wal() -> Result<()> {
        check_chrome_cookie_imports("WAL")
    }

    fn check_chrome_cookie_imports(journal_mode: &str) -> Result<()> {
        for (partitioned, cross_site) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let profile = tempfile::tempdir()?;
            let network = profile.path().join("Network");
            fs::create_dir(&network)?;
            let connection = Connection::open(network.join("Cookies"))?;
            connection.pragma_update(None, "journal_mode", journal_mode)?;
            connection.pragma_update(None, "wal_autocheckpoint", 0)?;
            connection.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);
                 INSERT INTO meta VALUES ('version', '24');
                 CREATE TABLE cookies (
                    host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB,
                    path TEXT, expires_utc INTEGER, is_secure INTEGER,
                    is_httponly INTEGER, samesite INTEGER, priority INTEGER,
                    source_scheme INTEGER, source_port INTEGER
                 );
                 INSERT INTO cookies VALUES (
                    '.example.com', 'session', 'stored-value', X'', '/',
                    0, 1, 1, 1, 2, 2, 443
                 );",
            )?;
            if partitioned {
                connection.execute_batch(
                    "ALTER TABLE cookies ADD COLUMN top_frame_site_key TEXT;
                     UPDATE cookies SET top_frame_site_key = 'https://example.org';",
                )?;
            }
            if cross_site {
                connection.execute_batch(
                    "ALTER TABLE cookies ADD COLUMN has_cross_site_ancestor INTEGER;
                     UPDATE cookies SET has_cross_site_ancestor = 1;",
                )?;
            }
            // Keep the writer open so uncheckpointed data remains in the WAL.
            if journal_mode == "WAL" {
                assert!(network.join("Cookies-wal").is_file());
            }

            let cookies = import_cookies(profile.path(), profile.path(), &ChromeCryptoKey::System)?;
            assert_eq!(cookies.len(), 1);
            let cookie = &cookies[0];
            assert_eq!(cookie.name, "session");
            assert_eq!(cookie.value, "stored-value");
            assert_eq!(cookie.domain, ".example.com");
            assert!(!cookie.host_only);
            assert!(cookie.secure);
            assert!(cookie.http_only);
            assert_eq!(cookie.expires, None);
            assert_eq!(cookie.creation_time, None);
            assert_eq!(cookie.same_site, StoredCookieSameSite::Lax);
            assert_eq!(cookie.priority, Some(CookiePriority::High));
            assert_eq!(cookie.source_scheme, StoredCookieSourceScheme::Secure);
            assert_eq!(cookie.source_port, 443);
            assert_eq!(
                cookie.partition_key,
                partitioned.then(|| StoredCookiePartitionKey::site(
                    "https://example.org".to_owned(),
                    cross_site,
                )),
            );
        }
        Ok(())
    }

    #[test]
    fn decodes_chrome_local_storage_latin1_key() {
        let decoded = decode_local_storage_key(b"_https://example.test\0\x01token").unwrap();
        assert_eq!(decoded.0, "https://example.test");
        assert_eq!(String::from_utf16(&decoded.1).unwrap(), "token");
    }

    #[test]
    fn decodes_chrome_utf16_string() {
        assert_eq!(
            decode_chrome_string(&[0, b'a', 0, 0xac, 0x20]),
            Some(vec![97, 8364])
        );
    }

    #[test]
    fn converts_chrome_epoch() {
        assert_eq!(
            chrome_expiry(11_644_473_601_000_000)
                .unwrap()
                .unix_timestamp(),
            1
        );
    }

    fn hex(input: &str) -> Vec<u8> {
        input
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    #[test]
    fn decrypts_empty_aes_256_gcm_cookie_value() -> Result<()> {
        let key = [0_u8; 32];
        let mut encrypted = Vec::from(*b"v10");
        encrypted.extend_from_slice(&[0_u8; 12]);
        // NIST SP 800-38D Test Case 13: AES-256-GCM tag for empty plaintext.
        encrypted.extend_from_slice(&hex("530f8afbc74536b9a963b4f1c4cb738b"));
        assert_eq!(encrypted.len(), 3 + 12 + 16);
        assert_eq!(
            decrypt_cookie_value(&encrypted, &key, ".example.com", 23)?,
            ""
        );
        let digest_error = decrypt_cookie_value(&encrypted, &key, ".example.com", 24)
            .unwrap_err()
            .to_string();
        assert!(digest_error.contains("host digest"), "{digest_error}");
        Ok(())
    }

    #[test]
    fn rejects_truncated_aes_256_gcm_payload_with_payload_error() {
        let key = [0_u8; 32];
        for prefix in [b"v10", b"v20"] {
            let mut encrypted = Vec::from(*prefix);
            encrypted.extend_from_slice(&[0_u8; 27]);
            let error = decrypt_cookie_value(&encrypted, &key, ".example.com", 23)
                .unwrap_err()
                .to_string();
            assert!(error.contains("truncated"), "{error}");
            assert!(!error.contains("16 or 32 bytes"), "{error}");
        }

        let mut encrypted = Vec::from(*b"v10");
        encrypted.extend_from_slice(&[0_u8; 28]);
        let key_error = decrypt_cookie_value(&encrypted, &[0_u8; 24], ".example.com", 23)
            .unwrap_err()
            .to_string();
        assert!(key_error.contains("16 or 32 bytes"), "{key_error}");
    }

    #[test]
    fn decrypts_v20_cookies_and_rejects_16_byte_keys() -> Result<()> {
        let key = [0x11_u8; 32];
        let v20_schema_24 = hex(concat!(
            "763230222222222222222222222222",
            "03612e12eb2757d297a5ea2a76ce6c65",
            "589bfe21240af718913fa31dd256150a",
            "361ad8713ac797f33a378648881484da",
            "2fae777901204062efa66fbe8b"
        ));
        assert_eq!(
            decrypt_cookie_value(&v20_schema_24, &key, ".example.com", 24)?,
            "session-token"
        );
        let digest_error = decrypt_cookie_value(&v20_schema_24, &key, ".other.example", 24)
            .unwrap_err()
            .to_string();
        assert!(digest_error.contains("host digest"), "{digest_error}");

        let v20_schema_24_empty = hex(concat!(
            "763230444444444444444444444444",
            "d8d3613561d0ecba9b0aab8b1682f25c",
            "dfc2fff8f686648414234896e77c5ad5",
            "3557814970259ac54433a13631ee87a7"
        ));
        assert_eq!(
            decrypt_cookie_value(&v20_schema_24_empty, &key, ".example.com", 24)?,
            ""
        );

        let v20_schema_23 = hex(concat!(
            "763230333333333333333333333333",
            "e8e63527a9eb585a8088d00677aabce3",
            "5108a7a25f768466d595"
        ));
        assert_eq!(
            decrypt_cookie_value(&v20_schema_23, &key, ".example.com", 23)?,
            "legacy-v20"
        );

        // Positive control for 16-byte AES-128-CBC on v10/v11 and negative
        // control proving v20 never falls back to AES-128-CBC.
        let cbc_key = hex("000102030405060708090a0b0c0d0e0f");
        let cbc_ciphertext = hex("29aee51004eb86ec78f2b81e2dd7e543");
        for prefix in [b"v10", b"v11"] {
            let mut encrypted = Vec::from(*prefix);
            encrypted.extend_from_slice(&cbc_ciphertext);
            assert_eq!(
                decrypt_cookie_value(&encrypted, &cbc_key, ".example.com", 23)?,
                "hello"
            );
        }
        let mut v20_with_cbc = Vec::from(*b"v20");
        v20_with_cbc.extend_from_slice(&cbc_ciphertext);
        for wrong_key in [cbc_key.as_slice(), &[0_u8; 24]] {
            let error = decrypt_cookie_value(&v20_with_cbc, wrong_key, ".example.com", 23)
                .unwrap_err()
                .to_string();
            assert!(error.contains("32-byte"), "{error}");
        }
        Ok(())
    }

    #[test]
    fn imports_encrypted_v20_cookies_end_to_end() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let network = profile.path().join("Network");
        fs::create_dir(&network)?;
        let connection = Connection::open(network.join("Cookies"))?;
        let v20_schema_24 = hex(concat!(
            "763230222222222222222222222222",
            "03612e12eb2757d297a5ea2a76ce6c65",
            "589bfe21240af718913fa31dd256150a",
            "361ad8713ac797f33a378648881484da",
            "2fae777901204062efa66fbe8b"
        ));
        let v20_schema_24_empty = hex(concat!(
            "763230444444444444444444444444",
            "d8d3613561d0ecba9b0aab8b1682f25c",
            "dfc2fff8f686648414234896e77c5ad5",
            "3557814970259ac54433a13631ee87a7"
        ));
        connection.execute_batch(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);
             INSERT INTO meta VALUES ('version', '24');
             CREATE TABLE cookies (
                host_key TEXT, name TEXT, value TEXT, encrypted_value BLOB,
                path TEXT, expires_utc INTEGER, is_secure INTEGER,
                is_httponly INTEGER, samesite INTEGER, priority INTEGER,
                source_scheme INTEGER, source_port INTEGER
             );",
        )?;
        connection.execute(
            "INSERT INTO cookies VALUES ('.example.com', 'session', '', ?1, '/', 0, 1, 1, 1, 2, 2, 443)",
            [&v20_schema_24],
        )?;
        connection.execute(
            "INSERT INTO cookies VALUES ('.example.com', 'empty', '', ?1, '/', 0, 1, 1, 1, 2, 2, 443)",
            [&v20_schema_24_empty],
        )?;

        let key = ChromeCryptoKey::Base64(STANDARD.encode([0x11_u8; 32]));
        let cookies = import_cookies(profile.path(), profile.path(), &key)?;
        assert_eq!(cookies.len(), 2);
        assert_eq!(cookies[0].name, "session");
        assert_eq!(cookies[0].value, "session-token");
        assert_eq!(cookies[1].name, "empty");
        assert_eq!(cookies[1].value, "");

        let mut truncated = Vec::from(*b"v20");
        truncated.extend_from_slice(&[0_u8; 27]);
        connection.execute(
            "INSERT INTO cookies VALUES ('.example.com', 'broken', '', ?1, '/', 0, 1, 1, 1, 2, 2, 443)",
            [&truncated],
        )?;
        let error = format!(
            "{:#}",
            import_cookies(profile.path(), profile.path(), &key).unwrap_err()
        );
        assert!(error.contains("broken"), "{error}");
        assert!(error.contains("truncated"), "{error}");
        Ok(())
    }

    #[test]
    fn read_local_storage_skips_leveldb_lock_file_and_copy_dir_rejects_symlinks() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("source");
        let copied = temp.path().join("copied");
        fs::create_dir_all(&source)?;
        fs::create_dir_all(&copied)?;
        fs::write(source.join("CURRENT"), b"MANIFEST-000001\n")?;
        fs::write(source.join("LOCK"), b"")?;

        copy_dir(&source, &copied)?;
        assert!(copied.join("CURRENT").is_file());
        assert!(!copied.join("LOCK").exists());

        // End-to-end read_local_storage succeeds with a LevelDB LOCK present.
        let profile = temp.path().join("chrome");
        let leveldb = profile.join("Local Storage/leveldb");
        fs::create_dir_all(&leveldb)?;
        let mut database = rusty_leveldb::DB::open(&leveldb, rusty_leveldb::Options::default())?;
        database.put(b"VERSION", b"1")?;
        database.put(b"_https://example.com\0\x01token", b"\x01value")?;
        database.flush()?;
        drop(database);
        if !leveldb.join("LOCK").is_file() {
            fs::write(leveldb.join("LOCK"), b"")?;
        }
        #[cfg(windows)]
        let _exclusive_lock = {
            use std::os::windows::fs::OpenOptionsExt;

            fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .share_mode(0)
                .open(leveldb.join("LOCK"))?
        };
        let destination = temp.path().join("moli-profile");
        fs::create_dir_all(&destination)?;
        let origins = read_local_storage(&profile, &destination)?;
        assert_eq!(origins["https://example.com"].len(), 1);

        #[cfg(unix)]
        {
            for (name, target) in [
                ("CURRENT-link", source.join("CURRENT")),
                ("LOCK", source.join("CURRENT")),
                ("dir-link", source.clone()),
            ] {
                let symlink_source = temp.path().join(format!("symlink-source-{name}"));
                let symlink_dest = temp.path().join(format!("symlink-dest-{name}"));
                fs::create_dir_all(&symlink_source)?;
                fs::create_dir_all(&symlink_dest)?;
                std::os::unix::fs::symlink(target, symlink_source.join(name))?;
                let error = copy_dir(&symlink_source, &symlink_dest)
                    .unwrap_err()
                    .to_string();
                assert!(error.contains("unsupported"), "{name}: {error}");
            }
        }

        Ok(())
    }
}
