//! Clean async typed wrappers, binary discovery, SHA-256 version-hash staleness verification,
//! and guaranteed `SIGKILL` cancellation for all five bundled macOS Swift helpers:
//! 1. `kino-recorder`: ScreenCaptureKit screen recording + events JSONL (`serve` mode)
//! 2. `kino-cutout`: Apple Vision foreground/person matte, `--track` object tracking, `--stabilize`
//! 3. `kino-measure`: Apple Vision optical flow, OCR, feature prints, saliency, faces, pose, `--sounds`
//! 4. `kino-frames`: VideoToolbox `VTFrameProcessor` motion blur and frame interpolation
//! 5. `kino-voice`: `AVAudioEngine` `AUSoundIsolation` offline voice isolation

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{Mutex, Notify};

use crate::PlatformError;

/// The five bundled macOS Swift helper binaries shipped with Kino.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HelperKind {
    Recorder,
    Cutout,
    Measure,
    Frames,
    Voice,
}

impl HelperKind {
    pub const ALL: [Self; 5] = [
        Self::Recorder,
        Self::Cutout,
        Self::Measure,
        Self::Frames,
        Self::Voice,
    ];

    pub fn binary_name(self) -> &'static str {
        match self {
            Self::Recorder => "kino-recorder",
            Self::Cutout => "kino-cutout",
            Self::Measure => "kino-measure",
            Self::Frames => "kino-frames",
            Self::Voice => "kino-voice",
        }
    }

    pub fn env_var(self) -> &'static str {
        match self {
            Self::Recorder => "KINO_RECORDER_HELPER",
            Self::Cutout => "KINO_CUTOUT_HELPER",
            Self::Measure => "KINO_MEASURE_HELPER",
            Self::Frames => "KINO_FRAMES_HELPER",
            Self::Voice => "KINO_VOICE_HELPER",
        }
    }

    /// Expected version identifier matching each Swift helper's `let version` / `let VERSION`.
    pub fn expected_version(self) -> &'static str {
        match self {
            Self::Recorder => "1",
            Self::Cutout => "6",
            Self::Measure => "7",
            Self::Frames => "1",
            Self::Voice => "1",
        }
    }

    /// Relative path to the helper's Swift source file in the repository.
    pub fn swift_source_relpath(self) -> &'static str {
        match self {
            Self::Recorder => "crates/kino-platform/swift/kino-recorder.swift",
            Self::Cutout => "crates/kino-platform/swift/kino-cutout.swift",
            Self::Measure => "crates/kino-platform/swift/kino-measure.swift",
            Self::Frames => "crates/kino-platform/swift/kino-frames.swift",
            Self::Voice => "crates/kino-platform/swift/kino-voice.swift",
        }
    }
}

/// Computes the lowercase 64-character SHA-256 hex digest of a file using buffered streaming I/O.
pub fn compute_file_sha256(path: &Path) -> Result<String, PlatformError> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(encode_hex(&digest))
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Result of verifying a discovered helper binary's version and SHA-256 hash against expectations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelperStaleness {
    Current {
        binary_sha256: String,
    },
    StaleHash {
        binary_sha256: String,
        expected_sha256: String,
    },
    StaleVersion {
        found_version: String,
        expected_version: String,
    },
}

impl HelperStaleness {
    pub fn is_current(&self) -> bool {
        matches!(self, Self::Current { .. })
    }
}

/// A file kino ships in `assets/` (such as `sound-library.json`): the app bundle's
/// `Contents/Resources/<name>`, else the workspace's `assets/<name>`, else the `assets/<name>` of
/// the checkout this binary was built from (a build run in place).
pub fn discover_asset(name: &str, workspace_root: Option<&Path>) -> Option<PathBuf> {
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("Resources").join(name)));
    let workspace = workspace_root.map(|root| root.join("assets").join(name));
    let built = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets")
        .join(name);
    [bundled, workspace, Some(built)]
        .into_iter()
        .flatten()
        .find(|file| file.is_file())
}

/// Discovers bundled or locally built Swift helper binaries across:
/// 1. Explicit `KINO_<NAME>_HELPER` env override (`"none"` disables the helper)
/// 2. Bundled `Contents/Resources/bin/<name>`
/// 3. Local `.local/macos-tools/helpers/<name>` and `.local/macos-tools/dist/bin/<name>`
///    (choosing the newer modification time when both local builds exist).
#[derive(Clone, Debug, Default)]
pub struct HelperDiscovery {
    pub bundle_resources_dir: Option<PathBuf>,
    pub workspace_root: Option<PathBuf>,
    pub env_overrides: HashMap<String, String>,
}

impl HelperDiscovery {
    pub fn for_current_process(workspace_root: Option<PathBuf>) -> Self {
        let bundle_resources_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| {
                exe.parent()
                    .and_then(|p| p.parent())
                    .map(|c| c.join("Resources"))
            })
            .filter(|dir| dir.is_dir());

