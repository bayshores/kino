//! Embedded MCP Apps preview resource (`ui://kino/preview`) and bounded preview registry
//! for the app-only `render_preview` tool.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// URI of the embedded MCP Apps preview page referenced by the `render` tool.
pub const PREVIEW_URI: &str = "ui://kino/preview";

/// MIME type advertised for MCP Apps HTML resources.
pub const PREVIEW_MIME: &str = "text/html;profile=mcp-app";

/// Metadata key carrying preview facts in a completed `render` tool result.
pub const PREVIEW_META_KEY: &str = "kino/preview";

/// Name of the app-only helper tool called by the preview iframe.
pub const PREVIEW_TOOL: &str = "render_preview";

/// Bare app link opening the desktop kino window without exposing file paths.
pub const APP_LINK: &str = "kino://open";

/// MCP Apps capability extension identifier advertised by capable clients during `initialize`.
pub const MCP_APPS_EXTENSION_ID: &str = "io.modelcontextprotocol/ui";

/// Maximum size in characters of a `render_preview` tool response.
pub const PREVIEW_MAX_CHARS: usize = 130_000;

/// Maximum raw video bytes allowed so the base64 payload stays inside [`PREVIEW_MAX_CHARS`].
pub const VIDEO_MAX_BYTES: usize = ((PREVIEW_MAX_CHARS - 2_000) * 3) / 4;

/// Maximum number of recent render previews retained in memory (FIFO eviction).
pub const PREVIEWS_KEPT: usize = 20;

/// Embedded self-contained HTML page served for `resources/read ui://kino/preview`.
const PREVIEW_HTML: &str = include_str!("../assets/preview.html");

/// Return the embedded self-contained HTML page for `ui://kino/preview`.
pub fn preview_page() -> &'static str {
    PREVIEW_HTML
}

/// Return true when the client advertised MCP Apps UI support in `initialize` capabilities.
pub fn client_shows_apps(capabilities: Option<&Value>) -> bool {
    let Some(ext) = capabilities
        .and_then(|c| c.get("extensions"))
        .and_then(|e| e.get(MCP_APPS_EXTENSION_ID))
    else {
        return false;
    };
    !ext.is_null() && ext.as_bool() != Some(false)
}

/// Compact metadata attached under `_meta["kino/preview"]` on finished renders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreviewMeta {
    pub name: String,
    pub duration: f64,
    pub bytes: u64,
    pub link: String,
    pub id: String,
}

#[derive(Debug, Clone)]
struct PreviewEntry {
    file: PathBuf,
    duration: f64,
    has_audio: bool,
    cached_data_uri: Option<String>,
}

/// Bounded in-memory registry mapping opaque preview IDs to rendered video files.
///
/// IDs are random 12-hex-character tokens issued only by kino. Unknown IDs and raw
/// filesystem paths are always rejected.
#[derive(Debug, Default)]
pub struct PreviewRegistry {
    order: VecDeque<String>,
    entries: HashMap<String, PreviewEntry>,
}

impl PreviewRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Inspect a finished `render` response payload (`ToolResponse::data`) and register a
    /// preview entry when it names a valid rendered video file.
    pub fn register_from_render_data(&mut self, data: &Value) -> Option<PreviewMeta> {
        if data.get("status").and_then(Value::as_str) != Some("done") {
            return None;
        }
        let first_file = data
            .get("files")
            .and_then(Value::as_array)
            .and_then(|files| files.first());
        let file_str = data.get("path").and_then(Value::as_str).or_else(|| {
            first_file
                .and_then(|f| f.get("path"))
                .and_then(Value::as_str)
        })?;

        let path = PathBuf::from(file_str);
        if !is_video_extension(&path) {
            return None;
        }

        let explicit_duration = data.get("duration").and_then(Value::as_f64).or_else(|| {
            first_file
                .and_then(|f| f.get("duration"))
                .and_then(Value::as_f64)
        });
        let explicit_has_audio = data.get("hasAudio").and_then(Value::as_bool).or_else(|| {
            first_file
                .and_then(|f| f.get("hasAudio"))
                .and_then(Value::as_bool)
        });

        let (duration, has_audio) = match explicit_duration {
            Some(d) if d > 0.0 => (d, explicit_has_audio.unwrap_or(false)),
            _ => {
                let probed = probe_video_facts(&path)?;
                if !probed.has_video || !probed.duration.is_finite() || probed.duration <= 0.0 {
                    return None;
                }
                (
                    probed.duration,
                    explicit_has_audio.unwrap_or(probed.has_audio),
                )
            }
        };

        let bytes = data
            .get("size")
            .and_then(Value::as_u64)
            .or_else(|| {
                first_file
                    .and_then(|f| f.get("size"))
                    .and_then(Value::as_u64)
            })
            .or_else(|| std::fs::metadata(&path).ok().map(|m| m.len()))?;

        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("render.mp4")
            .to_string();

        Some(self.register_entry(path, name, duration, bytes, has_audio))
    }

    /// Explicitly register a video file and return its preview metadata.
    pub fn register_entry(
        &mut self,
        file: PathBuf,
        name: String,
        duration: f64,
        bytes: u64,
        has_audio: bool,
    ) -> PreviewMeta {
        let id = random_preview_id();
        self.order.push_back(id.clone());
        self.entries.insert(
            id.clone(),
            PreviewEntry {
                file,
                duration,
                has_audio,
                cached_data_uri: None,
            },
        );
        while self.entries.len() > PREVIEWS_KEPT {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
        PreviewMeta {
            name,
            duration: (duration * 100.0).round() / 100.0,
            bytes,
            link: APP_LINK.to_string(),
            id,
        }
    }

    /// Fetch or encode the compact `data:video/mp4;base64,...` payload for a registered ID.
    pub fn preview_video(&mut self, id: &str) -> Result<String, String> {
        let Some(entry) = self.entries.get_mut(id) else {
            return Err(
                "Unknown preview id: ask for the preview of a render this kino finished."
                    .to_string(),
            );
        };
        if let Some(cached) = &entry.cached_data_uri {
            return Ok(cached.clone());
        }
        let encoded = encode_preview_bytes(
            &entry.file,
            entry.duration,
            entry.has_audio,
            VIDEO_MAX_BYTES,
        )
        .map_err(|_| "The preview copy could not be made.".to_string())?;
        if encoded.len() > VIDEO_MAX_BYTES {
            return Err("The preview copy could not be made.".to_string());
        }
        let data_uri = format!("data:video/mp4;base64,{}", BASE64.encode(&encoded));
        entry.cached_data_uri = Some(data_uri.clone());
        Ok(data_uri)
    }
}

