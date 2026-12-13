//! `kino doctor`: checks prerequisites, media tools, macOS Swift helpers, data-dir permissions,
//! `runtime.json` liveness, and configured agent clients, printing a crisp pass/warn/fail table
//! with plain-English fix commands.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use kino_platform::{HelperDiscovery, HelperKind};
use kino_store::read_runtime_file;
use serde::{Deserialize, Serialize};

use crate::setup::{is_kino_skill_dir, SingleClient};

const MIN_NODE_MAJOR: u64 = 22;

/// Result level for a single doctor check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
}

impl CheckStatus {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
        }
    }
}

/// One row in the `kino doctor` diagnostic report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckItem {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

/// Complete structured report produced by `run_doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoctorReport {
    pub ok: bool,
    pub checks: Vec<CheckItem>,
}

/// Injectable environment configuration for `run_doctor` (enables fast, isolated testing).
#[derive(Debug, Clone)]
pub struct DoctorConfig {
    pub home: PathBuf,
    pub data_dir: PathBuf,
    pub runtime_file: PathBuf,
    pub workspace_root: Option<PathBuf>,
    pub path_override: Option<String>,
    pub ffmpeg_cmd: String,
    pub ffprobe_cmd: String,
    pub gifski_cmd: String,
    pub whisper_cmd: String,
    pub node_cmd: String,
    pub rustc_cmd: String,
}

impl DoctorConfig {
    pub fn from_env(data_dir: PathBuf, runtime_file: PathBuf) -> Self {
        let home = std::env::var("HOME")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let ffmpeg_cmd = std::env::var("KINO_FFMPEG")
            .or_else(|_| std::env::var("OPEN_MOTION_FFMPEG"))
            .unwrap_or_else(|_| "ffmpeg".to_string());
        let ffprobe_cmd = std::env::var("KINO_FFPROBE")
            .or_else(|_| std::env::var("OPEN_MOTION_FFPROBE"))
            .unwrap_or_else(|_| "ffprobe".to_string());
        let gifski_cmd = std::env::var("KINO_GIFSKI").unwrap_or_else(|_| "gifski".to_string());
        let whisper_cmd =
            std::env::var("KINO_WHISPER").unwrap_or_else(|_| "whisper-cli".to_string());
        let workspace_root = std::env::current_dir().ok();

        Self {
            home,
            data_dir,
            runtime_file,
            workspace_root,
            path_override: None,
            ffmpeg_cmd,
            ffprobe_cmd,
            gifski_cmd,
            whisper_cmd,
            node_cmd: "node".to_string(),
            rustc_cmd: "rustc".to_string(),
        }
    }
}

struct CmdOutput {
    ok: bool,
    found: bool,
    combined: String,
}

fn run_cmd(program: &str, args: &[&str], path_override: Option<&str>) -> CmdOutput {
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(p) = path_override {
        cmd.env("PATH", p);
    }
    match cmd.output() {
        Ok(out) => {
            let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
            let err = String::from_utf8_lossy(&out.stderr);
            if !err.is_empty() {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&err);
            }
            CmdOutput {
                ok: out.status.success(),
                found: true,
                combined,
            }
        }
        Err(_) => CmdOutput {
            ok: false,
            found: false,
            combined: String::new(),
        },
    }
}

/// Extracts the first `X.Y` or `X.Y.Z` version number from command output.
pub fn extract_version(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'.' {
                i += 1;
                let minor_start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i > minor_start {
                    if i < bytes.len() && bytes[i] == b'.' {
                        let dot = i;
                        i += 1;
                        let patch_start = i;
                        while i < bytes.len() && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                        if i == patch_start {
                            i = dot;
                        }
                    }
                    return Some(text[start..i].to_string());
                }
            }
        } else {
            i += 1;
        }
    }
    None
}

fn check_rust(cfg: &DoctorConfig) -> CheckItem {
    let kino_ver = env!("CARGO_PKG_VERSION");
    let rustc = run_cmd(&cfg.rustc_cmd, &["--version"], cfg.path_override.as_deref());
    let detail = if rustc.ok {
        match extract_version(&rustc.combined) {
            Some(ver) => format!("kino {kino_ver} (rustc {ver})"),
            None => format!("kino {kino_ver}"),
        }
    } else {
        format!("kino {kino_ver} (standalone binary)")
    };
    CheckItem {
        name: "Rust / kino".to_string(),
        status: CheckStatus::Pass,
        detail,
        fix: None,
    }
}