        let mut env_overrides = HashMap::new();
        for kind in HelperKind::ALL {
            if let Ok(val) = std::env::var(kind.env_var()) {
                env_overrides.insert(kind.env_var().to_string(), val);
            }
        }

        Self {
            bundle_resources_dir,
            workspace_root,
            env_overrides,
        }
    }

    pub fn resolve(&self, kind: HelperKind) -> Option<PathBuf> {
        let name = kind.binary_name();

        if let Some(override_val) = self.env_overrides.get(kind.env_var()) {
            if override_val == "none" {
                return None;
            }
            if !override_val.is_empty() {
                let path = PathBuf::from(override_val);
                if path.exists() {
                    return Some(path);
                }
            }
        }

        if let Some(ref res_dir) = self.bundle_resources_dir {
            let bundled = res_dir.join("bin").join(name);
            if bundled.exists() {
                return Some(bundled);
            }
        }

        if let Some(ref root) = self.workspace_root {
            let local_candidates = [
                root.join(".local")
                    .join("macos-tools")
                    .join("helpers")
                    .join(name),
                root.join(".local")
                    .join("macos-tools")
                    .join("dist")
                    .join("bin")
                    .join(name),
            ];
            let mut existing: Vec<(PathBuf, SystemTime)> = local_candidates
                .into_iter()
                .filter(|p| p.exists())
                .map(|p| {
                    let mtime = std::fs::metadata(&p)
                        .and_then(|m| m.modified())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    (p, mtime)
                })
                .collect();
            existing.sort_by_key(|a| std::cmp::Reverse(a.1));
            if let Some((newest, _)) = existing.into_iter().next() {
                return Some(newest);
            }
        }

        None
    }

    /// Checks whether a helper binary matches an expected SHA-256 hash or sidecar `.sha256` file.
    pub fn check_binary_hash(
        binary_path: &Path,
        expected_sha256: Option<&str>,
    ) -> Result<HelperStaleness, PlatformError> {
        let actual = compute_file_sha256(binary_path)?;
        let expected = match expected_sha256 {
            Some(h) => Some(h.trim().to_ascii_lowercase()),
            None => {
                let sidecar = PathBuf::from(format!("{}.sha256", binary_path.display()));
                std::fs::read_to_string(sidecar)
                    .ok()
                    .and_then(|s| s.split_whitespace().next().map(|h| h.to_ascii_lowercase()))
            }
        };

        if let Some(exp) = expected
            && actual != exp
        {
            return Ok(HelperStaleness::StaleHash {
                binary_sha256: actual,
                expected_sha256: exp,
            });
        }

        Ok(HelperStaleness::Current {
            binary_sha256: actual,
        })
    }

    /// Verifies a helper's reported version string (e.g. `"kino-cutout 5"` or `"5"`) against
    /// `kind.expected_version()`.
    pub fn check_reported_version(
        kind: HelperKind,
        reported: &str,
        binary_sha256: String,
    ) -> HelperStaleness {
        let expected = kind.expected_version();
        let trimmed = reported.trim();
        let version_token = trimmed
            .strip_prefix(kind.binary_name())
            .map(str::trim)
            .unwrap_or(trimmed);

        if version_token == expected {
            return HelperStaleness::Current { binary_sha256 };
        }
        if let (Ok(have), Ok(want)) = (version_token.parse::<u32>(), expected.parse::<u32>())
            && have >= want
        {
            return HelperStaleness::Current { binary_sha256 };
        }
        HelperStaleness::StaleVersion {
            found_version: version_token.to_string(),
            expected_version: expected.to_string(),
        }
    }
}

/// Cooperative cancellation token that immediately triggers `SIGKILL` cleanup of running helpers.
#[derive(Clone, Debug, Default)]
pub struct CancellationToken {
    canceled: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        if !self.canceled.swap(true, Ordering::AcqRel) {
            self.notify.notify_waiters();
        }
    }

    pub fn is_canceled(&self) -> bool {
        self.canceled.load(Ordering::Acquire)
    }

    pub async fn cancelled(&self) {
        if self.is_canceled() {
            return;
        }
        let notified = self.notify.notified();
        if self.is_canceled() {
            return;
        }
        notified.await;
    }
}

/// Immediately sends `SIGKILL` to `child` and reaps it so no helper process can linger.
pub async fn sigkill_and_reap(child: &mut Child) {
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}

