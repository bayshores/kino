//! Agent session resolution (parent-PID process chain via macOS `libc::proc_pidinfo` with
//! safe fallback) and `KINO_METER_FILE` JSONL call telemetry.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Estimated Claude characters per token for JSON payloads (matches `backend/meter.mjs`).
pub const JSON_CHARS_PER_TOKEN: f64 = 2.1;

/// Estimated Claude characters per token for prose or markdown (matches `backend/meter.mjs`).
pub const PROSE_CHARS_PER_TOKEN: f64 = 2.5;

/// Environment variable naming an explicit agent session.
pub const ENV_AGENT_SESSION: &str = "KINO_AGENT_SESSION";

/// Environment variable pointing to a JSONL file where tool call telemetry is appended.
pub const ENV_METER_FILE: &str = "KINO_METER_FILE";

/// Maximum parent-PID traversal depth when locating the owning agent process.
const MAX_CHAIN_DEPTH: usize = 16;

/// Programs that only forward a command (shells, package managers, sandboxes, per-call
/// launchers). The owning agent sits above them in the process tree.
const PASSERS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "ksh",
    "tcsh",
    "csh",
    "pwsh",
    "nu",
    "env",
    "sandbox-exec",
    "timeout",
    "nohup",
    "nice",
    "xargs",
    "npm",
    "npx",
    "pnpm",
    "yarn",
    "time",
    "gtime",
    "caffeinate",
    "stdbuf",
    "unbuffer",
    "script",
    "arch",
    "sudo",
    "doas",
    "flock",
    "ionice",
    "taskset",
    "chrt",
    "gtimeout",
    "setsid",
];

/// Entry parsed from a process table or queried from the OS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessEntry {
    pub pid: u32,
    pub parent: u32,
    pub words: Vec<String>,
}

/// One step in the parent process chain above a caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainEntry {
    pub pid: u32,
    pub program: String,
    pub full_path: Option<String>,
    pub passes: bool,
}

/// Resolved session identity and detected client name for an MCP connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedSession {
    pub session_id: String,
    pub client_name: Option<String>,
    pub parent_pid: Option<u32>,
    pub parent_program: Option<String>,
}

/// Validate or normalize an explicit `KINO_AGENT_SESSION` value (matches `agent-session.mjs`).
///
/// Valid names (3 to 32 of `A-Z`, `a-z`, `0-9`, `_`, `-`) stay unchanged; anything else is
/// sanitized, and names outside 3..=32 characters keep up to 23 characters plus an 8-hex-char
/// SHA-256 suffix of the original text.
pub fn named_session(value: Option<&str>) -> Option<String> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    if is_valid_session_name(text) {
        return Some(text.to_string());
    }
    let digest = Sha256::digest(text.as_bytes());
    let mut tag = String::with_capacity(8);
    for b in &digest[..4] {
        use std::fmt::Write as _;
        let _ = write!(&mut tag, "{b:02x}");
    }
    let clean = sanitize_session_chars(text);
    if (3..=32).contains(&clean.len()) {
        Some(clean)
    } else {
        let base = if clean.is_empty() { "agent" } else { &clean };
        let prefix: String = base.chars().take(23).collect();
        Some(format!("{prefix}-{tag}"))
    }
}

