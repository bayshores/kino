//! Stage Themes pack discovery, manifest validation, secure folder/zip installation,
//! removal, and range-capable asset serving matching commit `acb60632` (`backend/stage-themes.mjs`)
//! and `kino_schema::stage_themes`.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::num::NonZeroUsize;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine as _;
use kino_schema::{
    builtin_stage_themes, is_valid_stage_id, validate_stage_theme_manifest, StageThemeManifest,
    CURATED_PACK_REGISTRY, CURATED_STAGE_PACKS, STAGE_PACK_MAX_BYTES, STAGE_PACK_MAX_CATALOG_BYTES,
    STAGE_PACK_MAX_FILES,
};
use kino_store::ensure_private_dir;
use lru::LruCache;
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;
use zip::ZipArchive;

use crate::auth::{authorize_request, require_owner, ApiError};
use crate::ServerState;

pub const STAGE_THEME_MAX_FILES: usize = STAGE_PACK_MAX_FILES;
pub const STAGE_THEME_MAX_BYTES: usize = STAGE_PACK_MAX_BYTES;
pub const STAGE_THEME_MAX_INSTALLED_BYTES: u64 = 500 * 1024 * 1024;
pub const STAGE_THEME_MAX_INSTALLED_PACKS: usize = 100;
pub const STAGE_THEME_MANIFEST_MAX_BYTES: u64 = 64 * 1024;
const MAX_FOLDER_DEPTH: usize = 5;
const MAX_ARCHIVE_CENTRAL_ENTRIES: usize = 2_000;
const PACK_CACHE_LIMIT: usize = 256;

/// Allowed Stage Theme asset filenames and their exact MIME types.
pub fn allowed_asset_mime(filename: &str) -> Option<&'static str> {
    match filename {
        "loop.mp4" => Some("video/mp4"),
        "poster.webp" => Some("image/webp"),
        "hero.svg" => Some("image/svg+xml"),
        "backdrop.css" => Some("text/css; charset=utf-8"),
        _ => None,
    }
}

fn windows_reserved_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(con|prn|aux|nul|com[1-9]|lpt[1-9])$").expect("valid regex"))
}

fn svg_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)<svg[\s>]").expect("valid regex"))
}

fn svg_script_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(<script\b|\bon[a-z]+\s*=|javascript:)").expect("valid regex")
    })
}

fn has_control_char(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c as u32, 0x00..=0x1F | 0x7F))
}

/// Validate a Stage Theme pack ID against schema rules and Windows reserved names.
pub fn validate_theme_id(id: &str) -> Result<&str, ApiError> {
    if !is_valid_stage_id(id) || windows_reserved_re().is_match(id) {
        return Err(ApiError::bad_request(
            "Stage theme id must use lowercase letters, digits, and hyphens.",
        ));
    }
    Ok(id)
}

/// Validate a relative path inside a Stage Theme pack folder or zip archive.
pub fn validate_relative_path(raw: &str) -> Result<Vec<String>, ApiError> {
    if raw.is_empty() {
        return Err(ApiError::bad_request(
            "Stage theme pack contains an empty file path.",
        ));
    }
    if has_control_char(raw) {
        return Err(ApiError::bad_request(
            "Stage theme pack contains control characters in a file path.",
        ));
    }
    if raw.contains('\\') {
        return Err(ApiError::bad_request(
            "Stage theme pack paths cannot contain backslashes.",
        ));
    }
    if raw.starts_with('/') || raw.contains(':') {
        return Err(ApiError::bad_request(
            "Stage theme pack paths cannot be absolute or contain drive letters.",
        ));
    }
    let mut segments = Vec::new();
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(ApiError::bad_request(
                "Stage theme pack path traversal is not allowed.",
            ));
        }
        if segment.starts_with('.') {
            return Err(ApiError::bad_request(
                "Stage theme pack cannot include hidden files.",
            ));
        }
        if segment.ends_with(' ') || segment.ends_with('.') {
            return Err(ApiError::bad_request(
                "Stage theme pack filename is not portable across operating systems.",
            ));
        }
        let base = segment.split('.').next().unwrap_or("");
        if windows_reserved_re().is_match(base) {
            return Err(ApiError::bad_request(
                "Stage theme pack filename is reserved on Windows.",
            ));
        }
        segments.push(segment.to_string());
    }
    Ok(segments)
}

fn validate_svg_bytes(bytes: &[u8]) -> Result<(), ApiError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| ApiError::bad_request("Stage theme hero.svg must be valid UTF-8."))?;
    if !svg_tag_re().is_match(text) {
        return Err(ApiError::bad_request(
            "Stage theme hero.svg must be an SVG document.",
        ));
    }
    if svg_script_re().is_match(text) {
        return Err(ApiError::bad_request(
            "Stage theme hero.svg cannot contain scripts or event handlers.",
        ));
    }
    Ok(())
}

/// Public view returned by `GET /api/stage-themes` and install endpoints.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageThemeView {
    pub id: String,
    pub version: u32,
    pub name: String,
    pub tagline: String,
    pub placeholder: String,
    pub cta: String,
    pub mode: String,
    pub dock: String,
    pub alignment: String,
    pub accent: String,
    pub scrim: f64,
    pub author: String,
    pub builtin: bool,
    pub easter_egg: bool,
    pub installed: bool,
    pub size_bytes: u64,
    pub source: Option<Value>,
    pub files: Value,
    pub urls: Value,
    pub video_url: Option<String>,
    pub poster_url: Option<String>,
    pub hero_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stylesheet_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backdrop: Option<Value>,
}

#[derive(Debug, Clone)]
struct CachedPack {
    signature: String,
    view: StageThemeView,
}

/// Bounded cache and install serializer for Stage Themes.
#[derive(Clone)]
pub struct StageThemeManager {
    cache: Arc<StdMutex<LruCache<String, CachedPack>>>,
    install_lock: Arc<AsyncMutex<()>>,
    builtin_dir: Option<PathBuf>,
}

