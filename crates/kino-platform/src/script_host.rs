//! Isolated macOS `WKWebView` script and `.riv` host client (`swift/kino-script-host.swift`).
//!
//! Spawns the compiled `kino-script-host` binary, speaks its JSON-lines stdin/stdout protocol,
//! reads raw RGBA frames from POSIX shared memory (`shm_open` / `mmap`), enforces `setupMs: 5000`
//! and `drawMs: 2000` timeouts, and automatically `SIGKILL`s, reaps, and respawns the child host
//! on hangs so zero private WebKit selectors are required when the parent reaps.

use std::collections::HashMap;
use std::ffi::CString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

use crate::PlatformError;

/// Default script load + `setup(layer)` timeout (5000 ms).
pub const DEFAULT_SETUP_TIMEOUT_MS: u64 = 5_000;
/// Default single `draw(frame)` timeout (2000 ms).
pub const DEFAULT_DRAW_TIMEOUT_MS: u64 = 2_000;
/// Default cold-start wait for `kino-script-host` to print its `ready` line.
pub const DEFAULT_STARTUP_TIMEOUT_MS: u64 = 10_000;

/// Configuration for spawning `kino-script-host`.
#[derive(Clone, Debug)]
pub struct ScriptHostConfig {
    pub binary_path: PathBuf,
    pub libs_dir: PathBuf,
    /// Activation policy passed to `--policy` (`"prohibited"` or `"accessory"`).
    pub policy: String,
    pub setup_ms: u64,
    pub draw_ms: u64,
    pub startup_ms: u64,
    /// Extra grace added to the parent-side watchdog before force-killing a hung child process.
    pub parent_timeout_grace_ms: u64,
}

impl ScriptHostConfig {
    pub fn new(binary_path: impl Into<PathBuf>, libs_dir: impl Into<PathBuf>) -> Self {
        Self {
            binary_path: binary_path.into(),
            libs_dir: libs_dir.into(),
            policy: "prohibited".into(),
            setup_ms: DEFAULT_SETUP_TIMEOUT_MS,
            draw_ms: DEFAULT_DRAW_TIMEOUT_MS,
            startup_ms: DEFAULT_STARTUP_TIMEOUT_MS,
            parent_timeout_grace_ms: 500,
        }
    }
}

/// Request to mount an ES module script (Canvas2D, Three.js, or Rive `.riv` loader).
#[derive(Clone, Debug)]
pub struct MountScriptRequest {
    pub script: String,
    pub width: u32,
    pub height: u32,
    pub pixel_ratio: f64,
    pub name: String,
    pub canvas_mode: Option<String>,
    pub force_preserve_drawing_buffer: bool,
    /// Binary assets (`.glb`, `.riv`, etc.) keyed by name; base64-encoded for the host.
    pub models: HashMap<String, Vec<u8>>,
    pub setup_ms: Option<u64>,
}

impl MountScriptRequest {
    pub fn new(script: impl Into<String>, width: u32, height: u32) -> Self {
        Self {
            script: script.into(),
            width,
            height,
            pixel_ratio: 1.0,
            name: String::new(),
            canvas_mode: Some("dom".into()),
            force_preserve_drawing_buffer: false,
            models: HashMap::new(),
            setup_ms: None,
        }
    }
}

/// Result returned by a successful `mount` call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MountScriptResult {
    pub context: String,
    pub mount_ms: f64,
    pub total_ms: f64,
}

/// Request to draw a single deterministic frame at `time`.
#[derive(Clone, Debug)]
pub struct DrawFrameRequest {
    pub time: f64,
    pub duration: f64,
    /// `time` over `duration`, 0 to 1 (1 for a stretch of no length).
    pub progress: f64,
    /// The camera of a layer that stands in a filmed place: 16 numbers, column by column.
    pub camera: Option<Value>,
    pub fps: f64,
    pub width: u32,
    pub height: u32,
    pub values: Map<String, Value>,
    pub readback: Option<String>,
    pub draw_ms: Option<u64>,
}

