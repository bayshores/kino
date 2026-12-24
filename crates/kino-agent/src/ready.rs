//! Login-PATH and environment readiness probes:
//! detects `ffmpeg`, `ffprobe`, `gifski`, `whisper-cli`, `yt-dlp`, `claude`, `codex`, `agy`,
//! bundled macOS Swift helpers (`kino_platform::helpers`), ONNX runtime & local ML models
//! (`kino_ml`), and font availability (`kino_platform::fonts`), with bounded TTL caching and
//! plain-English fix hints.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use kino_ml::embeddings::{ClapModelPaths, SiglipModelPaths};
use kino_ml::onnx::discover_onnx_dylib;
use kino_ml::voice::default_dpdfnet_model_path;
use kino_platform::fonts::{collect_bundled_font_files, default_font_search_dirs};
use kino_platform::helpers::{HelperDiscovery, HelperKind};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::sync::RwLock;

use crate::AgentService;
use crate::providers::ProviderKind;

/// Default cache TTL (60 s).
pub const DEFAULT_READY_TTL_MS: i64 = 60_000;

/// Maximum cached readiness entries kept in memory.
const MAX_CACHE_ENTRIES: usize = 32;

/// Per-command probe timeout (ms).
const TOOL_PROBE_TIMEOUT_MS: u64 = 4_000;

/// Login shell PATH probe timeout (ms).
const LOGIN_SHELL_TIMEOUT_MS: u64 = 5_000;

/// Required FFmpeg video filters checked during readiness probing.
pub const NEEDED_FFMPEG_FILTERS: &[&str] = &["scdet", "signalstats"];

/// Required FFmpeg CLI option checked during readiness probing.
pub const NEEDED_FFMPEG_OPTION: &str = "-fps_mode";

/// Readiness probe status for a single binary or subsystem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolProbe {
    pub name: String,
    pub ok: bool,
    pub installed: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_features: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_hint: Option<String>,
}

/// Readiness probe status for one agent CLI provider (`claude`, `codex`, `agy`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderProbe {
    pub kind: ProviderKind,
    pub label: String,
    pub program: String,
    pub state: String,
    pub found: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub sign_in: String,
    pub install_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_hint: Option<String>,
}

/// Readiness status for one bundled macOS Swift helper binary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperProbe {
    pub name: String,
    pub ok: bool,
    pub path: Option<String>,
    pub current: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_hint: Option<String>,
}

/// Readiness status for ONNX Runtime and local ML models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MlModelsProbe {
    pub onnx_runtime_found: bool,
    pub onnx_runtime_path: Option<String>,
    pub dpdfnet_found: bool,
    pub clap_ready: bool,
    pub siglip_ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_hint: Option<String>,
}

/// Readiness status for bundled dashboard & rendering fonts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FontsProbe {
    pub ok: bool,
    pub search_dirs: Vec<String>,
    pub bundled_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_hint: Option<String>,
}

/// Complete environment readiness report returned by `kino doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadyReport {
    pub platform: String,
    pub checked_at: String,
    pub ok: bool,
    pub ffmpeg: ToolProbe,
    pub ffprobe: ToolProbe,
    pub gifski: ToolProbe,
    pub whisper_cli: ToolProbe,
    pub yt_dlp: ToolProbe,
    pub providers: Vec<ProviderProbe>,
    pub helpers: Vec<HelperProbe>,
    pub ml: MlModelsProbe,
    pub fonts: FontsProbe,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hints: Vec<String>,
}

/// Extract a semantic version like `"7.1.1"` from tool output.
pub fn version_of(text: &str) -> Option<String> {
    let re = Regex::new(r"(\d+\.\d+(?:\.\d+)?)").expect("valid version regex");
    re.captures(text)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().to_string())
}