impl Default for StageThemeManager {
    fn default() -> Self {
        Self::new(None)
    }
}

impl StageThemeManager {
    pub fn new(builtin_dir: Option<PathBuf>) -> Self {
        let cap = NonZeroUsize::new(PACK_CACHE_LIMIT).expect("non-zero cache capacity");
        Self {
            cache: Arc::new(StdMutex::new(LruCache::new(cap))),
            install_lock: Arc::new(AsyncMutex::new(())),
            builtin_dir,
        }
    }

    fn resolve_builtin_dir(&self, repo_root: Option<&Path>) -> Option<PathBuf> {
        if let Some(ref custom) = self.builtin_dir {
            return Some(custom.clone());
        }
        repo_root.map(|r| r.join("assets").join("stage-themes"))
    }

    fn user_themes_dir(data_dir: &Path) -> PathBuf {
        data_dir.join("stage-themes")
    }

    fn is_builtin_id(&self, id: &str, repo_root: Option<&Path>) -> bool {
        if builtin_stage_themes().iter().any(|t| t.id == id) {
            return true;
        }
        if let Some(dir) = self.resolve_builtin_dir(repo_root) {
            let pack_dir = dir.join(id);
            if let Ok(meta) = fs::symlink_metadata(&pack_dir)
                && !meta.file_type().is_symlink()
                && meta.is_dir()
                && let Ok(m) = fs::symlink_metadata(pack_dir.join("manifest.json"))
            {
                return !m.file_type().is_symlink() && m.is_file();
            }
        }
        false
    }

    /// Read-only discovery of built-in and user-installed Stage Themes.
    /// Never creates `<data_dir>/stage-themes`.
    pub fn list(&self, data_dir: &Path, repo_root: Option<&Path>) -> Vec<StageThemeView> {
        let mut by_id: BTreeMap<String, StageThemeView> = BTreeMap::new();

        // 1. Scan built-in directory on disk if it exists.
        if let Some(builtin_dir) = self.resolve_builtin_dir(repo_root) {
            for view in self.scan_dir(&builtin_dir, true) {
                by_id.insert(view.id.clone(), view);
            }
        }

        // 2. Ensure all 12 schema built-in packs are represented even without disk assets.
        for manifest in builtin_stage_themes() {
            by_id.entry(manifest.id.clone()).or_insert_with(|| {
                let present = PresentAssets {
                    video: false,
                    poster: false,
                    hero: false,
                    stylesheet: false,
                };
                build_theme_view(&manifest, true, 0, None, present)
            });
        }

        // 3. Scan user-installed packs (never overriding built-in IDs).
        for view in self.scan_dir(&Self::user_themes_dir(data_dir), false) {
            by_id.entry(view.id.clone()).or_insert(view);
        }

        by_id.into_values().collect()
    }

    fn scan_dir(&self, root_dir: &Path, builtin: bool) -> Vec<StageThemeView> {
        let Ok(meta) = fs::symlink_metadata(root_dir) else {
            return Vec::new();
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Vec::new();
        }
        let Ok(entries) = fs::read_dir(root_dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                continue;
            };
            if name.starts_with('.') || validate_theme_id(name).is_err() {
                continue;
            }
            let pack_dir = root_dir.join(name);
            let Ok(pmeta) = fs::symlink_metadata(&pack_dir) else {
                continue;
            };
            if pmeta.file_type().is_symlink() || !pmeta.is_dir() {
                continue;
            }
            if let Some(view) = self.read_pack_summary(&pack_dir, name, builtin) {
                out.push(view);
            }
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    fn read_pack_summary(
        &self,
        pack_dir: &Path,
        expected_id: &str,
        builtin: bool,
    ) -> Option<StageThemeView> {
        let manifest_path = pack_dir.join("manifest.json");
        let manifest_meta = fs::symlink_metadata(&manifest_path).ok()?;
        if manifest_meta.file_type().is_symlink()
            || !manifest_meta.is_file()
            || manifest_meta.len() > STAGE_THEME_MANIFEST_MAX_BYTES
        {
            return None;
        }

        let mut asset_bytes = 0u64;
        let mut asset_sigs = Vec::with_capacity(4);
        let mut present = PresentAssets::default();
        for (slot, filename) in [
            ("video", "loop.mp4"),
            ("poster", "poster.webp"),
            ("hero", "hero.svg"),
            ("stylesheet", "backdrop.css"),
        ] {
            let p = pack_dir.join(filename);
            if let Ok(m) = fs::symlink_metadata(&p)
                && !m.file_type().is_symlink()
                && m.is_file()
            {
                asset_bytes += m.len();
                asset_sigs.push(format!("{slot}:{}:{}", m.len(), mtime_ms(&m)));
                match slot {
                    "video" => present.video = true,
                    "poster" => present.poster = true,
                    "hero" => present.hero = true,
                    "stylesheet" => present.stylesheet = true,
                    _ => {}
                }
            } else {
                asset_sigs.push(format!("{slot}:none"));
            }
        }

        let cache_key = format!("{}:{}", if builtin { "b" } else { "u" }, pack_dir.display());
        let signature = format!(
            "{}:{}|{}",
            manifest_meta.len(),
            mtime_ms(&manifest_meta),
            asset_sigs.join("|")
        );

        {
            let mut guard = self.cache.lock().expect("stage theme cache poisoned");
            if let Some(cached) = guard.get(&cache_key)
                && cached.signature == signature
            {
                return Some(cached.view.clone());
            }
        }

        let raw_text = fs::read_to_string(&manifest_path).ok()?;
        let raw_json: Value = serde_json::from_str(&raw_text).ok()?;
        let manifest = validate_stage_theme_manifest(&raw_json).ok()?;
        if manifest.id != expected_id {
            return None;
        }

        let source = if builtin {
            None
        } else {
            read_source_json(pack_dir)
        };

        let view = build_theme_view(
            &manifest,
            builtin,
            manifest_meta.len() + asset_bytes,
            source,
            present,
        );

        {
            let mut guard = self.cache.lock().expect("stage theme cache poisoned");
            guard.put(
                cache_key,
                CachedPack {
                    signature,
                    view: view.clone(),
                },
            );
        }

        Some(view)
    }

    /// Resolve a single allowlisted asset file for a Stage Theme pack.
    pub fn resolve_asset(
        &self,
        data_dir: &Path,
        repo_root: Option<&Path>,
        id: &str,
        filename: &str,
    ) -> Result<ResolvedThemeAsset, ApiError> {
        let safe_id = validate_theme_id(id)?;
        // Also validate filename via relative-path rules so traversal strings return 400/404.
        if filename.contains("..") || filename.contains('/') || filename.contains('\\') {
            return Err(ApiError::bad_request("Invalid stage theme asset path."));
        }
        let mime = allowed_asset_mime(filename)
            .ok_or_else(|| ApiError::not_found("That stage theme asset is not available."))?;

        let mut candidates: Vec<(PathBuf, bool)> = Vec::new();
        if let Some(builtin_dir) = self.resolve_builtin_dir(repo_root) {
            candidates.push((builtin_dir.join(safe_id), true));
        }
        candidates.push((Self::user_themes_dir(data_dir).join(safe_id), false));

        for (dir, builtin) in candidates {
            let Ok(dir_meta) = fs::symlink_metadata(&dir) else {
                continue;
            };
            if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
                continue;
            }
            let target = dir.join(filename);
            let Ok(file_meta) = fs::symlink_metadata(&target) else {
                continue;
            };
            if file_meta.file_type().is_symlink() || !file_meta.is_file() {
                continue;
            }
            let Ok(real_dir) = fs::canonicalize(&dir) else {
                continue;
            };
            let Ok(real_target) = fs::canonicalize(&target) else {
                continue;
            };
            if !real_target.starts_with(&real_dir) || real_target == real_dir {
                continue;
            }
            let size = file_meta.len();
            let mtime = mtime_ms(&file_meta);
            let etag = format!("W/\"{size}-{mtime}\"");
            let cache_control = if builtin {
                "private, max-age=3600"
            } else {
                "private, max-age=60, must-revalidate"
            };
            let csp = if filename == "hero.svg" {
                Some("default-src 'none'; style-src 'unsafe-inline'; sandbox")
            } else {
                None
            };
            return Ok(ResolvedThemeAsset {
                file_path: real_target,
                mime,
                size,
                etag,
                cache_control,
                csp,
            });
        }

        Err(ApiError::not_found(
            "That stage theme asset was not found.",
        ))
    }

