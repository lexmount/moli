//! Generation directories. The profile owns the process lock; runtime
//! generation preparation and retirement run on the assigned SQL worker.
use super::*;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
};
const FORMAT: &[u8] = b"{\"backend\":\"indexeddb\",\"layout\":1}\n";

#[cfg(test)]
type BoundaryHook = (Boundary, Box<dyn FnOnce() + Send>);

pub(in crate::sqlite::service) struct DiskCatalog {
    root: PathBuf,
    #[cfg(test)]
    fault: Mutex<Option<Boundary>>,
    #[cfg(test)]
    hook: Mutex<Option<BoundaryHook>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::sqlite::service) enum Boundary {
    #[cfg(test)]
    Discovered,
    #[cfg(test)]
    Opening,
    Allocated,
    Retiring,
    Renamed,
}

impl DiskCatalog {
    pub(super) fn open(root: PathBuf) -> Result<Self, IndexedDbError> {
        let root = if root.is_absolute() {
            root
        } else {
            std::env::current_dir()
                .map_err(|error| io_error("resolve root", &root, error))?
                .join(root)
        };
        ensure_directory(&root)?;
        // Rust's filesystem APIs support long Windows paths implicitly, but
        // SQLite's Win32 VFS needs the verbatim prefix. Resolve the existing
        // root once so generation paths and recovery use the same identity.
        #[cfg(windows)]
        let root =
            fs::canonicalize(&root).map_err(|error| io_error("canonicalize root", &root, error))?;
        let catalog = Self {
            root,
            #[cfg(test)]
            fault: Mutex::new(None),
            #[cfg(test)]
            hook: Mutex::new(None),
        };
        catalog.initialize()?;
        Ok(catalog)
    }