/// Extract the login shell PATH between kino's sentinel markers.
pub fn parse_login_path_marker(output: &str) -> Option<String> {
    let start_marker = "__KINO_PATH__";
    let end_marker = "__KINO_END__";
    let start = output.find(start_marker)? + start_marker.len();
    let rest = &output[start..];
    let end = rest.find(end_marker)?;
    let path = rest[..end].trim();
    if !path.is_empty() && !path.contains('\n') && path.contains('/') {
        Some(path.to_string())
    } else {
        None
    }
}

/// Inspect `ffmpeg -hide_banner -filters` and `-h long` output for required features.
pub fn missing_ffmpeg_features(filters_out: &str, help_out: &str) -> Vec<String> {
    let mut missing = Vec::new();
    for filter in NEEDED_FFMPEG_FILTERS {
        let pattern = format!(r"(?m)^\s*\S+\s+{filter}\s");
        let found = Regex::new(&pattern)
            .map(|re| re.is_match(filters_out))
            .unwrap_or(false);
        if !found {
            missing.push((*filter).to_string());
        }
    }
    let opt_found = Regex::new(r"(?m)^-fps_mode\b")
        .map(|re| re.is_match(help_out))
        .unwrap_or(false);
    if !opt_found {
        missing.push(NEEDED_FFMPEG_OPTION.to_string());
    }
    missing
}

/// Build the ordered, deduplicated list of directories searched for executables.
pub fn search_folders(env: &HashMap<String, String>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut dirs = Vec::new();
    let mut push_dir = |p: PathBuf| {
        if !p.as_os_str().is_empty() && seen.insert(p.clone()) {
            dirs.push(p);
        }
    };

    for key in ["PATH", "KINO_LOGIN_PATH"] {
        if let Some(list) = env.get(key) {
            for entry in std::env::split_paths(list) {
                push_dir(entry);
            }
        }
    }
    if let Some(home) = env.get("HOME").filter(|h| !h.is_empty()) {
        let home_path = Path::new(home);
        for rel in [
            ".local/bin",
            ".claude/local",
            ".npm-global/bin",
            ".bun/bin",
            ".volta/bin",
        ] {
            push_dir(home_path.join(rel));
        }
    }
    for standard in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        push_dir(PathBuf::from(standard));
    }
    dirs
}

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

/// Find an executable by explicit path override or across `folders`.
pub fn find_executable(
    program: &str,
    explicit_override: Option<&str>,
    folders: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(raw) = explicit_override.map(str::trim).filter(|s| !s.is_empty()) {
        if raw.eq_ignore_ascii_case("none") {
            return None;
        }
        let path = PathBuf::from(raw);
        if path.is_absolute() || raw.contains('/') {
            return is_executable_file(&path).then_some(path);
        }
        return folders
            .iter()
            .map(|dir| dir.join(raw))
            .find(|cand| is_executable_file(cand));
    }
    let direct = PathBuf::from(program);
    if direct.is_absolute() || program.contains('/') {
        return is_executable_file(&direct).then_some(direct);
    }
    folders
        .iter()
        .map(|dir| dir.join(program))
        .find(|cand| is_executable_file(cand))
}

async fn run_probe_command(
    program: &Path,
    args: &[&str],
    env: &HashMap<String, String>,
    timeout_ms: u64,
) -> (Option<i32>, String) {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env_clear()
        .envs(env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_millis(timeout_ms), cmd.output()).await;
    match output {
        Ok(Ok(out)) => {
            let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
            combined.push_str(&String::from_utf8_lossy(&out.stderr));
            (out.status.code(), combined)
        }
        _ => (None, String::new()),
    }
}