    /// Install a Stage Theme pack from a local folder into `<data_dir>/stage-themes/<id>`.
    pub async fn install_from_folder(
        &self,
        data_dir: &Path,
        repo_root: Option<&Path>,
        source_folder: &Path,
    ) -> Result<StageThemeView, ApiError> {
        let _guard = self.install_lock.lock().await;

        let src_meta = fs::symlink_metadata(source_folder)
            .map_err(|_| ApiError::bad_request("Stage theme source folder does not exist."))?;
        if src_meta.file_type().is_symlink() || !src_meta.is_dir() {
            return Err(ApiError::bad_request(
                "Stage theme source must be a regular folder, not a symlink.",
            ));
        }
        let real_src = fs::canonicalize(source_folder)
            .map_err(|_| ApiError::bad_request("Could not resolve stage theme source folder."))?;

        let mut files: Vec<(String, Vec<u8>)> = Vec::new();
        let mut total_bytes: usize = 0;
        collect_folder_files(&real_src, &real_src, "", 0, &mut files, &mut total_bytes)?;

        self.commit_staged_files(data_dir, repo_root, files, None, None)
    }

    /// Install a Stage Theme pack from raw zip bytes into `<data_dir>/stage-themes/<id>`.
    pub async fn install_from_zip_bytes(
        &self,
        data_dir: &Path,
        repo_root: Option<&Path>,
        zip_bytes: &[u8],
        expected_id: Option<&str>,
        source_record: Option<Value>,
    ) -> Result<StageThemeView, ApiError> {
        self.install_from_zip_bytes_with_options(
            data_dir,
            repo_root,
            zip_bytes,
            expected_id,
            source_record,
            true,
            None,
        )
        .await
    }