fn check_node(cfg: &DoctorConfig) -> CheckItem {
    let res = run_cmd(&cfg.node_cmd, &["--version"], cfg.path_override.as_deref());
    if !res.found || !res.ok {
        return CheckItem {
            name: "Node.js".to_string(),
            status: CheckStatus::Warn,
            detail: "not installed (optional for Rust CLI)".to_string(),
            fix: Some("brew install node".to_string()),
        };
    }
    let ver = extract_version(&res.combined).unwrap_or_else(|| res.combined.trim().to_string());
    let major: u64 = ver
        .split('.')
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if major >= MIN_NODE_MAJOR {
        CheckItem {
            name: "Node.js".to_string(),
            status: CheckStatus::Pass,
            detail: format!("v{ver}"),
            fix: None,
        }
    } else {
        CheckItem {
            name: "Node.js".to_string(),
            status: CheckStatus::Warn,
            detail: format!("v{ver} (legacy Node tooling expects {MIN_NODE_MAJOR}+)"),
            fix: Some("brew upgrade node".to_string()),
        }
    }
}

fn check_ffmpeg(cfg: &DoctorConfig) -> CheckItem {
    let path_env = cfg.path_override.as_deref();
    let about = run_cmd(&cfg.ffmpeg_cmd, &["-version"], path_env);
    if !about.found || !about.ok {
        return CheckItem {
            name: "FFmpeg".to_string(),
            status: CheckStatus::Fail,
            detail: "missing (required for video import and export)".to_string(),
            fix: Some(if cfg!(target_os = "macos") {
                "brew install ffmpeg".to_string()
            } else {
                "install FFmpeg 5.1+".to_string()
            }),
        };
    }

    let version = about
        .combined
        .lines()
        .find_map(|line| line.strip_prefix("ffmpeg version "))
        .and_then(|rest| rest.split_whitespace().next())
        .map(str::to_string)
        .or_else(|| extract_version(&about.combined))
        .unwrap_or_else(|| "installed".to_string());

    let filters = run_cmd(&cfg.ffmpeg_cmd, &["-hide_banner", "-filters"], path_env);
    let help = run_cmd(&cfg.ffmpeg_cmd, &["-hide_banner", "-h", "long"], path_env);

    if filters.ok && help.ok {
        let mut missing = Vec::new();
        for needed in ["scdet", "signalstats"] {
            let has_filter = filters
                .combined
                .lines()
                .any(|line| line.split_whitespace().nth(1) == Some(needed));
            if !has_filter {
                missing.push(needed);
            }
        }
        let has_fps_mode = help
            .combined
            .lines()
            .any(|line| line.trim_start().starts_with("-fps_mode"));
        if !has_fps_mode {
            missing.push("-fps_mode");
        }
        if !missing.is_empty() {
            return CheckItem {
                name: "FFmpeg".to_string(),
                status: CheckStatus::Fail,
                detail: format!(
                    "{version} is missing {} (needs FFmpeg 5.1+)",
                    missing.join(", ")
                ),
                fix: Some(if cfg!(target_os = "macos") {
                    "brew upgrade ffmpeg".to_string()
                } else {
                    "upgrade to FFmpeg 5.1+".to_string()
                }),
            };
        }
    }

    CheckItem {
        name: "FFmpeg".to_string(),
        status: CheckStatus::Pass,
        detail: version,
        fix: None,
    }
}

fn check_ffprobe(cfg: &DoctorConfig) -> CheckItem {
    let res = run_cmd(
        &cfg.ffprobe_cmd,
        &["-version"],
        cfg.path_override.as_deref(),
    );
    if !res.found || !res.ok {
        return CheckItem {
            name: "ffprobe".to_string(),
            status: CheckStatus::Fail,
            detail: "missing (included with FFmpeg)".to_string(),
            fix: Some(if cfg!(target_os = "macos") {
                "brew install ffmpeg".to_string()
            } else {
                "install FFmpeg 5.1+".to_string()
            }),
        };
    }
    let ver = extract_version(&res.combined).unwrap_or_else(|| "installed".to_string());
    CheckItem {
        name: "ffprobe".to_string(),
        status: CheckStatus::Pass,
        detail: ver,
        fix: None,
    }
}

fn check_gifski(cfg: &DoctorConfig) -> CheckItem {
    let res = run_cmd(
        &cfg.gifski_cmd,
        &["--version"],
        cfg.path_override.as_deref(),
    );
    if !res.found || !res.ok {
        return CheckItem {
            name: "Gifski".to_string(),
            status: CheckStatus::Warn,
            detail: "not installed (optional, for high-quality GIF export)".to_string(),
            fix: Some(if cfg!(target_os = "macos") {
                "brew install gifski".to_string()
            } else {
                "install gifski".to_string()
            }),
        };
    }
    let ver = extract_version(&res.combined).unwrap_or_else(|| "installed".to_string());
    CheckItem {
        name: "Gifski".to_string(),
        status: CheckStatus::Pass,
        detail: ver,
        fix: None,
    }
}