    fn initialize(&self) -> Result<(), IndexedDbError> {
        let root = self.root.as_path();
        let format = root.join("format.json");
        match fs::symlink_metadata(&format) {
            Ok(metadata) => {
                if !metadata.is_file() || metadata.len() > 4096 {
                    return Err(corruption("invalid IndexedDB root format"));
                }
                let mut data = Vec::new();
                File::open(&format)
                    .and_then(|file| file.take(4097).read_to_end(&mut data))
                    .map_err(|error| io_error("read format", &format, error))?;
                // This hint is not the authority for a generation. A torn
                // marker need not make every healthy database inaccessible.
                // Keep foreign roots and explicit format changes untouched.
                if data != FORMAT
                    && let Ok(marker) = serde_json::from_slice::<serde_json::Value>(&data)
                    && (marker.get("backend").is_some_and(|v| v != "indexeddb")
                        || marker.get("layout").is_some_and(|v| v != 1))
                {
                    return Err(corruption("unsupported IndexedDB root format"));
                }
                require_directory(&root.join("live"))?;
                require_directory(&root.join("trash"))?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // Reuse an existing layout without scanning its owners or
                // requiring a write to replace the missing hint.
                let live = root.join("live");
                let trash = root.join("trash");
                if live
                    .try_exists()
                    .map_err(|e| io_error("inspect live", &live, e))?
                    && trash
                        .try_exists()
                        .map_err(|e| io_error("inspect trash", &trash, e))?
                {
                    require_directory(&live)?;
                    return require_directory(&trash);
                }
                for entry in read_directory(root)? {
                    let entry =
                        entry.map_err(|error| io_error("inspect unformatted root", root, error))?;
                    let name = entry.file_name();
                    let recognized = name == "live"
                        || name == "trash"
                        || name.to_str().is_some_and(|name| {
                            name.strip_prefix(".format-")
                                .and_then(|name| name.strip_suffix(".tmp"))
                                .is_some_and(|token| is_hex(token, 32))
                        });
                    if !recognized {
                        return Err(corruption(
                            "unrecognized contents in unformatted IndexedDB root",
                        ));
                    }
                }
                for name in ["live", "trash"] {
                    let directory = root.join(name);
                    ensure_directory(&directory)?;
                }
                let temporary = root.join(format!(".format-{}.tmp", token()?));
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&temporary)
                    .map_err(|error| io_error("create format", &temporary, error))?;
                file.write_all(FORMAT)
                    .map_err(|error| io_error("write format", &temporary, error))?;
                fs::rename(&temporary, &format)
                    .map_err(|error| io_error("publish format", &format, error))?;
            }
            Err(error) => return Err(io_error("inspect format", &format, error)),
        }
        Ok(())
    }

    pub(super) fn path(
        &self,
        owner: &[u8],
        name: &crate::IndexedDbName,
        generation: [u8; 16],
    ) -> PathBuf {
        self.name_path(owner, name)
            .join(hex(&generation))
            .join("db.sqlite")
    }

    pub(super) fn verify(
        &self,
        identity: &DatabaseIdentity,
        path: &Path,
    ) -> Result<(), IndexedDbError> {
        if identity.owner_key.is_empty()
            || path != self.path(&identity.owner_key, &identity.name, identity.generation)
        {
            return Err(corruption(
                "IndexedDB generation path does not match its identity",
            ));
        }
        Ok(())
    }

    pub(in crate::sqlite::service) fn prepare(
        &self,
        path: &Path,
        identity: &DatabaseIdentity,
    ) -> Result<(), IndexedDbError> {
        self.verify(identity, path)?;
        let generation = path.parent().expect("generation path");
        let name = generation.parent().expect("name path");
        let owner = name.parent().expect("owner path");
        ensure_directory(owner)?;
        ensure_directory(name)?;
        ensure_directory(generation)?;
        self.boundary(Boundary::Allocated)
    }

    pub(in crate::sqlite::service) fn retire(&self, path: &Path) -> Result<(), IndexedDbError> {
        self.boundary(Boundary::Retiring)?;
        let generation = path
            .parent()
            .ok_or_else(|| corruption("missing generation directory"))?;
        let trash = self.root.join("trash");
        let slot = trash.join(token()?);
        fs::create_dir(&slot).map_err(|error| io_error("allocate trash slot", &slot, error))?;
        // A newly allocated private parent makes payload an unused destination,
        // avoiding rename's overwrite behavior on existing empty directories.
        fs::rename(generation, slot.join("payload"))
            .map_err(|error| io_error("retire generation", generation, error))?;
        self.boundary(Boundary::Renamed)?;
        let _ = fs::remove_dir_all(&slot);
        Ok(())
    }

    pub(in crate::sqlite::service) fn owner_path(&self, owner: &[u8]) -> PathBuf {
        self.root.join("live").join(hash(1, owner))
    }

    pub(super) fn name_path(&self, owner: &[u8], name: &crate::IndexedDbName) -> PathBuf {
        self.owner_path(owner).join(hash_database_name(name))
    }

    pub(in crate::sqlite::service) fn visit(
        &self,
        owner: Option<&[u8]>,
        name: Option<&crate::IndexedDbName>,
        skip: &BTreeSet<PathBuf>,
        mut visit: impl FnMut(PathBuf) -> Result<(), IndexedDbError>,
    ) -> Result<(), IndexedDbError> {
        let owners = match owner {
            Some(owner) => existing(self.owner_path(owner))?,
            None => directories(&self.root.join("live"), 64)?,
        };
        for owner in owners {
            if skip.contains(&owner) {
                continue;
            }
            let names = match name {
                Some(name) => existing(owner.join(hash_database_name(name)))?,
                None => directories(&owner, 64)?,
            };
            for name in names {
                if skip.contains(&name) {
                    continue;
                }
                for generation in directories(&name, 32)? {
                    visit(generation.join("db.sqlite"))?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn cleanup_trash(&self) {
        if let Ok(slots) = directories(&self.root.join("trash"), 32) {
            for slot in slots {
                let _ = fs::remove_dir_all(slot);
            }
        }
    }

    pub(in crate::sqlite::service) fn boundary(
        &self,
        point: Boundary,
    ) -> Result<(), IndexedDbError> {
        #[cfg(test)]
        {
            let hook = {
                let mut hook = self.hook.lock();
                if hook
                    .as_ref()
                    .is_some_and(|(boundary, _)| *boundary == point)
                {
                    hook.take()
                } else {
                    None
                }
            };
            if let Some((_, hook)) = hook {
                hook();
            }
            let mut fault = self.fault.lock();
            if *fault == Some(point) {
                *fault = None;
                return Err(IndexedDbError::Io(
                    "injected IndexedDB catalog interruption".into(),
                ));
            }
        }
        let _ = point;
        Ok(())
    }

    #[cfg(test)]
    pub(in crate::sqlite::service) fn interrupt_at(&self, point: Boundary) {
        *self.fault.lock() = Some(point);
    }

    #[cfg(test)]
    pub(in crate::sqlite::service) fn on_boundary(
        &self,
        point: Boundary,
        hook: impl FnOnce() + Send + 'static,
    ) {
        *self.hook.lock() = Some((point, Box::new(hook)));
    }
}

fn is_hex(name: &str, length: usize) -> bool {
    name.len() == length
        && name
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn existing(path: PathBuf) -> Result<Vec<PathBuf>, IndexedDbError> {
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_dir() => Ok(vec![path]),
        Ok(_) => Err(corruption("invalid IndexedDB catalog directory")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(io_error("inspect directory", &path, error)),
    }
}

fn directories(root: &Path, length: usize) -> Result<Vec<PathBuf>, IndexedDbError> {
    let mut result = Vec::new();
    for entry in read_directory(root)? {
        let entry = entry.map_err(|error| io_error("read directory entry", root, error))?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| is_hex(name, length))
        {
            require_directory(&entry.path())?;
            result.push(entry.path());
        }
    }
    Ok(result)
}

fn read_directory(path: &Path) -> Result<fs::ReadDir, IndexedDbError> {
    fs::read_dir(path).map_err(|error| io_error("read directory", path, error))
}

fn ensure_directory(path: &Path) -> Result<(), IndexedDbError> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if fs::symlink_metadata(path)
                .map_err(|error| io_error("inspect directory", path, error))?
                .is_dir()
            {
                Ok(())
            } else {
                Err(corruption("IndexedDB catalog directory is not a directory"))
            }
        }
        Err(error) => Err(io_error("create directory", path, error)),
    }
}

