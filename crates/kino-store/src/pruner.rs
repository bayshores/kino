//! Bounded oldest-first LRU disk cache pruners covering all 6 kino disk caps:
//! - `agent/renders`: 2 GB (preserves finals, newest draft per project, active jobs, custom `out`;
//!   throttled to at most once per minute, never runs on launch)
//! - `cache/flow`: 4 GB (`.mkv`, 60 min grace period)
//! - `cache/check-proxy`: 1 GB (`.mp4`, 10 min grace period)
//! - `cache/look` (and `agent/out`): 512 MB (every file, 10 min grace period)
//! - `cache/posters`: 16 MB (`.jpg`, 0 ms grace period)
//! - `inspire/dna`: 64 files / 16 MB (`.json`, 0 ms grace period)
//!
//! Ported 1:1 from `backend/agent/render-prune.mjs`, `backend/media-remap.mjs`,
//! `backend/check-proxy.mjs`, `backend/agent/look-plan.mjs`, and `backend/posters.mjs`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::StoreResult;

/// 2 GB cap for draft renders under `<dataRoot>/agent/renders`.
pub const RENDER_DRAFT_LIMIT_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// 4 GB cap for optical-flow proxies under `<dataRoot>/cache/flow`.
pub const FLOW_CACHE_LIMIT_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// 1 GB cap for check/look proxies under `<dataRoot>/cache/check-proxy`.
pub const CHECK_PROXY_LIMIT_BYTES: u64 = 1024 * 1024 * 1024;
/// 512 MB cap for look frame cache / answered look pictures under `<dataRoot>/cache/look`.
pub const LOOK_CACHE_LIMIT_BYTES: u64 = 512 * 1024 * 1024;
/// 16 MB cap for poster JPEGs under `<dataRoot>/cache/posters`.
pub const POSTER_CACHE_LIMIT_BYTES: u64 = 16 * 1024 * 1024;
/// 16 MB cap for extracted reference DNA JSON files under `<dataRoot>/inspire/dna`.
pub const INSPIRE_DNA_LIMIT_BYTES: u64 = 16 * 1024 * 1024;
/// 64-file cap for extracted reference DNA JSON files under `<dataRoot>/inspire/dna`.
pub const INSPIRE_DNA_MAX_FILES: usize = 64;
/// Minimum interval between draft render prune sweeps (1 minute).
pub const RENDER_PRUNE_MIN_INTERVAL_MS: u64 = 60_000;

/// Result of pruning draft renders or an LRU cache directory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PruneReport {
    pub count: usize,
    pub bytes: u64,
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn mtime_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Strip side-file suffixes (`.srt`, `.vtt`, `.credits.txt`, `.credits.json`) and media extension
/// from a render filename (`backend/agent/render-prune.mjs renderStem`).
pub fn render_stem(file: &Path) -> String {
    let base = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let lower = base.to_ascii_lowercase();
    let without_side = if lower.ends_with(".credits.json") {
        &base[..base.len() - ".credits.json".len()]
    } else if lower.ends_with(".credits.txt") {
        &base[..base.len() - ".credits.txt".len()]
    } else if lower.ends_with(".srt") {
        &base[..base.len() - ".srt".len()]
    } else if lower.ends_with(".vtt") {
        &base[..base.len() - ".vtt".len()]
    } else {
        base
    };

    if let Some((stem, ext)) = without_side.rsplit_once('.')
        && !ext.is_empty()
        && ext.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return stem.to_string();
    }
    without_side.to_string()
}

/// Parse `<project>-r<rev>-<draft|final>-R<job>[-<scene>]` from a render stem.
/// Returns `(quality, job_id)` if it matches kino's render naming scheme.
fn parse_render_stem(stem: &str) -> Option<(&str, String)> {
    // Optional trailing `-<digits>` scene index.
    let core = match stem.rsplit_once('-') {
        Some((prefix, tail)) if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) => {
            prefix
        }
        _ => stem,
    };

    // Must end with `-R<digits>`
    let (before_job, job_part) = core.rsplit_once('-')?;
    let job_digits = job_part.strip_prefix('R')?;
    if job_digits.is_empty() || !job_digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    // Preceded by `-(draft|final)`
    let (before_quality, quality) = before_job.rsplit_once('-')?;
    if quality != "draft" && quality != "final" {
        return None;
    }

    // Preceded by `-r<digits>` and non-empty project prefix
    let (project_part, rev_part) = before_quality.rsplit_once('-')?;
    if project_part.is_empty() {
        return None;
    }
    let rev_digits = rev_part.strip_prefix('r')?;
    if rev_digits.is_empty() || !rev_digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    Some((quality, job_part.to_string()))
}