impl DrawFrameRequest {
    pub fn new(time: f64, duration: f64, fps: f64, width: u32, height: u32) -> Self {
        Self {
            time,
            duration,
            camera: None,
            progress: if duration > 0.0 {
                (time / duration).clamp(0.0, 1.0)
            } else {
                1.0
            },
            fps,
            width,
            height,
            values: Map::new(),
            readback: Some("auto".into()),
            draw_ms: None,
        }
    }
}

/// Raw RGBA frame read from POSIX shared memory after `draw`.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawFrameResult {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub empty: bool,
    pub context: String,
    pub readback: String,
    pub draw_js_ms: f64,
    pub readback_ms: f64,
    pub total_ms: f64,
    pub shm_write_ms: f64,
}

/// Startup handshake emitted by `kino-script-host`.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptHostReadyInfo {
    pub cold_start_ms: f64,
    pub policy: String,
    pub shm: String,
    pub pid: i32,
    #[serde(default)]
    pub web_content_pid: i32,
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Cross-platform trait for isolated script & `.riv` frame hosts.
pub trait ScriptHost: Send + Sync {
    fn mount(
        &self,
        request: MountScriptRequest,
    ) -> BoxFuture<'_, Result<MountScriptResult, PlatformError>>;

    fn draw(
        &self,
        request: DrawFrameRequest,
    ) -> BoxFuture<'_, Result<DrawFrameResult, PlatformError>>;

    fn shutdown(&self) -> BoxFuture<'_, Result<(), PlatformError>>;
}

/// Encodes raw bytes to standard Base64 (used for `.riv` / `.glb` model payloads).
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// POSIX shared-memory (`shm_open` / `mmap`) reader for the pictures a helper writes: raw RGBA
/// frames from `kino-script-host` and the live picture from `kino-recorder` (`live_picture.rs`).
#[cfg(unix)]
pub(crate) struct ShmFrameReader {
    name: String,
    fd: std::ffi::c_int,
    ptr: *mut std::ffi::c_void,
    mapped_len: usize,
}

#[cfg(unix)]
// SAFETY: `ShmFrameReader` is only accessed through `tokio::sync::Mutex` (exclusive access) and
// wraps an OS file descriptor + read-only `mmap` mapping.
unsafe impl Send for ShmFrameReader {}

#[cfg(unix)]
impl ShmFrameReader {
    const O_RDONLY: std::ffi::c_int = 0;
    const PROT_READ: std::ffi::c_int = 1;
    const MAP_SHARED: std::ffi::c_int = 1;

    pub(crate) fn new() -> Self {
        Self {
            name: String::new(),
            fd: -1,
            ptr: std::ptr::null_mut(),
            mapped_len: 0,
        }
    }

    pub(crate) fn reset(&mut self) {
        unsafe extern "C" {
            fn munmap(addr: *mut std::ffi::c_void, len: usize) -> std::ffi::c_int;
            fn close(fd: std::ffi::c_int) -> std::ffi::c_int;
        }
        if !self.ptr.is_null() && self.mapped_len > 0 {
            unsafe {
                let _ = munmap(self.ptr, self.mapped_len);
            }
        }
        self.ptr = std::ptr::null_mut();
        self.mapped_len = 0;
        if self.fd >= 0 {
            unsafe {
                let _ = close(self.fd);
            }
            self.fd = -1;
        }
        self.name.clear();
    }

    /// Reads `byte_len` RGBA bytes from the POSIX shared-memory region `shm_name`.
    pub(crate) fn read_rgba(
        &mut self,
        shm_name: &str,
        byte_len: usize,
    ) -> Result<Vec<u8>, PlatformError> {
        if byte_len == 0 {
            return Ok(Vec::new());
        }
        let mapped = self.map(shm_name, byte_len)?;
        let mut out = vec![0u8; byte_len];
        // SAFETY: `map` keeps at least `byte_len` bytes mapped read-only.
        unsafe {
            let src = std::slice::from_raw_parts(mapped, byte_len);
            out.copy_from_slice(src);
        }
        Ok(out)
    }