/// Ask the user's login shell for its PATH once (handles Finder-launched macOS apps).
pub async fn resolve_login_path(env: &HashMap<String, String>) -> Option<String> {
    if let Some(existing) = env.get("KINO_LOGIN_PATH").filter(|v| !v.is_empty()) {
        return Some(existing.clone());
    }
    let shell = env.get("SHELL")?;
    let shell_path = Path::new(shell);
    if !shell_path.is_absolute() || !is_executable_file(shell_path) {
        return None;
    }
    let (_, out) = run_probe_command(
        shell_path,
        &["-ilc", r#"printf "%s" "__KINO_PATH__${PATH}__KINO_END__""#],
        env,
        LOGIN_SHELL_TIMEOUT_MS,
    )
    .await;
    parse_login_path_marker(&out)
}

#[derive(Debug, Clone)]
struct CachedReport {
    at_ms: i64,
    report: ReadyReport,
}

/// Reusable, TTL-cached environment readiness probe runner.
#[derive(Clone)]
pub struct ReadyProbe {
    data_dir: PathBuf,
    workspace_root: Option<PathBuf>,
    ttl_ms: i64,
    probe_login_shell: bool,
    env_override: Option<HashMap<String, String>>,
    cache: Arc<RwLock<BTreeMap<String, CachedReport>>>,
    login_path_cache: Arc<RwLock<Option<Option<String>>>>,
}

impl ReadyProbe {
    /// Create a probe bound to `data_dir` and an optional repository/workspace root.
    pub fn new(data_dir: impl Into<PathBuf>, workspace_root: Option<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            workspace_root,
            ttl_ms: DEFAULT_READY_TTL_MS,
            probe_login_shell: true,
            env_override: None,
            cache: Arc::new(RwLock::new(BTreeMap::new())),
            login_path_cache: Arc::new(RwLock::new(None)),
        }
    }

    /// Override cache TTL in milliseconds.
    pub fn with_ttl_ms(mut self, ttl_ms: i64) -> Self {
        self.ttl_ms = ttl_ms.max(0);
        self
    }

    /// Override environment variables (useful for deterministic tests).
    pub fn with_env(mut self, env: HashMap<String, String>) -> Self {
        self.env_override = Some(env);
        self
    }

    /// Enable or disable login-shell PATH resolution.
    pub fn with_login_shell_probe(mut self, enabled: bool) -> Self {
        self.probe_login_shell = enabled;
        self
    }

    /// Return a cached or freshly computed readiness report.
    pub async fn probe(&self, fresh: bool) -> ReadyReport {
        self.probe_at(fresh, Utc::now().timestamp_millis()).await
    }

    /// Deterministic clock entry point for tests and cache TTL verification.
    pub async fn probe_at(&self, fresh: bool, now_ms: i64) -> ReadyReport {
        let cache_key = "full".to_string();
        if !fresh {
            let guard = self.cache.read().await;
            if let Some(entry) = guard.get(&cache_key)
                && now_ms.saturating_sub(entry.at_ms) < self.ttl_ms
            {
                return entry.report.clone();
            }
        }

        let report = self.compute_report().await;
        let mut guard = self.cache.write().await;
        guard.insert(
            cache_key,
            CachedReport {
                at_ms: now_ms,
                report: report.clone(),
            },
        );
        while guard.len() > MAX_CACHE_ENTRIES {
            if let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, v)| v.at_ms)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest);
            } else {
                break;
            }
        }
        report
    }

    /// The environment with PATH widened to every folder kino searches: the login shell's PATH
    /// (asked once, so a Finder-opened app still finds `~/.local/bin/claude`) and common tool homes.
    pub async fn effective_env(&self) -> HashMap<String, String> {
        let mut env = self
            .env_override
            .clone()
            .unwrap_or_else(|| std::env::vars().collect());
        if self.probe_login_shell && !env.contains_key("KINO_LOGIN_PATH") {
            let cached = { self.login_path_cache.read().await.clone() };
            let resolved = match cached {
                Some(val) => val,
                None => {
                    let found = resolve_login_path(&env).await;
                    *self.login_path_cache.write().await = Some(found.clone());
                    found
                }
            };
            if let Some(lp) = resolved {
                env.insert("KINO_LOGIN_PATH".to_string(), lp);
            }
        }
        let combined = std::env::join_paths(search_folders(&env))
            .ok()
            .and_then(|s| s.into_string().ok());
        if let Some(joined) = combined {
            env.insert("PATH".to_string(), joined);
        }
        env
    }

    async fn compute_report(&self) -> ReadyReport {
        let env = self.effective_env().await;
        let folders = search_folders(&env);

        let ffmpeg_override = env
            .get("KINO_FFMPEG")
            .or_else(|| env.get("OPEN_MOTION_FFMPEG"))
            .map(String::as_str);
        let ffprobe_override = env
            .get("KINO_FFPROBE")
            .or_else(|| env.get("OPEN_MOTION_FFPROBE"))
            .map(String::as_str);
        let gifski_override = env.get("KINO_GIFSKI").map(String::as_str);
        let whisper_override = env.get("KINO_WHISPER_CLI").map(String::as_str);
        let ytdlp_override = env.get("KINO_YTDLP").map(String::as_str);

        let ffprobe_hint = install_hint("Install FFmpeg (includes ffprobe)", "ffmpeg");
        let gifski_hint = install_hint("Install Gifski for high-quality GIF exports", "gifski");
        let yt_dlp_hint = install_hint("Install yt-dlp for sound and reference lookups", "yt-dlp");
        let (ffmpeg, ffprobe, gifski, whisper_cli, yt_dlp) = tokio::join!(
            probe_ffmpeg(ffmpeg_override, &folders, &env),
            probe_simple_tool(
                "ffprobe",
                ffprobe_override,
                &["-version"],
                &folders,
                &env,
                &ffprobe_hint,
            ),
            probe_simple_tool(
                "gifski",
                gifski_override,
                &["--version"],
                &folders,
                &env,
                &gifski_hint,
            ),
            probe_whisper_cli(whisper_override, &folders, &env),
            probe_simple_tool(
                "yt-dlp",
                ytdlp_override,
                &["--version"],
                &folders,
                &env,
                &yt_dlp_hint,
            ),
        );

        let mut providers = Vec::with_capacity(ProviderKind::ALL.len());
        for kind in ProviderKind::ALL {
            providers.push(probe_provider(kind, &folders, &env).await);
        }

        let helpers = probe_swift_helpers(self.workspace_root.clone(), &env);
        let ml = probe_ml_models(&self.data_dir, self.workspace_root.as_deref());
        let fonts = probe_fonts(self.workspace_root.as_deref());

        let mut hints = Vec::new();
        for tool in [&ffmpeg, &ffprobe, &gifski, &whisper_cli, &yt_dlp] {
            if !tool.ok
                && let Some(hint) = &tool.fix_hint
            {
                hints.push(hint.clone());
            }
        }
        if !providers.iter().any(|p| p.found) {
            hints.push(
                "Install at least one coding agent CLI (Claude Code, Codex, or Antigravity) to run in-app chats."
                    .to_string(),
            );
        }
        if let Some(hint) = &ml.fix_hint {
            hints.push(hint.clone());
        }
        if let Some(hint) = &fonts.fix_hint {
            hints.push(hint.clone());
        }

        let core_ok = ffmpeg.ok && ffprobe.ok;
        let platform = env
            .get("KINO_PLATFORM")
            .cloned()
            .unwrap_or_else(|| std::env::consts::OS.to_string());

        ReadyReport {
            platform,
            checked_at: Utc::now().to_rfc3339(),
            ok: core_ok,
            ffmpeg,
            ffprobe,
            gifski,
            whisper_cli,
            yt_dlp,
            providers,
            helpers,
            ml,
            fonts,
            hints,
        }
    }
}