    /// Install a Stage Theme pack from raw zip bytes with optional top-dir stripping and subpath.
    #[allow(clippy::too_many_arguments)]
    pub async fn install_from_zip_bytes_with_options(
        &self,
        data_dir: &Path,
        repo_root: Option<&Path>,
        zip_bytes: &[u8],
        expected_id: Option<&str>,
        source_record: Option<Value>,
        strip_top_dir: bool,
        subpath: Option<&str>,
    ) -> Result<StageThemeView, ApiError> {
        let _guard = self.install_lock.lock().await;

        if zip_bytes.len() > STAGE_THEME_MAX_BYTES {
            return Err(ApiError::payload_too_large(
                "Stage theme archive exceeds the 25 MB limit.",
            ));
        }

        let subpath_segments: Vec<String> = match subpath {
            Some(sp) if !sp.trim().is_empty() => validate_subpath(sp.trim())?,
            _ => Vec::new(),
        };

        let mut archive = ZipArchive::new(Cursor::new(zip_bytes))
            .map_err(|_| ApiError::bad_request("Stage theme archive is not a valid zip file."))?;
        if archive.len() > MAX_ARCHIVE_CENTRAL_ENTRIES {
            return Err(ApiError::bad_request(
                "Stage theme archive contains too many entries.",
            ));
        }

        let mut raw_entries: Vec<(Vec<String>, Vec<u8>)> = Vec::new();
        let mut total_bytes: usize = 0;

        for idx in 0..archive.len() {
            let mut entry = archive
                .by_index(idx)
                .map_err(|_| ApiError::bad_request("Could not read stage theme zip entry."))?;
            if let Some(mode) = entry.unix_mode()
                && (mode & 0o170000) == 0o120000
            {
                return Err(ApiError::bad_request(
                    "Stage theme archive cannot contain symlinks.",
                ));
            }
            if entry.is_dir() {
                continue;
            }
            let raw_name = entry.name().to_string();
            let segments = validate_relative_path(&raw_name)?;
            if segments.len() > MAX_FOLDER_DEPTH + 4 {
                return Err(ApiError::bad_request(
                    "Stage theme archive nesting is too deep.",
                ));
            }
            let mut data = Vec::new();
            let limit = (STAGE_THEME_MAX_BYTES - total_bytes + 1) as u64;
            entry
                .by_ref()
                .take(limit)
                .read_to_end(&mut data)
                .map_err(|_| ApiError::bad_request("Could not unpack stage theme file."))?;
            total_bytes = total_bytes.saturating_add(data.len());
            if total_bytes > STAGE_THEME_MAX_BYTES {
                return Err(ApiError::bad_request(
                    "Stage theme pack exceeds the 25 MB size limit.",
                ));
            }
            raw_entries.push((segments, data));
        }

        // Unwrap a single shared top-level wrapper folder (for example GitHub codeload zip root)
        // when requested and all files share that single root segment.
        let can_strip_root = strip_top_dir
            && !raw_entries.is_empty()
            && raw_entries.iter().all(|(segs, _)| segs.len() >= 2)
            && {
                let first_root = &raw_entries[0].0[0];
                raw_entries.iter().all(|(segs, _)| &segs[0] == first_root)
            };

        let mut files: Vec<(String, Vec<u8>)> = Vec::new();
        for (mut segs, data) in raw_entries {
            if can_strip_root {
                segs.remove(0);
            }
            if !subpath_segments.is_empty() {
                if segs.len() <= subpath_segments.len()
                    || segs[..subpath_segments.len()] != subpath_segments[..]
                {
                    continue;
                }
                segs = segs[subpath_segments.len()..].to_vec();
            }
            if segs.len() > MAX_FOLDER_DEPTH + 1 {
                return Err(ApiError::bad_request(
                    "Stage theme archive nesting is too deep.",
                ));
            }
            if files.len() >= STAGE_THEME_MAX_FILES {
                return Err(ApiError::bad_request(format!(
                    "Stage theme pack cannot contain more than {STAGE_THEME_MAX_FILES} files."
                )));
            }
            files.push((segs.join("/"), data));
        }

        self.commit_staged_files(data_dir, repo_root, files, expected_id, source_record)
    }