    /// Maps at least `byte_len` bytes of `shm_name` read-only and gives where they start. They stay
    /// mapped until another name, a larger `byte_len`, `reset` or drop.
    pub(crate) fn map(
        &mut self,
        shm_name: &str,
        byte_len: usize,
    ) -> Result<*const u8, PlatformError> {
        // Re-map if shm name changed or the host grew the shm capacity.
        if self.name != shm_name || self.mapped_len < byte_len || self.ptr.is_null() {
            self.remap(shm_name, byte_len)?;
        }
        Ok(self.ptr as *const u8)
    }

    /// Takes the name away from the memory mapped now, so nothing is left behind if the helper
    /// crashes. What is mapped keeps working.
    #[cfg(target_os = "macos")]
    pub(crate) fn unlink(&self) {
        unsafe extern "C" {
            fn shm_unlink(name: *const std::ffi::c_char) -> std::ffi::c_int;
        }
        if let Ok(name) = CString::new(self.name.as_str()) {
            // SAFETY: `name` is a NUL-terminated string that lives through the call.
            unsafe {
                shm_unlink(name.as_ptr());
            }
        }
    }

    fn remap(&mut self, shm_name: &str, min_len: usize) -> Result<(), PlatformError> {
        self.reset();

        unsafe extern "C" {
            fn shm_open(
                name: *const std::ffi::c_char,
                oflag: std::ffi::c_int,
                ...
            ) -> std::ffi::c_int;
            fn mmap(
                addr: *mut std::ffi::c_void,
                len: usize,
                prot: std::ffi::c_int,
                flags: std::ffi::c_int,
                fd: std::ffi::c_int,
                offset: i64,
            ) -> *mut std::ffi::c_void;
            fn close(fd: std::ffi::c_int) -> std::ffi::c_int;
        }

        let c_name = CString::new(shm_name)
            .map_err(|_| PlatformError::Platform("shm name contains interior NUL".into()))?;
        let fd = unsafe { shm_open(c_name.as_ptr(), Self::O_RDONLY, 0 as std::ffi::c_uint) };
        if fd < 0 {
            return Err(PlatformError::Io(std::io::Error::last_os_error()));
        }

        let map_len = min_len.max(4096);
        let mapped = unsafe {
            mmap(
                std::ptr::null_mut(),
                map_len,
                Self::PROT_READ,
                Self::MAP_SHARED,
                fd,
                0,
            )
        };
        if mapped.is_null() || mapped as isize == -1 {
            let err = std::io::Error::last_os_error();
            unsafe {
                let _ = close(fd);
            }
            return Err(PlatformError::Io(err));
        }

        self.name = shm_name.to_string();
        self.fd = fd;
        self.ptr = mapped;
        self.mapped_len = map_len;
        Ok(())
    }
}

#[cfg(unix)]
impl Drop for ShmFrameReader {
    fn drop(&mut self) {
        self.reset();
    }
}

#[cfg(not(unix))]
pub(crate) struct ShmFrameReader;

#[cfg(not(unix))]
impl ShmFrameReader {
    pub(crate) fn new() -> Self {
        Self
    }
    pub(crate) fn reset(&mut self) {}
    pub(crate) fn read_rgba(
        &mut self,
        _shm_name: &str,
        _byte_len: usize,
    ) -> Result<Vec<u8>, PlatformError> {
        Err(PlatformError::Unavailable(
            "POSIX shared-memory script host frames require Unix/macOS.".into(),
        ))
    }
}

struct HostProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    ready: ScriptHostReadyInfo,
    shm_reader: ShmFrameReader,
    next_id: u64,
}

impl HostProcess {
    async fn spawn(config: &ScriptHostConfig) -> Result<Self, PlatformError> {
        if !cfg!(target_os = "macos") {
            return Err(PlatformError::NotOnThisSystem(
                "running scripts and .riv files",
            ));
        }
        if !config.binary_path.exists() {
            return Err(PlatformError::Unavailable(format!(
                "kino-script-host binary not found at {}",
                config.binary_path.display()
            )));
        }

        let mut cmd = Command::new(&config.binary_path);
        cmd.arg("--libs-dir")
            .arg(&config.libs_dir)
            .arg("--policy")
            .arg(&config.policy)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let mut child = cmd.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| PlatformError::Platform("failed to capture script-host stdin".into()))?;
        let stdout = child.stdout.take().ok_or_else(|| {
            PlatformError::Platform("failed to capture script-host stdout".into())
        })?;
        let mut reader = BufReader::new(stdout);

