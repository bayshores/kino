//! macOS desktop shell integrations:
//! - Single-instance advisory lock (`InstanceLock` on `<data>/.kino.lock`)
//! - Strict `kino://open` capability link parser (`parse_desktop_link`, `desktop_link_url`)
//! - Dock badge clamping (`0..=999` via `NSApplication.dockTile`)
//! - Finder reveal (`NSWorkspace.activateFileViewerSelectingURLs`)
//! - Allowlisted external URL opener with `KINO_NO_OUTSIDE=1` kill-switch
//! - Private `0o700` `.command` Terminal sign-in launcher
//! - macOS 26 Tahoe Liquid Glass capability probe (`supports_liquid_glass`)

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
use gpui::WindowBackgroundAppearance;

use crate::PlatformError;

/// macOS Privacy & Security System Settings deep links (allowlisted for the permissions flow).
pub const SCREEN_RECORDING_PRIVACY_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
pub const INPUT_MONITORING_PRIVACY_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent";
pub const ACCESSIBILITY_PRIVACY_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
pub const MICROPHONE_PRIVACY_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";
pub const FILES_AND_FOLDERS_PRIVACY_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders";
pub const NOTIFICATIONS_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.Notifications-Settings.extension";

const ALLOWED_SYSTEM_SETTINGS_URLS: &[&str] = &[
    SCREEN_RECORDING_PRIVACY_URL,
    INPUT_MONITORING_PRIVACY_URL,
    ACCESSIBILITY_PRIVACY_URL,
    MICROPHONE_PRIVACY_URL,
    FILES_AND_FOLDERS_PRIVACY_URL,
    NOTIFICATIONS_SETTINGS_URL,
];

const MAX_DESKTOP_LINK_LEN: usize = 8192;
const MAX_EXTERNAL_URL_LEN: usize = 4096;

const ALLOWED_YOUTUBE_HOSTS: &[&str] = &[
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
    "youtu.be",
];

const ALLOWED_REFERENCE_HOSTS: &[&str] = &[
    "openverse.org",
    "www.openverse.org",
    "freesound.org",
    "www.freesound.org",
    "cdn.freesound.org",
    "archive.org",
    "www.archive.org",
    "commons.wikimedia.org",
    "upload.wikimedia.org",
];

const ALLOWED_AGENT_INSTALL_URLS: &[&str] = &[
    "https://code.claude.com/docs/en/overview",
    "https://github.com/openai/codex",
    "https://antigravity.google/download",
];

const ALLOWED_AGENT_DEEPLINK_PREFIXES: &[&str] = &[
    "cursor://anysphere.cursor-deeplink/mcp/install?",
    "vscode:mcp/install?",
];

/// Built-in agent apps supported for Terminal sign-in and install pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentAppKind {
    ClaudeCode,
    Codex,
    Agy,
}

impl AgentAppKind {
    pub fn from_kind_str(kind: &str) -> Option<Self> {
        match kind {
            "claude-code" => Some(Self::ClaudeCode),
            "codex" => Some(Self::Codex),
            "agy" => Some(Self::Agy),
            _ => None,
        }
    }

    pub fn kind_id(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::Agy => "Antigravity",
        }
    }

    pub fn program(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
        }
    }

    pub fn sign_in_command(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude auth login",
            Self::Codex => "codex login",
            Self::Agy => "agy",
        }
    }

    pub fn install_url(self) -> &'static str {
        match self {
            Self::ClaudeCode => "https://code.claude.com/docs/en/overview",
            Self::Codex => "https://github.com/openai/codex",
            Self::Agy => "https://antigravity.google/download",
        }
    }
}

/// Evaluates the `KINO_NO_OUTSIDE` kill-switch for a given environment variable value.
pub fn is_outside_blocked_with(env_val: Option<&str>) -> bool {
    matches!(env_val, Some("1"))
}

/// Returns `true` when `KINO_NO_OUTSIDE=1` is set in the process environment, blocking all calls
/// that open external browsers, Finder, or Terminal.
pub fn is_outside_blocked() -> bool {
    let val = std::env::var("KINO_NO_OUTSIDE").ok();
    is_outside_blocked_with(val.as_deref())
}

/// Single-instance advisory lock held on `<data>/.kino.lock`.
///
/// Uses non-blocking `flock(LOCK_EX | LOCK_NB)` on Unix so a crash automatically releases the
/// kernel lock without leaving stale lockfiles behind.
pub struct InstanceLock {
    path: PathBuf,
    file: File,
}

impl InstanceLock {
    /// Acquires an exclusive non-blocking advisory lock on `<data_dir>/.kino.lock`.
    pub fn acquire(data_dir: &Path) -> Result<Self, PlatformError> {
        std::fs::create_dir_all(data_dir)?;
        let lock_path = data_dir.join(".kino.lock");
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?;

        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            const LOCK_EX: std::ffi::c_int = 2;
            const LOCK_NB: std::ffi::c_int = 4;
            unsafe extern "C" {
                fn flock(fd: std::ffi::c_int, operation: std::ffi::c_int) -> std::ffi::c_int;
            }
            let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.raw_os_error() == Some(35)
                    || err.raw_os_error() == Some(11)
                {
                    return Err(PlatformError::AlreadyRunning(format!(
                        "another kino instance holds {}",
                        lock_path.display()
                    )));
                }
                return Err(PlatformError::Io(err));
            }
        }

        let _ = file.set_len(0);
        let _ = writeln!(file, "pid={}", std::process::id());
        let _ = file.flush();

        Ok(Self {
            path: lock_path,
            file,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            const LOCK_UN: std::ffi::c_int = 8;
            unsafe extern "C" {
                fn flock(fd: std::ffi::c_int, operation: std::ffi::c_int) -> std::ffi::c_int;
            }
            unsafe {
                let _ = flock(self.file.as_raw_fd(), LOCK_UN);
            }
        }
    }
}