    fn commit_staged_files(
        &self,
        data_dir: &Path,
        repo_root: Option<&Path>,
        files: Vec<(String, Vec<u8>)>,
        expected_id: Option<&str>,
        source_record: Option<Value>,
    ) -> Result<StageThemeView, ApiError> {
        let Some((_, manifest_bytes)) = files.iter().find(|(p, _)| p == "manifest.json") else {
            return Err(ApiError::bad_request(
                "Stage theme pack is missing manifest.json at its root.",
            ));
        };
        if manifest_bytes.len() as u64 > STAGE_THEME_MANIFEST_MAX_BYTES {
            return Err(ApiError::bad_request(
                "Stage theme manifest.json exceeds 64 KB.",
            ));
        }
        let raw_manifest: Value = serde_json::from_slice(manifest_bytes)
            .map_err(|_| ApiError::bad_request("Stage theme manifest.json is not valid JSON."))?;
        let manifest = validate_stage_theme_manifest(&raw_manifest).map_err(|errs| {
            ApiError::bad_request(format!(
                "Invalid stage theme manifest: {}",
                errs.join(" ")
            ))
        })?;
        validate_theme_id(&manifest.id)?;
        if let Some(exp) = expected_id
            && manifest.id != exp
        {
            return Err(ApiError::bad_request(format!(
                "Stage theme manifest id \"{}\" does not match requested id \"{exp}\".",
                manifest.id
            )));
        }
        if self.is_builtin_id(&manifest.id, repo_root) {
            return Err(ApiError::bad_request(format!(
                "Stage theme \"{}\" is built-in and cannot be replaced.",
                manifest.id
            )));
        }

        // Verify manifest-declared asset files exist in the staged pack.
        for declared in [
            manifest.video.as_deref(),
            manifest.poster.as_deref(),
            manifest.hero.as_deref(),
            manifest.stylesheet.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if !files.iter().any(|(p, _)| p == declared) {
                return Err(ApiError::bad_request(format!(
                    "Stage theme pack is missing declared asset \"{declared}\"."
                )));
            }
        }

        // Validate hero.svg if present.
        if let Some((_, svg_bytes)) = files.iter().find(|(p, _)| p == "hero.svg") {
            validate_svg_bytes(svg_bytes)?;
        }

        let new_bytes: u64 = files.iter().map(|(_, b)| b.len() as u64).sum();
        assert_disk_budget(data_dir, &manifest.id, new_bytes)?;

        let themes_root = Self::user_themes_dir(data_dir);
        ensure_private_dir(&themes_root).map_err(|e| ApiError::internal(e.to_string()))?;

        let staging_dir = themes_root.join(format!(".staging-{}", Uuid::new_v4()));
        ensure_private_dir(&staging_dir).map_err(|e| ApiError::internal(e.to_string()))?;

        let write_result: Result<(), ApiError> = (|| {
            for (rel_path, bytes) in &files {
                let target = staging_dir.join(rel_path);
                if let Some(parent) = target.parent() {
                    ensure_private_dir(parent).map_err(|e| ApiError::internal(e.to_string()))?;
                }
                fs::write(&target, bytes).map_err(|e| ApiError::internal(e.to_string()))?;
            }
            if let Some(src) = source_record {
                let src_bytes = serde_json::to_vec(&src)
                    .map_err(|e| ApiError::internal(e.to_string()))?;
                fs::write(staging_dir.join(".source.json"), src_bytes)
                    .map_err(|e| ApiError::internal(e.to_string()))?;
            }
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(err);
        }

        let final_dir = themes_root.join(&manifest.id);
        let backup_dir = themes_root.join(format!(".backup-{}", Uuid::new_v4()));
        let had_existing = fs::symlink_metadata(&final_dir).is_ok();
        if had_existing
            && let Err(err) = fs::rename(&final_dir, &backup_dir)
        {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(ApiError::internal(format!(
                "Failed to replace existing stage theme: {err}"
            )));
        }
        if let Err(err) = fs::rename(&staging_dir, &final_dir) {
            if had_existing {
                let _ = fs::rename(&backup_dir, &final_dir);
            }
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(ApiError::internal(format!(
                "Failed to install stage theme: {err}"
            )));
        }
        if had_existing {
            let _ = fs::remove_dir_all(&backup_dir);
        }

        // Invalidate cache entry for this pack and return fresh summary.
        {
            let mut guard = self.cache.lock().expect("stage theme cache poisoned");
            guard.pop(&format!("u:{}", final_dir.display()));
        }

        self.read_pack_summary(&final_dir, &manifest.id, false)
            .ok_or_else(|| ApiError::internal("Installed stage theme could not be read back."))
    }

    /// Remove a user-installed Stage Theme pack. Refuses built-in packs and symlinks.
    pub async fn uninstall(
        &self,
        data_dir: &Path,
        repo_root: Option<&Path>,
        id: &str,
    ) -> Result<Value, ApiError> {
        let _guard = self.install_lock.lock().await;
        let safe_id = validate_theme_id(id)?;
        if self.is_builtin_id(safe_id, repo_root) {
            return Err(ApiError::bad_request(format!(
                "Stage theme \"{safe_id}\" is built-in and cannot be removed."
            )));
        }
        let themes_root = Self::user_themes_dir(data_dir);
        let target_dir = themes_root.join(safe_id);
        let meta = fs::symlink_metadata(&target_dir)
            .map_err(|_| ApiError::not_found(format!("Stage theme \"{safe_id}\" is not installed.")))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(ApiError::bad_request(format!(
                "Stage theme \"{safe_id}\" is not a removable pack folder."
            )));
        }
        let real_root = fs::canonicalize(&themes_root)
            .map_err(|_| ApiError::bad_request("Invalid stage theme root."))?;
        let real_target = fs::canonicalize(&target_dir)
            .map_err(|_| ApiError::bad_request("Invalid stage theme path."))?;
        if !real_target.starts_with(&real_root) || real_target == real_root {
            return Err(ApiError::bad_request("Invalid stage theme path."));
        }
        fs::remove_dir_all(&target_dir).map_err(|e| ApiError::internal(e.to_string()))?;
        {
            let mut guard = self.cache.lock().expect("stage theme cache poisoned");
            guard.pop(&format!("u:{}", target_dir.display()));
        }
        Ok(json!({ "removed": true, "id": safe_id }))
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct PresentAssets {
    video: bool,
    poster: bool,
    hero: bool,
    stylesheet: bool,
}

fn build_theme_view(
    manifest: &StageThemeManifest,
    builtin: bool,
    size_bytes: u64,
    source: Option<Value>,
    present: PresentAssets,
) -> StageThemeView {
    let encoded_id = &manifest.id;
    let video_url = present
        .video
        .then(|| format!("/api/stage-themes/{encoded_id}/loop.mp4"));
    let poster_url = present
        .poster
        .then(|| format!("/api/stage-themes/{encoded_id}/poster.webp"));
    let hero_url = present
        .hero
        .then(|| format!("/api/stage-themes/{encoded_id}/hero.svg"));
    let stylesheet_url = present
        .stylesheet
        .then(|| format!("/api/stage-themes/{encoded_id}/backdrop.css"));

    let mode = serde_json::to_value(manifest.mode)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "dark".to_string());
    let alignment = serde_json::to_value(manifest.alignment)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "center".to_string());

    StageThemeView {
        id: manifest.id.clone(),
        version: manifest.version,
        name: manifest.name.clone(),
        tagline: manifest.tagline.clone(),
        placeholder: manifest.placeholder.clone(),
        cta: manifest.cta.clone(),
        mode,
        dock: manifest.dock.as_str().to_string(),
        alignment,
        accent: manifest.accent.clone(),
        scrim: manifest.scrim,
        author: manifest.author.clone(),
        builtin,
        easter_egg: manifest.easter_egg,
        installed: true,
        size_bytes,
        source: if builtin { None } else { source },
        files: json!({
            "video": present.video.then_some("loop.mp4"),
            "poster": present.poster.then_some("poster.webp"),
            "hero": present.hero.then_some("hero.svg"),
            "stylesheet": present.stylesheet.then_some("backdrop.css"),
        }),
        urls: json!({
            "video": video_url,
            "poster": poster_url,
            "hero": hero_url,
            "stylesheet": stylesheet_url,
        }),
        video_url,
        poster_url,
        hero_url,
        stylesheet_url,
        tags: manifest.tags.clone(),
        backdrop: manifest
            .backdrop
            .as_ref()
            .and_then(|b| serde_json::to_value(b).ok()),
    }
}