        let startup_timeout = Duration::from_millis(config.startup_ms);
        let ready_line = tokio::time::timeout(startup_timeout, async {
            let mut line = String::new();
            let n = reader.read_line(&mut line).await?;
            if n == 0 {
                return Err(PlatformError::Platform(
                    "kino-script-host exited before reporting ready".into(),
                ));
            }
            Ok::<String, PlatformError>(line)
        })
        .await;

        let line = match ready_line {
            Ok(Ok(line)) => line,
            Ok(Err(err)) => {
                kill_and_reap(&mut child).await;
                return Err(err);
            }
            Err(_) => {
                kill_and_reap(&mut child).await;
                return Err(PlatformError::Timeout {
                    timeout_ms: config.startup_ms,
                    context: "kino-script-host startup ready handshake".into(),
                });
            }
        };

        let ready_val: Value = serde_json::from_str(line.trim())?;
        if ready_val.get("type").and_then(Value::as_str) != Some("ready") {
            kill_and_reap(&mut child).await;
            return Err(PlatformError::Platform(format!(
                "unexpected kino-script-host handshake: {}",
                line.trim()
            )));
        }
        let ready: ScriptHostReadyInfo = serde_json::from_value(ready_val)?;

        Ok(Self {
            child,
            stdin,
            stdout: reader,
            ready,
            shm_reader: ShmFrameReader::new(),
            next_id: 1,
        })
    }

    async fn send_and_recv(
        &mut self,
        mut payload: Map<String, Value>,
        timeout_ms: u64,
        context: &str,
    ) -> Result<Value, PlatformError> {
        let id = self.next_id;
        self.next_id += 1;
        payload.insert("id".into(), json!(id));

        let mut encoded = serde_json::to_string(&Value::Object(payload))?;
        encoded.push('\n');

        let io_future = async {
            self.stdin.write_all(encoded.as_bytes()).await?;
            self.stdin.flush().await?;

            loop {
                let mut line = String::new();
                let n = self.stdout.read_line(&mut line).await?;
                if n == 0 {
                    return Err(PlatformError::Platform(format!(
                        "kino-script-host exited unexpectedly during {context}"
                    )));
                }
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let msg: Value = serde_json::from_str(trimmed)?;
                if msg.get("id").and_then(Value::as_u64) == Some(id) {
                    return Ok(msg);
                }
            }
        };

        match tokio::time::timeout(Duration::from_millis(timeout_ms), io_future).await {
            Ok(result) => result,
            Err(_) => Err(PlatformError::Timeout {
                timeout_ms,
                context: context.to_string(),
            }),
        }
    }

    async fn kill(mut self) {
        self.shm_reader.reset();
        kill_and_reap(&mut self.child).await;
    }
}

async fn kill_and_reap(child: &mut Child) {
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
}

struct HostState {
    process: Option<HostProcess>,
    respawn_count: u64,
}

/// Async client managing a `kino-script-host` process with POSIX shared-memory RGBA readback and
/// automatic kill + respawn on hang or unexpected termination.
pub struct WkWebViewScriptHost {
    config: ScriptHostConfig,
    state: Arc<Mutex<HostState>>,
}

impl WkWebViewScriptHost {
    pub fn new(config: ScriptHostConfig) -> Self {
        Self {
            config,
            state: Arc::new(Mutex::new(HostState {
                process: None,
                respawn_count: 0,
            })),
        }
    }