/// Parsed target of a `kino://open` capability deep link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectLink {
    pub project_id: String,
    pub token: String,
    pub scene_id: Option<String>,
    pub layer_id: Option<String>,
    pub node_id: Option<String>,
    pub component_path: Option<String>,
}

/// Parsed desktop link from `open-url` or CLI argv.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopLink {
    /// Bare `kino://open` (or `kino://open/`): carries no file capability and only brings kino forward.
    BringToFront,
    /// Isolated capability link carrying its own project ID and share token.
    OpenProject(ProjectLink),
}

fn is_valid_project_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_valid_node_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_valid_component_path(value: &str) -> bool {
    let parts: Vec<&str> = value.split('/').collect();
    !parts.is_empty() && parts.len() <= 17 && parts.into_iter().all(is_valid_node_id)
}

fn is_valid_share_token(value: &str) -> bool {
    let Some((prefix, secret)) = value.split_once('.') else {
        return false;
    };
    if secret.contains('.') {
        return false;
    }
    prefix.len() == 36
        && prefix
            .bytes()
            .all(|b| matches!(b, b'a'..=b'f' | b'0'..=b'9' | b'-'))
        && secret.len() == 43
        && secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' => {
                if i + 2 >= bytes.len() {
                    return None;
                }
                let hi = (bytes[i + 1] as char).to_digit(16)?;
                let lo = (bytes[i + 2] as char).to_digit(16)?;
                out.push(((hi << 4) | lo) as u8);
                i += 3;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn parse_unique_params(raw: &str) -> Option<HashMap<String, String>> {
    let mut map = HashMap::new();
    if raw.is_empty() {
        return Some(map);
    }
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode(k)?;
        let val = percent_decode(v)?;
        if map.insert(key, val).is_some() {
            // Duplicate key rejected (each query key must appear once).
            return None;
        }
    }
    Some(map)
}

/// Parses a `kino://open` desktop link.
///
/// - Bare `kino://open` or `kino://open/` returns `Some(DesktopLink::BringToFront)`.
/// - A project launch URL must carry its own valid `#share=<uuid>.<token>` capability and strict
///   identifiers, never ambient owner access.
pub fn parse_desktop_link(value: &str) -> Option<DesktopLink> {
    if value.is_empty() || value.len() > MAX_DESKTOP_LINK_LEN {
        return None;
    }
    if value.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return None;
    }

    let rest = value.strip_prefix("kino://")?;
    let (before_hash, hash_opt) = match rest.split_once('#') {
        Some((before, hash)) => (before, Some(hash)),
        None => (rest, None),
    };
    let (before_query, query_opt) = match before_hash.split_once('?') {
        Some((before, query)) => (before, Some(query)),
        None => (before_hash, None),
    };

    // Host must be strictly "open" with no userinfo, no port, and path "" or "/".
    let authority_and_path = before_query;
    if authority_and_path.contains('@') || authority_and_path.contains(':') {
        return None;
    }
    if authority_and_path != "open" && authority_and_path != "open/" {
        return None;
    }

    if query_opt.is_none() && hash_opt.is_none() {
        return Some(DesktopLink::BringToFront);
    }

    let query = parse_unique_params(query_opt.unwrap_or(""))?;
    for key in query.keys() {
        if !matches!(
            key.as_str(),
            "project" | "scene" | "layer" | "componentPath" | "nodeId"
        ) {
            return None;
        }
    }

    let fragment = parse_unique_params(hash_opt?)?;
    if fragment.len() != 1 || !fragment.contains_key("share") {
        return None;
    }

    let project_id = query.get("project")?;
    let token = fragment.get("share")?;
    if !is_valid_project_id(project_id) || !is_valid_share_token(token) {
        return None;
    }

    let scene_id = match query.get("scene") {
        Some(v) if is_valid_node_id(v) => Some(v.clone()),
        Some(_) => return None,
        None => None,
    };
    let layer_id = match query.get("layer") {
        Some(v) if is_valid_node_id(v) => Some(v.clone()),
        Some(_) => return None,
        None => None,
    };
    let node_id = match query.get("nodeId") {
        Some(v) if is_valid_node_id(v) => Some(v.clone()),
        Some(_) => return None,
        None => None,
    };

    if layer_id.is_some() && scene_id.is_none() {
        return None;
    }

    let component_path = match query.get("componentPath") {
        Some(v) if (layer_id.is_some() || node_id.is_some()) && is_valid_component_path(v) => {
            Some(v.clone())
        }
        Some(_) => return None,
        None => None,
    };

    Some(DesktopLink::OpenProject(ProjectLink {
        project_id: project_id.clone(),
        token: token.clone(),
        scene_id,
        layer_id,
        node_id,
        component_path,
    }))
}