fn is_valid_session_name(s: &str) -> bool {
    (3..=32).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn sanitize_session_chars(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_dash = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

/// Extract a normalized program basename (without leading `-` for login shells).
pub fn program_basename(word: &str) -> String {
    let base = Path::new(word)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(word);
    base.strip_prefix('-').unwrap_or(base).to_string()
}

/// Return true if a command line represents a shell, wrapper, npm launcher, or one-liner.
pub fn is_passer(words: &[String]) -> bool {
    let Some(first) = words.first() else {
        return false;
    };
    let prog = program_basename(first);
    if PASSERS.contains(&prog.as_str()) {
        return true;
    }
    let second = words.get(1).map(|s| s.as_str()).unwrap_or("");
    if prog == "node" {
        let second_base = program_basename(second);
        if matches!(
            second_base.as_str(),
            "npm" | "npx" | "npm-cli.js" | "npx-cli.js"
        ) {
            return true;
        }
    }
    matches!(prog.as_str(), "perl" | "python" | "python3" | "ruby") && matches!(second, "-e" | "-c")
}

/// Parse `ps -A -o pid=,ppid=,args=` output into a map keyed by PID.
pub fn parse_process_table(table: &str) -> HashMap<u32, ProcessEntry> {
    let mut processes = HashMap::new();
    for line in table.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(pid_str) = parts.next() else {
            continue;
        };
        let Some(ppid_str) = parts.next() else {
            continue;
        };
        let (Ok(pid), Ok(parent)) = (pid_str.parse::<u32>(), ppid_str.parse::<u32>()) else {
            continue;
        };
        let words: Vec<String> = parts.map(ToString::to_string).collect();
        if words.is_empty() {
            continue;
        }
        processes.insert(pid, ProcessEntry { pid, parent, words });
    }
    processes
}

/// Walk the chain of ancestor processes above `ppid` in `processes`, nearest first, up to 16 deep.
pub fn process_chain(processes: &HashMap<u32, ProcessEntry>, ppid: u32) -> Vec<ChainEntry> {
    let mut chain = Vec::new();
    let mut pid = ppid;
    for _ in 0..MAX_CHAIN_DEPTH {
        if pid <= 1 {
            break;
        }
        let Some(entry) = processes.get(&pid) else {
            break;
        };
        let program = entry
            .words
            .first()
            .map(|w| program_basename(w))
            .unwrap_or_default();
        let full_path = entry.words.first().cloned();
        let passes = is_passer(&entry.words);
        chain.push(ChainEntry {
            pid,
            program,
            full_path,
            passes,
        });
        if entry.parent == pid {
            break;
        }
        pid = entry.parent;
    }
    chain
}

/// Infer a canonical MCP client identifier (`claude-code`, `codex`, `agy`, `cursor`, etc.)
/// from an ancestor process program name or executable path.
pub fn infer_client_name(program: &str, full_path: Option<&str>) -> Option<String> {
    let prog = program.to_ascii_lowercase();
    let path = full_path.unwrap_or("").to_ascii_lowercase();

    if prog.contains("claude") || path.contains("claude-code") || path.contains("/claude") {
        return Some("claude-code".to_string());
    }
    if prog.contains("codex") || path.contains("codex") {
        return Some("codex".to_string());
    }
    if prog == "agy" || prog.contains("antigravity") || path.contains("antigravity") {
        return Some("agy".to_string());
    }
    if prog.contains("cursor") || path.contains("cursor.app") {
        return Some("cursor".to_string());
    }
    if prog.contains("windsurf") || path.contains("windsurf.app") {
        return Some("windsurf".to_string());
    }
    if prog == "zed" || path.contains("zed.app") {
        return Some("zed".to_string());
    }
    if prog == "code" || prog.contains("vscode") || path.contains("visual studio code") {
        return Some("vscode".to_string());
    }
    if prog.contains("gemini") || path.contains("gemini-cli") {
        return Some("gemini".to_string());
    }
    if prog.contains("opencode") || path.contains("opencode") {
        return Some("opencode".to_string());
    }
    if prog.contains("cline") || path.contains("cline") {
        return Some("cline".to_string());
    }
    if prog == "amp" || path.contains("/amp") {
        return Some("amp".to_string());
    }
    None
}

/// Resolve an agent session from an explicit process table and `ppid` (deterministic for tests).
pub fn resolve_session_from_table(
    named_env: Option<&str>,
    table: &str,
    ppid: u32,
    fallback: &str,
) -> ResolvedSession {
    let processes = parse_process_table(table);
    let chain = process_chain(&processes, ppid);
    let agent = chain.iter().find(|entry| !entry.passes);

    let client_name = agent
        .and_then(|e| infer_client_name(&e.program, e.full_path.as_deref()))
        .or_else(|| {
            chain
                .iter()
                .find_map(|e| infer_client_name(&e.program, e.full_path.as_deref()))
        });

    if let Some(named) = named_session(named_env) {
        return ResolvedSession {
            session_id: named,
            client_name,
            parent_pid: agent.map(|e| e.pid),
            parent_program: agent.map(|e| e.program.clone()),
        };
    }

    match agent {
        Some(entry) => ResolvedSession {
            session_id: format!("agent-{}", entry.pid),
            client_name,
            parent_pid: Some(entry.pid),
            parent_program: Some(entry.program.clone()),
        },
        None => ResolvedSession {
            session_id: fallback.to_string(),
            client_name,
            parent_pid: None,
            parent_program: None,
        },
    }
}

/// Resolve the current process's agent session using macOS `libc::proc_pidinfo` (or `ps` fallback).
pub fn resolve_current_session() -> ResolvedSession {
    let named_env = std::env::var(ENV_AGENT_SESSION).ok();
    let fallback = format!("agent-{}", std::process::id());

    let chain = query_current_process_chain();
    let agent = chain.iter().find(|entry| !entry.passes);
    let client_name = agent
        .and_then(|e| infer_client_name(&e.program, e.full_path.as_deref()))
        .or_else(|| {
            chain
                .iter()
                .find_map(|e| infer_client_name(&e.program, e.full_path.as_deref()))
        });

    if let Some(named) = named_session(named_env.as_deref()) {
        return ResolvedSession {
            session_id: named,
            client_name,
            parent_pid: agent.map(|e| e.pid),
            parent_program: agent.map(|e| e.program.clone()),
        };
    }

    match agent {
        Some(entry) => ResolvedSession {
            session_id: format!("agent-{}", entry.pid),
            client_name,
            parent_pid: Some(entry.pid),
            parent_program: Some(entry.program.clone()),
        },
        None => ResolvedSession {
            session_id: fallback,
            client_name,
            parent_pid: None,
            parent_program: None,
        },
    }
}

#[cfg(target_os = "macos")]
fn query_current_process_chain() -> Vec<ChainEntry> {
    let ppid = unsafe { libc::getppid() };
    if ppid <= 1 {
        return Vec::new();
    }
    let mut chain = Vec::new();
    let mut pid = ppid as u32;
    for _ in 0..MAX_CHAIN_DEPTH {
        if pid <= 1 {
            break;
        }
        let Some((parent_pid, comm, full_path)) = macos_pid_info(pid) else {
            break;
        };
        let program = full_path
            .as_deref()
            .map(program_basename)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| program_basename(&comm));

        let words = if matches!(
            program.as_str(),
            "node" | "perl" | "python" | "python3" | "ruby"
        ) {
            query_pid_args(pid)
                .unwrap_or_else(|| vec![full_path.clone().unwrap_or(program.clone())])
        } else {
            vec![full_path.clone().unwrap_or_else(|| program.clone())]
        };

        let passes = is_passer(&words);
        chain.push(ChainEntry {
            pid,
            program,
            full_path,
            passes,
        });
        if parent_pid <= 1 || parent_pid == pid {
            break;
        }
        pid = parent_pid;
    }
    if !chain.is_empty() {
        return chain;
    }
    query_chain_via_ps(ppid as u32)
}