    /// Discovers a compiled `kino-script-host` binary in standard bundle or local build locations.
    pub fn discover_binary(workspace_root: Option<&Path>) -> Option<PathBuf> {
        if let Ok(env_path) = std::env::var("KINO_SCRIPT_HOST")
            && !env_path.is_empty()
        {
            let p = PathBuf::from(env_path);
            if p.exists() {
                return Some(p);
            }
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            // The app bundle's copy, then a build beside the program or a few folders up from
            // it (target/debug, from a test binary deep in target/debug/build).
            let bundled = crate::resources_dir().map(|folder| folder.join("bin/kino-script-host"));
            let built = dir
                .ancestors()
                .take(5)
                .map(|up| up.join("kino-script-host"));
            if let Some(found) = bundled.into_iter().chain(built).find(|p| p.is_file()) {
                return Some(found);
            }
        }
        if let Some(root) = workspace_root {
            for rel in [
                ".local/macos-tools/helpers/kino-script-host",
                ".local/macos-tools/dist/bin/kino-script-host",
            ] {
                let candidate = root.join(rel);
                if candidate.exists() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    /// The folder of the libraries a script may import (three.js, its model loader, rive.js):
    /// `KINO_SCRIPT_LIBS`, the app bundle's `Resources/script-libraries`, the repository's
    /// fetched `.local/script-libraries`, or a legacy `dist/script-libraries`. A Canvas2D script
    /// needs none of them.
    pub fn discover_libs(workspace_root: Option<&Path>) -> Option<PathBuf> {
        if let Ok(env_path) = std::env::var("KINO_SCRIPT_LIBS")
            && !env_path.is_empty()
        {
            return Some(PathBuf::from(env_path));
        }
        let bundled = crate::resources_dir().map(|folder| folder.join("script-libraries"));
        let local = workspace_root.map(|root| root.join(".local/script-libraries"));
        let legacy = workspace_root.map(|root| root.join("dist/script-libraries"));
        [bundled, local, legacy]
            .into_iter()
            .flatten()
            .find(|dir| dir.join("three.js").is_file())
    }

    /// Number of times the parent killed and respawned a hung/crashed script host.
    pub async fn respawn_count(&self) -> u64 {
        self.state.lock().await.respawn_count
    }

    /// Returns the active host's startup handshake info if running.
    pub async fn ready_info(&self) -> Option<ScriptHostReadyInfo> {
        self.state
            .lock()
            .await
            .process
            .as_ref()
            .map(|p| p.ready.clone())
    }

    async fn ensure_running<'a>(
        config: &ScriptHostConfig,
        state: &'a mut HostState,
    ) -> Result<&'a mut HostProcess, PlatformError> {
        if state.process.is_none() {
            state.process = Some(HostProcess::spawn(config).await?);
        }
        Ok(state.process.as_mut().expect("just spawned"))
    }

    async fn kill_and_respawn(config: &ScriptHostConfig, state: &mut HostState) {
        if let Some(proc) = state.process.take() {
            proc.kill().await;
        }
        state.respawn_count += 1;
        // Pre-warm a clean replacement host so the next mount/draw starts immediately.
        if let Ok(fresh) = HostProcess::spawn(config).await {
            state.process = Some(fresh);
        }
    }
}

/// The host's failure as the script's own words with the frame's time and phase, e.g.
/// `ReferenceError: x is not defined at 1.20 s (draw)`.
fn failure_message(reply: &Value, fallback: &str) -> String {
    let message = reply
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or(fallback);
    match reply.get("phase").and_then(Value::as_str) {
        Some(phase) => {
            let time = reply.get("time").and_then(Value::as_f64).unwrap_or(0.0);
            format!("{message} at {time:.2} s ({phase})")
        }
        None => message.to_string(),
    }
}

impl ScriptHost for WkWebViewScriptHost {
    fn mount(
        &self,
        request: MountScriptRequest,
    ) -> BoxFuture<'_, Result<MountScriptResult, PlatformError>> {
        Box::pin(async move {
            let setup_ms = request.setup_ms.unwrap_or(self.config.setup_ms);
            let parent_timeout = setup_ms.saturating_add(self.config.parent_timeout_grace_ms);

            let mut models_obj = Map::new();
            for (k, bytes) in &request.models {
                models_obj.insert(k.clone(), Value::String(base64_encode(bytes)));
            }

            let mut payload = Map::new();
            payload.insert("type".into(), json!("mount"));
            payload.insert("script".into(), json!(request.script));
            payload.insert("width".into(), json!(request.width));
            payload.insert("height".into(), json!(request.height));
            payload.insert("pixelRatio".into(), json!(request.pixel_ratio));
            payload.insert("name".into(), json!(request.name));
            payload.insert("setupMs".into(), json!(setup_ms));
            payload.insert(
                "canvasMode".into(),
                json!(request.canvas_mode.as_deref().unwrap_or("dom")),
            );
            payload.insert(
                "forcePreserveDrawingBuffer".into(),
                json!(request.force_preserve_drawing_buffer),
            );
            if !models_obj.is_empty() {
                payload.insert("models".into(), Value::Object(models_obj));
            }

            let mut guard = self.state.lock().await;
            let proc = Self::ensure_running(&self.config, &mut guard).await?;
            let reply = match proc
                .send_and_recv(payload, parent_timeout, "script mount")
                .await
            {
                Ok(val) => val,
                Err(err) => {
                    Self::kill_and_respawn(&self.config, &mut guard).await;
                    return Err(err);
                }
            };

            if reply.get("ok").and_then(Value::as_bool) != Some(true) {
                let message = failure_message(&reply, "script mount failed");
                let too_long = reply
                    .get("tooLong")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if too_long {
                    return Err(PlatformError::Timeout {
                        timeout_ms: setup_ms,
                        context: message,
                    });
                }
                return Err(PlatformError::Platform(message));
            }

            Ok(MountScriptResult {
                context: reply
                    .get("context")
                    .and_then(Value::as_str)
                    .unwrap_or("none")
                    .to_string(),
                mount_ms: reply.get("mountMs").and_then(Value::as_f64).unwrap_or(0.0),
                total_ms: reply.get("totalMs").and_then(Value::as_f64).unwrap_or(0.0),
            })
        })
    }