fn percent_encode_param(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Converts a parsed project `kino://open?...#share=...` link into an isolated loopback service
/// URL on `origin` (`http://127.0.0.1:<port>`).
pub fn desktop_link_url(value: &str, origin: &str) -> Option<String> {
    let DesktopLink::OpenProject(target) = parse_desktop_link(value)? else {
        return None;
    };
    let host_port = origin.strip_prefix("http://")?;
    if host_port.contains('@')
        || host_port.contains('/')
        || host_port.contains('?')
        || host_port.contains('#')
    {
        return None;
    }
    let (host, port_opt) = match host_port.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (host_port, None),
    };
    if host != "127.0.0.1" {
        return None;
    }
    if let Some(port) = port_opt
        && port.parse::<u16>().ok().filter(|p| *p >= 1).is_none()
    {
        return None;
    }

    let mut params = vec![format!(
        "project={}",
        percent_encode_param(&target.project_id)
    )];
    if let Some(ref scene) = target.scene_id {
        params.push(format!("scene={}", percent_encode_param(scene)));
    }
    if let Some(ref layer) = target.layer_id {
        params.push(format!("layer={}", percent_encode_param(layer)));
    }
    if let Some(ref path) = target.component_path {
        params.push(format!("componentPath={}", percent_encode_param(path)));
    }
    if let Some(ref node) = target.node_id {
        params.push(format!("nodeId={}", percent_encode_param(node)));
    }

    Some(format!(
        "{origin}/?{}#share={}",
        params.join("&"),
        percent_encode_param(&target.token)
    ))
}

/// Formats a dock badge count by clamping to `0..=999`; returns `None` when cleared (`None` or `Some(0)`).
pub fn format_dock_badge(count: Option<u32>) -> Option<String> {
    match count {
        Some(n) if n > 0 => Some(n.min(999).to_string()),
        _ => None,
    }
}

/// Updates the macOS Dock icon badge count (`0..=999`) via `NSApplication.dockTile`.
///
/// Clears the badge when `count` is `None` or `Some(0)`. No-op when `KINO_NO_OUTSIDE=1` or off macOS.
pub fn set_dock_badge(count: Option<u32>) {
    if is_outside_blocked() {
        return;
    }
    let label = format_dock_badge(count);
    #[cfg(target_os = "macos")]
    {
        if let Some(mtm) = objc2::MainThreadMarker::new() {
            macos::set_dock_badge(mtm, label.as_deref());
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = label;
    }
}

/// Returns `true` when `url` is permitted by Kino's external URL allowlist:
/// - Trusted HTTPS reference and sound source origins (YouTube, Openverse, Freesound,
///   Internet Archive, Wikimedia Commons) with no userinfo or custom port
/// - Official built-in agent install HTTPS pages (`claude-code`, `codex`, `agy`)
/// - Cursor / VS Code MCP install deep links
/// - macOS Screen Recording System Settings URL
pub fn is_allowed_external_url(url: &str) -> bool {
    if url.is_empty() || url.len() > MAX_EXTERNAL_URL_LEN {
        return false;
    }
    if url
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return false;
    }

    if ALLOWED_SYSTEM_SETTINGS_URLS.contains(&url) {
        return true;
    }

    if ALLOWED_AGENT_DEEPLINK_PREFIXES
        .iter()
        .any(|prefix| url.starts_with(prefix))
    {
        return true;
    }

    if ALLOWED_AGENT_INSTALL_URLS.contains(&url) {
        return true;
    }

    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };

    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains(':') {
        return false;
    }

    let host = authority.to_ascii_lowercase();
    ALLOWED_YOUTUBE_HOSTS.contains(&host.as_str())
        || ALLOWED_REFERENCE_HOSTS.contains(&host.as_str())
}

/// This program's own path, which agents' MCP entries run (the `kino` command may not be
/// installed). Read once per process.
pub fn own_program() -> &'static str {
    static PROGRAM: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PROGRAM.get_or_init(|| {
        std::env::current_exe()
            .map(|exe| exe.display().to_string())
            .unwrap_or_else(|_| "kino".to_string())
    })
}

/// The MCP server block that starts this app's own kino tools (`<program> mcp`), as
/// `claude_desktop_config.json` and other agents' MCP files hold it.
pub fn kino_mcp_config(program: &str) -> serde_json::Value {
    serde_json::json!({ "mcpServers": { "kino": { "command": program, "args": ["mcp"] } } })
}

/// Where the Claude Desktop extension looks for kino unless the person picks another folder.
pub const CLAUDE_DESKTOP_DEFAULT_APP: &str = "/Applications/kino.app";

/// The extension's `server/README.txt`: its entry point must name a file, and the server is the app.
const CLAUDE_DESKTOP_NOTE: &str = "This extension starts the kino Mac app's own tool server (kino mcp).\nIt holds no other code: install kino first.\n";

/// The Claude Desktop extension's `manifest.json` (MCPB manifest_version 0.3). It holds no code:
/// Claude Desktop runs `<app>/Contents/MacOS/kino mcp`, where `<app>` is the `app_path` setting,
/// `default_app` until the person picks another folder.
pub fn claude_desktop_manifest(default_app: &str, icon: bool) -> serde_json::Value {
    let mut manifest = serde_json::json!({
        "manifest_version": "0.3",
        "name": "kino",
        "display_name": "kino",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Connect Claude Desktop to the kino Mac app to make and edit motion videos.",
        "author": { "name": "kino contributors" },
        "repository": { "type": "git", "url": "https://github.com/bayshores/kino" },
        "license": "AGPL-3.0-only",
        "keywords": ["motion design", "video", "animation"],
        "server": {
            "type": "binary",
            "entry_point": "server/README.txt",
            "mcp_config": {
                "command": "${user_config.app_path}/Contents/MacOS/kino",
                "args": ["mcp"],
            },
        },
        "user_config": {
            "app_path": {
                "type": "directory",
                "title": "kino app",
                "description": "Where the kino Mac app is installed.",
                "default": default_app,
                "required": true,
            },
        },
        "compatibility": { "platforms": ["darwin"] },
    });
    if icon {
        manifest["icon"] = "icon.png".into();
    }
    manifest
}