fn mtime_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn read_source_json(pack_dir: &Path) -> Option<Value> {
    let source_path = pack_dir.join(".source.json");
    let meta = fs::symlink_metadata(&source_path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > 4096 {
        return None;
    }
    let text = fs::read_to_string(&source_path).ok()?;
    let val: Value = serde_json::from_str(&text).ok()?;
    if val.is_object() {
        Some(val)
    } else {
        None
    }
}

fn collect_folder_files(
    root: &Path,
    dir: &Path,
    prefix: &str,
    depth: usize,
    out: &mut Vec<(String, Vec<u8>)>,
    total_bytes: &mut usize,
) -> Result<(), ApiError> {
    if depth > MAX_FOLDER_DEPTH {
        return Err(ApiError::bad_request(
            "Stage theme folder nesting exceeds maximum depth.",
        ));
    }
    let entries = fs::read_dir(dir)
        .map_err(|_| ApiError::bad_request("Could not read stage theme source folder."))?;
    let mut seen_names = HashSet::new();
    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            return Err(ApiError::bad_request(
                "Stage theme folder contains non-UTF-8 filename.",
            ));
        };
        let rel = if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}/{name}")
        };
        validate_relative_path(&rel)?;
        if !seen_names.insert(rel.to_ascii_lowercase()) {
            return Err(ApiError::bad_request(
                "Stage theme pack contains duplicate case-insensitive filenames.",
            ));
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|_| ApiError::bad_request("Could not inspect stage theme entry."))?;
        if meta.file_type().is_symlink() {
            return Err(ApiError::bad_request(
                "Stage theme pack cannot contain symlinks.",
            ));
        }
        let real = fs::canonicalize(&path)
            .map_err(|_| ApiError::bad_request("Could not resolve stage theme entry."))?;
        if !real.starts_with(root) {
            return Err(ApiError::bad_request(
                "Stage theme pack entry escapes source folder.",
            ));
        }
        if meta.is_dir() {
            collect_folder_files(root, &path, &rel, depth + 1, out, total_bytes)?;
        } else if meta.is_file() {
            if out.len() >= STAGE_THEME_MAX_FILES {
                return Err(ApiError::bad_request(format!(
                    "Stage theme pack cannot contain more than {STAGE_THEME_MAX_FILES} files."
                )));
            }
            let size = meta.len() as usize;
            *total_bytes = total_bytes.saturating_add(size);
            if *total_bytes > STAGE_THEME_MAX_BYTES {
                return Err(ApiError::bad_request(
                    "Stage theme pack exceeds the 25 MB size limit.",
                ));
            }
            let bytes = fs::read(&path)
                .map_err(|_| ApiError::bad_request("Could not read stage theme file."))?;
            out.push((rel, bytes));
        }
    }
    Ok(())
}

fn folder_bytes(dir: &Path, depth: usize) -> u64 {
    if depth > MAX_FOLDER_DEPTH {
        return 0;
    }
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut sum = 0u64;
    for entry in entries.flatten() {
        sum = sum.saturating_add(folder_bytes(&entry.path(), depth + 1));
    }
    sum
}

fn assert_disk_budget(data_dir: &Path, replacing_id: &str, new_bytes: u64) -> Result<(), ApiError> {
    let root = StageThemeManager::user_themes_dir(data_dir);
    let Ok(meta) = fs::symlink_metadata(&root) else {
        return Ok(());
    };
    if !meta.is_dir() {
        return Ok(());
    }
    let Ok(entries) = fs::read_dir(&root) else {
        return Ok(());
    };
    let mut count = 0usize;
    let mut bytes = 0u64;
    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        if name.starts_with('.') || name == replacing_id || !is_valid_stage_id(name) {
            continue;
        }
        let pack_dir = root.join(name);
        if let Ok(m) = fs::symlink_metadata(&pack_dir)
            && !m.file_type().is_symlink()
            && m.is_dir()
        {
            count += 1;
            bytes = bytes.saturating_add(folder_bytes(&pack_dir, 0));
        }
    }
    if count + 1 > STAGE_THEME_MAX_INSTALLED_PACKS {
        return Err(ApiError::bad_request(format!(
            "At most {STAGE_THEME_MAX_INSTALLED_PACKS} custom stage theme packs can be installed."
        )));
    }
    if bytes.saturating_add(new_bytes) > STAGE_THEME_MAX_INSTALLED_BYTES {
        return Err(ApiError::bad_request(
            "Installing this pack would exceed the 500 MB custom stage theme limit.",
        ));
    }
    Ok(())
}

/// Resolved file metadata for serving a Stage Theme asset.
#[derive(Debug, Clone)]
pub struct ResolvedThemeAsset {
    pub file_path: PathBuf,
    pub mime: &'static str,
    pub size: u64,
    pub etag: String,
    pub cache_control: &'static str,
    pub csp: Option<&'static str>,
}

/// Options for serving a regular file with HTTP Range, ETag, and security headers.
pub struct ServeFileOptions<'a> {
    pub mime: &'a str,
    pub cache_control: &'a str,
    pub etag: Option<&'a str>,
    pub csp: Option<&'a str>,
    pub content_disposition: Option<String>,
}

/// Parse a single HTTP `Range: bytes=start-end` header against `file_size`.
pub(crate) fn parse_byte_range(range_header: &str, file_size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = range_header.trim().strip_prefix("bytes=") else {
        return Ok(None);
    };
    // Only single ranges supported; ignore multi-range lists by falling back to 200 or 416.
    if spec.contains(',') {
        return Ok(None);
    }
    let Some((start_s, end_s)) = spec.split_once('-') else {
        return Err(());
    };
    if start_s.is_empty() && end_s.is_empty() {
        return Err(());
    }
    if file_size == 0 {
        return Err(());
    }
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        let start = file_size.saturating_sub(suffix);
        return Ok(Some((start, file_size - 1)));
    }
    let start: u64 = start_s.parse().map_err(|_| ())?;
    let end: u64 = if end_s.is_empty() {
        file_size - 1
    } else {
        end_s.parse::<u64>().map_err(|_| ())?.min(file_size - 1)
    };
    if start > end || start >= file_size {
        return Err(());
    }
    Ok(Some((start, end)))
}