/// Options for [`prune_draft_renders`].
#[derive(Debug, Clone)]
pub struct DraftRenderPruneOptions {
    pub limit_bytes: u64,
    /// Maps render stem -> quality ("draft" or "final") from render job records.
    pub known_qualities: HashMap<String, String>,
    /// Job IDs (for example `"R12"`) still active / unfinished; never deleted.
    pub busy_jobs: HashSet<String>,
}

impl Default for DraftRenderPruneOptions {
    fn default() -> Self {
        Self {
            limit_bytes: RENDER_DRAFT_LIMIT_BYTES,
            known_qualities: HashMap::new(),
            busy_jobs: HashSet::new(),
        }
    }
}

struct RenderGroup {
    folder: String,
    job_id: String,
    quality: String,
    files: Vec<PathBuf>,
    bytes: u64,
    mtime: u64,
}

/// Delete the oldest draft renders under `<dataRoot>/agent/renders` until total draft size is
/// within `opts.limit_bytes`.
///
/// Always preserves:
/// - Final renders
/// - The newest draft render of each project folder
/// - Any render whose job ID is in `opts.busy_jobs`
/// - Any `.tmp` file currently being written or unrecognized filename
/// - Any render saved to a custom `out` folder outside `root`
pub fn prune_draft_renders(root: &Path, opts: &DraftRenderPruneOptions) -> PruneReport {
    let Ok(folders) = fs::read_dir(root) else {
        return PruneReport::default();
    };

    let mut groups: HashMap<(String, String), RenderGroup> = HashMap::new();
    for folder_entry in folders.flatten() {
        let folder_path = folder_entry.path();
        if !folder_path.is_dir() {
            continue;
        }
        let Some(folder_name) = folder_entry.file_name().into_string().ok() else {
            continue;
        };
        let Ok(files) = fs::read_dir(&folder_path) else {
            continue;
        };
        for file_entry in files.flatten() {
            let Some(name) = file_entry.file_name().into_string().ok() else {
                continue;
            };
            if name.ends_with(".tmp") {
                continue;
            }
            let file_path = folder_path.join(&name);
            let stem = render_stem(&file_path);
            let Some((parsed_quality, job_id)) = parse_render_stem(&stem) else {
                continue;
            };
            let Ok(meta) = fs::metadata(&file_path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let quality = opts
                .known_qualities
                .get(&stem)
                .cloned()
                .unwrap_or_else(|| parsed_quality.to_string());
            let key = (folder_name.clone(), stem);
            let group = groups.entry(key).or_insert_with(|| RenderGroup {
                folder: folder_name.clone(),
                job_id,
                quality,
                files: Vec::new(),
                bytes: 0,
                mtime: 0,
            });
            group.files.push(file_path);
            group.bytes = group.bytes.saturating_add(meta.len());
            group.mtime = group.mtime.max(mtime_ms(&meta));
        }
    }

    let mut drafts: Vec<RenderGroup> = groups
        .into_values()
        .filter(|g| g.quality == "draft")
        .collect();
    let mut total: u64 = drafts.iter().map(|g| g.bytes).sum();
    if total <= opts.limit_bytes {
        return PruneReport::default();
    }

    // Track the newest draft per project folder (index in `drafts` after sorting by mtime).
    drafts.sort_by_key(|g| g.mtime);
    let mut newest_index_by_folder: HashMap<&str, usize> = HashMap::new();
    for (idx, group) in drafts.iter().enumerate() {
        match newest_index_by_folder.get(group.folder.as_str()) {
            Some(&prev_idx) if drafts[prev_idx].mtime >= group.mtime => {}
            _ => {
                newest_index_by_folder.insert(group.folder.as_str(), idx);
            }
        }
    }

    let mut report = PruneReport::default();
    for (idx, group) in drafts.iter().enumerate() {
        if total <= opts.limit_bytes {
            break;
        }
        if newest_index_by_folder.get(group.folder.as_str()) == Some(&idx) {
            continue;
        }
        if opts.busy_jobs.contains(&group.job_id) {
            continue;
        }
        for file in &group.files {
            let _ = fs::remove_file(file);
        }
        total = total.saturating_sub(group.bytes);
        report.bytes = report.bytes.saturating_add(group.bytes);
        report.count += 1;
    }
    report
}

/// Throttle guard ensuring draft render pruning runs at most once per minute (never on launch).
#[derive(Debug, Clone)]
pub struct RenderPruneThrottle {
    min_interval_ms: u64,
    last_prune_ms: Arc<StdMutex<Option<u64>>>,
}

impl Default for RenderPruneThrottle {
    fn default() -> Self {
        Self::new(RENDER_PRUNE_MIN_INTERVAL_MS)
    }
}

impl RenderPruneThrottle {
    pub fn new(min_interval_ms: u64) -> Self {
        Self {
            min_interval_ms,
            last_prune_ms: Arc::new(StdMutex::new(None)),
        }
    }

    /// Run `prune_draft_renders` only if at least `min_interval_ms` has elapsed since the previous
    /// run. Returns `None` when throttled.
    pub fn maybe_prune(
        &self,
        root: &Path,
        opts: &DraftRenderPruneOptions,
        now_ms: u64,
    ) -> Option<PruneReport> {
        {
            let mut last = self.last_prune_ms.lock().expect("throttle lock poisoned");
            if let Some(prev) = *last
                && now_ms.saturating_sub(prev) < self.min_interval_ms
            {
                return None;
            }
            *last = Some(now_ms);
        }
        Some(prune_draft_renders(root, opts))
    }
}

/// Options for oldest-first LRU eviction in a flat or one-level-nested cache directory.
#[derive(Debug, Clone)]
pub struct LruTrimOptions {
    pub max_bytes: u64,
    pub max_files: Option<usize>,
    pub extension: Option<String>,
    pub keep_ms: u64,
    pub now_ms: u64,
    pub recursive_one_level: bool,
}

impl LruTrimOptions {
    pub fn new(max_bytes: u64) -> Self {
        Self {
            max_bytes,
            max_files: None,
            extension: None,
            keep_ms: 0,
            now_ms: now_epoch_ms(),
            recursive_one_level: false,
        }
    }
}

/// Trim a disk cache directory oldest-first (by mtime) until both `max_bytes` and optional
/// `max_files` are satisfied, never deleting files modified within `keep_ms`.
pub fn trim_lru_cache_dir(dir: &Path, opts: &LruTrimOptions) -> StoreResult<PruneReport> {
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(PruneReport::default()),
        Err(err) => return Err(err.into()),
    };

    struct EntryInfo {
        path: PathBuf,
        mtime: u64,
        size: u64,
    }

    let matches_ext = |name: &str| -> bool {
        match opts.extension.as_deref() {
            Some(ext) => name.ends_with(ext),
            None => true,
        }
    };

    let mut files: Vec<EntryInfo> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if opts.recursive_one_level && path.is_dir() {
            if let Ok(sub) = fs::read_dir(&path) {
                for child in sub.flatten() {
                    let child_path = child.path();
                    let Some(name) = child.file_name().into_string().ok() else {
                        continue;
                    };
                    if !matches_ext(&name) {
                        continue;
                    }
                    if let Ok(meta) = fs::metadata(&child_path)
                        && meta.is_file()
                    {
                        files.push(EntryInfo {
                            path: child_path,
                            mtime: mtime_ms(&meta),
                            size: meta.len(),
                        });
                    }
                }
            }
            continue;
        }
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        if !matches_ext(&name) {
            continue;
        }
        if let Ok(meta) = fs::metadata(&path)
            && meta.is_file()
        {
            files.push(EntryInfo {
                path,
                mtime: mtime_ms(&meta),
                size: meta.len(),
            });
        }
    }

    files.sort_by_key(|f| f.mtime);
    let mut total_bytes: u64 = files.iter().map(|f| f.size).sum();
    let mut remaining_files = files.len();
    let mut report = PruneReport::default();

    for file in files {
        let over_bytes = total_bytes > opts.max_bytes;
        let over_count = opts.max_files.is_some_and(|max| remaining_files > max);
        if !over_bytes && !over_count {
            break;
        }
        if opts.now_ms.saturating_sub(file.mtime) < opts.keep_ms {
            break;
        }
        if fs::remove_file(&file.path).is_ok() {
            total_bytes = total_bytes.saturating_sub(file.size);
            remaining_files = remaining_files.saturating_sub(1);
            report.bytes = report.bytes.saturating_add(file.size);
            report.count += 1;
        }
    }

    Ok(report)
}