    fn draw(
        &self,
        request: DrawFrameRequest,
    ) -> BoxFuture<'_, Result<DrawFrameResult, PlatformError>> {
        Box::pin(async move {
            let draw_ms = request.draw_ms.unwrap_or(self.config.draw_ms);
            let parent_timeout = draw_ms.saturating_add(self.config.parent_timeout_grace_ms);

            let mut frame_obj = json!({
                "time": request.time,
                "duration": request.duration,
                "progress": request.progress,
                "fps": request.fps,
                "width": request.width,
                "height": request.height,
                "values": Value::Object(request.values),
            });
            if let Some(camera) = request.camera {
                frame_obj["camera"] = camera;
            }

            let mut payload = Map::new();
            payload.insert("type".into(), json!("draw"));
            payload.insert("frame".into(), frame_obj);
            payload.insert("drawMs".into(), json!(draw_ms));
            payload.insert(
                "readback".into(),
                json!(request.readback.as_deref().unwrap_or("auto")),
            );

            let mut guard = self.state.lock().await;
            let proc = Self::ensure_running(&self.config, &mut guard).await?;
            let reply = match proc
                .send_and_recv(payload, parent_timeout, "script draw")
                .await
            {
                Ok(val) => val,
                Err(err) => {
                    Self::kill_and_respawn(&self.config, &mut guard).await;
                    return Err(err);
                }
            };

            if reply.get("ok").and_then(Value::as_bool) != Some(true) {
                let message = failure_message(&reply, "script draw failed");
                let too_long = reply
                    .get("tooLong")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if too_long {
                    return Err(PlatformError::Timeout {
                        timeout_ms: draw_ms,
                        context: message,
                    });
                }
                return Err(PlatformError::Platform(message));
            }

            let width = reply
                .get("width")
                .and_then(Value::as_u64)
                .unwrap_or(u64::from(request.width)) as u32;
            let height = reply
                .get("height")
                .and_then(Value::as_u64)
                .unwrap_or(u64::from(request.height)) as u32;
            let expected_bytes = (width as usize)
                .checked_mul(height as usize)
                .and_then(|px| px.checked_mul(4))
                .ok_or_else(|| PlatformError::Platform("frame dimensions overflow".into()))?;
            let reported_bytes = reply
                .get("bytes")
                .and_then(Value::as_u64)
                .map(|b| b as usize)
                .unwrap_or(expected_bytes);
            if reported_bytes != expected_bytes {
                return Err(PlatformError::Platform(format!(
                    "script-host byte size mismatch: got {reported_bytes}, expected {expected_bytes}"
                )));
            }

            let shm_name = reply
                .get("shm")
                .and_then(Value::as_str)
                .unwrap_or(&proc.ready.shm)
                .to_string();
            let rgba = proc.shm_reader.read_rgba(&shm_name, expected_bytes)?;

            Ok(DrawFrameResult {
                width,
                height,
                rgba,
                empty: reply.get("empty").and_then(Value::as_bool).unwrap_or(false),
                context: reply
                    .get("context")
                    .and_then(Value::as_str)
                    .unwrap_or("none")
                    .to_string(),
                readback: reply
                    .get("readback")
                    .and_then(Value::as_str)
                    .unwrap_or("auto")
                    .to_string(),
                draw_js_ms: reply.get("drawJsMs").and_then(Value::as_f64).unwrap_or(0.0),
                readback_ms: reply
                    .get("readbackMs")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0),
                total_ms: reply.get("totalMs").and_then(Value::as_f64).unwrap_or(0.0),
                shm_write_ms: reply
                    .get("shmWriteMs")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0),
            })
        })
    }

    fn shutdown(&self) -> BoxFuture<'_, Result<(), PlatformError>> {
        Box::pin(async move {
            let mut guard = self.state.lock().await;
            if let Some(mut proc) = guard.process.take() {
                let mut payload = Map::new();
                payload.insert("type".into(), json!("shutdown"));
                let _ = proc.send_and_recv(payload, 1_500, "script shutdown").await;
                proc.kill().await;
            }
            Ok(())
        })
    }
}