fn check_whisper(cfg: &DoctorConfig) -> CheckItem {
    let res = run_cmd(&cfg.whisper_cmd, &["--help"], cfg.path_override.as_deref());
    if !res.found {
        return CheckItem {
            name: "whisper-cli".to_string(),
            status: CheckStatus::Warn,
            detail: "not installed (optional, for local caption transcription)".to_string(),
            fix: Some(if cfg!(target_os = "macos") {
                "brew install whisper-cpp".to_string()
            } else {
                "install whisper.cpp (whisper-cli)".to_string()
            }),
        };
    }
    let ver = extract_version(&res.combined).unwrap_or_else(|| "installed".to_string());
    CheckItem {
        name: "whisper-cli".to_string(),
        status: CheckStatus::Pass,
        detail: ver,
        fix: None,
    }
}

fn check_swift_helpers(cfg: &DoctorConfig) -> CheckItem {
    if !cfg!(target_os = "macos") {
        return CheckItem {
            name: "Swift helpers".to_string(),
            status: CheckStatus::Pass,
            detail: "not required on this platform".to_string(),
            fix: None,
        };
    }
    let discovery = HelperDiscovery::for_current_process(cfg.workspace_root.clone());
    let mut found = Vec::new();
    let mut missing = Vec::new();
    for kind in HelperKind::ALL {
        if discovery.resolve(kind).is_some() {
            found.push(kind.binary_name());
        } else {
            missing.push(kind.binary_name());
        }
    }
    if missing.is_empty() {
        CheckItem {
            name: "Swift helpers".to_string(),
            status: CheckStatus::Pass,
            detail: format!("all {} helpers ready ({})", found.len(), found.join(", ")),
            fix: None,
        }
    } else {
        CheckItem {
            name: "Swift helpers".to_string(),
            status: CheckStatus::Warn,
            detail: format!(
                "{}/{} found (missing: {})",
                found.len(),
                HelperKind::ALL.len(),
                missing.join(", ")
            ),
            fix: Some(
                "open the kino Mac app or build local helpers into .local/macos-tools/helpers"
                    .to_string(),
            ),
        }
    }
}

fn check_data_dir(cfg: &DoctorConfig) -> CheckItem {
    let dir = &cfg.data_dir;
    if dir.exists() {
        if !dir.is_dir() {
            return CheckItem {
                name: "Data directory".to_string(),
                status: CheckStatus::Fail,
                detail: format!("{} exists but is not a directory", dir.display()),
                fix: Some(format!("remove or rename {}", dir.display())),
            };
        }
        // Probe writability with a private temporary file that is immediately deleted.
        let probe = dir.join(format!(".kino-doctor-probe-{}", std::process::id()));
        match fs::write(&probe, b"ok") {
            Ok(()) => {
                let _ = fs::remove_file(&probe);
                CheckItem {
                    name: "Data directory".to_string(),
                    status: CheckStatus::Pass,
                    detail: format!("{} (writable)", dir.display()),
                    fix: None,
                }
            }
            Err(err) => CheckItem {
                name: "Data directory".to_string(),
                status: CheckStatus::Fail,
                detail: format!("{} is not writable ({err})", dir.display()),
                fix: Some(format!("chmod u+rwx {}", dir.display())),
            },
        }
    } else {
        // Walk up to nearest existing parent to check whether kino can create the directory.
        let mut parent = dir.parent();
        while let Some(p) = parent {
            if p.exists() {
                if p.is_dir() {
                    let meta = fs::metadata(p);
                    if meta.map(|m| !m.permissions().readonly()).unwrap_or(false) {
                        return CheckItem {
                            name: "Data directory".to_string(),
                            status: CheckStatus::Pass,
                            detail: format!("{} (will be created on first run)", dir.display()),
                            fix: None,
                        };
                    }
                }
                break;
            }
            parent = p.parent();
        }
        CheckItem {
            name: "Data directory".to_string(),
            status: CheckStatus::Fail,
            detail: format!("cannot create {}", dir.display()),
            fix: Some(format!("mkdir -p {}", dir.display())),
        }
    }
}