/// The `.mcpb` file (a zip of the manifest, the note and the icon when given) that adds kino's
/// tools to Claude Desktop in one click.
pub fn claude_desktop_bundle(
    default_app: &str,
    icon: Option<&[u8]>,
) -> Result<Vec<u8>, PlatformError> {
    use zip::CompressionMethod::{Deflated, Stored};
    use zip::write::SimpleFileOptions;

    let manifest = claude_desktop_manifest(default_app, icon.is_some());
    let mut text = serde_json::to_vec_pretty(&manifest)?;
    text.push(b'\n');
    let deflated = SimpleFileOptions::default().compression_method(Deflated);
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let mut add = |name: &str, bytes: &[u8], options| -> Result<(), PlatformError> {
        zip.start_file(name, options)
            .map_err(std::io::Error::other)?;
        zip.write_all(bytes)?;
        Ok(())
    };
    add("manifest.json", &text, deflated)?;
    add(
        "server/README.txt",
        CLAUDE_DESKTOP_NOTE.as_bytes(),
        deflated,
    )?;
    if let Some(png) = icon {
        // A PNG is already compressed.
        add(
            "icon.png",
            png,
            SimpleFileOptions::default().compression_method(Stored),
        )?;
    }
    let cursor = zip.finish().map_err(std::io::Error::other)?;
    Ok(cursor.into_inner())
}

/// Writes `kino.mcpb` for this app into `folder` (replacing an older one) and returns its path.
/// The extension starts this running `.app`, or `/Applications/kino.app` outside a bundle.
pub fn save_claude_desktop_bundle(folder: &Path) -> Result<PathBuf, PlatformError> {
    let app = crate::running_app_bundle()
        .map(|app| app.display().to_string())
        .unwrap_or_else(|| CLAUDE_DESKTOP_DEFAULT_APP.to_string());
    let icon = crate::discover_asset("kino-icon.png", None).and_then(|f| std::fs::read(f).ok());
    let bytes = claude_desktop_bundle(&app, icon.as_deref())?;
    std::fs::create_dir_all(folder)?;
    let path = folder.join("kino.mcpb");
    std::fs::write(&path, bytes)?;
    Ok(path)
}

/// The server's fields in the order the install links carry them.
#[derive(serde::Serialize)]
struct McpServerFields<'a> {
    command: &'a str,
    args: [&'a str; 1],
}

#[derive(serde::Serialize)]
struct VsCodeServer<'a> {
    name: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(flatten)]
    fields: McpServerFields<'a>,
}

/// The Cursor link that adds kino's MCP server (cursor.com/docs/context/mcp/install-links):
/// `name=kino&config=<base64 of the server's JSON>`.
pub fn cursor_install_link(program: &str) -> String {
    use base64::Engine as _;
    let fields = McpServerFields {
        command: program,
        args: ["mcp"],
    };
    let json = serde_json::to_string(&fields).unwrap_or_default();
    let config = base64::engine::general_purpose::STANDARD.encode(json);
    format!(
        "cursor://anysphere.cursor-deeplink/mcp/install?name=kino&config={}",
        encode_uri_component(&config)
    )
}

/// The VS Code link that adds kino's MCP server: `vscode:mcp/install?<URL-encoded JSON with name,
/// type, command and args>`.
pub fn vscode_install_link(program: &str) -> String {
    let server = VsCodeServer {
        name: "kino",
        kind: "stdio",
        fields: McpServerFields {
            command: program,
            args: ["mcp"],
        },
    };
    let json = serde_json::to_string(&server).unwrap_or_default();
    format!("vscode:mcp/install?{}", encode_uri_component(&json))
}

/// Percent-encodes a URI component: every UTF-8 byte except `A-Z a-z 0-9 - _ . ! ~ * ' ( )` as `%XX`.
fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Opens an allowlisted external URL via `NSWorkspace::openURL` on macOS.
///
/// Refuses non-allowlisted URLs and refuses all calls when `KINO_NO_OUTSIDE=1` is set.
pub fn open_external_url(url: &str) -> Result<(), PlatformError> {
    if !is_allowed_external_url(url) {
        return Err(PlatformError::NotAllowed(format!(
            "external URL is not on the kino allowlist: {url}"
        )));
    }
    if is_outside_blocked() {
        return Err(PlatformError::NotAllowed(
            "kino runs with KINO_NO_OUTSIDE=1, so nothing opens outside the app.".into(),
        ));
    }

    #[cfg(target_os = "macos")]
    {
        macos::open_external_url(url)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(PlatformError::Unavailable(
            "external URL opening is implemented for macOS.".into(),
        ))
    }
}