/// Shared memory a test writes the way a helper does; gone when dropped.
#[cfg(all(test, unix))]
pub(crate) struct TestRegion {
    pub(crate) name: String,
    pub(crate) ptr: *mut u8,
    len: usize,
}

// SAFETY: the memory is made to be shared; tests order their own writes.
#[cfg(all(test, unix))]
unsafe impl Sync for TestRegion {}

#[cfg(all(test, unix))]
impl TestRegion {
    pub(crate) fn create(tag: &str, len: usize) -> Self {
        unsafe extern "C" {
            fn shm_open(
                name: *const std::ffi::c_char,
                oflag: std::ffi::c_int,
                ...
            ) -> std::ffi::c_int;
            fn ftruncate(fd: std::ffi::c_int, length: i64) -> std::ffi::c_int;
            fn mmap(
                addr: *mut std::ffi::c_void,
                len: usize,
                prot: std::ffi::c_int,
                flags: std::ffi::c_int,
                fd: std::ffi::c_int,
                offset: i64,
            ) -> *mut std::ffi::c_void;
            fn close(fd: std::ffi::c_int) -> std::ffi::c_int;
        }
        // The one flag here whose number differs: Linux reads 0x200 as "empty the file".
        const O_CREAT: std::ffi::c_int = if cfg!(target_os = "macos") {
            0x0200
        } else {
            0x40
        };
        const O_RDWR: std::ffi::c_int = 0x0002;
        const PROT_READ_WRITE: std::ffi::c_int = 1 | 2;
        const MAP_SHARED: std::ffi::c_int = 1;

        let name = format!("/kino_test_{tag}_{}", std::process::id());
        let c_name = CString::new(name.as_str()).unwrap();
        // SAFETY: plain libc calls on a new region of `len` bytes, each checked.
        unsafe {
            let fd = shm_open(c_name.as_ptr(), O_CREAT | O_RDWR, 0o600 as std::ffi::c_uint);
            assert!(
                fd >= 0,
                "shm_open failed: {}",
                std::io::Error::last_os_error()
            );
            assert_eq!(ftruncate(fd, len as i64), 0);
            let ptr = mmap(
                std::ptr::null_mut(),
                len,
                PROT_READ_WRITE,
                MAP_SHARED,
                fd,
                0,
            );
            assert!(!ptr.is_null() && ptr as isize != -1);
            close(fd);
            Self {
                name,
                ptr: ptr as *mut u8,
                len,
            }
        }
    }
}