async fn probe_ffmpeg(
    override_val: Option<&str>,
    folders: &[PathBuf],
    env: &HashMap<String, String>,
) -> ToolProbe {
    let Some(path) = find_executable("ffmpeg", override_val, folders) else {
        return ToolProbe {
            name: "ffmpeg".to_string(),
            ok: false,
            installed: false,
            path: None,
            version: None,
            missing_features: Vec::new(),
            reason: Some("FFmpeg was not found.".to_string()),
            fix_hint: Some(install_hint("Install FFmpeg 5.1+", "ffmpeg")),
        };
    };
    let (code, ver_out) = run_probe_command(&path, &["-version"], env, TOOL_PROBE_TIMEOUT_MS).await;
    if code != Some(0) {
        return ToolProbe {
            name: "ffmpeg".to_string(),
            ok: false,
            installed: false,
            path: Some(path.to_string_lossy().into_owned()),
            version: None,
            missing_features: Vec::new(),
            reason: Some("FFmpeg could not run.".to_string()),
            fix_hint: Some(install_hint("Reinstall FFmpeg 5.1+", "ffmpeg")),
        };
    }
    let version = Regex::new(r"(?m)^ffmpeg version (\S+)")
        .ok()
        .and_then(|re| re.captures(&ver_out))
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .or_else(|| version_of(&ver_out));

    let ((f_code, f_out), (h_code, h_out)) = tokio::join!(
        run_probe_command(
            &path,
            &["-hide_banner", "-filters"],
            env,
            TOOL_PROBE_TIMEOUT_MS
        ),
        run_probe_command(
            &path,
            &["-hide_banner", "-h", "long"],
            env,
            TOOL_PROBE_TIMEOUT_MS
        ),
    );
    if f_code == Some(0) && h_code == Some(0) {
        let missing = missing_ffmpeg_features(&f_out, &h_out);
        if !missing.is_empty() {
            let ver_label = version
                .as_deref()
                .map(|v| format!(" {v}"))
                .unwrap_or_default();
            return ToolProbe {
                name: "ffmpeg".to_string(),
                ok: false,
                installed: true,
                path: Some(path.to_string_lossy().into_owned()),
                version,
                reason: Some(format!(
                    "FFmpeg{ver_label} is missing {} (needs FFmpeg 5.1+).",
                    missing.join(", ")
                )),
                missing_features: missing,
                fix_hint: Some(
                    "Upgrade FFmpeg to 5.1 or newer with: brew upgrade ffmpeg".to_string(),
                ),
            };
        }
    }

    ToolProbe {
        name: "ffmpeg".to_string(),
        ok: true,
        installed: true,
        path: Some(path.to_string_lossy().into_owned()),
        version,
        missing_features: Vec::new(),
        reason: None,
        fix_hint: None,
    }
}