/// Reveals `path` in Finder using `NSWorkspace::activateFileViewerSelectingURLs`.
///
/// Refuses when `KINO_NO_OUTSIDE=1` is set or when `path` does not exist.
pub fn reveal_in_finder(path: &Path) -> Result<(), PlatformError> {
    if is_outside_blocked() {
        return Err(PlatformError::NotAllowed(
            "kino runs with KINO_NO_OUTSIDE=1, so Finder will not be opened.".into(),
        ));
    }
    if !path.exists() {
        return Err(PlatformError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("file does not exist: {}", path.display()),
        )));
    }

    #[cfg(target_os = "macos")]
    {
        macos::reveal_in_finder(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(PlatformError::Unavailable(
            "Finder reveal is only available on macOS.".into(),
        ))
    }
}

/// Opens a file kino wrote (a finished render) in the app macOS picks for it.
///
/// Refuses when `KINO_NO_OUTSIDE=1` is set or when `path` does not exist.
pub fn open_file(path: &Path) -> Result<(), PlatformError> {
    if is_outside_blocked() {
        return Err(PlatformError::NotAllowed(
            "kino runs with KINO_NO_OUTSIDE=1, so nothing opens outside the app.".into(),
        ));
    }
    if !path.is_file() {
        return Err(PlatformError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("file does not exist: {}", path.display()),
        )));
    }

    #[cfg(target_os = "macos")]
    {
        macos::open_file(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(PlatformError::Unavailable(
            "opening files is only available on macOS.".into(),
        ))
    }
}

/// Writes a script only this person can read and start, ready to be started at once.
///
/// A child process writes it, so this one never has the file open. Linux refuses to start a file
/// that is open for writing anywhere, and what another thread starts at that moment holds a copy of
/// every open file until it runs ("Text file busy").
#[cfg(unix)]
pub fn write_script(path: &Path, text: &str) -> std::io::Result<()> {
    use std::process::{Command, Stdio};

    let mut child = Command::new("/bin/sh")
        .args(["-c", "umask 077; cat > \"$1\" && chmod 700 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()?;
    // The pipe closes at the end of this line, which ends `cat`.
    let sent = (child.stdin.take()).map_or(Ok(()), |mut pipe| pipe.write_all(text.as_bytes()));
    if !child.wait()?.success() {
        let name = path.display();
        return Err(std::io::Error::other(format!("could not write {name}")));
    }
    sent
}

#[cfg(not(unix))]
pub fn write_script(path: &Path, text: &str) -> std::io::Result<()> {
    std::fs::write(path, text)
}

/// Writes the private `0o700` `.command` script that runs the allowlisted sign-in command for
/// `kind` in Terminal.app.
pub fn write_agent_sign_in_script(
    script_dir: &Path,
    kind: AgentAppKind,
) -> Result<PathBuf, PlatformError> {
    std::fs::create_dir_all(script_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(script_dir, std::fs::Permissions::from_mode(0o700))?;
    }

    let script_path = script_dir.join(format!("sign-in-{}.command", kind.kind_id()));
    let contents = format!(
        "#!/bin/sh\n\
export PATH=\"$HOME/.local/bin:$HOME/.claude/local:$HOME/.npm-global/bin:$HOME/.bun/bin:$HOME/.volta/bin:/opt/homebrew/bin:/usr/local/bin:$PATH\"\n\
clear\n\
printf \"Signing in to {} for kino...\\n\\n\"\n\
{}\n\
status=$?\n\
printf \"\\n\"\n\
if [ \"$status\" -eq 0 ]; then\n\
  printf \"Signed in. Switch back to kino and it will detect your sign-in automatically.\\n\"\n\
else\n\
  printf \"Sign-in did not finish (exit code %s). You can run it again here.\\n\" \"$status\"\n\
fi\n",
        kind.label(),
        kind.sign_in_command()
    );

    write_script(&script_path, &contents)?;
    Ok(script_path)
}

/// Writes the private `0o700` `.command` script and opens it in macOS Terminal.app via
/// `open -a Terminal` (avoiding AppleScript Automation permission prompts).
///
/// Refuses when `KINO_NO_OUTSIDE=1` is set.
pub fn launch_agent_sign_in(
    script_dir: &Path,
    kind: AgentAppKind,
) -> Result<PathBuf, PlatformError> {
    if is_outside_blocked() {
        return Err(PlatformError::NotAllowed(
            "kino runs with KINO_NO_OUTSIDE=1, so Terminal will not be opened.".into(),
        ));
    }

    let script_path = write_agent_sign_in_script(script_dir, kind)?;

    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("open")
            .arg("-a")
            .arg("Terminal")
            .arg(&script_path)
            .status()?;
        if !status.success() {
            return Err(PlatformError::Platform(format!(
                "open -a Terminal failed with exit code {:?}",
                status.code()
            )));
        }
        Ok(script_path)
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = script_path;
        Err(PlatformError::Unavailable(format!(
            "Open a terminal and run: {}",
            kind.sign_in_command()
        )))
    }
}

/// Resolved window backdrop material for the dashboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowSurfaceMaterial {
    /// macOS 26+ Tahoe `NSGlassEffectView` Liquid Glass capability is present.
    LiquidGlass,
    /// Standard macOS translucent vibrancy (`WindowBackgroundAppearance::Blurred`).
    Blurred,
    /// Solid opaque backdrop (enforced when `reduce_transparency` is enabled).
    Opaque,
}

/// Probes whether the current macOS runtime exposes macOS 26+ Tahoe `NSGlassEffectView`.
pub fn supports_liquid_glass() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::supports_liquid_glass()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

