//! Immutable per-project revision history (`project-history/<historyId>/<rev>.json`),
//! ported 1:1 from `backend/project-history.mjs`.
//!
//! Uses `O_NOFOLLOW` on every directory and file open, refuses overwriting existing revisions,
//! and safely prunes unreferenced snapshots without following symlinks.

use std::collections::HashSet;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex as StdMutex, OnceLock};

use kino_schema::Document;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::atomic::{
    DIR_MODE, FILE_MODE, open_dir_nofollow, open_file_nofollow_read, remove_tree_nofollow,
    sync_dir_handle,
};
use crate::error::{StoreError, StoreResult};

#[derive(Debug, Serialize, Deserialize)]
struct HistoryEntry {
    revision: u64,
    document: Document,
}

fn active_writes() -> &'static StdMutex<HashSet<String>> {
    static ACTIVE: OnceLock<StdMutex<HashSet<String>>> = OnceLock::new();
    ACTIVE.get_or_init(|| StdMutex::new(HashSet::new()))
}

struct ActiveWriteGuard {
    key: String,
}

impl ActiveWriteGuard {
    fn acquire(key: String) -> Option<Self> {
        let mut set = active_writes().lock().expect("active_writes poisoned");
        if set.contains(&key) {
            return None;
        }
        set.insert(key.clone());
        Some(Self { key })
    }
}

impl Drop for ActiveWriteGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = active_writes().lock() {
            set.remove(&self.key);
        }
    }
}

/// Validate a history UUID and return its normalized lowercase string.
pub fn validate_history_id(history_id: &str) -> StoreResult<String> {
    if history_id.len() != 36 || Uuid::parse_str(history_id).is_err() {
        return Err(StoreError::history("Project history ID must be a UUID."));
    }
    // Also verify canonical 8-4-4-4-12 hyphenated form.
    let bytes = history_id.as_bytes();
    let hyphens_ok =
        bytes[8] == b'-' && bytes[13] == b'-' && bytes[18] == b'-' && bytes[23] == b'-';
    if !hyphens_ok {
        return Err(StoreError::history("Project history ID must be a UUID."));
    }
    Ok(history_id.to_ascii_lowercase())
}

fn validate_revision(revision: u64) -> StoreResult<u64> {
    if revision == 0 {
        return Err(StoreError::history(
            "Project history revision must be a positive safe integer.",
        ));
    }
    Ok(revision)
}

fn contextual_error(
    operation: &str,
    history_id: &str,
    revision: Option<u64>,
    detail: impl std::fmt::Display,
) -> StoreError {
    let target = match revision {
        Some(rev) => format!("{history_id}/{rev}"),
        None => history_id.to_string(),
    };
    StoreError::history(format!(
        "Cannot {operation} project history {target}: {detail}"
    ))
}

fn file_exists_nofollow(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "History revision path is not a regular file.",
                ));
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