async fn probe_simple_tool(
    name: &str,
    override_val: Option<&str>,
    args: &[&str],
    folders: &[PathBuf],
    env: &HashMap<String, String>,
    fix_hint: &str,
) -> ToolProbe {
    let Some(path) = find_executable(name, override_val, folders) else {
        return ToolProbe {
            name: name.to_string(),
            ok: false,
            installed: false,
            path: None,
            version: None,
            missing_features: Vec::new(),
            reason: Some(format!("{name} was not found.")),
            fix_hint: Some(fix_hint.to_string()),
        };
    };
    let (code, out) = run_probe_command(&path, args, env, TOOL_PROBE_TIMEOUT_MS).await;
    let ok = code == Some(0);
    ToolProbe {
        name: name.to_string(),
        ok,
        installed: ok,
        path: Some(path.to_string_lossy().into_owned()),
        version: if ok { version_of(&out) } else { None },
        missing_features: Vec::new(),
        reason: if ok {
            None
        } else {
            Some(format!("{name} exited with an error."))
        },
        fix_hint: if ok { None } else { Some(fix_hint.to_string()) },
    }
}

async fn probe_whisper_cli(
    override_val: Option<&str>,
    folders: &[PathBuf],
    env: &HashMap<String, String>,
) -> ToolProbe {
    let fix = &install_hint(
        "Install whisper-cli for local speech transcription",
        "whisper-cpp",
    );
    let Some(path) = find_executable("whisper-cli", override_val, folders) else {
        return ToolProbe {
            name: "whisper-cli".to_string(),
            ok: false,
            installed: false,
            path: None,
            version: None,
            missing_features: Vec::new(),
            reason: Some("whisper-cli was not found.".to_string()),
            fix_hint: Some(fix.to_string()),
        };
    };
    let (code, out) = run_probe_command(&path, &["--help"], env, TOOL_PROBE_TIMEOUT_MS).await;
    let ok = code == Some(0) || out.to_ascii_lowercase().contains("usage");
    ToolProbe {
        name: "whisper-cli".to_string(),
        ok,
        installed: ok,
        path: Some(path.to_string_lossy().into_owned()),
        version: version_of(&out),
        missing_features: Vec::new(),
        reason: if ok {
            None
        } else {
            Some("whisper-cli could not run.".to_string())
        },
        fix_hint: if ok { None } else { Some(fix.to_string()) },
    }
}