/// Unified facade managing all 6 bounded disk caches under a kino `data_root`.
#[derive(Debug, Clone)]
pub struct CachePruner {
    data_root: PathBuf,
    render_throttle: RenderPruneThrottle,
}

impl CachePruner {
    pub fn new(data_root: impl Into<PathBuf>) -> Self {
        Self {
            data_root: data_root.into(),
            render_throttle: RenderPruneThrottle::default(),
        }
    }

    pub fn renders_dir(&self) -> PathBuf {
        self.data_root.join("agent").join("renders")
    }

    pub fn flow_dir(&self) -> PathBuf {
        self.data_root.join("cache").join("flow")
    }

    pub fn check_proxy_dir(&self) -> PathBuf {
        self.data_root.join("cache").join("check-proxy")
    }

    pub fn look_dir(&self) -> PathBuf {
        self.data_root.join("cache").join("look")
    }

    pub fn posters_dir(&self) -> PathBuf {
        self.data_root.join("cache").join("posters")
    }

    pub fn inspire_dna_dir(&self) -> PathBuf {
        self.data_root.join("inspire").join("dna")
    }

    /// Prune `agent/renders` (2 GB cap), throttled to at most once per minute.
    pub fn prune_renders_throttled(
        &self,
        opts: &DraftRenderPruneOptions,
        now_ms: u64,
    ) -> Option<PruneReport> {
        self.render_throttle
            .maybe_prune(&self.renders_dir(), opts, now_ms)
    }