/// Runs a helper command to completion, enforcing `cancel` with immediate `SIGKILL` termination.
async fn run_helper_command(
    binary: &Path,
    args: &[String],
    stdin_bytes: Option<&[u8]>,
    cancel: Option<&CancellationToken>,
) -> Result<Vec<u8>, PlatformError> {
    if cancel.is_some_and(CancellationToken::is_canceled) {
        return Err(PlatformError::Canceled(
            "helper canceled before start".into(),
        ));
    }

    let mut cmd = Command::new(binary);
    cmd.args(args)
        .stdin(if stdin_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd.spawn()?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| PlatformError::Platform("missing helper stdout".into()))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| PlatformError::Platform("missing helper stderr".into()))?;

    let write_task = if let Some(input) = stdin_bytes {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| PlatformError::Platform("missing helper stdin".into()))?;
        let owned = input.to_vec();
        Some(tokio::spawn(async move {
            let _ = stdin.write_all(&owned).await;
            let _ = stdin.shutdown().await;
        }))
    } else {
        None
    };

    let read_out = tokio::spawn(async move {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf).await;
        buf
    });
    let read_err = tokio::spawn(async move {
        let mut buf = String::new();
        let _ = stderr.read_to_string(&mut buf).await;
        buf
    });

    let status = if let Some(token) = cancel {
        tokio::select! {
            status = child.wait() => status?,
            _ = token.cancelled() => {
                sigkill_and_reap(&mut child).await;
                if let Some(wt) = write_task {
                    wt.abort();
                }
                read_out.abort();
                read_err.abort();
                return Err(PlatformError::Canceled(format!(
                    "{} canceled via SIGKILL",
                    binary.display()
                )));
            }
        }
    } else {
        child.wait().await?
    };

    if let Some(wt) = write_task {
        let _ = wt.await;
    }
    let out_bytes = read_out.await.unwrap_or_default();
    let err_text = read_err.await.unwrap_or_default();

    if !status.success() {
        let msg = err_text
            .trim()
            .lines()
            .last()
            .unwrap_or("helper exited with error");
        return Err(PlatformError::Platform(format!(
            "{} failed ({:?}): {msg}",
            binary.display(),
            status.code()
        )));
    }

    Ok(out_bytes)
}

// ============================================================================
// 1. kino-recorder (ScreenCaptureKit + JSONL serve session -> .recording.json)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecorderPermissions {
    pub screen: bool,
    pub accessibility: bool,
    pub input_monitoring: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecorderDisplay {
    pub id: u32,
    #[serde(default)]
    pub main: bool,
    pub width: f64,
    pub height: f64,
    #[serde(default = "default_one")]
    pub scale: f64,
    #[serde(default)]
    pub fps: f64,
}