async fn probe_provider(
    kind: ProviderKind,
    folders: &[PathBuf],
    env: &HashMap<String, String>,
) -> ProviderProbe {
    let override_val = env.get(kind.env_var()).map(String::as_str);
    let Some(path) = find_executable(kind.program(), override_val, folders) else {
        return ProviderProbe {
            kind,
            label: kind.label().to_string(),
            program: kind.program().to_string(),
            state: "missing".to_string(),
            found: false,
            path: None,
            version: None,
            sign_in: kind.sign_in_command().to_string(),
            install_url: kind.install_url().to_string(),
            fix_hint: Some(format!(
                "Install {} from {} and run `{}` to sign in.",
                kind.label(),
                kind.install_url(),
                kind.sign_in_command()
            )),
        };
    };
    let (code, out) = run_probe_command(&path, &["--version"], env, TOOL_PROBE_TIMEOUT_MS).await;
    let version = if code == Some(0) {
        version_of(&out)
    } else {
        None
    };
    ProviderProbe {
        kind,
        label: kind.label().to_string(),
        program: kind.program().to_string(),
        state: if code == Some(0) {
            "installed".to_string()
        } else {
            "unknown".to_string()
        },
        found: true,
        path: Some(path.to_string_lossy().into_owned()),
        version,
        sign_in: kind.sign_in_command().to_string(),
        install_url: kind.install_url().to_string(),
        fix_hint: None,
    }
}

fn probe_swift_helpers(
    workspace_root: Option<PathBuf>,
    env: &HashMap<String, String>,
) -> Vec<HelperProbe> {
    let mut discovery = HelperDiscovery::for_current_process(workspace_root);
    for kind in HelperKind::ALL {
        if let Some(val) = env.get(kind.env_var()) {
            discovery
                .env_overrides
                .insert(kind.env_var().to_string(), val.clone());
        }
    }
    HelperKind::ALL
        .iter()
        .map(|&kind| {
            let name = kind.binary_name().to_string();
            match discovery.resolve(kind) {
                Some(path) => {
                    let current = HelperDiscovery::check_binary_hash(&path, None)
                        .map(|s| s.is_current())
                        .unwrap_or(true);
                    HelperProbe {
                        name: name.clone(),
                        ok: true,
                        path: Some(path.to_string_lossy().into_owned()),
                        current,
                        fix_hint: if current {
                            None
                        } else {
                            Some(format!("Rebuild helper `{name}` to match the current source hash."))
                        },
                    }
                }
                None => HelperProbe {
                    name: name.clone(),
                    ok: false,
                    path: None,
                    current: false,
                    fix_hint: Some(if cfg!(target_os = "macos") {
                        format!(
                            "Optional macOS helper `{name}` is not built yet; set {} or bundle it in Contents/Resources/bin.",
                            kind.env_var()
                        )
                    } else {
                        format!("`{name}` is not on this system yet.")
                    }),
                },
            }
        })
        .collect()
}

/// Opens the library that runs the local AI models, for `kino doctor`: where it is, None when it is
/// not here yet, or why it does not open.
pub fn open_local_ai(data_dir: &Path) -> Result<Option<PathBuf>, String> {
    kino_ml::onnx::use_data_dir(data_dir);
    kino_ml::onnx::open_library(data_dir)
}

