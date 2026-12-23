//! Background pack download (`POST /api/stage-themes/install-pack`): checks the pack's address,
//! its zip and its manifest, and saves it into `<data_dir>/stage-themes/<id>`.
//! The app reads and removes packs on disk itself.

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use kino_schema::{
    CURATED_PACK_REGISTRY, CURATED_STAGE_PACKS, STAGE_PACK_MAX_BYTES, STAGE_PACK_MAX_FILES,
    StageThemeManifest, builtin_stage_themes, is_valid_stage_id, validate_stage_theme_manifest,
};
use kino_store::ensure_private_dir;
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;
use zip::ZipArchive;

use crate::ServerState;
use crate::auth::{ApiError, authorize_request, require_owner};

pub const STAGE_THEME_MAX_FILES: usize = STAGE_PACK_MAX_FILES;
pub const STAGE_THEME_MAX_BYTES: usize = STAGE_PACK_MAX_BYTES;
pub const STAGE_THEME_MAX_INSTALLED_BYTES: u64 = 500 * 1024 * 1024;
pub const STAGE_THEME_MAX_INSTALLED_PACKS: usize = 100;
pub const STAGE_THEME_MANIFEST_MAX_BYTES: u64 = 64 * 1024;
const MAX_FOLDER_DEPTH: usize = 5;
const MAX_ARCHIVE_CENTRAL_ENTRIES: usize = 2_000;

fn windows_reserved_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(con|prn|aux|nul|com[1-9]|lpt[1-9])$").expect("valid regex")
    })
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
    s.chars().any(|c| matches!(c as u32, 0x00..=0x1F | 0x7F))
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

/// The installed pack, as the install answers it.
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backdrop: Option<Value>,
}

/// Installs Stage Theme packs, one at a time.
#[derive(Clone, Default)]
pub struct StageThemeManager {
    install_lock: Arc<AsyncMutex<()>>,
    builtin_dir: Option<PathBuf>,
}

impl StageThemeManager {
    pub fn new(builtin_dir: Option<PathBuf>) -> Self {
        Self {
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

    /// Install the pack `expected_id` from raw zip bytes into `<data_dir>/stage-themes/<id>`.
    /// `subpath` is the pack's folder inside the archive.
    pub async fn install_from_zip_bytes(
        &self,
        data_dir: &Path,
        repo_root: Option<&Path>,
        zip_bytes: &[u8],
        expected_id: &str,
        source_record: Value,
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
        // when all files share that single root segment.
        let can_strip_root =
            !raw_entries.is_empty() && raw_entries.iter().all(|(segs, _)| segs.len() >= 2) && {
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
        expected_id: &str,
        source_record: Value,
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
            ApiError::bad_request(format!("Invalid stage theme manifest: {}", errs.join(" ")))
        })?;
        validate_theme_id(&manifest.id)?;
        if manifest.id != expected_id {
            return Err(ApiError::bad_request(format!(
                "Stage theme manifest id \"{}\" does not match requested id \"{expected_id}\".",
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
            let src_bytes = serde_json::to_vec(&source_record)
                .map_err(|e| ApiError::internal(e.to_string()))?;
            fs::write(staging_dir.join(".source.json"), src_bytes)
                .map_err(|e| ApiError::internal(e.to_string()))
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(err);
        }

        let final_dir = themes_root.join(&manifest.id);
        let backup_dir = themes_root.join(format!(".backup-{}", Uuid::new_v4()));
        let had_existing = fs::symlink_metadata(&final_dir).is_ok();
        if had_existing && let Err(err) = fs::rename(&final_dir, &backup_dir) {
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

        Ok(build_theme_view(
            &manifest,
            new_bytes,
            source_record,
            &files,
        ))
    }
}

fn build_theme_view(
    manifest: &StageThemeManifest,
    size_bytes: u64,
    source: Value,
    files: &[(String, Vec<u8>)],
) -> StageThemeView {
    let present = |name: &'static str| files.iter().any(|(path, _)| path == name).then_some(name);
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
        builtin: false,
        easter_egg: manifest.easter_egg,
        installed: true,
        size_bytes,
        source: Some(source),
        files: json!({
            "video": present("loop.mp4"),
            "poster": present("poster.webp"),
            "hero": present("hero.svg"),
            "stylesheet": present("backdrop.css"),
        }),
        tags: manifest.tags.clone(),
        backdrop: manifest
            .backdrop
            .as_ref()
            .and_then(|b| serde_json::to_value(b).ok()),
    }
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
    let subpath_raw = payload.path.as_deref().or_else(|| curated.map(|c| c.path));

    let repo = validate_github_repo(repo_raw)?;
    let tag = validate_github_tag(tag_raw)?;
    if let Some(sp) = subpath_raw
        && !sp.trim().is_empty()
    {
        validate_subpath(sp.trim())?;
    }

    let url = format!("https://codeload.github.com/{repo}/zip/refs/tags/{tag}");
    let client = no_redirect_http_client()?;
    let resp =
        client.get(&url).send().await.map_err(|e| {
            ApiError::bad_request(format!("Could not download stage theme pack: {e}"))
        })?;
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
        .install_from_zip_bytes(
            &cfg.data_dir,
            cfg.repo_root.as_deref(),
            &bytes,
            &pack_id,
            source,
            subpath_raw,
        )
        .await?;

    Ok((StatusCode::CREATED, Json(json!({ "theme": view }))).into_response())
}