/// Serve a verified regular file with full `200` / `206` / `304` / `416` / `HEAD` support.
pub(crate) fn serve_regular_file(
    headers: &HeaderMap,
    is_head: bool,
    path: &Path,
    opts: ServeFileOptions<'_>,
) -> Result<Response, ApiError> {
    let meta = fs::symlink_metadata(path)
        .map_err(|_| ApiError::not_found("Requested file was not found."))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ApiError::not_found("Requested file was not found."));
    }
    let size = meta.len();
    let computed_etag = opts
        .etag
        .map(str::to_string)
        .unwrap_or_else(|| format!("W/\"{size}-{}-{}\"", mtime_ms(&meta), meta.ino()));

    let mut base_headers = HeaderMap::new();
    base_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(opts.mime)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    base_headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    base_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_str(opts.cache_control)
            .unwrap_or_else(|_| HeaderValue::from_static("no-store")),
    );
    if let Ok(v) = HeaderValue::from_str(&computed_etag) {
        base_headers.insert(header::ETAG, v);
    }
    base_headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    base_headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if let Some(csp) = opts.csp
        && let Ok(v) = HeaderValue::from_str(csp)
    {
        base_headers.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    if let Some(ref disp) = opts.content_disposition
        && let Ok(v) = HeaderValue::from_str(disp)
    {
        base_headers.insert(header::CONTENT_DISPOSITION, v);
    }

    if let Some(inm) = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok())
        && inm == computed_etag
    {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::NOT_MODIFIED;
        *resp.headers_mut() = base_headers;
        return Ok(resp);
    }

    if let Some(range_raw) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        match parse_byte_range(range_raw, size) {
            Ok(Some((start, end))) => {
                let len = end - start + 1;
                let mut file = fs::File::open(path)
                    .map_err(|_| ApiError::not_found("Requested file was not found."))?;
                let bytes = if is_head {
                    Vec::new()
                } else {
                    file.seek(SeekFrom::Start(start))
                        .map_err(|e| ApiError::internal(e.to_string()))?;
                    let mut buf = vec![0u8; len as usize];
                    file.read_exact(&mut buf)
                        .map_err(|e| ApiError::internal(e.to_string()))?;
                    buf
                };
                base_headers.insert(
                    header::CONTENT_LENGTH,
                    HeaderValue::from_str(&len.to_string()).unwrap(),
                );
                base_headers.insert(
                    header::CONTENT_RANGE,
                    HeaderValue::from_str(&format!("bytes {start}-{end}/{size}")).unwrap(),
                );
                let mut resp = Response::new(Body::from(bytes));
                *resp.status_mut() = StatusCode::PARTIAL_CONTENT;
                *resp.headers_mut() = base_headers;
                return Ok(resp);
            }
            Ok(None) => {}
            Err(()) => {
                let mut resp = Response::new(Body::empty());
                *resp.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
                resp.headers_mut().insert(
                    header::CONTENT_RANGE,
                    HeaderValue::from_str(&format!("bytes */{size}")).unwrap(),
                );
                return Ok(resp);
            }
        }
    }

    let bytes = if is_head {
        Vec::new()
    } else {
        fs::read(path).map_err(|_| ApiError::not_found("Requested file was not found."))?
    };
    base_headers.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&size.to_string()).unwrap(),
    );
    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    *resp.headers_mut() = base_headers;
    Ok(resp)
}

// ============================================================================
// Axum HTTP Route Handlers
// ============================================================================

/// `GET /api/stage-themes`
pub async fn list_stage_themes_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let cfg = state.service.config();
    let themes = state
        .stage_themes
        .list(&cfg.data_dir, cfg.repo_root.as_deref());
    Ok(Json(json!({ "themes": themes })))
}

/// `GET` / `HEAD /api/stage-themes/{id}/{file}`
pub async fn get_stage_theme_asset_handler(
    State(state): State<ServerState>,
    method: Method,
    headers: HeaderMap,
    AxumPath((id, file)): AxumPath<(String, String)>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let cfg = state.service.config();
    let asset = state
        .stage_themes
        .resolve_asset(&cfg.data_dir, cfg.repo_root.as_deref(), &id, &file)?;
    serve_regular_file(
        &headers,
        method == Method::HEAD,
        &asset.file_path,
        ServeFileOptions {
            mime: asset.mime,
            cache_control: asset.cache_control,
            etag: Some(&asset.etag),
            csp: asset.csp,
            content_disposition: None,
        },
    )
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallStageThemeRequest {
    pub path: Option<String>,
    pub zip_base64: Option<String>,
    pub id: Option<String>,
}

/// `POST /api/stage-themes/install` and `POST /api/stage-themes/install-folder`
pub async fn install_stage_theme_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(payload): Json<InstallStageThemeRequest>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let cfg = state.service.config();

    let view = if let Some(b64) = payload.zip_base64 {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|_| ApiError::bad_request("zipBase64 is not valid base64."))?;
        state
            .stage_themes
            .install_from_zip_bytes(
                &cfg.data_dir,
                cfg.repo_root.as_deref(),
                &bytes,
                payload.id.as_deref(),
                None,
            )
            .await?
    } else if let Some(folder) = payload.path {
        let trimmed = folder.trim();
        if trimmed.is_empty() {
            return Err(ApiError::bad_request(
                "Provide a folder path or zipBase64 to install a stage theme.",
            ));
        }
        state
            .stage_themes
            .install_from_folder(
                &cfg.data_dir,
                cfg.repo_root.as_deref(),
                Path::new(trimmed),
            )
            .await?
    } else {
        return Err(ApiError::bad_request(
            "Provide either \"path\" (folder) or \"zipBase64\" (zip archive).",
        ));
    };

    Ok((StatusCode::CREATED, Json(json!({ "theme": view }))).into_response())
}

/// `DELETE /api/stage-themes/{id}`
pub async fn delete_stage_theme_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let cfg = state.service.config();
    let result = state
        .stage_themes
        .uninstall(&cfg.data_dir, cfg.repo_root.as_deref(), &id)
        .await?;
    Ok(Json(result))
}

