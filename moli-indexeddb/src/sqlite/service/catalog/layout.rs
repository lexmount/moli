//! One file per database. The profile owns the process lock; runtime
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
    #[cfg(test)]
    SchemaFull,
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
        // The unreleased generation-directory layout stays outside discovery,
        // quota sampling, trash cleanup and all owner clears.
        let root = root.join("flat");
        ensure_directory(&root)?;
        // The same file must identify the same pinned SQLite connection even
        // when a profile is reopened through a different spelling of its path.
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

    pub(super) fn verify(
        &self,
        identity: &DatabaseIdentity,
        path: &Path,
    ) -> Result<(), IndexedDbError> {
        if identity.owner_key.is_empty()
            || path != self.name_path(&identity.owner_key, &identity.name)
        {
            return Err(corruption(
                "IndexedDB file path does not match its identity",
            ));
        }
        Ok(())
    }

    pub(in crate::sqlite::service) fn prepare(
        &self,
        path: &Path,
        identity: &DatabaseIdentity,
        retry: bool,
    ) -> Result<(), IndexedDbError> {
        self.verify(identity, path)?;
        ensure_directory(path.parent().expect("owner directory"))?;
        match fs::symlink_metadata(path) {
            // Only this FIFO can retry a path it prepared while vacant. WAL
            // setup can leave a nonempty file before the schema commits.
            // Keep its journal for SQLite recovery. Database::initialize still
            // requires an empty schema.
            Ok(meta) if retry && meta.is_file() => return Ok(()),
            Ok(_) => {
                return Err(IndexedDbError::InvalidState(
                    "IndexedDB path is occupied".into(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error("check new database", path, error)),
        }
        // Never attach a previous generation's WAL to a new main file.
        remove_sidecars(path)?;
        self.boundary(Boundary::Allocated)
    }

    pub(in crate::sqlite::service) fn retire(
        &self,
        path: &Path,
    ) -> Result<Option<[u8; 16]>, IndexedDbError> {
        self.boundary(Boundary::Retiring)?;
        if let Some(generation) = ConnectionOwner::reset_if_pinned(path)? {
            return Ok(Some(generation));
        }
        self.move_to_trash(path)?;
        remove_sidecars(path)?;
        Ok(None)
    }

    pub(in crate::sqlite::service) fn retire_owner(
        &self,
        owner: &Path,
    ) -> Result<(), IndexedDbError> {
        if !ConnectionOwner::has_pinned_files(owner) {
            self.boundary(Boundary::Retiring)?;
            return self.move_to_trash(owner);
        }
        for path in Self::names(owner, None)? {
            self.retire(&path)?;
        }
        Ok(())
    }

    fn move_to_trash(&self, path: &Path) -> Result<(), IndexedDbError> {
        let trash = self.root.join("trash");
        let slot = trash.join(token()?);
        fs::create_dir(&slot).map_err(|error| io_error("allocate trash slot", &slot, error))?;
        // A newly allocated private parent makes payload an unused destination,
        // avoiding rename's overwrite behavior on existing empty directories.
        fs::rename(path, slot.join("payload"))
            .map_err(|error| io_error("retire database or owner", path, error))?;
        self.boundary(Boundary::Renamed)?;
        let _ = fs::remove_dir_all(&slot);
        Ok(())
    }

    pub(in crate::sqlite::service) fn finish_temporary(
        &self,
        directory: Arc<tempfile::TempDir>,
    ) -> Result<(), IndexedDbError> {
        if !ConnectionOwner::has_pinned_files(&self.root) {
            return Ok(());
        }
        for owner in self.owners(None)? {
            for path in Self::names(&owner, None)? {
                if !ConnectionOwner::retain_temporary(&path, &directory)? {
                    fs::remove_file(&path)
                        .map_err(|error| io_error("discard temporary database", &path, error))?;
                    remove_sidecars(&path)?;
                }
            }
        }
        Ok(())
    }

    pub(in crate::sqlite::service) fn owner_path(&self, owner: &[u8]) -> PathBuf {
        self.root.join("live").join(hash(1, owner))
    }

    pub(super) fn name_path(&self, owner: &[u8], name: &crate::IndexedDbName) -> PathBuf {
        self.owner_path(owner)
            .join(hash_database_name(name))
            .with_extension("sqlite")
    }

    pub(in crate::sqlite::service) fn owners(
        &self,
        owner: Option<&[u8]>,
    ) -> Result<Vec<PathBuf>, IndexedDbError> {
        match owner {
            Some(owner) => existing(self.owner_path(owner)),
            None => directories(&self.root.join("live"), 64),
        }
    }

    pub(in crate::sqlite::service) fn names(
        owner: &Path,
        name: Option<&crate::IndexedDbName>,
    ) -> Result<Vec<PathBuf>, IndexedDbError> {
        if let Some(name) = name {
            let path = owner
                .join(hash_database_name(name))
                .with_extension("sqlite");
            return match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_file() => Ok(vec![path]),
                Ok(_) => Err(corruption("invalid IndexedDB database file")),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
                Err(error) => Err(io_error("inspect database", &path, error)),
            };
        }
        let mut files = Vec::new();
        for entry in read_directory(owner)? {
            let entry = entry.map_err(|error| io_error("read database entry", owner, error))?;
            if entry
                .file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".sqlite"))
                .is_some_and(|s| is_hex(s, 64))
            {
                files.push(entry.path());
            }
        }
        Ok(files)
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
            if self.take_fault(point) {
                return Err(IndexedDbError::Io(
                    "injected IndexedDB catalog interruption".into(),
                ));
            }
        }
        let _ = point;
        Ok(())
    }

    #[cfg(test)]
    pub(in crate::sqlite::service) fn take_fault(&self, point: Boundary) -> bool {
        self.fault.lock().take_if(|fault| *fault == point).is_some()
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

fn remove_sidecars(path: &Path) -> Result<(), IndexedDbError> {
    for extension in ["sqlite-wal", "sqlite-shm", "sqlite-journal"] {
        let sidecar = path.with_extension(extension);
        match fs::remove_file(&sidecar) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error("remove sidecar", &sidecar, error)),
        }
    }
    Ok(())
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

/// Hash DOMString code units directly, including unpaired surrogates.
pub(in crate::sqlite::service) fn hash_database_name(name: &crate::IndexedDbName) -> String {
    let mut hash = moli_crypto::Sha256Context::new();
    for unit in name.as_utf16() {
        hash.update(unit.to_be_bytes());
    }
    hex(&hash.finish())
}

#[cfg(test)]
mod database_name_tests {
    use super::*;

    #[test]
    fn database_name_paths_distinguish_surrogates() {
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