#[cfg(unix)]
fn pid_is_alive(pid: u32) -> bool {
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn pid_is_alive(_pid: u32) -> bool {
    true
}

fn check_runtime_file(cfg: &DoctorConfig) -> CheckItem {
    let path = &cfg.runtime_file;
    if let Some(info) = read_runtime_file(path) {
        if let Some(pid) = info.pid
            && !pid_is_alive(pid)
        {
            return CheckItem {
                name: "runtime.json".to_string(),
                status: CheckStatus::Warn,
                detail: format!(
                    "stale entry at {} (pid {pid} is not running)",
                    path.display()
                ),
                fix: Some("start kino with: kino serve".to_string()),
            };
        }
        return CheckItem {
            name: "runtime.json".to_string(),
            status: CheckStatus::Pass,
            detail: format!("active server at {} ({})", info.origin, path.display()),
            fix: None,
        };
    }

    if path.exists() {
        CheckItem {
            name: "runtime.json".to_string(),
            status: CheckStatus::Warn,
            detail: format!(
                "{} exists but failed validation (permissions or JSON)",
                path.display()
            ),
            fix: Some(format!(
                "chmod 600 {} or restart kino serve",
                path.display()
            )),
        }
    } else {
        CheckItem {
            name: "runtime.json".to_string(),
            status: CheckStatus::Warn,
            detail: "no live server registered (standalone CLI still works)".to_string(),
            fix: Some("kino serve (or open the kino app)".to_string()),
        }
    }
}

fn client_has_kino_mcp(client: SingleClient, home: &Path) -> bool {
    let path = client.mcp_config_path(home);
    let Ok(text) = fs::read_to_string(&path) else {
        return false;
    };
    match client {
        SingleClient::Claude | SingleClient::Agy => {
            serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| {
                    v.get("mcpServers")
                        .and_then(|s| s.as_object())
                        .map(|m| m.contains_key("kino"))
                })
                .unwrap_or(false)
        }
        SingleClient::Codex => text
            .lines()
            .any(|line| line.trim() == "[mcp_servers.kino]"),
    }
}

fn check_configured_clients(cfg: &DoctorConfig) -> CheckItem {
    let mut configured = Vec::new();
    for client in [SingleClient::Claude, SingleClient::Codex, SingleClient::Agy] {
        let has_mcp = client_has_kino_mcp(client, &cfg.home);
        let has_skill = is_kino_skill_dir(&client.skill_dir_path(&cfg.home));
        match (has_mcp, has_skill) {
            (true, true) => configured.push(format!("{} (MCP + skill)", client.label())),
            (true, false) => configured.push(format!("{} (MCP)", client.label())),
            (false, true) => configured.push(format!("{} (skill only)", client.label())),
            (false, false) => {}
        }
    }

    if configured.is_empty() {
        CheckItem {
            name: "Agent clients".to_string(),
            status: CheckStatus::Warn,
            detail: "no Claude Code, Codex, or Antigravity kino config found".to_string(),
            fix: Some("kino setup".to_string()),
        }
    } else {
        CheckItem {
            name: "Agent clients".to_string(),
            status: CheckStatus::Pass,
            detail: configured.join(", "),
            fix: None,
        }
    }
}

/// Runs all diagnostic checks and returns a structured [`DoctorReport`].
pub fn run_doctor(cfg: &DoctorConfig) -> DoctorReport {
    let checks = vec![
        check_rust(cfg),
        check_node(cfg),
        check_ffmpeg(cfg),
        check_ffprobe(cfg),
        check_gifski(cfg),
        check_whisper(cfg),
        check_swift_helpers(cfg),
        check_data_dir(cfg),
        check_runtime_file(cfg),
        check_configured_clients(cfg),
    ];
    let ok = !checks.iter().any(|c| c.status == CheckStatus::Fail);
    DoctorReport { ok, checks }
}

/// Formats a [`DoctorReport`] as a crisp aligned pass/warn/fail table with plain-English fixes.
pub fn format_doctor_report(report: &DoctorReport) -> String {
    let mut lines = Vec::new();
    lines.push("kino doctor: checking your setup".to_string());
    lines.push(String::new());

    let name_width = report
        .checks
        .iter()
        .map(|c| c.name.len())
        .max()
        .unwrap_or(14);

    for item in &report.checks {
        lines.push(format!(
            "  [{:4}] {:<width$}  {}",
            item.status.badge(),
            item.name,
            item.detail,
            width = name_width
        ));
        if let Some(ref fix) = item.fix {
            lines.push(format!(
                "         {:<width$}  fix: {fix}",
                "",
                width = name_width
            ));
        }
    }

    lines.push(String::new());
    let fail_count = report
        .checks
        .iter()
        .filter(|c| c.status == CheckStatus::Fail)
        .count();
    let warn_count = report
        .checks
        .iter()
        .filter(|c| c.status == CheckStatus::Warn)
        .count();
    if report.ok {
        if warn_count == 0 {
            lines.push("All checks passed. kino is ready.".to_string());
        } else {
            lines.push(format!(
                "Required checks passed ({warn_count} optional warning{}).",
                if warn_count == 1 { "" } else { "s" }
            ));
        }
    } else {
        lines.push(format!(
            "Action needed: {fail_count} required check{} failed. Run the fix commands above.",
            if fail_count == 1 { "" } else { "s" }
        ));
    }

    lines.join("\n")
}