fn validate_subpath(raw: &str) -> Result<Vec<String>, ApiError> {
    if raw.starts_with('/') || raw.ends_with('/') || raw.contains('\\') || raw.contains(':') {
        return Err(ApiError::bad_request(
            "Stage theme pack subpath must be a safe relative path.",
        ));
    }
    let segs: Vec<String> = raw.split('/').map(|s| s.to_string()).collect();
    if segs.is_empty() || segs.len() > 4 {
        return Err(ApiError::bad_request(
            "Stage theme pack subpath must have 1 to 4 lowercase segments.",
        ));
    }
    for seg in &segs {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.starts_with('.')
            || !is_valid_stage_id(seg)
            || windows_reserved_re().is_match(seg)
        {
            return Err(ApiError::bad_request(format!(
                "Invalid stage theme pack subpath segment \"{seg}\"."
            )));
        }
    }
    Ok(segs)
}

fn validate_github_repo(repo: &str) -> Result<String, ApiError> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,38}/[A-Za-z0-9][A-Za-z0-9._-]{0,99}$").unwrap()
    });
    let trimmed = repo.trim();
    if !re.is_match(trimmed) || trimmed.contains("..") {
        return Err(ApiError::bad_request(
            "Stage theme pack repo must be a valid owner/repo slug.",
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_github_tag(tag: &str) -> Result<String, ApiError> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$").unwrap());
    let trimmed = tag.trim();
    if !re.is_match(trimmed) || trimmed.contains("..") {
        return Err(ApiError::bad_request(
            "Stage theme pack tag must contain only letters, digits, dots, underscores, or hyphens.",
        ));
    }
    Ok(trimmed.to_string())
}

fn no_redirect_http_client() -> Result<reqwest::Client, ApiError> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("kino-desktop")
        .build()
        .map_err(|e| ApiError::internal(format!("Could not create HTTP client: {e}")))
}

/// `GET /api/stage-themes/registry`
pub async fn list_stage_theme_registry_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;

    let fallback_packs: Vec<Value> = CURATED_STAGE_PACKS
        .iter()
        .map(|p| serde_json::to_value(p).unwrap_or(Value::Null))
        .collect();

    let url = format!(
        "https://raw.githubusercontent.com/{}/{}/{}",
        CURATED_PACK_REGISTRY.repo,
        CURATED_PACK_REGISTRY.default_tag,
        CURATED_PACK_REGISTRY.index_path
    );
    let client = match no_redirect_http_client() {
        Ok(c) => c,
        Err(e) => {
            return Ok(Json(json!({
                "packs": fallback_packs,
                "stale": true,
                "error": e.message
            })));
        }
    };

    match client.get(&url).send().await {
        Ok(resp) if resp.status().is_success() => match resp.bytes().await {
            Ok(body) if body.len() <= STAGE_PACK_MAX_CATALOG_BYTES => {
                if let Ok(parsed) = serde_json::from_slice::<Value>(&body)
                    && let Some(packs) = parsed.get("packs").and_then(Value::as_array)
                {
                    return Ok(Json(json!({
                        "packs": packs,
                        "stale": false
                    })));
                }
                Ok(Json(json!({
                    "packs": fallback_packs,
                    "stale": true,
                    "error": "Registry response was not a valid catalog."
                })))
            }
            _ => Ok(Json(json!({
                "packs": fallback_packs,
                "stale": true,
                "error": "Registry catalog exceeded size limit or could not be read."
            }))),
        },
        Ok(resp) => Ok(Json(json!({
            "packs": fallback_packs,
            "stale": true,
            "error": format!("Registry returned HTTP {}.", resp.status().as_u16())
        }))),
        Err(err) => Ok(Json(json!({
            "packs": fallback_packs,
            "stale": true,
            "error": format!("Could not reach pack registry: {err}")
        }))),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallStageThemePackRequest {
    pub id: String,
    pub repo: Option<String>,
    pub tag: Option<String>,
    pub path: Option<String>,
}

/// `POST /api/stage-themes/install-pack`
pub async fn install_stage_theme_pack_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(payload): Json<InstallStageThemePackRequest>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;

    let pack_id = payload.id.trim().to_string();
    validate_theme_id(&pack_id)?;
    let curated = CURATED_STAGE_PACKS.iter().find(|p| p.id == pack_id);
    let repo_raw = payload
        .repo
        .as_deref()
        .or_else(|| curated.map(|c| c.repo))
        .unwrap_or(CURATED_PACK_REGISTRY.repo);
    let tag_raw = payload
        .tag
        .as_deref()
        .or_else(|| curated.map(|c| c.tag))
        .unwrap_or(CURATED_PACK_REGISTRY.default_tag);
    let subpath_raw = payload
        .path
        .as_deref()
        .or_else(|| curated.map(|c| c.path));

    let repo = validate_github_repo(repo_raw)?;
    let tag = validate_github_tag(tag_raw)?;
    if let Some(sp) = subpath_raw
        && !sp.trim().is_empty()
    {
        validate_subpath(sp.trim())?;
    }

    let url = format!("https://codeload.github.com/{repo}/zip/refs/tags/{tag}");
    let client = no_redirect_http_client()?;
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| ApiError::bad_request(format!("Could not download stage theme pack: {e}")))?;
    if !resp.status().is_success() {
        return Err(ApiError::bad_request(format!(
            "Stage theme pack download failed with HTTP {}.",
            resp.status().as_u16()
        )));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| ApiError::bad_request(format!("Could not read pack archive: {e}")))?;
    if bytes.len() > STAGE_THEME_MAX_BYTES {
        return Err(ApiError::payload_too_large(
            "Stage theme pack archive exceeds the 25 MB size limit.",
        ));
    }

    let cfg = state.service.config();
    let source = json!({
        "kind": "github",
        "repo": repo,
        "tag": tag,
        "path": subpath_raw,
        "installedAt": chrono::Utc::now().to_rfc3339()
    });
    let view = state
        .stage_themes
        .install_from_zip_bytes_with_options(
            &cfg.data_dir,
            cfg.repo_root.as_deref(),
            &bytes,
            Some(&pack_id),
            Some(source),
            true,
            subpath_raw,
        )
        .await?;

    Ok((StatusCode::CREATED, Json(json!({ "theme": view }))).into_response())
}