fn open_root(root: &Path, create: bool) -> io::Result<Option<fs::File>> {
    if create {
        DirBuilder::new()
            .recursive(true)
            .mode(DIR_MODE)
            .create(root)?;
    }
    match open_dir_nofollow(root, "Project history root") {
        Ok(handle) => Ok(Some(handle)),
        Err(err) if !create && err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn open_generation(
    root_handle: &fs::File,
    root: &Path,
    history_id: &str,
    create: bool,
) -> io::Result<Option<(fs::File, PathBuf)>> {
    let gen_path = root.join(history_id);
    if create {
        match DirBuilder::new().mode(DIR_MODE).create(&gen_path) {
            Ok(()) => sync_dir_handle(root_handle)?,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    match open_dir_nofollow(&gen_path, "Project history generation") {
        Ok(handle) => Ok(Some((handle, gen_path))),
        Err(err) if !create && err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// Manages immutable `{revision, document}` snapshots under `<dataRoot>/project-history`.
#[derive(Debug, Clone)]
pub struct ProjectHistory {
    root: PathBuf,
}

impl ProjectHistory {
    pub fn new(directory: impl Into<PathBuf>) -> StoreResult<Self> {
        let dir = directory.into();
        if dir.as_os_str().is_empty() {
            return Err(StoreError::history(
                "Project history directory is required.",
            ));
        }
        Ok(Self { root: dir })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Write an immutable `{revision, document}` snapshot. Fails if the snapshot already exists.
    pub fn write(&self, history_id: &str, revision: u64, document: &Document) -> StoreResult<()> {
        let history_id = validate_history_id(history_id)?;
        let revision = validate_revision(revision)?;
        if document.id.is_empty() {
            return Err(StoreError::history(
                "Project history document must be an object with a non-empty string id.",
            ));
        }

        let entry = HistoryEntry {
            revision,
            document: document.clone(),
        };
        let text = serde_json::to_string(&entry).map_err(|err| {
            StoreError::history(format!(
                "Project history document is not JSON serializable: {err}"
            ))
        })?;

        let write_key = format!("{}\0{history_id}\0{revision}", self.root.display());
        let _guard = ActiveWriteGuard::acquire(write_key).ok_or_else(|| {
            contextual_error(
                "write",
                &history_id,
                Some(revision),
                "A write for this revision is already in progress.",
            )
        })?;

        let result = (|| -> io::Result<()> {
            let root_handle = open_root(&self.root, true)?.ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "Project history root missing.")
            })?;
            let (gen_handle, gen_path) =
                open_generation(&root_handle, &self.root, &history_id, true)?.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "Project history generation missing.",
                    )
                })?;

            let target_path = gen_path.join(format!("{revision}.json"));
            if file_exists_nofollow(&target_path)? {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "That history revision already exists and cannot be replaced.",
                ));
            }

            let temp_path = gen_path.join(format!(".tmp-{revision}-{}", Uuid::new_v4()));
            let write_temp = (|| -> io::Result<()> {
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(FILE_MODE)
                    .open(&temp_path)?;
                file.write_all(text.as_bytes())?;
                file.sync_all()?;
                Ok(())
            })();

            if let Err(err) = write_temp {
                let _ = fs::remove_file(&temp_path);
                return Err(err);
            }

            if file_exists_nofollow(&target_path)? {
                let _ = fs::remove_file(&temp_path);
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "That history revision already exists and cannot be replaced.",
                ));
            }

            if let Err(err) = fs::rename(&temp_path, &target_path) {
                let _ = fs::remove_file(&temp_path);
                return Err(err);
            }

            sync_dir_handle(&gen_handle)?;
            Ok(())
        })();

        result.map_err(|err| contextual_error("write", &history_id, Some(revision), err))
    }

    /// Read an archived document revision using `O_NOFOLLOW`. Returns `Ok(None)` when absent.
    pub fn read(&self, history_id: &str, revision: u64) -> StoreResult<Option<Document>> {
        let history_id = validate_history_id(history_id)?;
        let revision = validate_revision(revision)?;

        let result = (|| -> io::Result<Option<Document>> {
            let Some(root_handle) = open_root(&self.root, false)? else {
                return Ok(None);
            };
            let Some((_gen_handle, gen_path)) =
                open_generation(&root_handle, &self.root, &history_id, false)?
            else {
                return Ok(None);
            };

            let filename = gen_path.join(format!("{revision}.json"));
            let mut file = match open_file_nofollow_read(&filename, "History revision") {
                Ok(f) => f,
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(err),
            };

            let mut text = String::new();
            file.read_to_string(&mut text)?;
            let parsed: HistoryEntry = serde_json::from_str(&text).map_err(|err| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Malformed project history JSON at {}: {err}",
                        filename.display()
                    ),
                )
            })?;
            if parsed.revision != revision {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Malformed project history revision at {}.",
                        filename.display()
                    ),
                ));
            }
            if parsed.document.id.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Malformed project history document at {}.",
                        filename.display()
                    ),
                ));
            }
            Ok(Some(parsed.document))
        })();

        result.map_err(|err| contextual_error("read", &history_id, Some(revision), err))
    }

    /// Remove all `<rev>.json` files in `<historyId>` not listed in `keep_revisions`.
    pub fn prune(&self, history_id: &str, keep_revisions: &[u64]) -> StoreResult<Vec<u64>> {
        let history_id = validate_history_id(history_id)?;
        let mut keep = HashSet::with_capacity(keep_revisions.len());
        for &rev in keep_revisions {
            keep.insert(validate_revision(rev)?);
        }

        let result = (|| -> io::Result<Vec<u64>> {
            let Some(root_handle) = open_root(&self.root, false)? else {
                return Ok(Vec::new());
            };
            let Some((gen_handle, gen_path)) =
                open_generation(&root_handle, &self.root, &history_id, false)?
            else {
                return Ok(Vec::new());
            };

            let mut removed = Vec::new();
            for entry in fs::read_dir(&gen_path)? {
                let entry = entry?;
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else {
                    continue;
                };
                let Some(rev_str) = name_str.strip_suffix(".json") else {
                    continue;
                };
                if rev_str.is_empty()
                    || rev_str.starts_with('0')
                    || !rev_str.bytes().all(|b| b.is_ascii_digit())
                {
                    continue;
                }
                let Ok(rev) = rev_str.parse::<u64>() else {
                    continue;
                };
                if keep.contains(&rev) {
                    continue;
                }
                let file_path = gen_path.join(name_str);
                let meta = fs::symlink_metadata(&file_path)?;
                if meta.file_type().is_symlink() || !meta.is_file() {
                    continue;
                }
                fs::remove_file(&file_path)?;
                removed.push(rev);
            }

            if !removed.is_empty() {
                sync_dir_handle(&gen_handle)?;
            }
            Ok(removed)
        })();

        result.map_err(|err| contextual_error("prune", &history_id, None, err))
    }

    /// Permanently delete an entire project's history generation without following symlinks.
    pub fn remove(&self, history_id: &str) -> StoreResult<bool> {
        let history_id = validate_history_id(history_id)?;

        let result = (|| -> io::Result<bool> {
            let Some(root_handle) = open_root(&self.root, false)? else {
                return Ok(false);
            };
            let Some((gen_handle, gen_path)) =
                open_generation(&root_handle, &self.root, &history_id, false)?
            else {
                return Ok(false);
            };
            drop(gen_handle);
            remove_tree_nofollow(&gen_path)?;
            fs::remove_dir(&gen_path)?;
            sync_dir_handle(&root_handle)?;
            Ok(true)
        })();

        result.map_err(|err| contextual_error("remove", &history_id, None, err))
    }
}