#[cfg(all(test, unix))]
impl Drop for TestRegion {
    fn drop(&mut self) {
        unsafe extern "C" {
            fn munmap(addr: *mut std::ffi::c_void, len: usize) -> std::ffi::c_int;
            fn shm_unlink(name: *const std::ffi::c_char) -> std::ffi::c_int;
        }
        let name = CString::new(self.name.as_str()).unwrap();
        // SAFETY: `ptr` and `len` come from `create`.
        unsafe {
            munmap(self.ptr as *mut _, self.len);
            shm_unlink(name.as_ptr());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_encodes_model_bytes_correctly() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"RIVE"), "UklWRQ==");
    }

    #[cfg(unix)]
    #[test]
    fn posix_shm_frame_reader_roundtrips_rgba_pixels() {
        let pixel_bytes: Vec<u8> = vec![255, 0, 128, 255, 10, 20, 30, 255, 1, 2, 3, 4, 9, 8, 7, 6];
        let region = TestRegion::create("rgba", 4096);
        // SAFETY: the region is 4096 bytes, more than the pixels.
        unsafe {
            std::ptr::copy_nonoverlapping(pixel_bytes.as_ptr(), region.ptr, pixel_bytes.len());
        }
        let mut reader = ShmFrameReader::new();
        let read_back = reader
            .read_rgba(&region.name, pixel_bytes.len())
            .expect("read_rgba should succeed");
        assert_eq!(read_back, pixel_bytes);
    }

    // Scripts run on macOS only; elsewhere the host refuses to start.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn script_host_kills_and_respawns_when_child_hangs_past_timeout() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "kino-platform-scripthost-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mock_bin = dir.join("mock-script-host.sh");

        // Mock host: emits ready handshake, responds to normal mount, hangs when script contains "HANG".
        let script = r#"#!/bin/sh
echo '{"type":"ready","coldStartMs":1.0,"policy":"prohibited","shm":"/kino_mock_none","pid":1}'
while IFS= read -r line; do
  case "$line" in
    *'"type":"shutdown"'*)
      echo '{"id":999,"ok":true}'
      exit 0
      ;;
    *'HANG'*)
      sleep 10
      ;;
    *'"type":"mount"'*)
      echo '{"id":1,"ok":true,"context":"2d","mountMs":2.5,"totalMs":3.0}'
      ;;
  esac
done
"#;
        std::fs::write(&mock_bin, script).unwrap();
        std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut cfg = ScriptHostConfig::new(&mock_bin, &dir);
        cfg.setup_ms = 120;
        cfg.parent_timeout_grace_ms = 50;
        let host = WkWebViewScriptHost::new(cfg);

        // 1. Trigger hang -> parent enforces timeout, kills hung child, and respawns.
        let hang_req = MountScriptRequest::new("HANG", 64, 64);
        let err = host
            .mount(hang_req)
            .await
            .expect_err("hung script must time out");
        assert!(matches!(err, PlatformError::Timeout { .. }), "got {err:?}");
        assert_eq!(host.respawn_count().await, 1);

        // 2. Subsequent normal mount succeeds on the freshly respawned host.
        let ok_req = MountScriptRequest::new("export default function() {}", 64, 64);
        let res = host
            .mount(ok_req)
            .await
            .expect("respawned host should succeed");
        assert_eq!(res.context, "2d");

        host.shutdown().await.expect("clean shutdown");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discover_libs_prefers_local_script_libraries_in_dev_checkouts() {
        if std::env::var("KINO_SCRIPT_LIBS")
            .ok()
            .filter(|v| !v.is_empty())
            .is_some()
        {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "kino-platform-scriptlibs-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let local = dir.join(".local/script-libraries");
        let legacy = dir.join("dist/script-libraries");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(local.join("three.js"), b"// local three").unwrap();
        std::fs::write(legacy.join("three.js"), b"// legacy three").unwrap();

        let found = WkWebViewScriptHost::discover_libs(Some(&dir));
        assert_eq!(found.as_deref(), Some(local.as_path()));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