fn default_one() -> f64 {
    1.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecorderWindow {
    pub id: u32,
    pub app: String,
    #[serde(default)]
    pub title: String,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub on_screen: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecorderStartParams {
    pub folder: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keys: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caret: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecorderMarkResult {
    pub label: String,
    #[serde(default)]
    pub t: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecordingFolderData {
    pub meta: Value,
    pub events: Vec<Value>,
    pub video_path: PathBuf,
}

struct RecorderSession {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    async_events: Vec<Value>,
}

/// Async typed wrapper around `kino-recorder serve` JSON-lines protocol.
pub struct RecorderHelper {
    binary_path: PathBuf,
    session: Mutex<Option<RecorderSession>>,
}

impl RecorderHelper {
    pub fn new(binary_path: impl Into<PathBuf>) -> Self {
        Self {
            binary_path: binary_path.into(),
            session: Mutex::new(None),
        }
    }

    pub fn binary_path(&self) -> &Path {
        &self.binary_path
    }

    async fn ensure_session<'a>(
        binary: &Path,
        slot: &'a mut Option<RecorderSession>,
    ) -> Result<&'a mut RecorderSession, PlatformError> {
        if slot.is_some() {
            return Ok(slot.as_mut().expect("present"));
        }
        let mut child = Command::new(binary)
            .arg("serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| PlatformError::Platform("missing kino-recorder stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| PlatformError::Platform("missing kino-recorder stdout".into()))?;
        let mut reader = BufReader::new(stdout);

        let ready_res = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let mut line = String::new();
                let n = reader.read_line(&mut line).await?;
                if n == 0 {
                    return Err(PlatformError::Platform(
                        "kino-recorder exited before ready".into(),
                    ));
                }
                if let Ok(val) = serde_json::from_str::<Value>(line.trim())
                    && val.get("event").and_then(Value::as_str) == Some("ready")
                {
                    return Ok(());
                }
            }
        })
        .await;

        match ready_res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                sigkill_and_reap(&mut child).await;
                return Err(e);
            }
            Err(_) => {
                sigkill_and_reap(&mut child).await;
                return Err(PlatformError::Timeout {
                    timeout_ms: 5000,
                    context: "kino-recorder serve ready".into(),
                });
            }
        }

        *slot = Some(RecorderSession {
            child,
            stdin,
            stdout: reader,
            next_id: 1,
            async_events: Vec::new(),
        });
        Ok(slot.as_mut().expect("just inserted"))
    }

    pub async fn call(
        &self,
        method: &str,
        params: Value,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value, PlatformError> {
        let mut guard = self.session.lock().await;
        let session = Self::ensure_session(&self.binary_path, &mut guard).await?;
        let id = session.next_id;
        session.next_id += 1;

        let line = format!(
            "{}\n",
            json!({ "id": id, "method": method, "params": params })
        );
        session.stdin.write_all(line.as_bytes()).await?;
        session.stdin.flush().await?;

        let read_fut = async {
            loop {
                let mut resp_line = String::new();
                let n = session.stdout.read_line(&mut resp_line).await?;
                if n == 0 {
                    return Err(PlatformError::Platform(
                        "kino-recorder closed stdout unexpectedly".into(),
                    ));
                }
                let Ok(msg) = serde_json::from_str::<Value>(resp_line.trim()) else {
                    continue;
                };
                if msg.get("event").is_some() {
                    session.async_events.push(msg);
                    continue;
                }
                if msg.get("id").and_then(Value::as_u64) == Some(id) {
                    if let Some(err) = msg.get("error") {
                        let m = err
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("recorder error");
                        return Err(PlatformError::Platform(m.to_string()));
                    }
                    return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                }
            }
        };

        if let Some(token) = cancel {
            tokio::select! {
                res = read_fut => res,
                _ = token.cancelled() => {
                    if let Some(mut s) = guard.take() {
                        sigkill_and_reap(&mut s.child).await;
                    }
                    Err(PlatformError::Canceled("kino-recorder canceled via SIGKILL".into()))
                }
            }
        } else {
            read_fut.await
        }
    }

    pub async fn permissions(&self) -> Result<RecorderPermissions, PlatformError> {
        let val = self.call("permissions", json!({}), None).await?;
        Ok(serde_json::from_value(val)?)
    }

    pub async fn displays(&self) -> Result<Vec<RecorderDisplay>, PlatformError> {
        let val = self.call("displays", json!({}), None).await?;
        let list = val
            .get("displays")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        Ok(serde_json::from_value(list)?)
    }

    pub async fn windows(&self, app: Option<&str>) -> Result<Vec<RecorderWindow>, PlatformError> {
        let params = match app {
            Some(a) => json!({ "app": a }),
            None => json!({}),
        };
        let val = self.call("windows", params, None).await?;
        let list = val
            .get("windows")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        Ok(serde_json::from_value(list)?)
    }

    pub async fn start(
        &self,
        params: &RecorderStartParams,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value, PlatformError> {
        self.call("start", serde_json::to_value(params)?, cancel)
            .await
    }

    pub async fn mark(&self, label: &str) -> Result<RecorderMarkResult, PlatformError> {
        let val = self.call("mark", json!({ "label": label }), None).await?;
        Ok(serde_json::from_value(val)?)
    }

    pub async fn pause(&self) -> Result<Value, PlatformError> {
        self.call("pause", json!({}), None).await
    }

    pub async fn resume(&self) -> Result<Value, PlatformError> {
        self.call("resume", json!({}), None).await
    }

    pub async fn stop(&self, reason: &str) -> Result<Value, PlatformError> {
        self.call("stop", json!({ "reason": reason }), None).await
    }

    pub async fn drain_events(&self) -> Vec<Value> {
        let mut guard = self.session.lock().await;
        guard
            .as_mut()
            .map(|s| std::mem::take(&mut s.async_events))
            .unwrap_or_default()
    }

    /// Terminates the `kino-recorder` child cleanly (or with `SIGKILL` if unresponsive).
    pub async fn close(&self) {
        let mut guard = self.session.lock().await;
        if let Some(mut s) = guard.take() {
            drop(s.stdin);
            if tokio::time::timeout(Duration::from_secs(2), s.child.wait())
                .await
                .is_err()
            {
                sigkill_and_reap(&mut s.child).await;
            }
        }
    }

    /// Reads `recording.json`, `events.jsonl` (skipping a truncated trailing line), and resolves
    /// the recorded `screen.mp4` path from a `.kinorec` folder.
    pub fn read_recording_folder(folder: &Path) -> Result<RecordingFolderData, PlatformError> {
        let meta_text = std::fs::read_to_string(folder.join("recording.json"))?;
        let meta: Value = serde_json::from_str(&meta_text)?;
        let mut events = Vec::new();
        if let Ok(events_text) = std::fs::read_to_string(folder.join("events.jsonl")) {
            for line in events_text.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(ev) = serde_json::from_str::<Value>(trimmed) {
                    events.push(ev);
                }
            }
        }
        let video_path = folder.join(
            meta.get("video")
                .and_then(|v| v.get("file"))
                .and_then(Value::as_str)
                .unwrap_or("screen.mp4"),
        );
        Ok(RecordingFolderData {
            meta,
            events,
            video_path,
        })
    }
}

// ============================================================================
// 2. kino-cutout (Apple Vision matte, --track object tracking, --stabilize)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CutoutEngine {
    Subject,
    Person,
}