#[cfg(target_os = "macos")]
fn macos_pid_info(pid: u32) -> Option<(u32, String, Option<String>)> {
    use std::ffi::CStr;

    let mut bsd_info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let ret = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut bsd_info as *mut libc::proc_bsdinfo).cast::<libc::c_void>(),
            size,
        )
    };
    if ret <= 0 {
        return None;
    }
    let comm = unsafe { CStr::from_ptr(bsd_info.pbi_comm.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    let name = unsafe { CStr::from_ptr(bsd_info.pbi_name.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    let effective_comm = if !name.is_empty() { name } else { comm };

    let mut path_buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let path_len = unsafe {
        libc::proc_pidpath(
            pid as libc::c_int,
            path_buf.as_mut_ptr().cast::<libc::c_void>(),
            path_buf.len() as u32,
        )
    };
    let full_path = if path_len > 0 {
        let slice = &path_buf[..(path_len as usize).min(path_buf.len())];
        let trimmed = slice.split(|&b| b == 0).next().unwrap_or(slice);
        String::from_utf8(trimmed.to_vec())
            .ok()
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    Some((bsd_info.pbi_ppid, effective_comm, full_path))
}

#[cfg(target_os = "macos")]
fn query_pid_args(pid: u32) -> Option<Vec<String>> {
    let output = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "args="])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let words: Vec<String> = text.split_whitespace().map(ToString::to_string).collect();
    if words.is_empty() { None } else { Some(words) }
}

#[cfg(not(target_os = "macos"))]
fn query_current_process_chain() -> Vec<ChainEntry> {
    #[cfg(unix)]
    let ppid = unsafe { libc::getppid() } as u32;
    #[cfg(not(unix))]
    let ppid = 0u32;
    if ppid <= 1 {
        return Vec::new();
    }
    query_chain_via_ps(ppid)
}

fn query_chain_via_ps(ppid: u32) -> Vec<ChainEntry> {
    let Ok(output) = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,args="])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let table = String::from_utf8_lossy(&output.stdout);
    process_chain(&parse_process_table(&table), ppid)
}

// ---- Token estimation and KINO_METER_FILE JSONL telemetry ------------------------------------

/// Return true when `text` starts with `{` or `[` after leading whitespace.
pub fn looks_like_json(text: &str) -> bool {
    matches!(text.trim_start().as_bytes().first(), Some(b'{' | b'['))
}

/// Estimated Claude tokens for `text` using JSON (2.1 chars/token) or prose (2.5 chars/token).
pub fn estimate_text_tokens(text: &str) -> usize {
    let rate = if looks_like_json(text) {
        JSON_CHARS_PER_TOKEN
    } else {
        PROSE_CHARS_PER_TOKEN
    };
    ((text.chars().count() as f64) / rate).ceil() as usize
}

/// Estimated Claude tokens for JSON of `chars` Unicode characters.
pub fn estimate_json_tokens(chars: usize) -> usize {
    ((chars as f64) / JSON_CHARS_PER_TOKEN).ceil() as usize
}

/// Read width and height from a PNG header (`IHDR`), or `None` for non-PNG data.
pub fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[0..4] != b"\x89PNG" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    Some((width, height))
}

fn round_half_to_even(value: f64) -> f64 {
    let floor = value.floor();
    if (value - floor - 0.5).abs() < f64::EPSILON {
        if (floor as i64) % 2 == 0 {
            floor
        } else {
            floor + 1.0
        }
    } else {
        value.round()
    }
}

fn image_patches(width: u32, height: u32) -> usize {
    let w = (width as usize).div_ceil(28);
    let h = (height as usize).div_ceil(28);
    w * h
}

/// Compute the shrunk dimensions Claude applies before tokenizing an image.
pub fn claude_image_size(width: u32, height: u32, high_tier: bool) -> (u32, u32) {
    let (max_edge, max_tokens) = if high_tier {
        (2576usize, 4784usize)
    } else {
        (1568usize, 1568usize)
    };
    let fits = |w: u32, h: u32| -> bool {
        (w as usize).div_ceil(28) * 28 <= max_edge
            && (h as usize).div_ceil(28) * 28 <= max_edge
            && image_patches(w, h) <= max_tokens
    };
    if width == 0 || height == 0 || fits(width, height) {
        return (width, height);
    }
    if height > width {
        let (tw, th) = claude_image_size(height, width, high_tier);
        return (th, tw);
    }
    let aspect = (width as f64) / (height as f64);
    let short_edge =
        |long: u32| -> u32 { round_half_to_even((long as f64) / aspect).max(1.0) as u32 };
    let mut low = 1u32;
    let mut high = width;
    while low + 1 < high {
        let mid = low + (high - low) / 2;
        if fits(mid, short_edge(mid)) {
            low = mid;
        } else {
            high = mid;
        }
    }
    (low, short_edge(low))
}

/// Estimated Claude image tokens: `ceil(w / 28) * ceil(h / 28)` after tier shrinking.
pub fn estimate_image_tokens(width: u32, height: u32, high_tier: bool) -> usize {
    let (w, h) = claude_image_size(width, height, high_tier);
    image_patches(w, h)
}

/// Image metric entry stored in a `KINO_METER_FILE` record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MeterImage {
    Dimensions { width: u32, height: u32 },
    Bytes { bytes: usize },
}