fn is_video_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "mp4" | "mov" | "webm" | "gif"
    )
}

fn random_preview_id() -> String {
    let bytes = *Uuid::new_v4().as_bytes();
    let mut out = String::with_capacity(12);
    for b in &bytes[..6] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

struct ProbedVideo {
    has_video: bool,
    has_audio: bool,
    duration: f64,
}

fn probe_video_facts(file: &Path) -> Option<ProbedVideo> {
    let output = Command::new(kino_schema::tools::media_tool("ffprobe"))
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type:format=duration",
            "-of",
            "json",
        ])
        .arg(file)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let parsed: Value = serde_json::from_slice(&output.stdout).ok()?;
    let streams = parsed.get("streams").and_then(Value::as_array)?;
    let has_video = streams
        .iter()
        .any(|s| s.get("codec_type").and_then(Value::as_str) == Some("video"));
    let has_audio = streams
        .iter()
        .any(|s| s.get("codec_type").and_then(Value::as_str) == Some("audio"));
    let duration = parsed
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|d| {
            d.as_f64()
                .or_else(|| d.as_str().and_then(|s| s.parse::<f64>().ok()))
        })
        .unwrap_or(0.0);
    Some(ProbedVideo {
        has_video,
        has_audio,
        duration,
    })
}

/// Produce a small MP4 byte buffer within `max_bytes`.
///
/// If the source file is already an `.mp4` within `max_bytes`, it is returned directly;
/// otherwise FFmpeg transcodes a 320px 12fps H.264 baseline copy in a temporary folder
/// that is removed before returning.
fn encode_preview_bytes(
    file: &Path,
    duration: f64,
    has_audio: bool,
    max_bytes: usize,
) -> Result<Vec<u8>, std::io::Error> {
    if file
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
        && let Ok(meta) = std::fs::metadata(file)
        && (meta.len() as usize) <= max_bytes
        && meta.len() > 0
    {
        return std::fs::read(file);
    }

    let temp_dir = std::env::temp_dir().join(format!("kino-preview-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&temp_dir)?;
    let _cleanup = TempDirCleanup(temp_dir.clone());
    let out_path = temp_dir.join("preview.mp4");

    let audio_kbps: f64 = if has_audio { 24.0 } else { 0.0 };
    let safe_duration = duration.max(0.1);
    let budget_bits = (max_bytes as f64) * 8.0 * 0.85;
    let video_kbps = ((budget_bits / safe_duration / 1000.0).floor() - audio_kbps).max(48.0);
    let mut seconds = safe_duration.min(budget_bits / ((video_kbps + audio_kbps) * 1000.0));

    for _ in 0..3 {
        let mut cmd = Command::new(kino_schema::tools::media_tool("ffmpeg"));
        cmd.args(["-v", "error", "-y", "-i"]).arg(file).args([
            "-t",
            &format!("{seconds:.2}"),
            "-map",
            "0:v:0",
        ]);

        if has_audio {
            cmd.args([
                "-map",
                "0:a:0",
                "-c:a",
                "aac",
                "-ac",
                "1",
                "-b:a",
                &format!("{}k", audio_kbps as u32),
            ]);
        } else {
            cmd.arg("-an");
        }

        let v_kbps = video_kbps as u32;
        cmd.args([
            "-vf",
            "scale='if(gt(iw,ih),320,-2)':'if(gt(iw,ih),-2,320)',fps=12",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-profile:v",
            "baseline",
            "-pix_fmt",
            "yuv420p",
            "-b:v",
            &format!("{v_kbps}k"),
            "-maxrate",
            &format!("{v_kbps}k"),
            "-bufsize",
            &format!("{}k", v_kbps * 2),
            "-movflags",
            "+faststart",
        ])
        .arg(&out_path);

        let status = cmd.status()?;
        if !status.success() {
            return Err(std::io::Error::other("ffmpeg preview transcode failed"));
        }
        let video = std::fs::read(&out_path)?;
        if video.len() <= max_bytes {
            return Ok(video);
        }
        seconds *= ((max_bytes as f64) * 0.9) / (video.len() as f64);
    }

    Err(std::io::Error::other(
        "preview video exceeded max size after 3 attempts",
    ))
}

struct TempDirCleanup(PathBuf);

impl Drop for TempDirCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
