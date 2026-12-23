//! Atomic file IO, Unix permission enforcement (`0o700` dirs, `0o600` files),
//! `O_NOFOLLOW` traversal safety, file identity stamps, percent encoding, and bounded LRU cache.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::hash::Hash;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

use uuid::Uuid;

/// Private directory permissions (`rwx------`).
pub const DIR_MODE: u32 = 0o700;
/// Private file permissions (`rw-------`).
pub const FILE_MODE: u32 = 0o600;

#[cfg(target_os = "macos")]
pub const O_NOFOLLOW: i32 = 0x0100;
#[cfg(target_os = "macos")]
pub const O_DIRECTORY: i32 = 0x100000;

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub const O_NOFOLLOW: i32 = 0x10000;
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub const O_DIRECTORY: i32 = 0x4000;

#[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
pub const O_NOFOLLOW: i32 = 0x20000;
#[cfg(all(target_os = "linux", not(target_arch = "aarch64")))]
pub const O_DIRECTORY: i32 = 0x10000;

/// Exact file identity stamp (`ino:size:mtime_nsec`) used to validate in-memory caches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileStamp {
    pub ino: u64,
    pub size: u64,
    pub mtime_nsec: i128,
}

impl FileStamp {
    pub fn from_metadata(meta: &Metadata) -> Self {
        let mtime_nsec = i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec());
        Self {
            ino: meta.ino(),
            size: meta.size(),
            mtime_nsec,
        }
    }
}

impl fmt::Display for FileStamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.ino, self.size, self.mtime_nsec)
    }
}

/// Read the `FileStamp` of `path`, or `Ok(None)` when the file does not exist.
pub fn file_stamp(path: &Path) -> io::Result<Option<FileStamp>> {
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(FileStamp::from_metadata(&meta))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// Ensure `dir` exists recursively with `0o700` permissions.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(DIR_MODE)
        .create(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(DIR_MODE))?;
    Ok(())
}

/// Sync a directory descriptor best-effort, ignoring filesystems that reject directory `fsync`.
pub fn sync_dir_best_effort(dir: &Path) {
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
    }
}

/// Sync an already-open directory handle, returning errors except `EINVAL`/`ENOTSUP`/`EOPNOTSUPP`.
pub fn sync_dir_handle(handle: &File) -> io::Result<()> {
    match handle.sync_all() {
        Ok(()) => Ok(()),
        Err(err) => {
            if matches!(
                err.kind(),
                io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
            ) {
                Ok(())
            } else {
                // Check raw OS error for ENOTSUP / EOPNOTSUPP / EINVAL on Unix.
                match err.raw_os_error() {
                    Some(22 | 45 | 95 | 102) => Ok(()),
                    _ => Err(err),
                }
            }
        }
    }
}

// Saving a whole file. Nobody ever reads half of one: the bytes go to a temporary file with a name
// of its own beside the target, which is then renamed over the target. Never write that by hand
// (scripts/code-health.py finds every other fs::rename). Pick by who owns the folder:
//
// | function                | folder                | survives a power cut | for                 |
// | ----------------------- | --------------------- | -------------------- | ------------------- |
// | [`write_atomic`]        | kino's own (`0o700`)  | yes                  | what people made    |
// | [`write_atomic_fast`]   | kino's own (`0o700`)  | no                   | caches, bookkeeping |
// | [`write_atomic_shared`] | the person's, as it is | yes                 | configs, exports    |
//
// Something another program made (a render, a download) is finished already and only needs its
// name: [`move_into_place`], or [`replace_folder`] when an older folder may have that name.

/// Saves `bytes` as `target` in one of kino's own folders: the folder is made private (`0o700`),
/// the file is `0o600`, and both are on the disk before this returns.
pub fn write_atomic(target: &Path, bytes: &[u8]) -> io::Result<FileStamp> {
    ensure_private_dir(parent_of(target)?)?;
    save(target, FILE_MODE, true, |file| file.write_all(bytes))
}

/// [`write_atomic`] without waiting for the disk, for files kino can make again: caches and agent
/// bookkeeping (`agent/projects/*.json`, `agent/dashboard.json`). The file gets `mode`. Refuses a
/// folder or a target that is a symbolic link.
pub fn write_atomic_fast(target: &Path, bytes: &[u8], mode: u32) -> io::Result<FileStamp> {
    let parent = parent_of(target)?;
    let refused = |why: &str| Err(io::Error::new(io::ErrorKind::InvalidInput, why));
    match fs::symlink_metadata(parent) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return refused("target parent directory must not be a symbolic link.");
            }
            if !meta.is_dir() {
                return refused("target parent path is not a directory.");
            }
            if (meta.mode() & 0o777) != DIR_MODE {
                fs::set_permissions(parent, fs::Permissions::from_mode(DIR_MODE))?;
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => ensure_private_dir(parent)?,
        Err(err) => return Err(err),
    }
    if fs::symlink_metadata(target).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return refused("target path must not be a symbolic link.");
    }
    save(target, mode, false, |file| file.write_all(bytes))
}