    /// Unconditionally prune `agent/renders` (2 GB cap).
    pub fn prune_renders(&self, opts: &DraftRenderPruneOptions) -> PruneReport {
        prune_draft_renders(&self.renders_dir(), opts)
    }

    /// Prune `cache/flow` (4 GB cap, `.mkv`, 60 min grace period).
    pub fn prune_flow(
        &self,
        max_bytes: Option<u64>,
        keep_ms: Option<u64>,
        now_ms: u64,
    ) -> StoreResult<PruneReport> {
        let mut opts = LruTrimOptions::new(max_bytes.unwrap_or(FLOW_CACHE_LIMIT_BYTES));
        opts.extension = Some(".mkv".to_string());
        opts.keep_ms = keep_ms.unwrap_or(60 * 60 * 1000);
        opts.now_ms = now_ms;
        trim_lru_cache_dir(&self.flow_dir(), &opts)
    }

    /// Prune `cache/check-proxy` (1 GB cap, `.mp4`, 10 min grace period).
    pub fn prune_check_proxy(
        &self,
        max_bytes: Option<u64>,
        keep_ms: Option<u64>,
        now_ms: u64,
    ) -> StoreResult<PruneReport> {
        let mut opts = LruTrimOptions::new(max_bytes.unwrap_or(CHECK_PROXY_LIMIT_BYTES));
        opts.extension = Some(".mp4".to_string());
        opts.keep_ms = keep_ms.unwrap_or(10 * 60 * 1000);
        opts.now_ms = now_ms;
        trim_lru_cache_dir(&self.check_proxy_dir(), &opts)
    }

    /// Prune `cache/look` (512 MB cap, every file, 10 min grace period; handles both flat and
    /// one-level `<project>/*` layouts).
    pub fn prune_look(
        &self,
        max_bytes: Option<u64>,
        keep_ms: Option<u64>,
        now_ms: u64,
    ) -> StoreResult<PruneReport> {
        let mut opts = LruTrimOptions::new(max_bytes.unwrap_or(LOOK_CACHE_LIMIT_BYTES));
        opts.keep_ms = keep_ms.unwrap_or(10 * 60 * 1000);
        opts.now_ms = now_ms;
        opts.recursive_one_level = true;
        trim_lru_cache_dir(&self.look_dir(), &opts)
    }

    /// Prune `cache/posters` (16 MB cap, `.jpg`, 0 ms grace period).
    pub fn prune_posters(&self, max_bytes: Option<u64>, now_ms: u64) -> StoreResult<PruneReport> {
        let mut opts = LruTrimOptions::new(max_bytes.unwrap_or(POSTER_CACHE_LIMIT_BYTES));
        opts.extension = Some(".jpg".to_string());
        opts.keep_ms = 0;
        opts.now_ms = now_ms;
        trim_lru_cache_dir(&self.posters_dir(), &opts)
    }

    /// Prune `inspire/dna` (64 files / 16 MB cap, `.json`, 0 ms grace period, oldest-first LRU).
    pub fn prune_inspire_dna(
        &self,
        max_bytes: Option<u64>,
        max_files: Option<usize>,
        now_ms: u64,
    ) -> StoreResult<PruneReport> {
        let mut opts = LruTrimOptions::new(max_bytes.unwrap_or(INSPIRE_DNA_LIMIT_BYTES));
        opts.max_files = Some(max_files.unwrap_or(INSPIRE_DNA_MAX_FILES));
        opts.extension = Some(".json".to_string());
        opts.keep_ms = 0;
        opts.now_ms = now_ms;
        trim_lru_cache_dir(&self.inspire_dna_dir(), &opts)
    }
}