fn probe_ml_models(data_dir: &Path, workspace_root: Option<&Path>) -> MlModelsProbe {
    let mut extra_roots = vec![data_dir.to_path_buf()];
    if let Some(root) = workspace_root {
        extra_roots.push(root.to_path_buf());
    }
    let dylib = discover_onnx_dylib(&extra_roots);
    let model_root = data_dir.join("models");
    let dpdfnet = default_dpdfnet_model_path(Some(&model_root));
    let clap_hf = ClapModelPaths::from_dir(&model_root.join("hf/Xenova/clap-htsat-unfused"));
    let clap_flat = ClapModelPaths::from_dir(&model_root);
    let clap_ready = (clap_hf.audio_model.is_file() && clap_hf.text_model.is_file())
        || (clap_flat.audio_model.is_file() && clap_flat.text_model.is_file());
    let siglip_hf =
        SiglipModelPaths::from_dir(&model_root.join("hf/Xenova/siglip-base-patch16-224"));
    let siglip_flat = SiglipModelPaths::from_dir(&model_root);
    let siglip_ready = (siglip_hf.vision_model.is_file() && siglip_hf.text_model.is_file())
        || (siglip_flat.vision_model.is_file() && siglip_flat.text_model.is_file());
    let fix_hint = dylib.is_none().then(|| {
        let what = "ONNX Runtime, which runs the local sound and picture models, is not here";
        match kino_ml::onnx::ONNX_RUNTIME {
            Some(_) => format!("{what} yet. kino fetches it (37 MB) with the first make_sound or search of a film by words."),
            None => format!("{what}, and there is no ready-made one for this computer. Set ORT_DYLIB_PATH to one you built."),
        }
    });

    MlModelsProbe {
        onnx_runtime_found: dylib.is_some(),
        onnx_runtime_path: dylib.map(|p| p.to_string_lossy().into_owned()),
        dpdfnet_found: dpdfnet.is_some(),
        clap_ready,
        siglip_ready,
        fix_hint,
    }
}

fn probe_fonts(workspace_root: Option<&Path>) -> FontsProbe {
    let dirs = default_font_search_dirs(workspace_root);
    let (loaded, _skipped) = collect_bundled_font_files(&dirs);
    let bundled_count = loaded.len();
    let ok = bundled_count > 0 || !dirs.is_empty();
    let fix_hint = if bundled_count == 0 {
        Some("No bundled dashboard fonts (.ttf/.otf) were found; system fallback fonts will be used.".to_string())
    } else {
        None
    };
    FontsProbe {
        ok,
        search_dirs: dirs
            .into_iter()
            .map(|d| d.to_string_lossy().into_owned())
            .collect(),
        bundled_count,
        fix_hint,
    }
}

/// Convenience helper probing the environment for an `AgentService`.
pub async fn probe_environment(svc: &AgentService, fresh: bool) -> ReadyReport {
    let probe = ReadyProbe::new(
        svc.config().data_dir.clone(),
        svc.config().repo_root.clone(),
    );
    probe.probe(fresh).await
}