/// Saves what `fill` writes as `target` in a folder that is not kino's: an agent's config, an
/// export. The folder's permissions stay as they are, a file that is already there keeps its own,
/// and a target that is a symbolic link stays one: the file it points to is written. A new file
/// gets `mode`.
pub fn write_atomic_shared(
    target: &Path,
    mode: u32,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<FileStamp> {
    let real = fs::canonicalize(target);
    let target = real.as_deref().unwrap_or(target);
    let kept = fs::metadata(target).ok().map(|meta| meta.permissions());
    save(target, mode, true, |file| {
        if let Some(kept) = kept {
            file.set_permissions(kept)?;
        }
        fill(file)
    })
}

/// Gives a finished file, link or folder its real name in one step. A file or link that had the
/// name is replaced; a folder with anything in it is not, that fails. When it fails, `finished` is
/// deleted, so nothing half-made stays behind. Both must be on the same disk.
pub fn move_into_place(finished: &Path, target: &Path) -> io::Result<()> {
    fs::rename(finished, target).inspect_err(|_| remove_any(finished))
}

/// [`move_into_place`] for a folder that may replace an older one. The old one (a folder, a file or
/// a link) is only set aside until the new one has its name, and comes back when that fails.
pub fn replace_folder(finished: &Path, target: &Path) -> io::Result<()> {
    let old = target.with_file_name(format!(".old-{}", Uuid::new_v4()));
    let had_old = match fs::rename(target, &old) {
        Ok(()) => true,
        Err(err) if err.kind() == io::ErrorKind::NotFound => false,
        Err(err) => {
            remove_any(finished);
            return Err(err);
        }
    };
    let moved = move_into_place(finished, target);
    if had_old {
        match &moved {
            Ok(()) => remove_any(&old),
            Err(_) => fs::rename(&old, target)?,
        }
    }
    moved
}

/// Deletes a file, a link (not what it points to) or a folder, as far as that is possible.
fn remove_any(path: &Path) {
    if fs::remove_file(path).is_err() {
        let _ = fs::remove_dir_all(path);
    }
}

fn parent_of(target: &Path) -> io::Result<&Path> {
    target.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "target path has no parent directory",
        )
    })
}

/// The one save: a new temporary file (`O_EXCL`, `O_NOFOLLOW`) beside `target`, filled, renamed
/// over it, and removed when any step fails.
pub(crate) fn save(
    target: &Path,
    mode: u32,
    sync: bool,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<FileStamp> {
    let parent = parent_of(target)?;
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let temp_name = format!(".{file_name}.{}.{}.tmp", std::process::id(), Uuid::new_v4());
    let temp_path = parent.join(temp_name);

    let write_res = (|| -> io::Result<FileStamp> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .custom_flags(O_NOFOLLOW)
            .open(&temp_path)?;
        fill(&mut file)?;
        if sync {
            file.sync_all()?;
        }
        let stamp = FileStamp::from_metadata(&file.metadata()?);
        drop(file);
        fs::rename(&temp_path, target)?;
        if sync {
            sync_dir_best_effort(parent);
        }
        Ok(stamp)
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    write_res
}

/// Append a single chunk to `target` with `0o600` permissions if newly created.
pub fn append_private(target: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = target.parent() {
        ensure_private_dir(parent)?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(FILE_MODE)
        .open(target)?;
    file.write_all(bytes)?;
    Ok(())
}

/// Open an existing directory without following symbolic links, verify it is a directory,
/// and enforce `0o700` mode.
pub fn open_dir_nofollow(dir: &Path, label: &str) -> io::Result<File> {
    let entry = fs::symlink_metadata(dir)?;
    if entry.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{label} must not be a symbolic link."),
        ));
    }
    if !entry.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{label} is not a directory."),
        ));
    }

    let handle = match OpenOptions::new()
        .read(true)
        .custom_flags(O_DIRECTORY | O_NOFOLLOW)
        .open(dir)
    {
        Ok(h) => h,
        Err(err) => {
            if let Ok(meta) = fs::symlink_metadata(dir)
                && meta.file_type().is_symlink()
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{label} must not be a symbolic link."),
                ));
            }
            return Err(err);
        }
    };

    let stats = handle.metadata()?;
    if !stats.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{label} is not a directory."),
        ));
    }
    handle.set_permissions(fs::Permissions::from_mode(DIR_MODE))?;
    Ok(handle)
}