/// Measured output sizes for a single MCP tool response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultMeasure {
    pub text_chars: usize,
    pub tokens: usize,
    pub images: Vec<MeterImage>,
}

/// Measure text characters, image dimensions, and estimated tokens of an MCP `tools/call` result.
pub fn measure_result(result: &Value) -> ResultMeasure {
    let mut text_chars = 0usize;
    let mut tokens = 0usize;
    let mut images = Vec::new();

    if let Some(items) = result.get("content").and_then(Value::as_array) {
        for item in items {
            match item.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(text) = item.get("text").and_then(Value::as_str) {
                        text_chars += text.chars().count();
                        tokens += estimate_text_tokens(text);
                    }
                }
                Some("image") => {
                    if let Some(data) = item.get("data").and_then(Value::as_str) {
                        if let Ok(raw) = BASE64.decode(data)
                            && let Some((width, height)) = png_size(&raw)
                        {
                            tokens += estimate_image_tokens(width, height, true);
                            images.push(MeterImage::Dimensions { width, height });
                        } else {
                            images.push(MeterImage::Bytes {
                                bytes: (data.len() * 3) / 4,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(structured) = result.get("structuredContent") {
        let chars = serde_json::to_string(structured)
            .map(|s| s.chars().count())
            .unwrap_or(0);
        text_chars += chars;
        tokens += estimate_json_tokens(chars);
    }

    ResultMeasure {
        text_chars,
        tokens,
        images,
    }
}

/// Single JSONL line appended to `KINO_METER_FILE` for each tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeterRecord {
    pub at: String,
    pub tool: String,
    pub ms: u64,
    pub ok: bool,
    pub tokens: usize,
    pub input_chars: usize,
    pub input_tokens: usize,
    pub output_chars: usize,
    pub output_tokens: usize,
    pub images: Vec<MeterImage>,
    pub is_error: bool,
}

/// Appends JSONL call telemetry records when a meter file path is configured.
#[derive(Debug, Clone, Default)]
pub struct MeterRecorder {
    path: Option<PathBuf>,
}

impl MeterRecorder {
    /// Construct a recorder reading `KINO_METER_FILE` from the process environment.
    pub fn from_env() -> Self {
        let path = std::env::var(ENV_METER_FILE)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        Self { path }
    }

    /// Construct a recorder targeting an explicit JSONL file path.
    pub fn with_path(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
        }
    }

    /// Construct a disabled recorder.
    pub fn disabled() -> Self {
        Self { path: None }
    }

    /// Configured meter file path, if enabled.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Append one JSONL telemetry record for a completed tool call.
    pub fn record(&self, tool: &str, ms: u64, input: &Value, output: &Value) {
        let Some(path) = &self.path else {
            return;
        };
        let input_chars = serde_json::to_string(input)
            .map(|s| s.chars().count())
            .unwrap_or(2);
        let input_tokens = estimate_json_tokens(input_chars);
        let measured = measure_result(output);
        let is_error = output
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let record = MeterRecord {
            at: Utc::now().to_rfc3339(),
            tool: tool.to_string(),
            ms,
            ok: !is_error,
            tokens: input_tokens + measured.tokens,
            input_chars,
            input_tokens,
            output_chars: measured.text_chars,
            output_tokens: measured.tokens,
            images: measured.images,
            is_error,
        };
        let Ok(line) = serde_json::to_string(&record) else {
            return;
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut opts = OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        if let Ok(mut file) = opts.open(path) {
            let _ = writeln!(file, "{line}");
        }
    }
}