fn require_directory(path: &Path) -> Result<(), IndexedDbError> {
    if !fs::symlink_metadata(path)
        .map_err(|error| io_error("inspect directory", path, error))?
        .is_dir()
    {
        return Err(corruption("IndexedDB catalog directory is not a directory"));
    }
    Ok(())
}

fn token() -> Result<String, IndexedDbError> {
    let mut bytes = [0; 16];
    moli_crypto::fill_secure_random(&mut bytes)
        .map_err(|error| IndexedDbError::Io(error.to_string()))?;
    Ok(hex(&bytes))
}

fn hash(tag: u8, bytes: &[u8]) -> String {
    let mut hash = moli_crypto::Sha256Context::new();
    hash.update(b"moli-indexeddb-path-v1\0");
    hash.update([tag]);
    hash.update((bytes.len() as u64).to_be_bytes());
    hash.update(bytes);
    hex(&hash.finish())
}

pub(super) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(result, "{byte:02x}");
    }
    result
}

pub(super) fn io_error(action: &str, path: &Path, error: std::io::Error) -> IndexedDbError {
    IndexedDbError::Io(format!("IndexedDB {action} `{}`: {error}", path.display()))
}

/// Keep every schema-v1 Unicode name in its original generation directory.
/// Canonical WTF-8 extends the same hash domain to unpaired surrogates without
/// projecting distinct DOMStrings onto the same replacement character.
fn hash_database_name(name: &crate::IndexedDbName) -> String {
    let mut hash = moli_crypto::Sha256Context::new();
    hash.update(b"moli-indexeddb-path-v1\0");
    hash.update([2]);
    hash.update(name.usage_bytes().to_be_bytes());
    for character in char::decode_utf16(name.as_utf16().iter().copied()) {
        match character {
            Ok(character) => {
                let mut bytes = [0; 4];
                hash.update(character.encode_utf8(&mut bytes).as_bytes());
            }
            Err(error) => {
                let surrogate = error.unpaired_surrogate();
                hash.update([
                    0xe0 | (surrogate >> 12) as u8,
                    0x80 | ((surrogate >> 6) & 0x3f) as u8,
                    0x80 | (surrogate & 0x3f) as u8,
                ]);
            }
        }
    }
    hex(&hash.finish())
}

#[cfg(test)]
mod database_name_tests {
    use super::*;

    #[test]
    fn database_name_paths_keep_legacy_unicode_hashes_and_distinguish_surrogates() {
        for text in [
            "",
            "\0",
            "ordinary",
            "\u{1f4be}",
            "\u{e000}",
            "legacy-\0-数据库-\u{1f4be}",
        ] {
            assert_eq!(hash_database_name(&text.into()), hash(2, text.as_bytes()));
        }
        let names = [
            vec![0xd800],
            vec![0xd801],
            vec![0xfffd],
            vec![0x64, 0x38, 0x30, 0x30],
            vec![0xdfff, 0xd800],
            vec![0xfffd, 0xfffd],
        ];
        let hashes = names
            .into_iter()
            .map(|units| hash_database_name(&crate::IndexedDbName::from_utf16(units)))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(hashes.len(), 6);
    }
}