/// Open an existing regular file for reading without following symbolic links (`O_NOFOLLOW`).
pub fn open_file_nofollow_read(path: &Path, label: &str) -> io::Result<File> {
    let handle = match OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(path)
    {
        Ok(h) => h,
        Err(err) => {
            // ELOOP on macOS = 62, Linux = 40
            if matches!(err.raw_os_error(), Some(62 | 40)) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{label} must not be a symbolic link."),
                ));
            }
            return Err(err);
        }
    };
    let stats = handle.metadata()?;
    if !stats.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{label} is not a regular file."),
        ));
    }
    Ok(handle)
}

/// Recursively remove directory contents without following symlinks.
pub fn remove_tree_nofollow(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let entry_path = entry.path();
        let meta = fs::symlink_metadata(&entry_path)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            fs::remove_file(&entry_path)?;
        } else {
            remove_tree_nofollow(&entry_path)?;
            fs::remove_dir(&entry_path)?;
        }
    }
    Ok(())
}

/// Current process real user ID (POSIX `getuid`).
pub fn current_uid() -> u32 {
    unsafe extern "C" {
        fn getuid() -> u32;
    }
    // SAFETY: `getuid` has no preconditions and cannot fail on POSIX systems.
    unsafe { getuid() }
}

/// Percent-encode a URI component string (UTF-8 bytes except unreserved URL characters as `%XX`).
pub fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        let unescaped = matches!(
            *byte,
            b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'_'
                | b'.'
                | b'!'
                | b'~'
                | b'*'
                | b'\''
                | b'('
                | b')'
        );
        if unescaped {
            out.push(*byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Percent-decode a string encoded by `encodeURIComponent`.
pub fn percent_decode_component(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Bounded LRU map with delete-and-reinsert eviction semantics.
#[derive(Debug, Clone)]
pub struct LruMap<K, V> {
    capacity: usize,
    entries: HashMap<K, V>,
    order: VecDeque<K>,
}

impl<K: Eq + Hash + Clone, V> LruMap<K, V> {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.entries.contains_key(key)
    }

    pub fn get(&mut self, key: &K) -> Option<&V> {
        if self.entries.contains_key(key) {
            self.touch(key);
            self.entries.get(key)
        } else {
            None
        }
    }

    pub fn peek(&self, key: &K) -> Option<&V> {
        self.entries.get(key)
    }

    pub fn insert(&mut self, key: K, value: V) {
        if self.entries.contains_key(&key) {
            self.entries.insert(key.clone(), value);
            self.touch(&key);
            return;
        }
        self.entries.insert(key.clone(), value);
        self.order.push_back(key);
        while self.entries.len() > self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
    }

    pub fn remove(&mut self, key: &K) -> Option<V> {
        let removed = self.entries.remove(key);
        if removed.is_some()
            && let Some(pos) = self.order.iter().position(|k| k == key)
        {
            self.order.remove(pos);
        }
        removed
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    fn touch(&mut self, key: &K) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
            self.order.push_back(key.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finished_work_gets_its_name_or_leaves_nothing_behind() {
        let root = std::env::temp_dir().join(format!("kino-place-{}", Uuid::new_v4()));
        let folder = |name: &str, text: &str| {
            let path = root.join(name);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("text"), text).unwrap();
            path
        };
        let names = || {
            let mut names: Vec<_> = (fs::read_dir(&root).unwrap().flatten())
                .map(|entry| entry.file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        let pack = folder("pack", "old");
        let clip = root.join("clip.part");

        // A folder in use keeps its name, and the file that wanted it is gone.
        fs::write(&clip, "clip").unwrap();
        assert!(move_into_place(&clip, &pack).is_err());
        assert_eq!(names(), ["pack"]);
        // A new folder takes the name of the old one.
        replace_folder(&folder("pack.new", "new"), &pack).unwrap();
        assert_eq!(fs::read_to_string(pack.join("text")).unwrap(), "new");
        assert_eq!(names(), ["pack"]);
        // When the new one cannot come, the old one is still there.
        assert!(replace_folder(&root.join("missing"), &pack).is_err());
        assert_eq!(fs::read_to_string(pack.join("text")).unwrap(), "new");
        assert_eq!(names(), ["pack"]);
        // A link is replaced itself; what it points to stays.
        let link = root.join("link");
        std::os::unix::fs::symlink(&pack, &link).unwrap();
        replace_folder(&folder("link.new", "own"), &link).unwrap();
        assert_eq!(fs::read_to_string(link.join("text")).unwrap(), "own");
        assert_eq!(fs::read_to_string(pack.join("text")).unwrap(), "new");
        assert_eq!(names(), ["link", "pack"]);

        fs::remove_dir_all(root).unwrap();
    }
}