impl CutoutEngine {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Subject => "subject",
            Self::Person => "person",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CutoutEnginesInfo {
    pub version: String,
    #[serde(rename = "macOS")]
    pub mac_os: String,
    pub subject: bool,
    pub person: bool,
    #[serde(default)]
    pub track: bool,
    #[serde(default)]
    pub stabilize: bool,
    #[serde(default)]
    pub pick: bool,
    #[serde(default)]
    pub depth: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrackedBox {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub c: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StabilizeMotionSample {
    pub x: f64,
    pub y: f64,
    pub rotation_rad: f64,
    pub scale: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StabilizeRenderResult {
    pub frames: usize,
}

/// Async typed wrapper around `kino-cutout`.
pub struct CutoutHelper {
    binary_path: PathBuf,
}

impl CutoutHelper {
    pub fn new(binary_path: impl Into<PathBuf>) -> Self {
        Self {
            binary_path: binary_path.into(),
        }
    }

    pub fn binary_path(&self) -> &Path {
        &self.binary_path
    }

    pub async fn engines(
        &self,
        cancel: Option<&CancellationToken>,
    ) -> Result<CutoutEnginesInfo, PlatformError> {
        let out =
            run_helper_command(&self.binary_path, &["--engines".into()], None, cancel).await?;
        Ok(serde_json::from_slice(&out)?)
    }

    /// Runs foreground or person matte extraction on one or more raw BGRA frames (`w * h * 4` bytes each).
    /// Returns `w * h` matte bytes per frame (or `2 * w * h` when `instances` is `true`).
    pub async fn cut_bgra_frames(
        &self,
        width: u32,
        height: u32,
        engine: CutoutEngine,
        instances: bool,
        bgra_bytes: &[u8],
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<u8>, PlatformError> {
        let mut args = vec![
            "--width".into(),
            width.to_string(),
            "--height".into(),
            height.to_string(),
            "--engine".into(),
            engine.as_str().into(),
        ];
        if instances {
            args.push("--instances".into());
        }
        run_helper_command(&self.binary_path, &args, Some(bgra_bytes), cancel).await
    }

    /// Runs Vision `VNTrackObjectRequest` (`--track`) over raw BGRA frames.
    pub async fn track_bgra_frames(
        &self,
        width: u32,
        height: u32,
        initial_box: [f64; 4],
        bgra_bytes: &[u8],
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<TrackedBox>, PlatformError> {
        let box_arg = format!(
            "{:.5},{:.5},{:.5},{:.5}",
            initial_box[0], initial_box[1], initial_box[2], initial_box[3]
        );
        let args = vec![
            "--track".into(),
            "--width".into(),
            width.to_string(),
            "--height".into(),
            height.to_string(),
            "--box".into(),
            box_arg,
        ];
        let out = run_helper_command(&self.binary_path, &args, Some(bgra_bytes), cancel).await?;
        let text = String::from_utf8_lossy(&out);
        let mut boxes = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            boxes.push(serde_json::from_str::<TrackedBox>(trimmed)?);
        }
        Ok(boxes)
    }

    /// Measures inter-frame homographic camera motion (`--stabilize motion`).
    pub async fn stabilize_motion(
        &self,
        input_video: &Path,
        side: u32,
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<StabilizeMotionSample>, PlatformError> {
        let args = vec![
            "--stabilize".into(),
            "motion".into(),
            "--input".into(),
            input_video.display().to_string(),
            "--side".into(),
            side.to_string(),
        ];
        let out = run_helper_command(&self.binary_path, &args, None, cancel).await?;
        let text = String::from_utf8_lossy(&out);
        let mut samples = Vec::new();
        for line in text.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() == 5 && parts[0] == "m" {
                let x = parts[1].parse::<f64>().unwrap_or(0.0);
                let y = parts[2].parse::<f64>().unwrap_or(0.0);
                let r = parts[3].parse::<f64>().unwrap_or(0.0);
                let s = parts[4].parse::<f64>().unwrap_or(1.0);
                samples.push(StabilizeMotionSample {
                    x,
                    y,
                    rotation_rad: r,
                    scale: s,
                });
            }
        }
        Ok(samples)
    }

    /// Renders a stabilized H.264 copy (`--stabilize render`).
    pub async fn stabilize_render(
        &self,
        input_video: &Path,
        output_mp4: &Path,
        transforms_file: &Path,
        zoom: f64,
        cancel: Option<&CancellationToken>,
    ) -> Result<StabilizeRenderResult, PlatformError> {
        let args = vec![
            "--stabilize".into(),
            "render".into(),
            "--input".into(),
            input_video.display().to_string(),
            "--output".into(),
            output_mp4.display().to_string(),
            "--transforms".into(),
            transforms_file.display().to_string(),
            "--zoom".into(),
            format!("{zoom:.5}"),
        ];
        let out = run_helper_command(&self.binary_path, &args, None, cancel).await?;
        Ok(serde_json::from_slice(&out)?)
    }
}

// ============================================================================
// 3. kino-measure (Vision flow, OCR, prints, saliency, faces, pose, --sounds)
// ============================================================================

/// Job bitmask sent as the leading byte before each BGRA frame to `kino-measure`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MeasureJobs(pub u16);

impl MeasureJobs {
    pub const FLOW: u16 = 1;
    pub const TEXT: u16 = 2;
    pub const PRINT: u16 = 4;
    pub const SALIENCY: u16 = 8;
    pub const FACES: u16 = 16;
    pub const PEOPLE: u16 = 32;
    pub const FOREGROUND: u16 = 64;
    pub const SHAPE: u16 = 128;
    pub const LIPS: u16 = 256;

    pub const fn new(bits: u16) -> Self {
        Self(bits)
    }

    pub const fn with(self, flag: u16) -> Self {
        Self(self.0 | flag)
    }

    pub const fn bits(self) -> u16 {
        self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeasureAbilities {
    pub version: String,
    #[serde(rename = "macOS")]
    pub mac_os: String,
    pub flow: bool,
    pub text: bool,
    pub print: bool,
    pub saliency: bool,
    #[serde(default)]
    pub faces: bool,
    #[serde(default)]
    pub people: bool,
    #[serde(default)]
    pub foreground: bool,
    /// The gap between a face's lips (version 7 and up).
    #[serde(default)]
    pub lips: bool,
    #[serde(default)]
    pub shape: bool,
    #[serde(default)]
    pub sounds: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeasureFrameAnswer {
    pub i: usize,
    #[serde(default)]
    pub flow: Option<Value>,
    #[serde(default)]
    pub text: Option<Value>,
    #[serde(default)]
    pub print: Option<Value>,
    #[serde(default)]
    pub saliency: Option<Value>,
    #[serde(default)]
    pub faces: Option<Value>,
    #[serde(default)]
    pub people: Option<Value>,
    #[serde(default)]
    pub foreground: Option<Value>,
    #[serde(default)]
    pub shape: Option<Value>,
    pub lips: Option<Value>,
    #[serde(default)]
    pub errors: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SoundWindow {
    pub t: f64,
    pub d: f64,
    pub top: Vec<(String, f64)>,
    pub db: f64,
}

/// Async typed wrapper around `kino-measure`.
pub struct MeasureHelper {
    binary_path: PathBuf,
}

impl MeasureHelper {
    pub fn new(binary_path: impl Into<PathBuf>) -> Self {
        Self {
            binary_path: binary_path.into(),
        }
    }

    pub fn binary_path(&self) -> &Path {
        &self.binary_path
    }

    pub async fn abilities(
        &self,
        cancel: Option<&CancellationToken>,
    ) -> Result<MeasureAbilities, PlatformError> {
        let out =
            run_helper_command(&self.binary_path, &["--abilities".into()], None, cancel).await?;
        Ok(serde_json::from_slice(&out)?)
    }

    /// Measures one or more `(MeasureJobs, bgra_frame)` tuples using Apple Vision.
    pub async fn measure_frames(
        &self,
        width: u32,
        height: u32,
        frames: &[(MeasureJobs, &[u8])],
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<MeasureFrameAnswer>, PlatformError> {
        let frame_bytes = (width as usize) * (height as usize) * 4;
        let mut payload = Vec::with_capacity(frames.len() * (frame_bytes + 2));
        for (jobs, bgra) in frames {
            if bgra.len() != frame_bytes {
                return Err(PlatformError::Platform(format!(
                    "expected {frame_bytes} BGRA bytes, got {}",
                    bgra.len()
                )));
            }
            payload.extend_from_slice(&jobs.bits().to_le_bytes());
            payload.extend_from_slice(bgra);
        }

        let args = vec![
            "--width".into(),
            width.to_string(),
            "--height".into(),
            height.to_string(),
        ];
        let out = run_helper_command(&self.binary_path, &args, Some(&payload), cancel).await?;
        let text = String::from_utf8_lossy(&out);
        let mut results = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            results.push(serde_json::from_str::<MeasureFrameAnswer>(trimmed)?);
        }
        Ok(results)
    }

    /// Classifies mono 32-bit float little-endian PCM audio via Apple SoundAnalysis (`--sounds`).
    pub async fn classify_sounds(
        &self,
        pcm_f32le: &[u8],
        sample_rate: u32,
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<SoundWindow>, PlatformError> {
        let args = vec!["--sounds".into(), "--rate".into(), sample_rate.to_string()];
        let out = run_helper_command(&self.binary_path, &args, Some(pcm_f32le), cancel).await?;
        let text = String::from_utf8_lossy(&out);
        let mut windows = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(window) = serde_json::from_str::<SoundWindow>(trimmed) {
                windows.push(window);
            }
        }
        Ok(windows)
    }
}

// ============================================================================
// 4. kino-frames (VideoToolbox VTFrameProcessor motion blur & interpolation)
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FramesAbilities {
    pub blur: bool,
    pub inbetween: bool,
    #[serde(rename = "macOS")]
    pub mac_os: String,
}

/// Parameters for VideoToolbox motion blur and frame interpolation via `kino-frames`.
#[derive(Clone, Debug)]
pub struct FramesProcessRequest<'a> {
    pub width: u32,
    pub height: u32,
    pub count: usize,
    pub factor: u32,
    pub strengths: &'a [u8],
    pub bgra_bytes: &'a [u8],
}

/// Async typed wrapper around `kino-frames`.
pub struct FramesHelper {
    binary_path: PathBuf,
}

impl FramesHelper {
    pub fn new(binary_path: impl Into<PathBuf>) -> Self {
        Self {
            binary_path: binary_path.into(),
        }
    }

    pub fn binary_path(&self) -> &Path {
        &self.binary_path
    }

    pub async fn abilities(
        &self,
        cancel: Option<&CancellationToken>,
    ) -> Result<FramesAbilities, PlatformError> {
        let out =
            run_helper_command(&self.binary_path, &["--abilities".into()], None, cancel).await?;
        Ok(serde_json::from_slice(&out)?)
    }

    /// Runs VideoToolbox motion blur and/or frame interpolation over `request.count` BGRA frames.
    ///
    /// Returns `((count - 1) * factor.max(1) + 1) * width * height * 4` raw BGRA bytes.
    pub async fn process_frames(
        &self,
        request: &FramesProcessRequest<'_>,
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<u8>, PlatformError> {
        let mut args = vec![
            "--width".into(),
            request.width.to_string(),
            "--height".into(),
            request.height.to_string(),
            "--count".into(),
            request.count.to_string(),
            "--factor".into(),
            request.factor.max(1).to_string(),
        ];
        if !request.strengths.is_empty() {
            let joined = request
                .strengths
                .iter()
                .map(|s| s.min(&100).to_string())
                .collect::<Vec<_>>()
                .join(",");
            args.push("--strengths".into());
            args.push(joined);
        }
        run_helper_command(&self.binary_path, &args, Some(request.bgra_bytes), cancel).await
    }
}

// ============================================================================
// 5. kino-voice (AVAudioEngine AUSoundIsolation)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceIsolationMode {
    HighQuality,
    Voice,
}

impl VoiceIsolationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HighQuality => "high-quality",
            Self::Voice => "voice",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoiceIsolationResult {
    pub mode: String,
    #[serde(rename = "macOS")]
    pub mac_os: String,
    #[serde(default)]
    pub frames: Option<u64>,
}

/// Async typed wrapper around `kino-voice`.
pub struct VoiceHelper {
    binary_path: PathBuf,
}

impl VoiceHelper {
    pub fn new(binary_path: impl Into<PathBuf>) -> Self {
        Self {
            binary_path: binary_path.into(),
        }
    }

    pub fn binary_path(&self) -> &Path {
        &self.binary_path
    }

    /// Runs offline `AUSoundIsolation` on a 48 kHz mono 32-bit float WAV file.
    pub async fn isolate(
        &self,
        input_wav: &Path,
        output_wav: &Path,
        mode: VoiceIsolationMode,
        cancel: Option<&CancellationToken>,
    ) -> Result<VoiceIsolationResult, PlatformError> {
        let args = vec![
            input_wav.display().to_string(),
            output_wav.display().to_string(),
            "--mode".into(),
            mode.as_str().into(),
        ];
        let out = run_helper_command(&self.binary_path, &args, None, cancel).await?;
        let text = String::from_utf8_lossy(&out);
        for line in text.lines() {
            if let Some(json_part) = line.trim().strip_prefix("result ") {
                return Ok(serde_json::from_str::<VoiceIsolationResult>(json_part)?);
            }
        }
        Err(PlatformError::Platform(
            "kino-voice finished without reporting a result line".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_discovery_respects_env_none_bundle_and_newest_local_build() {
        let base =
            std::env::temp_dir().join(format!("kino-platform-helpers-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);

        let resources = base.join("App.app/Contents/Resources");
        let bundled_bin = resources.join("bin");
        let local_helpers = base.join(".local/macos-tools/helpers");
        let local_dist = base.join(".local/macos-tools/dist/bin");
        std::fs::create_dir_all(&bundled_bin).unwrap();
        std::fs::create_dir_all(&local_helpers).unwrap();
        std::fs::create_dir_all(&local_dist).unwrap();

        let dist_cutout = local_dist.join("kino-cutout");
        let helper_cutout = local_helpers.join("kino-cutout");
        std::fs::write(&dist_cutout, b"dist-v1").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&helper_cutout, b"helpers-v2").unwrap();

        // 1. Without bundle or env override, newer local build wins.
        let discovery = HelperDiscovery {
            bundle_resources_dir: None,
            workspace_root: Some(base.clone()),
            env_overrides: HashMap::new(),
        };
        assert_eq!(
            discovery.resolve(HelperKind::Cutout),
            Some(helper_cutout.clone())
        );

        // 2. Bundled Contents/Resources/bin takes priority over local builds.
        let bundled_cutout = bundled_bin.join("kino-cutout");
        std::fs::write(&bundled_cutout, b"bundled-v3").unwrap();
        let bundled_discovery = HelperDiscovery {
            bundle_resources_dir: Some(resources.clone()),
            workspace_root: Some(base.clone()),
            env_overrides: HashMap::new(),
        };
        assert_eq!(
            bundled_discovery.resolve(HelperKind::Cutout),
            Some(bundled_cutout.clone())
        );

        // 3. Explicit env override "none" disables helper discovery.
        let mut disabled_env = HashMap::new();
        disabled_env.insert("KINO_CUTOUT_HELPER".into(), "none".into());
        let disabled_discovery = HelperDiscovery {
            bundle_resources_dir: Some(resources),
            workspace_root: Some(base.clone()),
            env_overrides: disabled_env,
        };
        assert_eq!(disabled_discovery.resolve(HelperKind::Cutout), None);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sha256_and_version_staleness_checks_detect_mismatch() {
        let dir =
            std::env::temp_dir().join(format!("kino-platform-hash-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let bin = dir.join("kino-measure");
        std::fs::write(&bin, b"kino-measure-binary-bytes").unwrap();
        let sha = compute_file_sha256(&bin).expect("sha256");
        assert_eq!(sha.len(), 64);

        let current = HelperDiscovery::check_binary_hash(&bin, Some(&sha)).unwrap();
        assert!(current.is_current());

        let stale = HelperDiscovery::check_binary_hash(&bin, Some("0000")).unwrap();
        assert!(matches!(stale, HelperStaleness::StaleHash { .. }));

        // Version check matches expected ("7") and flags older versions ("4") as stale.
        assert!(
            HelperDiscovery::check_reported_version(
                HelperKind::Measure,
                "kino-measure 7",
                sha.clone()
            )
            .is_current()
        );
        assert!(matches!(
            HelperDiscovery::check_reported_version(HelperKind::Measure, "kino-measure 4", sha),
            HelperStaleness::StaleVersion { .. }
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_token_kills_running_helper_via_sigkill() {
        let token = CancellationToken::new();
        let cancel_clone = token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            cancel_clone.cancel();
        });

        let start = std::time::Instant::now();
        let res =
            run_helper_command(Path::new("/bin/sleep"), &["30".into()], None, Some(&token)).await;
        assert!(matches!(res, Err(PlatformError::Canceled(_))));
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "SIGKILL cancellation should finish promptly"
        );
    }

    #[test]
    fn read_recording_folder_skips_truncated_event_line() {
        let dir = std::env::temp_dir().join(format!(
            "kino-platform-recfolder-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(
            dir.join("recording.json"),
            r#"{"state":"stopped","video":{"file":"screen.mp4"},"duration":3.5}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("events.jsonl"),
            "{\"t\":0.5,\"kind\":\"click\"}\n{\"t\":1.2,\"kind\":\"mark\",\"label\":\"Export\"}\n{\"t\":2.0,\"truncated",
        )
        .unwrap();

        let data = RecorderHelper::read_recording_folder(&dir).expect("read recording folder");
        assert_eq!(data.events.len(), 2);
        assert_eq!(data.video_path, dir.join("screen.mp4"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn recorder_helper_serve_session_handles_jsonl_calls() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "kino-platform-recserve-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mock = dir.join("mock-recorder.sh");
        std::fs::write(
            &mock,
            r#"#!/bin/sh
echo '{"event":"ready"}'
while IFS= read -r line; do
  case "$line" in
    *'"method":"permissions"'*)
      echo '{"id":1,"result":{"screen":true,"accessibility":false,"inputMonitoring":true}}'
      ;;
    *'"method":"mark"'*)
      echo '{"event":"tick","t":1.0}'
      echo '{"id":2,"result":{"label":"Open Export","t":1.25}}'
      ;;
  esac
done
"#,
        )
        .unwrap();
        std::fs::set_permissions(&mock, std::fs::Permissions::from_mode(0o755)).unwrap();

        let helper = RecorderHelper::new(&mock);
        let perms = helper.permissions().await.expect("permissions");
        assert!(perms.screen);
        assert!(!perms.accessibility);
        assert!(perms.input_monitoring);

        let mark = helper.mark("Open Export").await.expect("mark");
        assert_eq!(mark.label, "Open Export");
        assert!((mark.t - 1.25).abs() < 1e-6);

        let events = helper.drain_events().await;
        assert_eq!(events.len(), 1);

        helper.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn measure_jobs_bitmask_combines_flags() {
        let jobs = MeasureJobs::new(MeasureJobs::FLOW)
            .with(MeasureJobs::TEXT)
            .with(MeasureJobs::SALIENCY)
            .with(MeasureJobs::FACES)
            .with(MeasureJobs::PEOPLE);
        assert_eq!(jobs.bits(), 1 | 2 | 8 | 16 | 32);
    }

    #[test]
    fn all_swift_helper_sources_live_under_kino_platform_swift() {
        let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .to_path_buf();
        for kind in HelperKind::ALL {
            let rel = kind.swift_source_relpath();
            assert!(
                rel.starts_with("crates/kino-platform/swift/"),
                "{rel} should live under crates/kino-platform/swift/"
            );
            let full = workspace_root.join(rel);
            assert!(full.is_file(), "missing Swift source: {}", full.display());
        }
    }
}