#[cfg(target_os = "macos")]
/// Resolves the window material and corresponding GPUI `WindowBackgroundAppearance`.
///
/// Always falls back to `Opaque` when `reduce_transparency` is `true`, otherwise selects
/// `LiquidGlass` when macOS 26+ `NSGlassEffectView` is available and `Blurred` on earlier macOS.
pub fn resolve_window_material(
    reduce_transparency: bool,
) -> (WindowSurfaceMaterial, WindowBackgroundAppearance) {
    resolve_window_material_with(reduce_transparency, supports_liquid_glass())
}

#[cfg(target_os = "macos")]
pub(crate) fn resolve_window_material_with(
    reduce_transparency: bool,
    has_liquid_glass: bool,
) -> (WindowSurfaceMaterial, WindowBackgroundAppearance) {
    if reduce_transparency {
        (
            WindowSurfaceMaterial::Opaque,
            WindowBackgroundAppearance::Opaque,
        )
    } else if has_liquid_glass {
        (
            WindowSurfaceMaterial::LiquidGlass,
            WindowBackgroundAppearance::Blurred,
        )
    } else {
        (
            WindowSurfaceMaterial::Blurred,
            WindowBackgroundAppearance::Blurred,
        )
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::path::Path;

    use objc2::MainThreadMarker;
    use objc2::runtime::AnyClass;
    use objc2_app_kit::{NSApplication, NSWorkspace};
    use objc2_foundation::{NSArray, NSProcessInfo, NSString, NSURL};

    use crate::PlatformError;

    pub(super) fn set_dock_badge(mtm: MainThreadMarker, label: Option<&str>) {
        let app = NSApplication::sharedApplication(mtm);
        let tile = app.dockTile();
        match label {
            Some(text) => {
                let ns_text = NSString::from_str(text);
                tile.setBadgeLabel(Some(&ns_text));
            }
            None => {
                let empty = NSString::from_str("");
                tile.setBadgeLabel(Some(&empty));
            }
        }
    }

    pub(super) fn open_external_url(url: &str) -> Result<(), PlatformError> {
        let ns_str = NSString::from_str(url);
        let ns_url = NSURL::URLWithString(&ns_str)
            .ok_or_else(|| PlatformError::Platform(format!("invalid URL: {url}")))?;
        let workspace = NSWorkspace::sharedWorkspace();
        if workspace.openURL(&ns_url) {
            Ok(())
        } else {
            Err(PlatformError::Platform(format!(
                "NSWorkspace could not open URL: {url}"
            )))
        }
    }

    pub(super) fn reveal_in_finder(path: &Path) -> Result<(), PlatformError> {
        let path_str = path
            .to_str()
            .ok_or_else(|| PlatformError::Platform("path is not valid UTF-8".into()))?;
        let ns_path = NSString::from_str(path_str);
        let url = NSURL::fileURLWithPath(&ns_path);
        let urls = NSArray::from_retained_slice(&[url]);
        let workspace = NSWorkspace::sharedWorkspace();
        workspace.activateFileViewerSelectingURLs(&urls);
        Ok(())
    }

    pub(super) fn open_file(path: &Path) -> Result<(), PlatformError> {
        let path_str = path
            .to_str()
            .ok_or_else(|| PlatformError::Platform("path is not valid UTF-8".into()))?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(path_str));
        if NSWorkspace::sharedWorkspace().openURL(&url) {
            Ok(())
        } else {
            Err(PlatformError::Platform(format!(
                "NSWorkspace could not open {path_str}"
            )))
        }
    }

    pub(super) fn supports_liquid_glass() -> bool {
        let os_version = NSProcessInfo::processInfo().operatingSystemVersion();
        let has_class = AnyClass::get(c"NSGlassEffectView").is_some();
        os_version.majorVersion >= 26 && has_class
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_TOKEN: &str =
        "12345678-1234-1234-1234-123456789abc.ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmno01";

    fn valid_43_token() -> String {
        // 36 chars uuid + '.' + 43 chars base64url
        let secret = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmno01";
        assert_eq!(secret.len(), 43);
        format!("12345678-1234-1234-1234-123456789abc.{secret}")
    }

    #[test]
    fn parse_desktop_link_accepts_bare_open_and_valid_capability_links() {
        let _ = SAMPLE_TOKEN;
        assert_eq!(
            parse_desktop_link("kino://open"),
            Some(DesktopLink::BringToFront)
        );
        assert_eq!(
            parse_desktop_link("kino://open/"),
            Some(DesktopLink::BringToFront)
        );

        let token = valid_43_token();
        let url = format!(
            "kino://open?project=demo_proj-1&scene=sc-1&layer=ly-2&componentPath=compA/subB#share={token}"
        );
        let parsed = parse_desktop_link(&url).expect("valid capability link");
        assert_eq!(
            parsed,
            DesktopLink::OpenProject(ProjectLink {
                project_id: "demo_proj-1".into(),
                token: token.clone(),
                scene_id: Some("sc-1".into()),
                layer_id: Some("ly-2".into()),
                node_id: None,
                component_path: Some("compA/subB".into()),
            })
        );

        let service_url = desktop_link_url(&url, "http://127.0.0.1:4321").expect("service url");
        assert!(service_url.starts_with("http://127.0.0.1:4321/?project=demo_proj-1"));
        assert!(service_url.contains("scene=sc-1"));
        assert!(service_url.contains("layer=ly-2"));
        assert!(service_url.ends_with(&format!("#share={token}")));
    }

    #[test]
    fn parse_desktop_link_rejects_malformed_or_unauthenticated_links() {
        let token = valid_43_token();
        // Missing capability token
        assert_eq!(parse_desktop_link("kino://open?project=demo"), None);
        // Wrong scheme or host
        assert_eq!(
            parse_desktop_link(&format!("https://open?project=demo#share={token}")),
            None
        );
        assert_eq!(
            parse_desktop_link(&format!("kino://evil?project=demo#share={token}")),
            None
        );
        // Layer without scene
        assert_eq!(
            parse_desktop_link(&format!("kino://open?project=demo&layer=l1#share={token}")),
            None
        );
        // Path traversal nodeId
        assert_eq!(
            parse_desktop_link(&format!("kino://open?project=demo&nodeId=..#share={token}")),
            None
        );
        // Unknown query key
        assert_eq!(
            parse_desktop_link(&format!("kino://open?project=demo&admin=1#share={token}")),
            None
        );
        // Duplicate query key
        assert_eq!(
            parse_desktop_link(&format!(
                "kino://open?project=demo&project=other#share={token}"
            )),
            None
        );
        // Extra fragment parameter
        assert_eq!(
            parse_desktop_link(&format!("kino://open?project=demo#share={token}&extra=1")),
            None
        );
        // Non-loopback origin rejected by desktop_link_url
        assert_eq!(
            desktop_link_url(
                &format!("kino://open?project=demo#share={token}"),
                "http://example.com:4321"
            ),
            None
        );
    }

    #[test]
    fn external_url_allowlist_and_kill_switch() {
        // Allowed reference & sound sources
        assert!(is_allowed_external_url(
            "https://www.youtube.com/watch?v=sample00001"
        ));
        assert!(is_allowed_external_url("https://youtu.be/sample00001"));
        assert!(is_allowed_external_url("https://openverse.org/audio/123"));
        assert!(is_allowed_external_url(
            "https://freesound.org/people/a/sounds/1/"
        ));
        assert!(is_allowed_external_url(
            "https://archive.org/details/sample"
        ));
        assert!(is_allowed_external_url(
            "https://commons.wikimedia.org/wiki/File:Test.ogg"
        ));
        // Allowed agent install URLs and deep links
        assert!(is_allowed_external_url(
            "https://code.claude.com/docs/en/overview"
        ));
        assert!(is_allowed_external_url("https://github.com/openai/codex"));
        assert!(is_allowed_external_url(
            "https://antigravity.google/download"
        ));
        assert!(is_allowed_external_url(
            "cursor://anysphere.cursor-deeplink/mcp/install?name=kino"
        ));
        assert!(is_allowed_external_url("vscode:mcp/install?name=kino"));
        // Allowed macOS Privacy & Notifications System Settings URLs
        assert!(is_allowed_external_url(SCREEN_RECORDING_PRIVACY_URL));
        assert!(is_allowed_external_url(INPUT_MONITORING_PRIVACY_URL));
        assert!(is_allowed_external_url(ACCESSIBILITY_PRIVACY_URL));
        assert!(is_allowed_external_url(MICROPHONE_PRIVACY_URL));
        assert!(is_allowed_external_url(FILES_AND_FOLDERS_PRIVACY_URL));
        assert!(is_allowed_external_url(NOTIFICATIONS_SETTINGS_URL));

        // Rejected URLs
        assert!(!is_allowed_external_url("http://youtube.com/watch?v=123"));
        assert!(!is_allowed_external_url(
            "https://youtube.com.evil.com/watch?v=123"
        ));
        assert!(!is_allowed_external_url(
            "https://user@youtube.com/watch?v=123"
        ));
        assert!(!is_allowed_external_url(
            "https://youtube.com:8443/watch?v=123"
        ));
        assert!(!is_allowed_external_url("https://evil.example.com/phish"));
        assert!(!is_allowed_external_url("file:///etc/passwd"));
        assert!(!is_allowed_external_url("javascript:alert(1)"));
        assert!(!is_allowed_external_url(
            "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"
        ));

        // Kill switch semantics
        assert!(is_outside_blocked_with(Some("1")));
        assert!(!is_outside_blocked_with(Some("0")));
        assert!(!is_outside_blocked_with(None));

        // Disallowed URL always returns NotAllowed even without KINO_NO_OUTSIDE.
        assert!(matches!(
            open_external_url("https://evil.example.com/phish"),
            Err(PlatformError::NotAllowed(_))
        ));

        // Under KINO_NO_OUTSIDE=1, even allowlisted external actions are refused cleanly.
        if is_outside_blocked() {
            assert!(matches!(
                open_external_url("https://www.youtube.com/watch?v=sample00001"),
                Err(PlatformError::NotAllowed(_))
            ));
            assert!(matches!(
                reveal_in_finder(Path::new("/")),
                Err(PlatformError::NotAllowed(_))
            ));
            let tmp = std::env::temp_dir().join("kino-blocked-signin");
            assert!(matches!(
                launch_agent_sign_in(&tmp, AgentAppKind::Codex),
                Err(PlatformError::NotAllowed(_))
            ));
        }
    }

    #[test]
    fn cursor_and_vscode_links_match_the_dashboard_links() {
        // Verify the expected MCP install links for the given binary path.
        let program = "/Applications/kino.app/Contents/MacOS/kino";
        let cursor = cursor_install_link(program);
        assert_eq!(
            cursor,
            "cursor://anysphere.cursor-deeplink/mcp/install?name=kino&config=eyJjb21tYW5kIjoiL0FwcGxpY2F0aW9ucy9raW5vLmFwcC9Db250ZW50cy9NYWNPUy9raW5vIiwiYXJncyI6WyJtY3AiXX0%3D"
        );
        let vscode = vscode_install_link(program);
        assert_eq!(
            vscode,
            "vscode:mcp/install?%7B%22name%22%3A%22kino%22%2C%22type%22%3A%22stdio%22%2C%22command%22%3A%22%2FApplications%2Fkino.app%2FContents%2FMacOS%2Fkino%22%2C%22args%22%3A%5B%22mcp%22%5D%7D"
        );
        assert!(is_allowed_external_url(&cursor) && is_allowed_external_url(&vscode));
    }

    #[test]
    fn claude_desktop_bundle_zips_the_manifest_that_starts_kino_mcp() {
        let app = "/Users/someone/Apps/kino.app";
        let bytes = claude_desktop_bundle(app, Some(b"png")).expect("bundle");
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("a zip");
        let mut names: Vec<&str> = zip.file_names().collect();
        names.sort_unstable();
        assert_eq!(names, ["icon.png", "manifest.json", "server/README.txt"]);
        let manifest: serde_json::Value =
            serde_json::from_reader(zip.by_name("manifest.json").expect("manifest")).unwrap();
        assert_eq!(manifest, claude_desktop_manifest(app, true));
        assert_eq!(manifest["manifest_version"], "0.3");
        assert_eq!(manifest["name"], "kino");
        assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(manifest["icon"], "icon.png");
        assert_eq!(manifest["server"]["entry_point"], "server/README.txt");
        assert_eq!(
            manifest["server"]["mcp_config"],
            serde_json::json!({
                "command": "${user_config.app_path}/Contents/MacOS/kino",
                "args": ["mcp"],
            })
        );
        assert_eq!(manifest["user_config"]["app_path"]["default"], app);
        // Without an icon the manifest names none.
        assert!(claude_desktop_manifest(app, false).get("icon").is_none());
    }

    #[test]
    fn dock_badge_clamps_to_zero_through_999() {
        assert_eq!(format_dock_badge(None), None);
        assert_eq!(format_dock_badge(Some(0)), None);
        assert_eq!(format_dock_badge(Some(1)), Some("1".into()));
        assert_eq!(format_dock_badge(Some(42)), Some("42".into()));
        assert_eq!(format_dock_badge(Some(999)), Some("999".into()));
        assert_eq!(format_dock_badge(Some(5000)), Some("999".into()));
    }

    #[test]
    fn instance_lock_prevents_second_instance_and_releases_on_drop() {
        let dir =
            std::env::temp_dir().join(format!("kino-platform-lock-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let first = InstanceLock::acquire(&dir).expect("first lock should succeed");
        assert!(first.path().exists());

        let second = InstanceLock::acquire(&dir);
        assert!(
            matches!(second, Err(PlatformError::AlreadyRunning(_))),
            "second lock must fail with AlreadyRunning"
        );

        drop(first);

        let third = InstanceLock::acquire(&dir).expect("lock should succeed after drop");
        drop(third);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Only Linux refuses such a script: 1 to 7 starts in 100 when this process wrote it itself.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_script_starts_right_after_it_is_written_while_other_threads_start_programs() {
        use std::process::Command;
        use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

        let dir = std::env::temp_dir().join(format!("kino-script-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let done = AtomicBool::new(false);
        let codes: Vec<_> = std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while !done.load(Relaxed) {
                        let _ = Command::new("true").status();
                    }
                });
            }
            let started = |n: usize| {
                let script = dir.join(format!("{n}.sh"));
                write_script(&script, "#!/bin/sh\nexit 7\n")?;
                Command::new(&script).status().map(|status| status.code())
            };
            let codes = (0..500).map(started).collect();
            done.store(true, Relaxed);
            codes
        });
        let _ = std::fs::remove_dir_all(&dir);
        let other: Vec<_> = (codes.iter().enumerate())
            .filter(|(_, code)| !matches!(code, Ok(Some(7))))
            .collect();
        assert!(other.is_empty(), "{} of 500: {other:?}", other.len());
    }

    #[test]
    fn agent_sign_in_script_has_0o700_permissions() {
        let dir =
            std::env::temp_dir().join(format!("kino-platform-signin-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let script =
            write_agent_sign_in_script(&dir, AgentAppKind::ClaudeCode).expect("write script");
        assert!(script.ends_with("sign-in-claude-code.command"));
        let contents = std::fs::read_to_string(&script).expect("read script");
        assert!(contents.contains("claude auth login"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = std::fs::metadata(&script).unwrap().permissions().mode() & 0o777;
            let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o700);
            assert_eq!(dir_mode, 0o700);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn window_material_honors_reduce_transparency_and_tahoe_glass_probe() {
        assert_eq!(
            resolve_window_material_with(true, true),
            (
                WindowSurfaceMaterial::Opaque,
                WindowBackgroundAppearance::Opaque
            )
        );
        assert_eq!(
            resolve_window_material_with(false, true),
            (
                WindowSurfaceMaterial::LiquidGlass,
                WindowBackgroundAppearance::Blurred
            )
        );
        assert_eq!(
            resolve_window_material_with(false, false),
            (
                WindowSurfaceMaterial::Blurred,
                WindowBackgroundAppearance::Blurred
            )
        );
        // Live probe should never panic.
        let _ = supports_liquid_glass();
    }
}