/// How to install a missing tool: with Homebrew on a Mac, else with the system's own installer.
fn install_hint(what: &str, package: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("{what} with: brew install {package}")
    } else {
        format!("{what}: install {package} with your package manager.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_stub_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write stub script");
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod stub script");
        path
    }

    #[test]
    fn parses_versions_login_path_and_ffmpeg_features() {
        assert_eq!(
            version_of("2.1.337 (Claude Code)").as_deref(),
            Some("2.1.337")
        );
        assert_eq!(version_of("codex-cli 0.169.0").as_deref(), Some("0.169.0"));
        assert_eq!(
            parse_login_path_marker(
                "banner\n__KINO_PATH__/opt/homebrew/bin:/usr/bin__KINO_END__\n"
            )
            .as_deref(),
            Some("/opt/homebrew/bin:/usr/bin")
        );
        let filters =
            " ... scdet V->V Detect video scene change\n ... signalstats V->V Generate stats\n";
        let help = "-fps_mode[:stream_specifier] parameter\n";
        assert!(missing_ffmpeg_features(filters, help).is_empty());
        assert_eq!(
            missing_ffmpeg_features(" ... scdet V->V\n", ""),
            vec!["signalstats".to_string(), "-fps_mode".to_string()]
        );
    }

    #[tokio::test]
    async fn ready_probe_detects_stub_tools_helpers_and_caches_with_ttl() {
        let dir = std::env::temp_dir().join(format!("kino-ready-test-{}", uuid::Uuid::new_v4()));
        let bin_dir = dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();

        let ffmpeg = write_stub_script(
            &bin_dir,
            "ffmpeg",
            r#"case "$1" in
  -version) echo "ffmpeg version 7.1.1" ;;
  -hide_banner)
    if [ "$2" = "-filters" ]; then
      echo " ... scdet V->V"
      echo " ... signalstats V->V"
    else
      echo "-fps_mode parameter"
    fi
    ;;
esac"#,
        );
        let ffprobe = write_stub_script(&bin_dir, "ffprobe", r#"echo "ffprobe version 7.1.1""#);
        let gifski = write_stub_script(&bin_dir, "gifski", r#"echo "gifski 1.34.0""#);
        let whisper = write_stub_script(
            &bin_dir,
            "whisper-cli",
            r#"echo "usage: whisper-cli 1.7.2""#,
        );
        let ytdlp = write_stub_script(&bin_dir, "yt-dlp", r#"echo "2025.03.10""#);
        let claude = write_stub_script(&bin_dir, "claude", r#"echo "2.1.337 (Claude Code)""#);
        let helper = write_stub_script(&bin_dir, "kino-recorder", r#"echo "1""#);

        let mut env = HashMap::new();
        env.insert("PATH".to_string(), bin_dir.to_string_lossy().into_owned());
        env.insert(
            "KINO_FFMPEG".to_string(),
            ffmpeg.to_string_lossy().into_owned(),
        );
        env.insert(
            "KINO_FFPROBE".to_string(),
            ffprobe.to_string_lossy().into_owned(),
        );
        env.insert(
            "KINO_GIFSKI".to_string(),
            gifski.to_string_lossy().into_owned(),
        );
        env.insert(
            "KINO_WHISPER_CLI".to_string(),
            whisper.to_string_lossy().into_owned(),
        );
        env.insert(
            "KINO_YTDLP".to_string(),
            ytdlp.to_string_lossy().into_owned(),
        );
        env.insert(
            "KINO_CLAUDE".to_string(),
            claude.to_string_lossy().into_owned(),
        );
        env.insert("KINO_CODEX".to_string(), "none".to_string());
        env.insert("KINO_AGY".to_string(), "none".to_string());
        env.insert(
            "KINO_RECORDER_HELPER".to_string(),
            helper.to_string_lossy().into_owned(),
        );

        let probe = ReadyProbe::new(&dir, Some(dir.clone()))
            .with_env(env)
            .with_login_shell_probe(false)
            .with_ttl_ms(60_000);

        let r1 = probe.probe_at(false, 10_000).await;
        assert!(r1.ok);
        assert_eq!(r1.ffmpeg.version.as_deref(), Some("7.1.1"));
        assert!(r1.ffprobe.ok);
        assert!(r1.gifski.ok);
        assert!(r1.whisper_cli.ok);
        assert!(r1.yt_dlp.ok);
        assert!(
            r1.providers
                .iter()
                .any(|p| p.kind == ProviderKind::ClaudeCode && p.found)
        );
        assert!(
            r1.providers
                .iter()
                .any(|p| p.kind == ProviderKind::Codex && !p.found)
        );
        assert!(r1.helpers.iter().any(|h| h.name == "kino-recorder" && h.ok));

        // Cached within TTL returns identical timestamp
        let r2 = probe.probe_at(false, 20_000).await;
        assert_eq!(r1.checked_at, r2.checked_at);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
