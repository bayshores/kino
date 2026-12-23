//! `render` verb handler: queue, `status`, `wait`, `cancel`, `list`, `preview=fast`
//! (640px/15fps), and all 9 formats (`mp4`, `webm`, `mov`, `gif`, `apng`, `png`,
//! `png-zip`, `lottie`, `still`) wired to `kino_render_gpu::export` + `kino_audio::export`
//! with `SegmentCache` reuse and ETA estimates.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use kino_audio::dsp::MixerConfig;
use kino_audio::{DecodedClipCache, WavSampleFormat, stream_mixer_to_wav};
use kino_render_gpu::export::{
    ExportCancellation, ExportJob, ExportOptions, ExportOutputFormat, ExportProgressSnapshot,
    ExportProgressTracker, ExportRuntime, PlaybackDirection, RenderQualityTier, run_export_job,
};
use kino_render_gpu::ffmpeg_pipe::{
    AudioMuxInput, FinishedJobSample, FrameRenderer, RgbaFrameBuffer, SegmentCache, estimate_words,
    render_estimate, sidecar_path,
};
use kino_render_gpu::{CompositorFrameRenderer, FfmpegPipeConfig, RenderError, RenderFrameOptions};
use kino_schema::{Document, LayerType, Scene, VideoEncoder, VideoQuality};
use kino_store::{CachePruner, DraftRenderPruneOptions};
use kino_text::FontRegistry;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::AgentService;
use crate::check::final_render_blockers;
use crate::publish::{
    Sources, credits_text, no_credit_line, plays_on_words, publish_line, sources_of,
};
use crate::render_jobs;
use crate::stage_media::{StageMedia, scene_sound_with_config};
use crate::types::{AgentError, CallerContext, ToolResponse};

/// All 9 supported `render` output format names.
pub const RENDER_FORMATS: [&str; 9] = [
    "mp4", "webm", "mov", "gif", "apng", "png", "png-zip", "lottie", "still",
];

struct ActiveJobControl {
    cancellation: ExportCancellation,
    progress: ExportProgressTracker,
    notify: Arc<tokio::sync::Notify>,
}

static ACTIVE_JOBS: OnceLock<Mutex<HashMap<String, ActiveJobControl>>> = OnceLock::new();
static FINISHED_SAMPLES: OnceLock<Mutex<Vec<FinishedJobSample>>> = OnceLock::new();

fn active_jobs() -> &'static Mutex<HashMap<String, ActiveJobControl>> {
    ACTIVE_JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The real progress of a render that is queued or running now: frames drawn, of how many, and
/// the seconds left once enough frames are drawn to tell. `None` when no such render runs.
pub fn running_progress(job_id: &str) -> Option<ExportProgressSnapshot> {
    let progress = active_jobs().lock().ok()?.get(job_id)?.progress.snapshot();
    (!progress.status.is_terminal()).then_some(progress)
}

fn finished_samples() -> &'static Mutex<Vec<FinishedJobSample>> {
    FINISHED_SAMPLES.get_or_init(|| Mutex::new(Vec::new()))
}

fn resolve_project_id(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<String, AgentError> {
    input
        .get("project")
        .or_else(|| input.get("projectId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| caller.project_id.clone())
        .or_else(|| svc.current_project().read())
        .ok_or_else(|| {
            AgentError::InvalidInput(
                "No project specified and no current project is open.".to_string(),
            )
        })
}

fn select_scene<'a>(doc: &'a Document, input: &Value) -> Result<&'a Scene, AgentError> {
    if let Some(wanted) = input
        .get("scene")
        .or_else(|| input.get("sceneId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(s) = doc
            .scenes
            .iter()
            .find(|s| s.id == wanted || s.name.eq_ignore_ascii_case(wanted))
        {
            return Ok(s);
        }
        return Err(AgentError::NotFound(format!(
            "Scene \"{wanted}\" not found."
        )));
    }
    doc.scenes
        .first()
        .ok_or_else(|| AgentError::NotFound("Project has no scenes.".to_string()))
}

fn parse_format(input: &Value) -> Result<(ExportOutputFormat, &'static str), AgentError> {
    let raw = input
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("mp4")
        .trim()
        .to_ascii_lowercase();
    match raw.as_str() {
        "mp4" => Ok((ExportOutputFormat::Mp4, "mp4")),
        "webm" => Ok((ExportOutputFormat::Webm, "webm")),
        "mov" | "prores" => Ok((ExportOutputFormat::Mov, "mov")),
        "gif" => Ok((ExportOutputFormat::Gif, "gif")),
        "apng" => Ok((ExportOutputFormat::Apng, "apng")),
        "png" => {
            if input.get("at").is_some() || input.get("time").is_some() {
                Ok((ExportOutputFormat::Png, "png"))
            } else {
                Ok((ExportOutputFormat::PngSequenceDir, "png"))
            }
        }
        "png-zip" | "png_zip" | "zip" => Ok((ExportOutputFormat::PngSequenceZip, "png-zip")),
        "lottie" | "json" => Ok((ExportOutputFormat::Lottie, "lottie")),
        "still" => Ok((ExportOutputFormat::Png, "still")),
        "jpg" | "jpeg" => Ok((ExportOutputFormat::Jpeg, "still")),
        other => Err(AgentError::InvalidInput(format!(
            "Unknown render format \"{other}\". Valid formats: {}.",
            RENDER_FORMATS.join(", ")
        ))),
    }
}

/// Shutter motion blur and dither settings for a render: `motionBlur` (0 to 1 of a frame, beside quality or in
/// options) or `options.shutterAngle` (degrees), `options.motionSamples` and `dither`. A final
/// draws at motionBlur 0.5 with dither; a draft at 0 without; the scene's own shutter angle
/// replaces either default; preview:"fast" never blurs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FrameQuality {
    pub motion_blur: f64,
    pub motion_samples: Option<u32>,
    pub dither: bool,
}

const MAX_MOTION_SAMPLES: u64 = 16;

pub(crate) fn frame_quality(
    input: &Value,
    final_quality: bool,
    preview_fast: bool,
    project_shutter: Option<f64>,
) -> Result<FrameQuality, AgentError> {
    let options = input.get("options").filter(|o| o.is_object());
    let field = |key: &str| {
        input
            .get(key)
            .filter(|v| !v.is_null())
            .or_else(|| options.and_then(|o| o.get(key)).filter(|v| !v.is_null()))
    };
    let bad = |words: &str| AgentError::InvalidInput(words.to_string());
    let motion_blur = match field("motionBlur") {
        None => None,
        Some(value) => {
            let blur = value
                .as_f64()
                .filter(|v| v.is_finite())
                .ok_or_else(|| bad("Motion blur must be a finite number between 0 and 1."))?;
            if !(0.0..=1.0).contains(&blur) {
                return Err(bad("Motion blur must be between 0 and 1."));
            }
            Some(blur)
        }
    };
    let from_angle = match field("shutterAngle") {
        None => None,
        Some(value) => {
            let angle = value
                .as_f64()
                .filter(|v| v.is_finite())
                .ok_or_else(|| bad("Shutter angle must be a number of degrees from 0 to 360."))?;
            if !(0.0..=360.0).contains(&angle) {
                return Err(bad(
                    "Shutter angle must be from 0 to 360 degrees (180 is the film look).",
                ));
            }
            if let Some(blur) = motion_blur
                && (angle / 360.0 - blur).abs() > 1e-9
            {
                return Err(AgentError::InvalidInput(format!(
                    "Give shutterAngle or motionBlur, not both: shutterAngle {angle} is motionBlur {}.",
                    (angle / 360.0 * 10_000.0).round() / 10_000.0
                )));
            }
            Some(angle / 360.0)
        }
    };
    let motion_samples = match field("motionSamples") {
        None => None,
        Some(value) => {
            let samples = value
                .as_u64()
                .filter(|_| value.as_f64().is_some_and(|f| f.fract() == 0.0))
                .ok_or_else(|| {
                    AgentError::InvalidInput(format!(
                        "Motion samples must be a whole number from 2 to {MAX_MOTION_SAMPLES}."
                    ))
                })?;
            if !(2..=MAX_MOTION_SAMPLES).contains(&samples) {
                return Err(AgentError::InvalidInput(format!(
                    "Motion samples must be from 2 to {MAX_MOTION_SAMPLES}."
                )));
            }
            Some(samples as u32)
        }
    };
    let dither = match field("dither") {
        None => final_quality,
        Some(value) => value
            .as_bool()
            .ok_or_else(|| bad("Dither must be a boolean."))?,
    };
    let default_blur = if final_quality { 0.5 } else { 0.0 };
    let motion_blur = if preview_fast {
        0.0
    } else {
        motion_blur
            .or(from_angle)
            .or(project_shutter.map(|deg| deg.clamp(0.0, 360.0) / 360.0))
            .unwrap_or(default_blur)
    };
    Ok(FrameQuality {
        motion_blur,
        motion_samples,
        dither: dither && !preview_fast,
    })
}

/// Record house memory only for full final video renders, never still exports (`png`/`jpeg`).
fn should_record_house_memory(is_final: bool, format: ExportOutputFormat) -> bool {
    is_final && format.is_video()
}

/// Number of recent house memory projects compared for SigLIP visual sameness and 6-axis DNA recall.
pub(crate) const RECENT_HOUSE_RECALL_WINDOW: usize = 18;

/// Plain scalar recall similarity facts computed in Layer 4 (`kino-agent`) against the newest
/// `RECENT_HOUSE_RECALL_WINDOW` house memory projects.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct HouseRecallScalars {
    pub compared_projects: usize,
    pub max_visual_cosine: Option<f32>,
    pub closest_visual_project: Option<String>,
    pub min_dna_distance: Option<f32>,
    pub closest_dna_project: Option<String>,
}

fn paint_primary_hex(paint: &kino_schema::Paint) -> Option<String> {
    let raw = match paint {
        kino_schema::Paint::Solid(s) => s.as_str(),
        kino_schema::Paint::Gradient(g) => g.stops.first().map(|st| st.color.as_str())?,
    };
    normalize_hex6(raw)
}

fn normalize_hex6(raw: &str) -> Option<String> {
    let clean = raw.trim().trim_start_matches('#');
    if clean.len() == 3 && clean.chars().all(|c| c.is_ascii_hexdigit()) {
        let mut out = String::with_capacity(7);
        out.push('#');
        for ch in clean.chars() {
            let up = ch.to_ascii_uppercase();
            out.push(up);
            out.push(up);
        }
        return Some(out);
    }
    if (clean.len() == 6 || clean.len() == 8) && clean.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(format!("#{}", clean[..6].to_ascii_uppercase()));
    }
    None
}

fn classify_hex_polarity(hex: &str) -> (&'static str, f32, f32) {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() < 6 {
        return ("neutral", 0.5, 0.0);
    }
    let r = u8::from_str_radix(&clean[0..2], 16).unwrap_or(128) as f32 / 255.0;
    let g = u8::from_str_radix(&clean[2..4], 16).unwrap_or(128) as f32 / 255.0;
    let b = u8::from_str_radix(&clean[4..6], 16).unwrap_or(128) as f32 / 255.0;
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let chroma = max_c - min_c;
    let sat = if max_c > 1e-4 { chroma / max_c } else { 0.0 };
    let polarity = if sat >= 0.35 && chroma >= 0.16 && (0.12..=0.88).contains(&luma) {
        "chromatic"
    } else if luma >= 0.60 {
        "light"
    } else if luma <= 0.22 {
        "dark"
    } else {
        "neutral"
    };
    (polarity, luma, chroma)
}

fn layer_time_window(layer: &kino_schema::Layer, scene_dur: f64) -> (f64, f64) {
    if matches!(layer.layer_type, LayerType::Video | LayerType::Audio) {
        let start = layer.media_start.max(0.0);
        let end = if layer.media_duration > 0.0 {
            (start + layer.media_duration).min(scene_dur)
        } else {
            scene_dur
        };
        return (start, end.max(start));
    }
    let mut start: Option<f64> = None;
    let mut end: Option<f64> = None;
    for anim in &layer.animations {
        match anim {
            kino_schema::Animation::In(a) => {
                start = Some(start.map_or(a.start, |s| s.min(a.start)));
            }
            kino_schema::Animation::Out(a) => {
                let t = a.start + a.duration;
                end = Some(end.map_or(t, |e| e.max(t)));
            }
            _ => {}
        }
    }
    let s = start.unwrap_or(0.0).clamp(0.0, scene_dur);
    let e = end.unwrap_or(scene_dur).clamp(s, scene_dur);
    (s, e)
}

fn detect_dominant_reveal(scene: &Scene, type_sig: Option<&Value>) -> Option<String> {
    if let Some(rev) = type_sig
        .and_then(|t| t.get("reveal").or_else(|| t.get("entrance")))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "unknown")
    {
        return Some(rev.to_ascii_lowercase());
    }
    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    for layer in &scene.layers {
        if layer.layer_type != LayerType::Text {
            continue;
        }
        for anim in &layer.animations {
            if let kino_schema::Animation::In(a) = anim {
                let kind = match a.unit {
                    Some(kino_schema::TextUnit::Letters) => "letters",
                    Some(kino_schema::TextUnit::Words) => "words",
                    _ => {
                        if a.from.contains_key("clipPath") || a.to.contains_key("clipPath") {
                            "clip"
                        } else if a.from.contains_key("scaleX") || a.from.contains_key("scaleY") {
                            "grows"
                        } else if a.from.contains_key("x") || a.from.contains_key("y") {
                            "slides"
                        } else {
                            "whole"
                        }
                    }
                };
                *counts.entry(kind).or_insert(0) += 1;
            }
        }
    }
    counts
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(b.0)))
        .map(|(k, _)| k.to_string())
}

fn classify_opening_device(scene: &Scene) -> String {
    let early = scene.duration.clamp(0.5, 2.5);
    let mut has_video = false;
    let mut has_ui = false;
    let mut has_logo = false;
    let mut has_headline = false;
    let mut has_voice_first = false;
    for layer in &scene.layers {
        let (start, _) = layer_time_window(layer, scene.duration);
        if start > early {
            continue;
        }
        match layer.layer_type {
            LayerType::Video => {
                has_video = true;
                let lname = layer.name.to_ascii_lowercase();
                if layer.role == Some(kino_schema::LayerRole::Ui)
                    || lname.contains("screen")
                    || lname.contains("ui")
                {
                    has_ui = true;
                }
            }
            LayerType::Text => {
                if layer.font_size >= 48.0
                    || matches!(
                        layer.role,
                        Some(kino_schema::LayerRole::Headline | kino_schema::LayerRole::Hero)
                    )
                {
                    has_headline = true;
                }
            }
            LayerType::Audio => {
                let lname = layer.name.to_ascii_lowercase();
                if start <= 0.4 && (lname.contains("voice") || lname.contains("narration")) {
                    has_voice_first = true;
                }
            }
            LayerType::Path | LayerType::Image | LayerType::Component
                if layer.role == Some(kino_schema::LayerRole::Logo)
                    || layer.name.to_ascii_lowercase().contains("logo") =>
            {
                has_logo = true;
            }
            _ => {}
        }
    }
    if has_voice_first {
        "voice-lead".to_string()
    } else if has_ui {
        "ui-macro".to_string()
    } else if has_logo && !has_video {
        "logo-sting".to_string()
    } else if has_video && !has_headline {
        "cold-open-footage".to_string()
    } else if has_headline && !has_video {
        "title-card".to_string()
    } else if has_headline {
        "kinetic-headline".to_string()
    } else {
        "mixed-open".to_string()
    }
}

fn classify_ending_device(scene: &Scene) -> String {
    let tail_start = (scene.duration * 0.80).max(0.0);
    let mut has_video = false;
    let mut has_logo = false;
    let mut has_text = false;
    let mut has_ui = false;
    for layer in &scene.layers {
        let (start, end) = layer_time_window(layer, scene.duration);
        if end < tail_start || start > scene.duration {
            continue;
        }
        match layer.layer_type {
            LayerType::Video => {
                has_video = true;
                if layer.role == Some(kino_schema::LayerRole::Ui)
                    || layer.name.to_ascii_lowercase().contains("ui")
                {
                    has_ui = true;
                }
            }
            LayerType::Text => {
                if !layer.text.trim().is_empty() {
                    has_text = true;
                }
            }
            LayerType::Path | LayerType::Image | LayerType::Component
                if layer.role == Some(kino_schema::LayerRole::Logo)
                    || layer.name.to_ascii_lowercase().contains("logo") =>
            {
                has_logo = true;
            }
            _ => {}
        }
    }
    if has_logo && has_text {
        "logo-lockup".to_string()
    } else if has_ui {
        "product-freeze".to_string()
    } else if has_text && !has_video {
        "statement-card".to_string()
    } else if has_video {
        "footage-hold".to_string()
    } else {
        "mixed-end".to_string()
    }
}

fn pacing_and_motion_stats(scene: &Scene) -> (Vec<f32>, f32, f32, f32, f32) {
    let dur = scene.duration.max(0.5);
    let mut cut_times: Vec<f64> = Vec::new();
    let mut animated_layers = 0usize;
    let mut visual_layers = 0usize;
    for layer in &scene.layers {
        if layer.layer_type == LayerType::Audio {
            continue;
        }
        visual_layers += 1;
        if !layer.animations.is_empty() {
            animated_layers += 1;
        }
        let (st, _) = layer_time_window(layer, dur);
        if matches!(
            layer.layer_type,
            LayerType::Video | LayerType::Image | LayerType::Text
        ) {
            cut_times.push(st);
        }
    }
    cut_times.sort_by(f64::total_cmp);
    let mut dedup: Vec<f64> = Vec::new();
    for t in cut_times {
        if dedup.last().is_none_or(|prev| (t - *prev).abs() >= 0.12) {
            dedup.push(t);
        }
    }
    // 4-slice phrase pacing curve (cuts/entrances per 10s in each quarter of the edit).
    let mut buckets = [0.0_f32; 4];
    let slice_dur = (dur / 4.0).max(0.25);
    for &t in &dedup {
        let idx = ((t / slice_dur).floor() as usize).min(3);
        buckets[idx] += 1.0;
    }
    let curve: Vec<f32> = buckets
        .iter()
        .map(|&c| ((c / slice_dur as f32) * 10.0 * 100.0).round() / 100.0)
        .collect();

    let mut spans = Vec::new();
    for pair in dedup.windows(2) {
        let len = pair[1] - pair[0];
        if len >= 0.1 {
            spans.push(len as f32);
        }
    }
    if let Some(&last) = dedup.last() {
        let tail = dur - last;
        if tail >= 0.1 {
            spans.push(tail as f32);
        }
    }
    let (shot_cv, median_shot) = if spans.len() >= 2 {
        let mean = spans.iter().sum::<f32>() / spans.len() as f32;
        let var = spans
            .iter()
            .map(|s| {
                let d = s - mean;
                d * d
            })
            .sum::<f32>()
            / spans.len() as f32;
        let cv = if mean > 1e-4 {
            (var.sqrt() / mean).clamp(0.0, 3.0)
        } else {
            0.0
        };
        spans.sort_by(f32::total_cmp);
        let med = spans[spans.len() / 2];
        ((cv * 100.0).round() / 100.0, med)
    } else {
        (0.0, spans.first().copied().unwrap_or(dur as f32))
    };
    let cuts_per_10s = ((dedup.len() as f64 / dur) * 10.0) as f32;
    let motion_density = if visual_layers > 0 {
        ((animated_layers as f32 / visual_layers as f32) * 100.0).round() / 100.0
    } else {
        0.0
    };
    (curve, shot_cv, motion_density, cuts_per_10s, median_shot)
}

/// Extract a complete 6-axis `HouseFingerprint` from a document, scene, optional agent state,
/// optional `CheckView` / `type_sig`, and optional cached SigLIP mean vector.
pub(crate) fn extract_house_fingerprint(
    doc: &Document,
    scene_id: &str,
    state: Option<&kino_store::AgentState>,
    type_sig: Option<&Value>,
    mean_vector_b64: Option<String>,
) -> kino_store::agent_state::HouseFingerprint {
    let scene = doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .or_else(|| doc.scenes.first());

    let dir_dna: Option<kino_schema::dna::DirectionDna> = state
        .and_then(|st| st.extra.get("directionDna"))
        .and_then(|v| serde_json::from_value(v.clone()).ok());

    // Axis 2: Palette & polarity
    let bg_hex = scene.and_then(|sc| {
        sc.layers
            .iter()
            .find(|l| {
                l.role == Some(kino_schema::LayerRole::Background)
                    && matches!(l.layer_type, LayerType::Rectangle)
                    && l.fill_enabled
            })
            .and_then(|l| paint_primary_hex(&l.fill))
            .or_else(|| {
                if sc.background_enabled {
                    paint_primary_hex(&sc.background)
                } else {
                    None
                }
            })
    });
    let (inferred_polarity, bg_luma, bg_chroma) = bg_hex
        .as_deref()
        .map(classify_hex_polarity)
        .unwrap_or(("neutral", 0.5, 0.0));
    let world_polarity = dir_dna
        .as_ref()
        .filter(|d| {
            d.world_polarity != kino_schema::dna::GradePolarity::Neutral || bg_hex.is_none()
        })
        .map(|d| d.world_polarity.as_str().to_string())
        .unwrap_or_else(|| inferred_polarity.to_string());

    // Axis 3: Display/body font families + dominant reveal grammar
    let mut display_fonts: Vec<String> = Vec::new();
    let mut body_fonts: Vec<String> = Vec::new();
    let push_font = |list: &mut Vec<String>, raw: &str| {
        let clean = raw.trim();
        if !clean.is_empty()
            && !clean.eq_ignore_ascii_case("unknown")
            && !list.iter().any(|f| f.eq_ignore_ascii_case(clean))
        {
            list.push(clean.to_string());
        }
    };
    for sc in doc.scenes.iter().filter(|s| !s.is_component) {
        for layer in &sc.layers {
            if layer.layer_type != LayerType::Text {
                continue;
            }
            let is_display = layer.font_size >= 48.0
                || matches!(
                    layer.role,
                    Some(
                        kino_schema::LayerRole::Headline
                            | kino_schema::LayerRole::Hero
                            | kino_schema::LayerRole::Cta
                    )
                );
            if is_display {
                push_font(&mut display_fonts, &layer.font_family);
            } else {
                push_font(&mut body_fonts, &layer.font_family);
            }
        }
    }
    if let Some(t_fam) = type_sig
        .and_then(|t| t.get("family"))
        .and_then(Value::as_str)
    {
        push_font(&mut display_fonts, t_fam);
    }
    let dominant_reveal = dir_dna
        .as_ref()
        .map(|d| format!("{:?}", d.typography.dominant_reveal).to_ascii_lowercase())
        .or_else(|| scene.and_then(|sc| detect_dominant_reveal(sc, type_sig)));

    // Axis 4: Narrative / opening / ending device class
    let narrative_form = dir_dna
        .as_ref()
        .map(|d| d.narrative_form.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            state
                .and_then(|st| st.extra.get("grammar").and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
        .or_else(|| {
            state
                .and_then(|st| {
                    st.deck
                        .as_ref()
                        .and_then(|d| d.get("novelty"))
                        .and_then(|n| n.get("narrativeForm"))
                        .and_then(Value::as_str)
                })
                .map(ToString::to_string)
        })
        .or_else(|| {
            scene.map(|sc| {
                let videos = sc
                    .layers
                    .iter()
                    .filter(|l| l.layer_type == LayerType::Video)
                    .count();
                let texts = sc
                    .layers
                    .iter()
                    .filter(|l| l.layer_type == LayerType::Text)
                    .count();
                if videos >= 3 {
                    "footage-montage".to_string()
                } else if texts > videos * 2 && texts >= 2 {
                    "kinetic-editorial".to_string()
                } else if videos > 0 {
                    "mixed-editorial".to_string()
                } else {
                    "graphic-title".to_string()
                }
            })
        });
    let opening_device = scene.map(classify_opening_device);
    let ending_device = scene.map(classify_ending_device);

    // Axis 5: Phrase pacing curve + shot-length CV + motion density
    let (phrase_pacing_curve, shot_length_cv, motion_density, cuts_per_10s, median_shot) = scene
        .map(pacing_and_motion_stats)
        .unwrap_or_else(|| (Vec::new(), 0.0, 0.0, 0.0, 0.0));

    // Axis 6: DnaStyleVector + audio profile
    let bpm = doc
        .rhythm
        .as_ref()
        .map(|r| r.bpm as f32)
        .filter(|b| b.is_finite() && *b > 0.0)
        .or_else(|| {
            dir_dna
                .as_ref()
                .map(|d| d.sound.bpm)
                .filter(|b| b.is_finite() && *b > 0.0)
        });
    let (has_voice, has_music, sfx_density) = scene
        .map(|sc| {
            let mut voice = false;
            let mut music = false;
            let mut sfx_count = 0usize;
            for layer in &sc.layers {
                if layer.layer_type != LayerType::Audio {
                    continue;
                }
                let lname = layer.name.to_ascii_lowercase();
                let (start, end) = layer_time_window(layer, sc.duration);
                if lname.contains("voice") || lname.contains("narration") || lname.contains("vo") {
                    voice = true;
                } else if lname.contains("sfx")
                    || lname.contains("whoosh")
                    || lname.contains("hit")
                    || lname.contains("riser")
                    || lname.contains("click")
                    || (end - start) < 2.5
                {
                    sfx_count += 1;
                } else {
                    music = true;
                }
            }
            let density =
                ((sfx_count as f32 / sc.duration.max(1.0) as f32) * 100.0).round() / 100.0;
            (voice, music, density)
        })
        .unwrap_or((false, false, 0.0));
    let audio_profile = kino_store::agent_state::HouseAudioProfile {
        bpm,
        integrated_lufs: dir_dna
            .as_ref()
            .map(|d| d.sound.integrated_lufs)
            .filter(|v| v.is_finite() && *v != 0.0),
        beat_lock_ratio: dir_dna
            .as_ref()
            .map(|d| d.sound.beat_lock_ratio)
            .filter(|v| v.is_finite() && *v > 0.0),
        has_voice,
        has_music,
        sfx_density,
    };

    let dna_style_vec = match dir_dna {
        Some(ref d) if d.style_vec != kino_schema::dna::DnaStyleVector::default() => d.style_vec,
        _ => {
            let text_share = scene
                .map(|sc| {
                    let vis = sc
                        .layers
                        .iter()
                        .filter(|l| l.layer_type != LayerType::Audio)
                        .count();
                    let txt = sc
                        .layers
                        .iter()
                        .filter(|l| l.layer_type == LayerType::Text)
                        .count();
                    if vis > 0 {
                        txt as f32 / vis as f32
                    } else {
                        0.0
                    }
                })
                .unwrap_or(0.0);
            kino_schema::dna::DnaStyleVector {
                cuts_per_10s,
                shot_len_median_s: median_shot,
                pacing_variance: shot_length_cv,
                motion_energy: motion_density,
                grade_l: bg_luma,
                chroma: bg_chroma,
                text_share,
                bpm: bpm.unwrap_or(0.0),
                beat_lock_ratio: audio_profile.beat_lock_ratio.unwrap_or(0.0),
                ..kino_schema::dna::DnaStyleVector::default()
            }
        }
    };

    let visual_vec = mean_vector_b64.filter(|v| {
        !v.is_empty() && v.len() <= kino_store::agent_state::HOUSE_VISUAL_VEC_MAX_CHARS
    });
    kino_store::agent_state::HouseFingerprint {
        fingerprint_version: Some(kino_store::agent_state::HOUSE_FINGERPRINT_VERSION),
        visual_vec_version: visual_vec.as_ref().map(|_| 1),
        visual_vec,
        world_polarity: Some(world_polarity),
        primary_bg_hex: bg_hex,
        display_fonts,
        body_fonts,
        dominant_reveal,
        narrative_form,
        opening_device,
        ending_device,
        phrase_pacing_curve,
        shot_length_cv: Some(shot_length_cv),
        motion_density: Some(motion_density),
        dna_style_vec: Some(dna_style_vec),
        audio_profile: Some(audio_profile),
    }
}

/// Build a lightweight 6-axis probe `HouseMemoryRecord` for a scene currently being checked
/// (used by `check_facts.rs` to compute live SigLIP visual sameness + 6-axis DNA distance).
pub(crate) fn build_probe_house_record(
    doc: &Document,
    scene_id: &str,
    rev: u64,
    state: Option<&kino_store::AgentState>,
    mean_vector_b64: Option<String>,
) -> kino_store::HouseMemoryRecord {
    let fp = extract_house_fingerprint(doc, scene_id, state, None, mean_vector_b64);
    let mut record = kino_store::HouseMemoryRecord {
        project_id: doc.id.clone(),
        name: doc.name.clone(),
        family: kino_store::family_of(&doc.name),
        rev,
        sig_version: kino_quality::signatures::SIGNATURE_VERSION,
        saved_at: String::new(),
        moments: Vec::new(),
        struct_version: None,
        structure: None,
        type_version: None,
        type_sig: None,
        extra: std::collections::BTreeMap::new(),
    };
    record.set_fingerprint(&fp);
    record
}

/// Compare `current` against the newest `window` (typically 15-20) house memory projects using
/// live SigLIP cosine similarity (`visual_sameness_cosine`) and 6-axis `HouseFingerprint` distance.
pub(crate) fn compute_house_recall_scalars(
    current: &kino_store::HouseMemoryRecord,
    others: &[kino_store::HouseMemoryRecord],
    window: usize,
) -> HouseRecallScalars {
    let recent = crate::direction_lock::sort_house_newest_first(others);
    let cur_fp = current.fingerprint();
    let mut out = HouseRecallScalars::default();
    for other in recent.into_iter().take(window) {
        out.compared_projects += 1;
        if let Some(sim) = visual_sameness_cosine(current, other)
            && out.max_visual_cosine.is_none_or(|best| sim > best)
        {
            out.max_visual_cosine = Some(sim);
            out.closest_visual_project = Some(other.name.clone());
        }
        let other_fp = other.fingerprint();
        let dist = match (cur_fp.dna_style_vec, other_fp.dna_style_vec) {
            (Some(a), Some(b)) => {
                let vec_d = (a.distance(&b) / 0.70).clamp(0.0, 1.0);
                match cur_fp.six_axis_distance(&other_fp) {
                    Some(six_d) => Some(0.5 * six_d + 0.5 * vec_d),
                    None => Some(vec_d),
                }
            }
            _ => cur_fp.six_axis_distance(&other_fp),
        };
        if let Some(d) = dist
            && out.min_dna_distance.is_none_or(|best| d < best)
        {
            out.min_dna_distance = Some(d);
            out.closest_dna_project = Some(other.name.clone());
        }
    }
    out
}

/// Compute layout, structure, type, and 6-axis fingerprint signatures for a completed final video
/// render and persist them into `<data>/house/` via `HouseMemory::record`. Returns an error string
/// on failure so callers can warn without failing the render receipt.
pub(crate) async fn record_house_memory(
    svc: &AgentService,
    doc: &Document,
    scene_id: &str,
    rev: u64,
) -> Result<(), String> {
    let media = StageMedia::new(svc.media());
    let mut fonts = FontRegistry::with_bundled();
    media.register_fonts(&mut fonts, doc);
    let view_opts = kino_quality::CheckViewOptions {
        fps: doc.fps.map(|f| f.as_f64()),
        reuse: true,
        fonts: Some(&fonts),
    };
    let view = kino_quality::create_check_view(doc, scene_id, &view_opts)
        .map_err(|e| format!("create_check_view failed: {e}"))?;
    let moments: Vec<Value> =
        kino_quality::signatures::layout_moments(&view, 1.5, kino_store::HOUSE_MAX, None)
            .into_iter()
            .filter_map(|m| serde_json::to_value(m).ok())
            .collect();
    let markers: Vec<&kino_schema::Cue> = view
        .cues
        .iter()
        .filter(|c| c.kind == kino_schema::CueKind::Marker)
        .collect();
    let beats: Vec<&kino_schema::Cue> = view
        .cues
        .iter()
        .filter(|c| {
            matches!(
                c.kind,
                kino_schema::CueKind::Beat | kino_schema::CueKind::Accent
            )
        })
        .collect();
    let structure = kino_quality::signatures::structure_signature(&view, &markers, &beats)
        .and_then(|s| serde_json::to_value(s).ok());
    let type_sig = kino_quality::signatures::type_signature(&view, None)
        .and_then(|t| serde_json::to_value(t).ok());
    let mut extra = std::collections::BTreeMap::new();
    let mut used_fonts: Vec<String> = Vec::new();
    for scene in doc.scenes.iter().filter(|s| !s.is_component) {
        for layer in &scene.layers {
            if layer.layer_type != LayerType::Text {
                continue;
            }
            let f = layer.font_family.trim();
            if !f.is_empty() {
                let lower = f.to_ascii_lowercase();
                if !used_fonts.contains(&lower) {
                    used_fonts.push(lower);
                }
            }
        }
    }
    if let Some(t_fam) = type_sig
        .as_ref()
        .and_then(|t| t.get("family"))
        .and_then(Value::as_str)
        .filter(|f| !f.is_empty() && *f != "unknown")
    {
        let lower = t_fam.to_ascii_lowercase();
        if !used_fonts.contains(&lower) {
            used_fonts.push(lower);
        }
    }
    if !used_fonts.is_empty() {
        extra.insert("fonts".to_string(), json!(used_fonts));
    }
    if let Some(prints) = crate::program_prints::prints_of(doc, || media.compositor(doc).ok()) {
        extra.insert(crate::program_prints::FIELD.to_string(), prints);
    }
    let agent_state = svc.agent_state().read(&doc.id).await.ok();
    if let Some(state) = agent_state.as_ref()
        && let Some(deck) = &state.deck
    {
        let mut tags: Vec<String> = Vec::new();
        let mut push_tag = |raw: &str| {
            let lower = raw.trim().to_ascii_lowercase();
            if !lower.is_empty() && !tags.contains(&lower) {
                tags.push(lower);
            }
        };
        if let Some(cards) = deck.get("cards").and_then(Value::as_array) {
            for card in cards {
                if let Some(tag) = card
                    .get("tag")
                    .and_then(Value::as_str)
                    .or_else(|| card.as_str())
                {
                    push_tag(tag);
                }
            }
        }
        if let Some(sp) = deck.get("setPiece") {
            if let Some(name) = sp.get("name").and_then(Value::as_str) {
                push_tag(name);
            }
            if let Some(sp_tags) = sp.get("tags").and_then(Value::as_array) {
                for tag in sp_tags.iter().filter_map(Value::as_str) {
                    push_tag(tag);
                }
            }
        }
        if !tags.is_empty() {
            extra.insert("deckCards".to_string(), json!(tags));
        }
    }
    let mean_vector_b64 =
        crate::check_facts::cached_perception(&svc.config().data_dir, &doc.id, rev, scene_id)
            .and_then(|cached| cached.mean_vector_b64)
            .filter(|vec_b64| vec_b64.len() <= kino_store::agent_state::HOUSE_VISUAL_VEC_MAX_CHARS);
    let fingerprint = extract_house_fingerprint(
        doc,
        scene_id,
        agent_state.as_ref(),
        type_sig.as_ref(),
        mean_vector_b64,
    );
    let mut record = kino_store::HouseMemoryRecord {
        project_id: doc.id.clone(),
        name: doc.name.clone(),
        family: String::new(),
        rev,
        sig_version: kino_quality::signatures::SIGNATURE_VERSION,
        saved_at: String::new(),
        moments,
        struct_version: structure
            .as_ref()
            .map(|_| kino_quality::signatures::STRUCTURE_VERSION),
        structure,
        type_version: type_sig
            .as_ref()
            .map(|_| kino_quality::signatures::TYPE_VERSION),
        type_sig,
        extra,
    };
    record.set_fingerprint(&fingerprint);
    let others = svc.house().others(&doc.id, Some(&doc.name));
    let recall = compute_house_recall_scalars(&record, &others, RECENT_HOUSE_RECALL_WINDOW);
    if recall.compared_projects > 0 {
        record.extra.insert(
            "recallSummary".to_string(),
            json!({
                "comparedProjects": recall.compared_projects,
                "maxVisualCosine": recall.max_visual_cosine,
                "closestVisualProject": recall.closest_visual_project,
                "minDnaDistance": recall.min_dna_distance,
                "closestDnaProject": recall.closest_dna_project,
            }),
        );
    }
    svc.house().record(record).map_err(|e| e.to_string())
}

/// Live cosine visual-sameness comparison between two `HouseMemoryRecord` entries that carry
/// a cached local SigLIP mean vector. Returns `None` cleanly for legacy records without `visualVec`.
pub(crate) fn visual_sameness_cosine(
    a: &kino_store::HouseMemoryRecord,
    b: &kino_store::HouseMemoryRecord,
) -> Option<f32> {
    if a.extra.get("visualVecVersion").and_then(Value::as_u64) != Some(1)
        || b.extra.get("visualVecVersion").and_then(Value::as_u64) != Some(1)
    {
        return None;
    }
    let va = a.extra.get("visualVec")?.as_str()?;
    let vb = b.extra.get("visualVec")?.as_str()?;
    if va.len() > 4096 || vb.len() > 4096 {
        return None;
    }
    let da = kino_ml::decode_vector(va).ok()?;
    let db = kino_ml::decode_vector(vb).ok()?;
    if da.len() != db.len() || da.is_empty() {
        return None;
    }
    Some(kino_ml::cosine_similarity(&da, &db))
}

/// Dispatch `render` verb actions (`start`, `queue`, `list`, `status`, `wait`, `cancel`).
pub async fn handle_render(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let raw_action = input
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("start")
        .trim()
        .to_ascii_lowercase();

    match raw_action.as_str() {
        "list" | "queue" => action_list(svc).await,
        "status" => action_status(svc, input).await,
        "wait" => action_wait(svc, input).await,
        "cancel" | "stop" => action_cancel(svc, input).await,
        "start" | "render" => action_queue(svc, input, caller).await,
        other => Err(AgentError::InvalidInput(format!(
            "Unknown render action \"{other}\". Valid actions: start, queue, list, status, wait, cancel."
        ))),
    }
}

/// A final render's refusal with every gate still open after its own words (withOpenGates).
async fn open_gates(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: &kino_schema::Document,
    caller: &CallerContext,
    still: bool,
    refused: ToolResponse,
) -> Result<ToolResponse, AgentError> {
    let state = svc.agent_state().read(project_id).await?;
    let settings = svc.dashboard_state().settings();
    Ok(crate::final_gates::with_open_gates(
        svc, project_id, rev, doc, &state, &settings, caller, still, refused,
    ))
}

async fn action_list(svc: &AgentService) -> Result<ToolResponse, AgentError> {
    let jobs = render_jobs::all(svc).await;
    Ok(ToolResponse::ok(
        json!({ "count": jobs.len(), "jobs": jobs }),
        format!("{} render job(s).", jobs.len()),
    ))
}

async fn action_status(svc: &AgentService, input: &Value) -> Result<ToolResponse, AgentError> {
    let job_id = input
        .get("id")
        .or_else(|| input.get("jobId"))
        .or_else(|| input.get("job"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AgentError::InvalidInput("status requires a job id.".to_string()))?;

    let job = render_jobs::find(svc, job_id)
        .await
        .ok_or_else(|| AgentError::NotFound(format!("Render job \"{job_id}\" not found.")))?;

    let status = job
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    Ok(ToolResponse::ok(
        json!({ "job": job }),
        format!("Render job {job_id}: {status}."),
    ))
}

const DEFAULT_WAIT_TIMEOUT_SECS: u64 = 90;
const MAX_WAIT_TIMEOUT_SECS: u64 = 150;

fn parse_wait_timeout_secs(input: &Value) -> u64 {
    input
        .get("timeoutSeconds")
        .or_else(|| input.get("timeout"))
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_WAIT_TIMEOUT_SECS)
        .clamp(1, MAX_WAIT_TIMEOUT_SECS)
}

fn even_at_least_two(value: f64) -> u32 {
    let rounded = value.round().max(2.0) as u32;
    if rounded.is_multiple_of(2) {
        rounded
    } else {
        rounded.saturating_sub(1).max(2)
    }
}

fn fit_within_long_edge(w: f64, h: f64, max_long: f64) -> (u32, u32) {
    let sw = w.max(2.0);
    let sh = h.max(2.0);
    let long = sw.max(sh);
    let scale = if long > max_long {
        max_long / long
    } else {
        1.0
    };
    (even_at_least_two(sw * scale), even_at_least_two(sh * scale))
}

/// The size and rate of a draft video: half the scene (at most the person's draft width), or the
/// size the call asks for, up to the scene's own. An agent's draft runs at 30 fps or less.
fn draft_video_shape(
    scene: (f64, f64),
    draft_width_setting: u32,
    asked: (Option<u32>, Option<u32>),
    requested_fps: Option<f64>,
    enforce_agent_cap: bool,
) -> (u32, u32, Option<f64>) {
    let (sw, sh) = (scene.0.max(2.0), scene.1.max(2.0));
    let half = (sw.max(sh) * 0.5)
        .round()
        .min(f64::from(draft_width_setting.max(320)));
    let (width, height) =
        fit_scene(scene, asked).unwrap_or_else(|| fit_within_long_edge(sw, sh, half));
    let fps = if enforce_agent_cap {
        Some(requested_fps.unwrap_or(30.0).min(30.0))
    } else {
        requested_fps
    };
    (width, height, fps)
}

/// The scene's own shape inside the box asked for (one side may be left out), never larger than
/// the scene. None when no side was asked for.
fn fit_scene(scene: (f64, f64), asked: (Option<u32>, Option<u32>)) -> Option<(u32, u32)> {
    let (sw, sh) = (scene.0.max(2.0), scene.1.max(2.0));
    let side = |asked: Option<u32>, whole: f64| {
        asked
            .filter(|side| *side > 0)
            .map(|side| f64::from(side) / whole)
    };
    let scale = match (side(asked.0, sw), side(asked.1, sh)) {
        (Some(w), Some(h)) => w.min(h),
        (one, other) => one.or(other)?,
    }
    .min(1.0);
    Some((even_at_least_two(sw * scale), even_at_least_two(sh * scale)))
}

/// The width and height the call asks for: `size` ("1080p", "1280x720", "4k" or "full"), which
/// wins, else `width` and `height`.
fn asked_size(input: &Value, scene: &Scene) -> Result<(Option<u32>, Option<u32>), AgentError> {
    // The command line may send a number as text.
    let number = |value: &Value| {
        value
            .as_u64()
            .or_else(|| value.as_str()?.trim().parse().ok())
            .and_then(|n| u32::try_from(n).ok())
    };
    let size = &input["size"];
    if size.is_null() {
        return Ok((number(&input["width"]), number(&input["height"])));
    }
    let word = size
        .as_str()
        .map_or_else(|| size.to_string(), str::to_ascii_lowercase);
    let word = word.trim();
    let whole = (scene.width.max(2.0), scene.height.max(2.0));
    // "1080p" counts the short side, so an upright film is 1080 wide.
    let short_side = |lines: u32| {
        if whole.0 < whole.1 {
            (Some(lines), None)
        } else {
            (None, Some(lines))
        }
    };
    let asked = match word {
        "full" => Some((Some(whole.0.round() as u32), Some(whole.1.round() as u32))),
        "4k" => Some(short_side(2160)),
        _ => match word.split_once('x') {
            Some((w, h)) => match (w.trim().parse().ok(), h.trim().parse().ok()) {
                (Some(w), Some(h)) => Some((Some(w), Some(h))),
                _ => None,
            },
            None => word
                .strip_suffix('p')
                .unwrap_or(word)
                .parse()
                .ok()
                .map(short_side),
        },
    }
    .filter(|asked| *asked != (Some(0), None) && *asked != (None, Some(0)));
    let asked = asked.ok_or_else(|| {
        AgentError::InvalidInput(format!(
            "size is \"720p\", \"1080p\", \"4k\", \"1280x720\" or \"full\", not {size}."
        ))
    })?;
    let (width, height) = fit_scene(whole, asked).unwrap_or((whole.0 as u32, whole.1 as u32));
    Ok((Some(width), Some(height)))
}

/// The longest stretch a final-quality excerpt may show, in seconds.
const EXCERPT_LIMIT: f64 = 5.0;

/// The stretch of a final render that asks for a part of the film (`from`, `to`): a look at final
/// quality and not the film, so the film's own gates do not guard it. None for the whole film.
fn excerpt_of(input: &Value, scene: &Scene) -> Result<Option<(f64, f64)>, AgentError> {
    let (from, to) = (input["from"].as_f64(), input["to"].as_f64());
    if from.is_none() && to.is_none() {
        return Ok(None);
    }
    let start = from.unwrap_or(0.0).max(0.0);
    let end = to.unwrap_or(scene.duration).min(scene.duration);
    // The whole film under another name keeps the film's gates.
    if start < 0.05 && end > scene.duration - 0.05 {
        return Ok(None);
    }
    let length = end - start;
    if length <= 0.0 {
        return Err(AgentError::InvalidInput(format!(
            "from {} to {} shows nothing: the scene is {} s long.",
            seconds_words(start),
            seconds_words(to.unwrap_or(end)),
            seconds_words(scene.duration)
        )));
    }
    if length > EXCERPT_LIMIT + 1e-6 {
        return Err(AgentError::InvalidInput(format!(
            "from {} to {} is {} s: a final-quality excerpt is at most {EXCERPT_LIMIT} s. Ask for a shorter stretch, quality:\"draft\" with size:\"full\" for this one, or leave from and to out for the finished film.",
            seconds_words(start),
            seconds_words(end),
            seconds_words(length)
        )));
    }
    Ok(Some((start, end)))
}

/// 1.5 as "1.5", 2.0 as "2".
fn seconds_words(seconds: f64) -> String {
    format!("{}", (seconds * 100.0).round() / 100.0)
}

/// An excerpt's own file: cut.mp4 as cut-excerpt-1.5s-3s.mp4, so nobody takes it for the film.
fn excerpt_file(path: PathBuf, (from, to): (f64, f64)) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let end = path
        .extension()
        .map_or(String::new(), |e| format!(".{}", e.to_string_lossy()));
    let (from, to) = (seconds_words(from), seconds_words(to));
    path.with_file_name(format!("{stem}-excerpt-{from}s-{to}s{end}"))
}

async fn wait_for_render_job(
    svc: &AgentService,
    job_id: &str,
    timeout_secs: u64,
) -> Result<Result<Value, (Value, String)>, AgentError> {
    let deadline =
        Instant::now() + Duration::from_secs(timeout_secs.clamp(1, MAX_WAIT_TIMEOUT_SECS));

    loop {
        let Some(job) = render_jobs::find(svc, job_id).await else {
            return Err(AgentError::NotFound(format!(
                "Render job \"{job_id}\" not found."
            )));
        };
        if !render_jobs::is_active(&job) {
            return Ok(Ok(job));
        }

        let notify = active_jobs()
            .lock()
            .ok()
            .and_then(|map| map.get(job_id).map(|c| Arc::clone(&c.notify)));

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let doing = job["step"].as_str().or_else(|| job["status"].as_str());
            let status = doing.unwrap_or("running").to_string();
            return Ok(Err((job, status)));
        }

        if let Some(n) = notify {
            let _ =
                tokio::time::timeout(remaining.min(Duration::from_millis(500)), n.notified()).await;
        } else {
            tokio::time::sleep(remaining.min(Duration::from_millis(100))).await;
        }
    }
}

fn still_running_response(job_id: &str, job: Value, status: &str) -> ToolResponse {
    ToolResponse::ok(
        json!({ "job": job, "stillRunning": true, "timedOut": true }),
        format!(
            "Render job {job_id} is still running ({status}). Wait on this job instead of starting another render."
        ),
    )
    .with_next(format!(
        "render {}",
        json!({ "action": "wait", "job": job_id })
    ))
}

async fn action_wait(svc: &AgentService, input: &Value) -> Result<ToolResponse, AgentError> {
    let job_id = input
        .get("id")
        .or_else(|| input.get("jobId"))
        .or_else(|| input.get("job"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AgentError::InvalidInput("wait requires a job id.".to_string()))?;

    let asked = svc.dashboard_state().get_approval(job_id);
    let started = asked.as_ref().and_then(|a| a.result.as_ref()?.job.clone());
    if let (Some(asked), None) = (asked, &started) {
        return Ok(approval_response(svc, &asked));
    }
    let job_id = started.as_deref().unwrap_or(job_id);

    let timeout_secs = parse_wait_timeout_secs(input);
    match wait_for_render_job(svc, job_id, timeout_secs).await? {
        Ok(job) => Ok(ended_job_response(job_id, job)),
        Err((job, status)) => Ok(still_running_response(job_id, job, &status)),
    }
}

/// `wait` on an approval (Q1) that started no job: whether the person answered, and what its call
/// said. A share link's URL is given here once.
fn approval_response(svc: &AgentService, asked: &kino_store::ApprovalRecord) -> ToolResponse {
    let (id, status) = (&asked.id, &asked.status);
    let mut data = json!({ "approval": id, "status": status });
    if status == "pending" {
        let text = format!("{id} still waits for the person: {}", asked.summary);
        return ToolResponse::ok(data, text)
            .with_next("Go on with other work, or ask the person again in one line.");
    }
    let by = if asked.via.as_deref() == Some(kino_store::VIA_AUTO) {
        " by Auto mode"
    } else {
        ""
    };
    let mut text = format!("{id} {status}{by}: {}", asked.summary);
    if let Some(result) = &asked.result {
        text.push_str(&format!("\n{}", result.text));
    }
    if let Some(link) = svc.dashboard_state().take_share_link(id) {
        text.push_str(&format!("\n{}", link.url));
        data["url"] = json!(link.url);
    }
    ToolResponse::ok(data, text)
}

async fn action_cancel(svc: &AgentService, input: &Value) -> Result<ToolResponse, AgentError> {
    let job_id = input
        .get("id")
        .or_else(|| input.get("jobId"))
        .or_else(|| input.get("job"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AgentError::InvalidInput("cancel requires a job id.".to_string()))?;

    // An approval (Q1): withdrawn while it waits; once it started a job, that job is canceled.
    if let Some(withdrawn) = svc.dashboard_state().cancel_approval(job_id).await? {
        let text = format!("Withdrew {}: {}", withdrawn.id, withdrawn.summary);
        let event = json!({ "type": "approval_withdrawn", "projectId": withdrawn.project_id, "id": withdrawn.id });
        svc.emit_event(event.clone());
        let data = json!({ "approval": withdrawn.id, "status": withdrawn.status });
        return Ok(ToolResponse::ok(data, text).with_events(vec![event]));
    }
    let asked = svc.dashboard_state().get_approval(job_id);
    let started = asked.and_then(|a| a.result?.job);
    let job_id = started.as_deref().unwrap_or(job_id);

    let cancelled_active = if let Ok(map) = active_jobs().lock()
        && let Some(ctrl) = map.get(job_id)
    {
        ctrl.cancellation.cancel();
        ctrl.notify.notify_waiters();
        true
    } else {
        false
    };

    let mut over = None;
    let snapshot = render_jobs::change(svc, job_id, |job| {
        // A job that is done stays what it became: its file is there.
        let status = job.get("status").and_then(Value::as_str).unwrap_or("over");
        if !matches!(status, "queued" | "running") {
            over = Some(status.to_string());
            return;
        }
        job.insert("status".to_string(), json!("cancelled"));
        job.insert("cancelledAt".to_string(), json!(Utc::now().to_rfc3339()));
    })
    .await
    .ok_or_else(|| AgentError::NotFound(format!("Render job \"{job_id}\" not found.")))?;
    if let Some(status) = over {
        return Ok(ToolResponse::ok(
            json!({ "job": snapshot, "signalledActive": false }),
            format!("Render job {job_id} is already {status}; nothing to cancel."),
        ));
    }

    let event = json!({ "type": "render_cancelled", "jobId": job_id });
    svc.emit_event(event.clone());
    Ok(ToolResponse::ok(
        json!({ "job": snapshot, "signalledActive": cancelled_active }),
        format!("Cancelled render job {job_id}."),
    )
    .with_events(vec![event]))
}

/// The call with each of its `options` also beside `quality`, where the rest of the render reads
/// them; a field given beside `quality` wins. (`options.quality` is a picture's own 1 to 100.)
fn with_options_lifted(input: &Value) -> Value {
    let mut lifted = input.clone();
    if let (Some(options), Some(fields)) = (
        input.get("options").and_then(Value::as_object),
        lifted.as_object_mut(),
    ) {
        for (key, value) in options.iter().filter(|(key, _)| *key != "quality") {
            if fields.get(key).is_none_or(Value::is_null) {
                fields.insert(key.clone(), value.clone());
            }
        }
    }
    lifted
}

/// How an mp4 is encoded: the call's `videoQuality` and `videoEncoder`, else the person's export
/// settings. A final is "high" (twice the bitrate, for grain) unless they chose small files.
/// `videoQuality` is a word, or the bitrate itself in Mbit/s (the middle value).
fn encoding(
    input: &Value,
    is_final: bool,
    settings: &kino_schema::ExportSettings,
) -> Result<(VideoQuality, Option<f64>, VideoEncoder), AgentError> {
    let given = |key: &str| input.get(key).filter(|v| !v.is_null()).cloned();
    let wrong = || {
        AgentError::InvalidInput(
            "videoQuality is \"small\", \"standard\" or \"high\", or a bitrate in Mbit/s from 1 to 200 (videoQuality:40).".into(),
        )
    };
    // The command line sends a number as text.
    let asked = given("videoQuality");
    let mbps = asked.as_ref().and_then(|value| {
        value
            .as_f64()
            .or_else(|| value.as_str()?.trim().parse().ok())
    });
    if mbps.is_some_and(|mbps| !(1.0..=200.0).contains(&mbps)) {
        return Err(wrong());
    }
    let quality = match asked {
        Some(_) if mbps.is_some() => VideoQuality::High,
        Some(value) => serde_json::from_value(value).map_err(|_| wrong())?,
        None if is_final && settings.video_quality == VideoQuality::Standard => VideoQuality::High,
        None => settings.video_quality,
    };
    let encoder = match given("videoEncoder") {
        Some(value) => serde_json::from_value(value).map_err(|_| {
            AgentError::InvalidInput(
                "videoEncoder is \"auto\", \"software\", \"videotoolbox\", \"nvenc\", \"qsv\", \"amf\" or \"vaapi\".".into(),
            )
        })?,
        None => settings.video_encoder,
    };
    Ok((quality, mbps, encoder))
}

/// The files this project's renders wrote, newest last: path, size and modified time.
const WRITTEN: &str = "rendersWritten";
const MAX_WRITTEN: usize = 40;

/// A file as it is on disk now, to tell later whether anybody changed it.
fn file_mark(path: &Path) -> Option<Value> {
    let meta = fs::metadata(path).ok().filter(fs::Metadata::is_file)?;
    let changed = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH);
    let path = fs::canonicalize(path).ok()?;
    Some(json!({ "path": path, "size": meta.len(), "modified": changed.ok()?.as_nanos() as u64 }))
}

/// True for a file one of this project's own renders wrote and nobody changed since: the next
/// render may replace it without asking.
fn own_unchanged(state: &kino_store::AgentState, path: &Path) -> bool {
    let written = state.extra.get(WRITTEN).and_then(Value::as_array);
    file_mark(path).is_some_and(|now| written.is_some_and(|list| list.contains(&now)))
}

fn remember_written(state: &mut kino_store::AgentState, mark: Value) {
    let mut list = match state.extra.remove(WRITTEN) {
        Some(Value::Array(list)) => list,
        _ => Vec::new(),
    };
    list.retain(|old| old["path"] != mark["path"]);
    list.push(mark);
    let over = list.len().saturating_sub(MAX_WRITTEN);
    list.drain(..over);
    state.extra.insert(WRITTEN.into(), Value::Array(list));
}

/// The first name beside `path` that no file has: cut-2.mp4, cut-3.mp4, ...
fn free_name(path: &Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let end = path
        .extension()
        .map_or(String::new(), |e| format!(".{}", e.to_string_lossy()));
    (2..)
        .map(|n| path.with_file_name(format!("{stem}-{n}{end}")))
        .find(|name| !name.exists())
        .unwrap_or_else(|| path.to_path_buf())
}

/// The call that waits for a job and answers with its file.
fn wait_call(job_id: &str) -> String {
    format!("render {}", json!({ "action": "wait", "job": job_id }))
}

/// Waits for a job as long as the call allows: its end, or "still running".
async fn answer_of(
    svc: &AgentService,
    job_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let timeout_secs = parse_wait_timeout_secs(input);
    match wait_for_render_job(svc, job_id, timeout_secs).await? {
        Ok(job) => Ok(ended_job_response(job_id, job)),
        Err((job, doing)) => {
            let notes = job["openNotes"].as_str().unwrap_or("").to_string();
            let mut reply = still_running_response(job_id, job, &doing);
            reply.text.push_str(&notes);
            Ok(reply)
        }
    }
}

/// `render start`. What can refuse the call and is known at once comes first (`plan_render`), then
/// a render of the same film that already runs, then the person's approval, and only then the
/// slow work (`slow_gates`, `draw`). A call the person allowed answers at once: nobody waits in
/// that call for the whole film.
async fn action_queue(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let sent = input;
    let input = &with_options_lifted(input);
    let mut plan = match plan_render(svc, input, caller, None).await? {
        Ok(plan) => plan,
        Err(refused) => return Ok(refused),
    };
    let allowed = caller.approved.is_some();
    let wait = !allowed && input["wait"] == true;
    if let Some(job) = render_jobs::being_made(svc, &plan.key).await {
        let id = job["id"].as_str().unwrap_or("").to_string();
        let joined =
            format!("Job {id} is already making this film with these settings: no second render.");
        if !wait {
            let reply = ToolResponse::ok(json!({ "job": job, "joined": true }), joined);
            return Ok(reply.with_next(wait_call(&id)));
        }
        let mut reply = answer_of(svc, &id, input).await?;
        reply.text = format!("{joined} {}", reply.text);
        return Ok(reply);
    }
    if let Some(waiting) = ask_the_person(svc, &plan, sent, caller).await? {
        return Ok(waiting);
    }
    if plan.is_film() {
        // Nobody could answer: the receipt says which of this project's stops no person saw.
        plan.unseen_approval =
            crate::nobody::unseen_approval(svc, &plan.project_id, plan.rev, caller).await?;
    }

    let (job_id, record) = (plan.job_id.clone(), plan.record());
    let about = format!(
        "{}, {}, eta ~{}",
        plan.format_label,
        if plan.preview_fast {
            "preview=fast 640px/15fps"
        } else {
            plan.quality()
        },
        plan.eta.1
    );
    let queued_event = json!({
        "type": "render_queued",
        "jobId": job_id,
        "projectId": plan.project_id,
        "format": plan.format_label,
        "quality": plan.quality(),
        "outputPath": plan.options.output_path,
    });
    let started = |record: Value| {
        let text = format!(
            "Started render job {job_id} ({about}). It checks the film, then draws it, and goes on by itself."
        );
        ToolResponse::ok(json!({ "job": record }), text).with_next(wait_call(&job_id))
    };
    if let Some(exe) = crate::background::worker() {
        render_jobs::hand_off(svc, exe, record.clone(), sent, caller).await?;
        return if wait {
            answer_of(svc, &job_id, input).await
        } else {
            Ok(started(record))
        };
    }

    svc.render_jobs()
        .write()
        .await
        .insert(job_id.clone(), record.clone());
    if allowed {
        svc.emit_event(queued_event.clone());
        let (svc, caller) = (svc.clone(), caller.clone());
        crate::background::spawn(async move { check_and_draw(&svc, plan, &caller).await });
        return Ok(started(record).with_events(vec![queued_event]));
    }
    // An agent's own call reads a refusal in its own answer; a refused render leaves no job.
    let gates = slow_gates(svc, &plan, caller).await;
    if !matches!(gates, Ok(Ok(_))) {
        svc.render_jobs().write().await.remove(&job_id);
    }
    let notes = match gates? {
        Ok(notes) => notes,
        Err(refusal) => return Ok(refusal),
    };
    let publish = plan.publish.clone();
    let record = keep_notes(svc, &job_id, &notes).await.unwrap_or(record);
    svc.emit_event(queued_event.clone());
    {
        let svc = svc.clone();
        crate::background::spawn(async move { draw(&svc, plan).await });
    }
    if wait {
        let reply = answer_of(svc, &job_id, input).await?;
        return Ok(reply.with_events(vec![queued_event]));
    }
    let publish = if publish.is_empty() {
        publish
    } else {
        format!(" {publish}")
    };
    Ok(ToolResponse::ok(
        json!({ "job": record }),
        format!("Queued render job {job_id} ({about}).{publish}{notes}"),
    )
    .with_next(wait_call(&job_id))
    .with_events(vec![queued_event]))
}

/// Keeps what the final answer says beside the file: the notes still open, unseen stops.
async fn keep_notes(svc: &AgentService, job_id: &str, notes: &str) -> Option<Value> {
    render_jobs::change(svc, job_id, |job| {
        job.remove("step");
        job.insert("openNotes".to_string(), json!(notes));
    })
    .await
}

/// A job that ended without a file: a refusal keeps its own answer for whoever waits for the job.
async fn end_without_file(svc: &AgentService, plan_id: (&str, &str), refusal: ToolResponse) {
    let (job_id, project_id) = plan_id;
    let words = refusal.text.clone();
    render_jobs::change(svc, job_id, |job| {
        job.remove("step");
        job.insert("status".to_string(), json!("failed"));
        job.insert("error".to_string(), json!(words));
        job.insert("refused".to_string(), json!(refusal));
        job.insert("finishedAt".to_string(), json!(Utc::now().to_rfc3339()));
    })
    .await;
    svc.emit_event(json!({
        "type": "render_failed", "jobId": job_id, "projectId": project_id, "error": words,
    }));
}

/// The slow half of a job nobody waits for in its call: the check, then the film.
async fn check_and_draw(svc: &AgentService, plan: Plan, caller: &CallerContext) {
    let (job_id, project_id) = (plan.job_id.clone(), plan.project_id.clone());
    render_jobs::change(svc, &job_id, |job| {
        job.insert(
            "step".to_string(),
            json!("checking the film before it is drawn"),
        );
    })
    .await;
    let ended = match slow_gates(svc, &plan, caller).await {
        Ok(Ok(notes)) => {
            keep_notes(svc, &job_id, &notes).await;
            draw(svc, plan).await;
            return;
        }
        Ok(Err(refusal)) => refusal,
        Err(error) => error.into_response(),
    };
    end_without_file(svc, (&job_id, &project_id), ended).await;
}

/// How long a canceled film may take to delete its half-made files.
const CLEARING: std::time::Duration = std::time::Duration::from_secs(10);

/// `kino render-job <id>`: makes a video another kino command handed over (`render_jobs.rs`).
/// False when it was canceled: a check or a frame may still be at work then, so the process ends.
pub async fn run_handed_over(svc: &AgentService, job_id: &str) -> Result<bool, AgentError> {
    let call = render_jobs::take(svc, job_id).await?;
    let canceled =
        render_jobs::canceled_elsewhere(svc.config().data_dir.clone(), job_id.to_string());
    // A task of its own: a check that keeps its thread busy must not hold up the cancel.
    let work = tokio::spawn({
        let (svc, job_id) = (svc.clone(), job_id.to_string());
        async move { make_handed_over(&svc, &job_id, call).await }
    });
    tokio::pin!(work);
    tokio::select! {
        done = &mut work => {
            let failed = |e| AgentError::Internal(format!("job {job_id}: {e}"));
            return done.map(|()| true).map_err(failed);
        }
        () = canceled => {}
    }
    let drawing = active_jobs().lock().ok().and_then(|map| {
        let job = map.get(job_id)?;
        job.cancellation.cancel();
        Some(())
    });
    if drawing.is_some() {
        let _ = tokio::time::timeout(CLEARING, work).await;
    }
    Ok(false)
}

async fn make_handed_over(
    svc: &AgentService,
    job_id: &str,
    (sent, caller): (Value, CallerContext),
) {
    let key = render_jobs::find(svc, job_id)
        .await
        .map(|job| job["key"].clone());
    let input = with_options_lifted(&sent);
    let refusal = match Box::pin(plan_render(svc, &input, &caller, Some(job_id))).await {
        Ok(Ok(plan)) if key.as_ref().is_some_and(|key| *key == plan.key) => {
            Box::pin(check_and_draw(svc, plan, &caller)).await;
            None
        }
        Ok(Ok(_)) => Some(ToolResponse::error(
            "stale_rev",
            "The project changed before the render began. Start the render again.",
        )),
        Ok(Err(refusal)) => Some(refusal),
        Err(error) => Some(error.into_response()),
    };
    if let Some(refusal) = refusal {
        end_without_file(svc, (job_id, ""), refusal).await;
    }
}

/// Everything one render needs, worked out from its call before anything slow runs.
struct Plan {
    /// The call as sent: what the person allows runs it again.
    sent: Value,
    job_id: String,
    /// The same film with the same settings has the same key (`same_film_key`).
    key: String,
    project_id: String,
    doc: Arc<Document>,
    rev: u64,
    scene: Scene,
    format: ExportOutputFormat,
    format_label: &'static str,
    preview_fast: bool,
    is_final: bool,
    /// The seconds a final-quality excerpt shows: not the film, so its gates do not apply.
    excerpt: Option<(f64, f64)>,
    /// The call's own frame rate, when it is not the project's.
    gate_fps: Option<f64>,
    /// The call's own length in seconds.
    duration: Option<f64>,
    options: ExportOptions,
    loudness_choice: crate::loudness::Choice,
    reference_loudness: Vec<crate::loudness::RefLoudness>,
    /// Motion blur or dither was asked for a Lottie file, which holds neither.
    lottie_quality: bool,
    credits_txt: Option<(PathBuf, String)>,
    /// What the answer says about the film's sources, or "".
    publish: String,
    /// What a draft's answer says about the stops still open, or "".
    draft_note: String,
    /// The approval (Q2) this film went on with when nobody was there to give it.
    unseen_approval: Option<String>,
    /// The file is there already and no render of this project wrote it as it is now.
    taken: bool,
    eta: (u64, String),
}

impl Plan {
    fn quality(&self) -> &'static str {
        if self.is_final { "final" } else { "draft" }
    }

    /// Whether this makes the finished film, which its gates guard.
    fn is_film(&self) -> bool {
        self.is_final && self.excerpt.is_none()
    }

    /// The job as status, wait and list show it.
    fn record(&self) -> Value {
        let mut record = json!({
            "id": self.job_id,
            "key": self.key,
            "projectId": self.project_id,
            "sceneId": self.scene.id,
            "revision": self.rev,
            "format": self.format_label,
            "quality": self.quality(),
            "previewFast": self.preview_fast,
            "status": "queued",
            "outputPath": self.options.output_path,
            "etaSeconds": self.eta.0,
            "etaWords": self.eta.1,
            "queuedAt": Utc::now().to_rfc3339(),
        });
        if let Some((from, to)) = self.excerpt {
            record["excerpt"] = json!([from, to]);
        }
        // The finished job says the publish line with its credits file (renderText).
        if !self.publish.is_empty() {
            record["publish"] = json!({ "line": self.publish });
        }
        if !self.draft_note.is_empty() {
            record["openNotes"] = json!(self.draft_note);
        }
        record
    }
}

/// The same project, revision, scene and settings give the same key, however the call wrote them.
fn same_film_key(
    input: &Value,
    project_id: &str,
    rev: u64,
    scene: &str,
    format: &str,
    is_final: bool,
) -> String {
    const NOT_SETTINGS: [&str; 16] = [
        "action",
        "project",
        "projectId",
        "scene",
        "sceneId",
        "format",
        "quality",
        "wait",
        "timeout",
        "timeoutSeconds",
        "why",
        "next",
        "inline",
        "json",
        "rev",
        "options",
    ];
    let mut settings: std::collections::BTreeMap<&str, &Value> = input
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, value)| !NOT_SETTINGS.contains(&name.as_str()) && !value.is_null())
        .map(|(name, value)| (name.as_str(), value))
        .collect();
    // Every other option was lifted beside quality (`with_options_lifted`).
    settings.insert("pictureQuality", &input["options"]["quality"]);
    json!([project_id, rev, scene, format, is_final, settings]).to_string()
}

/// Reads the call and asks everything that can refuse it and is known at once: its fields, the
/// stops still open and what the person was asked for. Nothing here draws, listens or measures.
async fn plan_render(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
    job_id: Option<&str>,
) -> Result<Result<Plan, ToolResponse>, AgentError> {
    let project_id = resolve_project_id(svc, input, caller)?;
    let entry = svc
        .store()
        .get_project_readonly(&project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let doc = Arc::clone(&entry.document);
    let rev = entry.revision;
    let scene = select_scene(&doc, input)?.clone();

    let (format, format_label) = parse_format(input)?;
    let preview_fast = input
        .get("preview")
        .and_then(Value::as_str)
        .is_some_and(|p| p.eq_ignore_ascii_case("fast"))
        || input
            .get("previewFast")
            .and_then(Value::as_bool)
            .unwrap_or(false);

    let quality_tier = match input
        .get("quality")
        .and_then(Value::as_str)
        .unwrap_or("draft")
        .to_ascii_lowercase()
        .as_str()
    {
        "final" | "high" => RenderQualityTier::Final,
        _ => RenderQualityTier::Draft,
    };
    let quality_str = if quality_tier == RenderQualityTier::Final {
        "final"
    } else {
        "draft"
    };
    let excerpt = if quality_tier == RenderQualityTier::Final && format.is_video() {
        excerpt_of(input, &scene)?
    } else {
        None
    };
    // What the film's gates guard: a final render of the whole of it.
    let is_film = quality_tier == RenderQualityTier::Final && excerpt.is_none();

    // A draft waits for the storyboard too (never asked), for the agent's calls only.
    if !is_film {
        let state = svc.agent_state().read(&project_id).await?;
        let settings = svc.dashboard_state().settings();
        if let Some(refused) =
            crate::order::refuse_draft_before_board(&state, &settings, caller, &doc)
        {
            return Ok(Err(refused));
        }
    }
    // A final render waits for the video's open stops (board, rough, color, sound): never asked,
    // waiting, a redo or a lapsed approval.
    if is_film {
        let state = svc.agent_state().read(&project_id).await?;
        let settings = svc.dashboard_state().settings();
        // With nobody there, the stops this film was never asked about go on as not seen.
        let passed =
            crate::nobody::pass_open_stops(svc, &project_id, &settings, (rev, &doc), caller)
                .await?;
        let state = if passed.is_empty() {
            state
        } else {
            svc.agent_state().read(&project_id).await?
        };
        if let Some(refused) =
            crate::order::refuse_final_while_stops_open(&state, &settings, caller, &doc)
        {
            let still = format.is_still();
            return open_gates(svc, &project_id, rev, &doc, caller, still, refused)
                .await
                .map(Err);
        }
    }
    // The gate judges at the render's own rate when it asks one other than the project's.
    let project_fps = doc.fps.map_or(30.0, |r| r.as_f64());
    let gate_fps = input
        .get("fps")
        .and_then(Value::as_f64)
        .filter(|fps| (fps - project_fps).abs() > 1e-6);
    // The needs gate runs before the reference gate: checks what the user was asked
    // for and not answered, sent or made yet.
    if is_film {
        let state = svc.agent_state().read(&project_id).await?;
        if let Some(refusal) = crate::needs::needs_gate(
            &state,
            caller,
            &doc,
            &scene,
            format.is_still(),
            input.get("duration").and_then(Value::as_f64),
            || crate::needs::has_speech(svc, &doc, state.brief.as_ref(), &scene),
        ) && !svc.dashboard_state().settings().is_auto()
        {
            let still = format.is_still();
            return open_gates(svc, &project_id, rev, &doc, caller, still, refusal)
                .await
                .map(Err);
        }
    }
    // The reference gate's own rules, and a check of this revision that already found errors.
    if is_film {
        let state = svc.agent_state().read(&project_id).await?;
        let still = format.is_still();
        let duration = input.get("duration").and_then(Value::as_f64);
        // In auto mode the order of work is advice: the receipt says what was left out.
        let mut refusal =
            crate::references::reference_refusal(&state, caller, &doc, &scene, still, duration)
                .filter(|_| !svc.dashboard_state().settings().is_auto());
        if refusal.is_none()
            && let Some(blocked) = final_render_blockers(
                svc,
                &project_id,
                rev,
                &doc,
                &scene,
                &crate::check::FinalGate {
                    still,
                    fps: gate_fps,
                    only_known: true,
                },
            )
            .await?
        {
            let on = Judging {
                svc,
                project_id: &project_id,
                rev,
                doc: &doc,
                scene: &scene,
                caller,
                sent: input,
                gate_fps,
            };
            refusal = judge_final(&on, blocked).await?.err();
        }
        if let Some(refusal) = refusal {
            return open_gates(svc, &project_id, rev, &doc, caller, still, refusal)
                .await
                .map(Err);
        }
    }
    let job_id = job_id.map_or_else(
        || format!("R-{}", &Uuid::new_v4().simple().to_string()[..10]),
        str::to_string,
    );
    let mut open_notes = String::new();
    let pruner = CachePruner::new(&svc.config().data_dir);
    let renders_dir = pruner.renders_dir();
    fs::create_dir_all(&renders_dir)?;
    let output_path = input
        .get("out")
        .or_else(|| input.get("path"))
        .and_then(Value::as_str)
        .map(|raw| output_file(PathBuf::from(raw), format, &doc.name))
        .unwrap_or_else(|| {
            renders_dir.join(format!(
                "{project_id}-r{rev}-{quality_str}-{job_id}.{}",
                format.extension()
            ))
        });
    let output_path = match excerpt {
        Some(stretch) => excerpt_file(output_path, stretch),
        None => output_path,
    };

    let loudness_choice = crate::loudness::choice_of(input).map_err(AgentError::InvalidInput)?;
    // "auto" follows the saved references' measured loudness.
    let reference_loudness = if loudness_choice == crate::loudness::Choice::Auto {
        let state = svc.agent_state().read(&project_id).await?;
        crate::references::saved_loudness(&svc.config().data_dir, &state)
    } else {
        Vec::new()
    };
    let frame_quality = frame_quality(
        input,
        quality_tier == RenderQualityTier::Final,
        preview_fast,
        scene.shutter_angle.or(doc.shutter_angle),
    )?;
    let seg_cache_dir = svc.config().data_dir.join("cache").join("segments");
    let _ = SegmentCache::new(&seg_cache_dir, 512 * 1024 * 1024);

    let mut options = ExportOptions::mp4(output_path.clone());
    options.format = format;
    options.preview_fast = preview_fast;
    options.render_quality = quality_tier;
    options.motion_blur = Some(frame_quality.motion_blur);
    options.motion_samples = frame_quality.motion_samples;
    options.dither = frame_quality.dither;
    (options.width, options.height) = asked_size(input, &scene)?;
    options.fps = input
        .get("fps")
        .and_then(Value::as_f64)
        .or_else(|| doc.fps.map(|r| r.as_f64()));
    if quality_tier == RenderQualityTier::Draft && format.is_video() && !preview_fast {
        let settings = svc.dashboard_state().settings();
        let (draft_w, draft_h, draft_fps) = draft_video_shape(
            (scene.width, scene.height),
            settings.compute.draft_width,
            (options.width, options.height),
            options.fps,
            !crate::order::by_person(caller),
        );
        options.width = Some(draft_w);
        options.height = Some(draft_h);
        options.fps = draft_fps;
        let state = svc.agent_state().read(&project_id).await?;
        let open = crate::order::open_stops(&state, &settings, &doc);
        if !open.is_empty() {
            let listed = open
                .iter()
                .map(|(kind, round)| crate::order::open_words(kind, *round))
                .collect::<Vec<_>>()
                .join(", ");
            let w = options.width.unwrap_or(scene.width.round().max(2.0) as u32);
            let h = options
                .height
                .unwrap_or(scene.height.round().max(2.0) as u32);
            let fps = options.fps.unwrap_or(30.0);
            open_notes.push_str(&format!(
                "\nDraft preview only ({w}x{h} @ {fps}fps). Open stops still block final export: {listed}. Ask them in order; do not deliver a draft as finished."
            ));
        }
    }
    options.duration = input.get("duration").and_then(Value::as_f64);
    options.from_secs = input.get("from").and_then(Value::as_f64);
    options.to_secs = input.get("to").and_then(Value::as_f64);
    options.still_time = input
        .get("at")
        .or_else(|| input.get("time"))
        .and_then(Value::as_f64);
    options.transparent = input
        .get("transparent")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // Captions in the scene go into.srt and.vtt files beside a video;
    // `captions:false` leaves them out.
    options.write_captions = input
        .get("captions")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    // Every render of one picture or video file lists the credits of what it plays in a
    // .credits.json beside it, so importing the file into another project brings them along;
    // a final video also gets a.credits.txt to paste.
    // A final render of any format says the publish line, read from the same sources.
    let is_final = quality_tier == RenderQualityTier::Final;
    let facts = (is_film || credited(format)).then(|| credit_sources(svc, &doc, &scene, &options));
    if credited(format)
        && let Some(facts) = &facts
    {
        options.credits = facts.sources.clone();
    }
    let credits_txt = facts
        .as_ref()
        .filter(|_| is_film && format.is_video())
        .map(|facts| {
            (
                sidecar_path(&output_path, ".credits.txt"),
                credits_text(facts),
            )
        });
    // The original's publishLine: "publish: <sources>. ... " or "" when nothing found plays.
    let publish = match facts.as_ref().filter(|_| is_film) {
        Some(facts) => {
            let state = svc.agent_state().read(&project_id).await?;
            let credits_name = credits_txt
                .as_ref()
                .and_then(|(path, _)| path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let sources = publish_line(facts, &plays_on_words(&state), &credits_name);
            let missing = no_credit_line(&facts.unknown).unwrap_or_default();
            let said = [sources, missing]
                .into_iter()
                .filter(|line| !line.is_empty());
            said.collect::<Vec<_>>().join("\n")
        }
        None => String::new(),
    };
    options.project_name = Some(doc.name.clone());
    options.revision = Some(rev);
    options.segment_cache_dir = Some(seg_cache_dir);
    (
        options.video_quality,
        options.video_mbps,
        options.video_encoder,
    ) = encoding(
        input,
        quality_tier == RenderQualityTier::Final,
        &svc.dashboard_state().settings().exports,
    )?;
    // A final video is decoded again and audited against its expected frames.
    options.audit_final_output = quality_tier == RenderQualityTier::Final;
    if let Some(dir_str) = input.get("direction").and_then(Value::as_str) {
        options.playback_direction = match dir_str.to_ascii_lowercase().as_str() {
            "reverse" => PlaybackDirection::Reverse,
            "ping-pong" | "pingpong" => PlaybackDirection::PingPong,
            _ => PlaybackDirection::Normal,
        };
    }

    // A file this project's own render wrote, unchanged since, is simply replaced.
    let taken = output_path.exists()
        && !own_unchanged(&svc.agent_state().read(&project_id).await?, &output_path);
    // Compute ETA estimate from recent finished samples.
    let est_w = if preview_fast {
        640
    } else {
        options.width.unwrap_or(scene.width.round().max(2.0) as u32)
    };
    let est_h = if preview_fast {
        360
    } else {
        options
            .height
            .unwrap_or(scene.height.round().max(2.0) as u32)
    };
    let est_fps = if preview_fast {
        15.0
    } else {
        options.fps.unwrap_or(30.0)
    };
    let samples = finished_samples()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let estimate = render_estimate(
        &samples,
        &project_id,
        quality_str,
        options.duration.unwrap_or(scene.duration),
        est_fps,
        est_w,
        est_h,
        false,
    );

    let unseen_approval = crate::nobody::unseen_approval(svc, &project_id, rev, caller).await?;
    Ok(Ok(Plan {
        sent: input.clone(),
        key: same_film_key(input, &project_id, rev, &scene.id, format_label, is_final),
        job_id,
        project_id,
        doc,
        rev,
        format,
        format_label,
        preview_fast,
        is_final,
        excerpt,
        gate_fps,
        duration: input.get("duration").and_then(Value::as_f64),
        options,
        loudness_choice,
        reference_loudness,
        lottie_quality: matches!(format, ExportOutputFormat::Lottie)
            && (frame_quality.motion_blur > 0.0 || frame_quality.dither),
        credits_txt,
        publish,
        draft_note: open_notes,
        unseen_approval,
        taken,
        eta: (estimate.seconds, estimate_words(estimate.seconds)),
        scene,
    }))
}

/// What the person is asked before this render (D3): a final over the frame limit, or a file that
/// is there already. None when it may go ahead, else the answer to give.
async fn ask_the_person(
    svc: &AgentService,
    plan: &Plan,
    sent: &Value,
    caller: &CallerContext,
) -> Result<Option<ToolResponse>, AgentError> {
    let (options, scene, rev) = (&plan.options, &plan.scene, plan.rev);
    let (format, format_label, taken) = (plan.format, plan.format_label, plan.taken);
    let output_path = &options.output_path;
    // The person's approval (D3): a final render over the frame limit, or one over a file.
    let mut asks = Vec::new();
    if plan.is_final {
        let fps = options.fps.unwrap_or(30.0).max(1.0);
        let shown = match (options.from_secs, options.to_secs) {
            (from, Some(to)) => to - from.unwrap_or(0.0),
            (Some(from), None) => scene.duration - from,
            (None, None) => scene.duration,
        };
        let mut seconds = options.duration.unwrap_or(shown).max(0.0);
        if options.playback_direction == PlaybackDirection::PingPong {
            seconds *= 2.0;
        }
        let frames = if format.is_still() {
            1
        } else {
            (seconds * fps).ceil() as u64
        };
        let limit = svc.dashboard_state().settings().limits.final_render_frames;
        // A yes to "export anyway" at this revision is a yes to this final.
        let agreed = (caller.approved.as_ref()).is_some_and(|a| {
            a.rev == Some(rev) && a.targets.contains_key(crate::final_tries::EXPORT_ANYWAY)
        });
        if frames > limit && !agreed {
            let final_ask = crate::approvals::ask(
                "final-render",
                format!(
                    "a final {format_label} of {} at rev {rev} ({frames} frames, over {limit})",
                    scene.name
                ),
                None,
            );
            asks.push(final_ask.with_facts(json!({
                "seconds": (frames as f64 / fps * 100.0).round() / 100.0, "frames": frames, "fps": fps,
                "format": format_label, "width": scene.width, "height": scene.height, "scenes": 1,
                "part": options.from_secs.is_some() || options.to_secs.is_some(),
            })));
        }
    }
    if taken {
        let over = crate::approvals::ask(
            "overwrite-export",
            format!("Replace the file {}?", output_path.display()),
            None,
        );
        let file = output_path.file_name().unwrap_or_default();
        asks.push(over.with_facts(json!({ "replacedFile": file.to_string_lossy() })));
    }
    if !asks.is_empty()
        && let Some(mut waiting) = crate::approvals::approval_for(
            svc,
            caller,
            asks,
            Some(&plan.project_id),
            crate::types::ToolVerb::Render,
            sent,
            Some(rev),
        )
        .await?
    {
        let old = if taken {
            "; the file there is the old one"
        } else {
            ""
        };
        waiting.text = format!("Nothing was rendered{old}. {}", waiting.text);
        if taken {
            let free = free_name(output_path);
            waiting.text.push_str(&format!(
                "\nTo render now without asking, use a free name: out:\"{}\".",
                free.display()
            ));
            waiting.data["freeName"] = json!(free);
        }
        return Ok(Some(waiting.with_exit_code(1)));
    }
    Ok(None)
}

/// One final render being judged against its check.
struct Judging<'a> {
    svc: &'a AgentService,
    project_id: &'a str,
    rev: u64,
    doc: &'a kino_schema::Document,
    scene: &'a Scene,
    caller: &'a CallerContext,
    sent: &'a Value,
    gate_fps: Option<f64>,
}

/// Whether what the check found still stops this final (`final_tries.rs`): `Ok` holds the line
/// about what goes out with it, `Err` the refusal, or the question to the person when every
/// problem left was tried enough.
async fn judge_final(
    on: &Judging<'_>,
    blocked: crate::check::Blocked,
) -> Result<Result<String, ToolResponse>, AgentError> {
    use crate::final_tries::{Anyway, EXPORT_ANYWAY, judge, key_of, remember, tries};
    let Judging { svc, rev, .. } = *on;
    let (found, real) = match blocked {
        crate::check::Blocked::Unchecked(words) => {
            return Ok(Err(check_failed(words, on.gate_fps)));
        }
        crate::check::Blocked::Found(found, real) => (found, real),
    };
    let state = svc.agent_state().read(on.project_id).await?;
    let anyway = Anyway {
        approved: on.caller.approved.as_ref(),
        own: crate::notes::by_person(on.caller) && on.sent["anyway"] == true,
    };
    let mut judged = judge(&state, &anyway, (&on.scene.id, rev), found, real);
    let codes = crate::refs::assign_codes(&state.codes, on.doc, &Default::default());
    let named = |f: &kino_quality::Finding| {
        // The person reads this: the layer's own name, not its code.
        let id = f.item_id.as_deref().or(f.layer_id.as_deref());
        let layer = id.and_then(|id| on.scene.layers.iter().find(|l| l.id == id));
        let place = layer.map_or(on.scene.name.as_str(), |layer| layer.name.as_str());
        let at = f.at.map(|t| format!(" at {t:.1} s")).unwrap_or_default();
        format!("{} ({place}{at})", crate::plain_rules::plain(&f.rule).title)
    };
    if judged.stuck {
        let mut names: Vec<String> = judged.stops.iter().map(named).collect();
        names.dedup();
        let more = names.len().saturating_sub(4);
        names.truncate(4);
        let more = if more > 0 {
            format!("; {more} more")
        } else {
            String::new()
        };
        let mut keys: Vec<String> = (judged.stops.iter())
            .map(|f| key_of(f, &on.scene.id))
            .collect();
        keys.dedup();
        let summary = format!(
            "Export \"{}\" anyway? 2 tries did not fix: {}{more}",
            on.doc.name,
            names.join("; ")
        );
        let ask = crate::approvals::ask(EXPORT_ANYWAY, summary, Some(keys));
        let asked = crate::approvals::approval_for(
            svc,
            on.caller,
            vec![ask],
            Some(on.project_id),
            crate::types::ToolVerb::Render,
            on.sent,
            Some(rev),
        )
        .await?;
        if let Some(asked) = asked {
            return Ok(Err(asked.with_next("render {\"quality\":\"draft\"}")));
        }
        judged.left.append(&mut judged.stops);
    }
    if !judged.stops.is_empty() {
        let tried = |f: &kino_quality::Finding| tries(&state, &key_of(f, &on.scene.id), rev);
        let words = crate::check::blocked_words(&judged.stops, on.scene, &codes, tried);
        // The person's own export is no try of the agent's.
        if !crate::notes::by_person(on.caller) {
            let keys: Vec<String> = (judged.stops.iter())
                .map(|f| key_of(f, &on.scene.id))
                .collect();
            svc.agent_state()
                .update(on.project_id, |state| {
                    remember(state, keys.iter().map(String::as_str), rev);
                })
                .await?;
        }
        return Ok(Err(check_failed(words, on.gate_fps)));
    }
    if judged.left.is_empty() {
        return Ok(Ok(String::new()));
    }
    let names: Vec<String> = judged.left.iter().map(named).collect();
    Ok(Ok(format!(
        "\ngoes out with {} thing(s) to look at: {}. Say so in your last message.",
        names.len(),
        names.join("; ")
    )))
}

/// `gate_fps`: the render's own rate when it is not the project's, which a check then has to name
/// to read the same frames.
fn check_failed(mut words: String, gate_fps: Option<f64>) -> ToolResponse {
    if let Some(fps) = gate_fps {
        words.push_str(&format!(
            "\nRead at this render's {fps} fps: check {{\"fps\":{fps}}} reads the same frames."
        ));
    }
    ToolResponse::error("check_failed", words).with_next(
        "check {fix:\"auto\"} applies the safe fixes; fix the rest with edit. A draft render is allowed now.",
    )
}

/// What a final render waits for that takes time: the check, the drawn frames and the look beside
/// the references. `Err` holds the refusal, `Ok` the notes its answer ends with.
async fn slow_gates(
    svc: &AgentService,
    plan: &Plan,
    caller: &CallerContext,
) -> Result<Result<String, ToolResponse>, AgentError> {
    let Plan {
        project_id,
        doc,
        rev,
        scene,
        format,
        gate_fps,
        duration,
        ..
    } = plan;
    let (rev, format, gate_fps, duration) = (*rev, *format, *gate_fps, *duration);
    if !plan.is_film() {
        return Ok(Ok(plan.draft_note.clone()));
    }
    let still = format.is_still();
    let on = Judging {
        svc,
        project_id,
        rev,
        doc,
        scene,
        caller,
        sent: &plan.sent,
        gate_fps,
    };
    let mut goes_out = String::new();
    if let Some(blocked) = final_render_blockers(
        svc,
        project_id,
        rev,
        doc,
        scene,
        &crate::check::FinalGate {
            still,
            fps: gate_fps,
            only_known: false,
        },
    )
    .await?
    {
        match judge_final(&on, blocked).await? {
            Ok(left) => goes_out = left,
            Err(refused) => {
                return open_gates(svc, project_id, rev, doc, caller, still, refused)
                    .await
                    .map(Err);
            }
        }
    }

    // Tier-3 local rendered-frame perception before final video export (cached per (project, rev, scene)).
    // Note on audio: mix_scene_audio always routes through AudioMixer's 4x oversampled TruePeakLimiter
    // at -1.0 dBTP (loudness.rs), so apply_true_peak_guard is intentionally not duplicated here.
    let mut perception_notes = String::new();
    if format.is_video() {
        let media = std::sync::Arc::new(StageMedia::new(svc.media()));
        let mut fonts = FontRegistry::with_bundled();
        media.register_fonts(&mut fonts, doc);
        let cached = {
            let svc_p = svc.clone();
            let pid = project_id.clone();
            let doc_p = std::sync::Arc::clone(doc);
            let scene_p = scene.clone();
            tokio::task::spawn_blocking(move || {
                crate::check_facts::measure_and_cache_perception(
                    &svc_p, &pid, rev, &doc_p, &scene_p, &fonts, &media,
                )
            })
            .await
            .ok()
            .flatten()
        };
        if let Some(cached) = cached {
            // A blank frame is the check's to judge, waivers and all: it was read just above.
            let mut findings = kino_quality::rules::perception::check_perception(&cached.facts);
            findings.retain(|f| f.rule != kino_quality::rules::perception::BLANK_RULE);
            let blocking: Vec<_> = findings
                .iter()
                .filter(|f| matches!(f.severity, kino_quality::Severity::Error))
                .cloned()
                .collect();
            if !blocking.is_empty() {
                let blocked = crate::check::Blocked::Found(blocking, true);
                match judge_final(&on, blocked).await? {
                    Ok(left) => goes_out.push_str(&left),
                    Err(refused) => {
                        let refused = if refused.error_code.is_some() {
                            refused.with_next(r#"check {"deep":true}"#)
                        } else {
                            refused
                        };
                        return open_gates(svc, project_id, rev, doc, caller, still, refused)
                            .await
                            .map(Err);
                    }
                }
            }
            let warns: Vec<_> = findings
                .iter()
                .filter(|f| matches!(f.severity, kino_quality::Severity::Warn))
                .collect();
            if !warns.is_empty() {
                perception_notes = format!(
                    "\nperception: {}",
                    warns
                        .iter()
                        .take(4)
                        .map(|f| f.message.as_str())
                        .collect::<Vec<_>>()
                        .join(" ")
                );
            }
        }
    }

    // What a final render no longer waits on, said on its receipt: the review, viewer and critic passes
    // still open, and critic lines about something deleted since (render's fold, run 8).
    let mut open_notes =
        final_open_notes(svc, caller, project_id, rev, doc, scene, still, duration).await?;
    open_notes.push_str(&perception_notes);
    open_notes.push_str(&goes_out);
    // A final render's receipt says how many findings the agent called fine (waivedNote).
    let state = svc.agent_state().read(project_id).await?;
    let waived = crate::final_gates::waived_note_for(svc, project_id, rev, doc, &state);
    open_notes.insert_str(0, &waived);
    let mut unseen = crate::stops::unseen_stops(&state);
    unseen.extend((plan.unseen_approval.as_ref()).map(|id| format!("the final approval ({id})")));
    if !unseen.is_empty() {
        open_notes.push_str(&format!(
            "\nNo person saw: {}. None of these is approved: say so in your last message.",
            unseen.join(", ")
        ));
    }
    if svc.dashboard_state().settings().is_auto()
        && let Some(left) =
            crate::needs::needs_gate(&state, caller, doc, scene, still, duration, || {
                crate::needs::has_speech(svc, doc, state.brief.as_ref(), scene)
            })
    {
        open_notes.push_str(&format!("\nleft out (auto mode): {}", left.text));
    }
    // The reference gate runs last: emits a refusal or the lines
    // of the look versus it ran for this revision.
    let gate = Box::pin(crate::references::reference_gate(
        svc, caller, project_id, rev, doc, scene, still, duration,
    ))
    .await?;
    match gate {
        Ok(versus) => {
            open_notes.push_str(&versus);
            Ok(Ok(open_notes))
        }
        Err(refusal) if svc.dashboard_state().settings().is_auto() => {
            open_notes.push_str(&format!("\nleft out (auto mode): {}", refusal.text));
            Ok(Ok(open_notes))
        }
        Err(refusal) => open_gates(svc, project_id, rev, doc, caller, still, refusal)
            .await
            .map(Err),
    }
}

/// Draws the video and writes its files. The job's record says how it goes and how it ended.
async fn draw(svc: &AgentService, plan: Plan) {
    let quality = plan.quality().to_string();
    let quality_event = quality.clone();
    let is_film = plan.is_film();
    let Plan {
        job_id,
        project_id,
        doc,
        rev,
        scene,
        options,
        loudness_choice,
        reference_loudness,
        lottie_quality,
        credits_txt,
        ..
    } = plan;
    let record_house = should_record_house_memory(is_film, options.format);
    let mut job = ExportJob::new(job_id.clone(), Arc::clone(&doc), scene.id.clone(), options);
    let notify = Arc::new(tokio::sync::Notify::new());
    if let Ok(mut map) = active_jobs().lock() {
        map.insert(
            job_id.clone(),
            ActiveJobControl {
                cancellation: job.cancellation.clone(),
                progress: job.progress.clone(),
                notify: Arc::clone(&notify),
            },
        );
    }
    let started_ms = Utc::now().timestamp_millis().max(0) as u64;
    let begun = render_jobs::change(svc, &job_id, |job| {
        job.insert("status".to_string(), json!("running"));
        job.insert("startedAt".to_string(), json!(Utc::now().to_rfc3339()));
    })
    .await;
    // Canceled while the film was still being checked: nothing is drawn.
    if begun.is_some_and(|job| job["status"] == "cancelled") {
        job.cancellation.cancel();
    }

    let wav_path = svc
        .config()
        .data_dir
        .join("cache")
        .join(format!("mix-{job_id}.wav"));
    let wav_for_job = wav_path.clone();
    let svc_job = svc.clone();
    let scene_id = scene.id.clone();
    let result = tokio::task::spawn_blocking(move || {
        // A folder that does not exist yet is made now, after any approval.
        if let Some(folder) = job.options.output_path.parent() {
            fs::create_dir_all(folder)?;
        }
        let media = StageMedia::new(svc_job.media());
        let mut loudness = None;
        if job.options.format.is_video()
            && let Some(leveled) = mix_scene_audio(
                &svc_job,
                &scene,
                &wav_for_job,
                &loudness_choice,
                &reference_loudness,
                None,
                job.options.format,
            )
            .map_err(|e| RenderError::Render(e.to_string()))?
        {
            loudness = leveled;
            job.options.audio = Some(AudioMuxInput {
                path: wav_for_job,
                bitrate_kbps: 192,
                start_secs: job.options.from_secs.unwrap_or(0.0).max(0.0),
            });
        }
        let mut artifact = execute_export_job(&job, &media)?;
        let mut validation = crate::render_checks::check_and_fit_sound(
            &mut artifact,
            job.options.audio.as_ref(),
            loudness.as_ref(),
        );
        if let (Some(v), Some(l)) = (validation.as_mut(), loudness) {
            v["facts"]["loudness"] = l;
        }
        Ok((artifact, validation))
    })
    .await
    .map_err(|e| RenderError::Render(format!("render worker panicked: {e}")))
    .and_then(|r| r);
    let _ = fs::remove_file(wav_path);
    let finished_ms = Utc::now().timestamp_millis().max(0) as u64;
    match result {
        Ok((mut artifact, validation)) => {
            if lottie_quality {
                artifact.warnings.push(
                    "Lottie keeps editable vector animation; motion blur and dither apply to raster formats only."
                        .to_string(),
                );
            }
            if let Some((path, text)) = credits_txt {
                match write_private(&path, &text) {
                    Ok(()) => artifact.sidecars.push(path),
                    Err(e) => artifact
                        .warnings
                        .push(format!("credits file not written: {e}")),
                }
            }
            if let Some(mark) = file_mark(&artifact.output_path) {
                let kept = svc
                    .agent_state()
                    .update(&project_id, |state| remember_written(state, mark))
                    .await;
                if let Err(e) = kept {
                    artifact.warnings.push(format!(
                        "kino will ask before it renders over this file: {e}"
                    ));
                }
            }
            if record_house && let Err(e) = record_house_memory(svc, &doc, &scene_id, rev).await {
                artifact
                    .warnings
                    .push(format!("house memory not saved: {e}"));
            }
            if let Ok(mut hist) = finished_samples().lock() {
                hist.push(FinishedJobSample {
                    project_id: project_id.clone(),
                    quality,
                    width: artifact.width,
                    height: artifact.height,
                    fps: artifact.fps,
                    drawn_seconds: artifact.duration_secs.max(0.1),
                    started_at_ms: started_ms,
                    finished_at_ms: finished_ms.max(started_ms + 1),
                    gpu_effects: false,
                    done: true,
                });
                if hist.len() > 64 {
                    hist.remove(0);
                }
            }
            render_jobs::change(svc, &job_id, |job| {
                job.insert("status".to_string(), json!("completed"));
                job.insert("finishedAt".to_string(), json!(Utc::now().to_rfc3339()));
                job.insert("artifact".to_string(), json!(artifact));
                if let Some(validation) = validation {
                    job.insert("validation".to_string(), validation);
                }
            })
            .await;
            let pruner = CachePruner::new(&svc.config().data_dir);
            let _ =
                pruner.prune_renders_throttled(&DraftRenderPruneOptions::default(), finished_ms);
            svc.emit_event(json!({
                "type": "render_completed",
                "jobId": job_id,
                "projectId": project_id,
                "outputPath": artifact.output_path,
                // The file's size and length, for the card the app shows when it is done.
                "bytes": artifact.size_bytes,
                "durationSecs": artifact.duration_secs,
                "width": artifact.width,
                "height": artifact.height,
                "quality": quality_event,
            }));
        }
        Err(err) => {
            let is_cancelled = err.to_string().contains("cancelled");
            let status_str = if is_cancelled { "cancelled" } else { "failed" };
            render_jobs::change(svc, &job_id, |job| {
                job.insert("status".to_string(), json!(status_str));
                job.insert("error".to_string(), json!(err.to_string()));
                job.insert("finishedAt".to_string(), json!(Utc::now().to_rfc3339()));
            })
            .await;
            svc.emit_event(json!({
                "type": if is_cancelled { "render_cancelled" } else { "render_failed" },
                "jobId": job_id,
                "projectId": project_id,
                "error": err.to_string(),
            }));
        }
    }

    if let Ok(mut map) = active_jobs().lock() {
        map.remove(&job_id);
    }
    notify.notify_waiters();
}

/// A gate's words as its open note: the first sentence, without its period, at most 200 letters.
fn first_sentence(message: &str) -> String {
    let cut = message
        .char_indices()
        .find(|&(i, c)| {
            c == '.'
                && message[i + 1..]
                    .chars()
                    .next()
                    .is_some_and(char::is_whitespace)
        })
        .map_or(message, |(i, _)| &message[..i]);
    cut.strip_suffix('.')
        .unwrap_or(cut)
        .chars()
        .take(200)
        .collect()
}

/// The final render's receipt line for the review, viewer and critic passes it no longer waits
/// on: "\nOpen notes (not gates; ...): review: 3 of 9 moments ... · viewer: ...", or "". The
/// person's own calls skip them; stills and cut-short renders skip the passes.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn final_open_notes(
    svc: &AgentService,
    caller: &CallerContext,
    project_id: &str,
    rev: u64,
    doc: &Document,
    scene: &Scene,
    still: bool,
    duration: Option<f64>,
) -> Result<String, AgentError> {
    if caller.channel == "desktop" {
        return Ok(String::new());
    }
    let state = svc.agent_state().read(project_id).await?;
    let codes = crate::refs::assign_codes(&state.codes, doc, &Default::default());
    let mut notes = Vec::new();
    // Run the review gate first.
    let shape = (still, duration);
    if let Some(words) = crate::review::review_open(svc, &state, doc, scene, &codes, shape) {
        notes.push(format!("review: {}", first_sentence(&words)));
    }
    let cut_short = duration.is_some_and(|d| d < scene.duration - 0.01);
    if !still && !cut_short {
        let heard = || crate::transcripts::saved_scene_words(svc, doc, state.brief.as_ref(), scene);
        if let Some(words) =
            crate::viewer::viewer_open(&state, doc, scene, rev, &codes, heard, || {
                crate::needs::has_speech(svc, doc, state.brief.as_ref(), scene)
            })
        {
            notes.push(format!("viewer: {}", first_sentence(&words)));
        }
        if let Some((kind, words)) = crate::critique::critique_open(&state, doc, scene, rev, &codes)
        {
            notes.push(format!("{kind}: {}", first_sentence(&words)));
        }
    }
    notes.extend(crate::critique::stale_critic_notes(&state, scene));
    Ok(if notes.is_empty() {
        String::new()
    } else {
        format!(
            "\nOpen notes (not gates; fix what you agree with and render again): {}.",
            notes.join(" · ")
        )
    })
}

/// Draws an export's frames and stops at the first one with a picture, clip or font missing: a
/// finished file never has a silent hole in it.
struct CompleteFrames<'a> {
    inner: CompositorFrameRenderer<'a>,
    media: &'a StageMedia,
}

impl FrameRenderer for CompleteFrames<'_> {
    fn render_frame(
        &mut self,
        time_secs: f64,
        width: u32,
        height: u32,
    ) -> Result<RgbaFrameBuffer, RenderError> {
        let frame = self.inner.render_frame(time_secs, width, height)?;
        let missing = self.media.problems();
        if missing.is_empty() {
            return Ok(frame);
        }
        Err(RenderError::Render(format!(
            "the video needs something kino cannot draw: {}",
            missing.join("; ")
        )))
    }
}

fn execute_export_job(
    job: &ExportJob,
    media: &StageMedia,
) -> Result<kino_render_gpu::export::ExportArtifact, RenderError> {
    let mut fonts = FontRegistry::with_bundled();
    media.register_fonts(&mut fonts, &job.document);
    let runtime = ExportRuntime {
        ffmpeg: FfmpegPipeConfig::default(),
        fonts: Some(&fonts),
        lottie_images: HashMap::new(),
    };
    // Motion blur off draws each frame once, as before; on, only frames that move are drawn
    // more than once (the compositor's auto sample count).
    let blur = job.options.motion_blur.unwrap_or(0.0);
    let opts = RenderFrameOptions {
        transparent_background: job.options.transparent,
        fps: job.options.fps.unwrap_or(30.0),
        shutter_angle: Some(blur * 360.0),
        shutter_samples: if blur > 0.0 {
            job.options.motion_samples.unwrap_or(0)
        } else {
            1
        },
        dither: if job.options.dither {
            kino_render_gpu::DitherMode::Ordered
        } else {
            kino_render_gpu::DitherMode::None
        },
        ..RenderFrameOptions::default()
    };

    let mut comp = media.compositor(&job.document)?;
    let mut renderer = CompleteFrames {
        inner: CompositorFrameRenderer::new(
            &mut comp,
            &job.document,
            job.scene_id.clone(),
            opts,
            Some(media),
        ),
        media,
    };
    run_export_job(job, &runtime, &mut renderer)
}

/// ", 1920x1080, 42.1 MB, 14.0 s, 24.0 Mbit/s": the finished file's picture size and weight, or ""
/// when nobody measured it.
fn size_words(artifact: &Value) -> String {
    let Some(bytes) = artifact["sizeBytes"].as_f64().filter(|bytes| *bytes > 0.0) else {
        return String::new();
    };
    let mut size = if bytes < 1e6 {
        format!("{:.0} KB", (bytes / 1e3).max(1.0))
    } else {
        format!("{:.1} MB", bytes / 1e6)
    };
    if let (Some(width), Some(height)) = (artifact["width"].as_u64(), artifact["height"].as_u64()) {
        size = format!("{width}x{height}, {size}");
    }
    match artifact["durationSecs"].as_f64().filter(|s| *s > 0.0) {
        Some(seconds) => format!(
            ", {size}, {seconds:.1} s, {:.1} Mbit/s",
            bytes * 8.0 / seconds / 1e6
        ),
        None => format!(", {size}"),
    }
}

/// The answer for a job that has ended: where the file is, or why there is none.
fn ended_job_response(job_id: &str, job: Value) -> ToolResponse {
    let field = |key: &str| job.get(key).and_then(Value::as_str).unwrap_or("");
    match field("status") {
        "completed" => {
            let path = job["artifact"]["outputPath"].as_str().unwrap_or("");
            let beside: Vec<&str> = job["artifact"]["sidecars"]
                .as_array()
                .map(|list| list.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            let what = match (job["excerpt"][0].as_f64(), job["excerpt"][1].as_f64()) {
                (Some(from), Some(to)) => format!(
                    "an excerpt at final quality ({} to {} s, not the film; the film's own checks were not run) ",
                    seconds_words(from),
                    seconds_words(to)
                ),
                _ => String::new(),
            };
            let mut text = format!(
                "Rendered {what}{path} (job {job_id}{}).",
                size_words(&job["artifact"])
            );
            if job["validation"].is_object() {
                text.push_str(&format!(
                    " {}.",
                    crate::render_checks::checks_words(&job["validation"])
                ));
            }
            if !beside.is_empty() {
                text.push_str(&format!(" Beside it: {}.", beside.join(", ")));
            }
            // A final render's publish line, with the credits file to paste (renderText).
            if let Some(line) = job["publish"]["line"].as_str() {
                text.push(' ');
                text.push_str(line);
                let credits: Vec<&str> = beside
                    .iter()
                    .copied()
                    .filter(|path| path.ends_with(".credits.txt"))
                    .collect();
                if !credits.is_empty() {
                    text.push_str(&format!(" Credits file: {}.", credits.join(", ")));
                }
            }
            text.push_str(field("openNotes"));
            ToolResponse::ok(json!({ "job": job }), text)
        }
        // A gate refused it before the first frame: the refusal's own answer.
        "failed" if job["refused"].is_object() => {
            let refused = serde_json::from_value::<ToolResponse>(job["refused"].clone());
            let mut reply =
                refused.unwrap_or_else(|_| ToolResponse::error("render_failed", field("error")));
            reply.text = format!("Render {job_id} did not start: {}", reply.text);
            reply
        }
        "failed" => {
            let text = format!("Render {job_id} failed: {}", field("error"));
            let mut reply = ToolResponse::error("render_failed", text);
            reply.data["job"] = job;
            reply
        }
        status => {
            let text = format!("Render {job_id}: {status}.");
            ToolResponse::ok(json!({ "job": job }), text)
        }
    }
}

/// Whether a render of this format is one picture or video file that gets a `.credits.json`.
fn credited(format: ExportOutputFormat) -> bool {
    format.is_video()
        || matches!(
            format,
            ExportOutputFormat::Gif
                | ExportOutputFormat::Apng
                | ExportOutputFormat::Png
                | ExportOutputFormat::Jpeg
        )
}

/// The sources a render plays, for its credits files and publish line: only its scene and, for
/// a from/to stretch, what plays inside it.
fn credit_sources(
    svc: &AgentService,
    doc: &Document,
    scene: &Scene,
    options: &ExportOptions,
) -> Sources {
    let plays = |layer| {
        crate::publish::plays_file(layer) || crate::publish::models_of(layer).next().is_some()
    };
    let media = if scene.layers.iter().any(plays) {
        svc.media().read_all_records().unwrap_or_default()
    } else {
        Vec::new()
    };
    let range = (options.from_secs.is_some() || options.to_secs.is_some()).then(|| {
        (
            options.from_secs.unwrap_or(0.0),
            options.to_secs.unwrap_or(scene.duration),
        )
    });
    let catalog = crate::font_catalog::kept_licenses(&svc.config().data_dir);
    sources_of(doc, &media, &catalog, &[scene.id.as_str()], range)
}

/// Write a file only its owner can read (a credits file names what the video plays).
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(text.as_bytes())
}

/// The long side of a draft clip, in pixels (960 x 540 for a 16:9 scene), and its frame rate.
pub(crate) const DRAFT_LONG_SIDE: f64 = 960.0;
pub(crate) const DRAFT_FPS: f64 = 30.0;

/// The draft size for a scene: its long side `DRAFT_LONG_SIDE` (never larger than the scene),
/// both sides even.
pub(crate) fn draft_size(scene: &Scene) -> (u32, u32) {
    let scale = (DRAFT_LONG_SIDE / scene.width.max(scene.height).max(1.0)).min(1.0);
    let even = |value: f64| ((value * scale / 2.0).round() * 2.0).max(2.0) as u32;
    (even(scene.width), even(scene.height))
}

/// Writes `from` to `to` seconds of a scene as an mp4 at the draft size and frame rate, drawn as
/// playback draws it: silent unless `sound` (a try round's clips; a sketch keeps its sound),
/// leveled by "auto", which follows the saved references' loudness in `sound` as a render does
/// (a try round's quieter sketch is then brought to the loudest one's level by
/// [`level_stretch`]). Answers the leveling's facts (`target`, `targetLufs`, `gainDb`, ...) when
/// its sound was heard. Blocking: the caller runs it on a worker thread, one clip at a time.
pub(crate) fn render_stretch(
    svc: &AgentService,
    doc: Arc<Document>,
    scene_id: &str,
    (from, to): (f64, f64),
    output: &Path,
    sound: Option<&[crate::loudness::RefLoudness]>,
) -> Result<Option<Value>, String> {
    let scene = doc
        .scenes
        .iter()
        .find(|scene| scene.id == scene_id)
        .cloned()
        .ok_or_else(|| format!("scene {scene_id} is not in this project"))?;
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let (width, height) = draft_size(&scene);
    let mut options = ExportOptions::mp4(output);
    options.width = Some(width);
    options.height = Some(height);
    options.fps = Some(DRAFT_FPS);
    options.from_secs = Some(from);
    options.to_secs = Some(to);
    options.video_quality = VideoQuality::Small;
    let wav = output.with_extension("wav");
    let mut leveled = None;
    let choice = crate::loudness::Choice::Auto;
    if let Some(refs) = sound
        && let Some(facts) = mix_scene_audio(
            svc,
            &scene,
            &wav,
            &choice,
            refs,
            Some((from, to)),
            ExportOutputFormat::Mp4,
        )
        .map_err(|e| e.to_string())?
    {
        leveled = facts;
        options.audio = Some(AudioMuxInput {
            path: wav.clone(),
            bitrate_kbps: 192,
            start_secs: 0.0,
        });
    }
    let job = ExportJob::new(format!("try-{}", Uuid::new_v4()), doc, scene.id, options);
    let made = execute_export_job(&job, &StageMedia::new(svc.media()));
    let _ = fs::remove_file(&wav);
    made.map(|_| leveled).map_err(|e| e.to_string())
}

/// Brings a clip [`render_stretch`] wrote to `level` LUFS by replacing only its sound, as the
/// original's levelClip (remuxSceneSound): the scene's sound mixed again at that level (measured
/// over the stretch alone, as [`render_stretch`] measures it) and muxed
/// beside a copy of the clip's video stream (`-c:v copy`), so no frame is drawn or encoded again.
/// The sound is laid as `render_stretch` lays it. Answers the leveling's facts, `None` when the
/// scene is silent (the clip is left as it is). Blocking, like `render_stretch`.
pub(crate) fn level_stretch(
    svc: &AgentService,
    doc: &Document,
    scene_id: &str,
    (from, to): (f64, f64),
    clip: &Path,
    refs: &[crate::loudness::RefLoudness],
    level: f64,
) -> Result<Option<Value>, String> {
    let scene = doc
        .scenes
        .iter()
        .find(|scene| scene.id == scene_id)
        .ok_or_else(|| format!("scene {scene_id} is not in this project"))?;
    let wav = clip.with_extension("wav");
    let choice = crate::loudness::Choice::Fixed("asked".to_string(), level);
    let Some(leveled) = mix_scene_audio(
        svc,
        scene,
        &wav,
        &choice,
        refs,
        Some((from, to)),
        ExportOutputFormat::Mp4,
    )
    .map_err(|e| e.to_string())?
    else {
        return Ok(None);
    };
    let remuxed = clip.with_extension("leveled.mp4");
    let seconds = (to - from).max(1.0 / DRAFT_FPS);
    let ran = std::process::Command::new(FfmpegPipeConfig::default().ffmpeg_path)
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
        .arg(clip)
        // The mix holds the scene's sound from 0 s: it starts at the stretch's start.
        .args(["-ss", &format!("{:.6}", from.max(0.0)), "-i"])
        .arg(&wav)
        .args(["-t", &format!("{seconds:.6}")])
        .args(["-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy"])
        .args(["-c:a", "aac", "-ar", "48000", "-ac", "2", "-b:a", "192k"])
        .args(["-movflags", "+faststart", "-f", "mp4"])
        .arg(&remuxed)
        .stdin(std::process::Stdio::null())
        .output();
    let _ = fs::remove_file(&wav);
    let failed = |why: String| {
        let _ = fs::remove_file(&remuxed);
        Err(format!("the sound could not be leveled: {why}"))
    };
    match ran {
        Ok(out) if out.status.success() => {}
        Ok(out) => return failed(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        Err(e) => return failed(e.to_string()),
    }
    fs::rename(&remuxed, clip).map_err(|e| e.to_string())?;
    Ok(leveled)
}

fn mixer_config_for_format(format: ExportOutputFormat) -> MixerConfig {
    if matches!(format, ExportOutputFormat::Mp4) {
        MixerConfig::for_lossy_aac()
    } else {
        MixerConfig::default()
    }
}

/// Mixes the scene's sound into `wav_out`, leveled for `choice`. `None` when the scene is silent;
/// otherwise the loudness facts (`None` inside for loudness off or a silent mix). "auto" follows
/// `refs`, the saved references' loudness, when one is measured. The level is measured over
/// `window` (`(from, to)` seconds for a sketch clip's range), else over
/// the whole scene; the file always holds the whole scene's sound.
fn mix_scene_audio(
    svc: &AgentService,
    scene: &Scene,
    wav_out: &Path,
    choice: &crate::loudness::Choice,
    refs: &[crate::loudness::RefLoudness],
    window: Option<(f64, f64)>,
    format: ExportOutputFormat,
) -> Result<Option<Option<Value>>, AgentError> {
    let mix = scene_sound_with_config(
        svc.media(),
        scene,
        &DecodedClipCache::default_budget(),
        mixer_config_for_format(format),
    );
    if !mix.problems.is_empty() {
        return Err(AgentError::Internal(mix.problems.join("; ")));
    }
    let mut mixer = mix.mixer;
    if mixer.tracks().is_empty() {
        return Ok(None);
    }
    let duration = scene.duration.max(0.1);
    let window = window.map_or((0.0, duration), |(from, to)| {
        let from = from.clamp(0.0, duration);
        (from, to.clamp(from, duration))
    });
    let loudness = crate::loudness::level_mix(svc.media(), &mut mixer, window, choice, refs);

    if let Some(parent) = wav_out.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let file = File::create(wav_out)?;
    let mut writer = BufWriter::new(file);
    stream_mixer_to_wav(&mut mixer, duration, WavSampleFormat::Pcm16, &mut writer)
        .map_err(|e| AgentError::Internal(format!("audio mix export failed: {e}")))?;
    Ok(Some(loudness))
}

/// Where `out` puts the render. A folder (one that exists, or a path with no extension) gets a
/// file inside it named after the project; a path with an extension is that file.
fn output_file(path: PathBuf, format: ExportOutputFormat, project: &str) -> PathBuf {
    if matches!(format, ExportOutputFormat::PngSequenceDir)
        || (!path.is_dir() && path.extension().is_some())
    {
        return path;
    }
    let name = crate::scene_ops::slug(project);
    let name = if name.is_empty() { "video" } else { &name };
    path.join(format!("{name}.{}", format.extension()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_and_the_persons_settings_choose_how_an_mp4_is_encoded() {
        let mut settings = kino_schema::ExportSettings::default();
        let of = |input: Value, is_final, settings: &kino_schema::ExportSettings| {
            encoding(&with_options_lifted(&input), is_final, settings).map_err(|e| e.to_string())
        };
        let auto = VideoEncoder::Auto;
        // A final keeps twice the bitrate (grain needs it); a draft is standard.
        assert_eq!(
            of(json!({}), true, &settings),
            Ok((VideoQuality::High, None, auto))
        );
        assert_eq!(
            of(json!({}), false, &settings),
            Ok((VideoQuality::Standard, None, auto))
        );
        let asked =
            json!({ "options": { "videoQuality": "standard", "videoEncoder": "software" } });
        assert_eq!(
            of(asked, true, &settings),
            Ok((VideoQuality::Standard, None, VideoEncoder::Software))
        );
        assert_eq!(
            of(json!({ "videoQuality": 40 }), true, &settings),
            Ok((VideoQuality::High, Some(40.0), auto))
        );
        let wrong = of(json!({ "videoQuality": "best" }), true, &settings);
        assert!(wrong.unwrap_err().contains("small"));
        settings.video_quality = VideoQuality::Small;
        assert_eq!(
            of(json!({}), true, &settings),
            Ok((VideoQuality::Small, None, auto))
        );
        // Every option reaches the render; one beside quality wins, and a picture's own quality
        // is not the render's.
        let lifted = with_options_lifted(&json!({ "fps": 24, "quality": "final",
            "options": { "duration": 1, "fps": 60, "quality": 80 } }));
        assert_eq!(
            (&lifted["duration"], &lifted["fps"]),
            (&json!(1), &json!(24))
        );
        assert_eq!(lifted["quality"], "final");
    }

    #[test]
    fn an_open_gate_folds_into_its_first_sentence() {
        assert_eq!(
            first_sentence(
                "s1: rev 3's viewer report has 1 open story bug: @2.5s beat 1 missed. A final render needs a report."
            ),
            "s1: rev 3's viewer report has 1 open story bug: @2.5s beat 1 missed"
        );
        assert_eq!(
            first_sentence("s1 has had no critic round."),
            "s1 has had no critic round"
        );
        assert_eq!(first_sentence(&"a".repeat(300)).len(), 200);
    }

    #[test]
    fn motion_blur_and_dither_follow_the_quality_and_the_scene() {
        let q = |input: Value, last: bool, fast: bool, scene: Option<f64>| {
            frame_quality(&input, last, fast, scene)
        };
        let ok = |blur: f64, samples: Option<u32>, dither: bool| FrameQuality {
            motion_blur: blur,
            motion_samples: samples,
            dither,
        };
        // A final blurs half a frame and dithers; a draft neither; the scene's angle wins.
        assert_eq!(
            q(json!({}), true, false, None).unwrap(),
            ok(0.5, None, true)
        );
        assert_eq!(
            q(json!({}), false, false, None).unwrap(),
            ok(0.0, None, false)
        );
        assert_eq!(
            q(json!({}), false, false, Some(90.0)).unwrap(),
            ok(0.25, None, false)
        );
        // What the agent asks wins, in a draft too; preview:"fast" never blurs or dithers.
        let asked =
            json!({ "motionBlur": 0.75, "dither": true, "options": { "motionSamples": 4 } });
        assert_eq!(
            q(asked.clone(), false, false, Some(90.0)).unwrap(),
            ok(0.75, Some(4), true)
        );
        assert_eq!(q(asked, true, true, None).unwrap(), ok(0.0, Some(4), false));
        let angle = json!({ "options": { "shutterAngle": 360 } });
        assert_eq!(q(angle, false, false, None).unwrap().motion_blur, 1.0);
        // Refusals in the original's words.
        let refused = |input: Value| q(input, true, false, None).unwrap_err().to_string();
        assert!(refused(json!({ "motionBlur": 2 })).contains("between 0 and 1"));
        assert!(refused(json!({ "motionBlur": "lots" })).contains("finite number"));
        assert!(refused(json!({ "dither": "yes" })).contains("Dither must be a boolean"));
        assert!(
            refused(json!({ "motionBlur": 0.5, "options": { "shutterAngle": 90 } }))
                .contains("not both")
        );
        assert!(refused(json!({ "options": { "motionSamples": 40 } })).contains("2 to 16"));
    }

    #[test]
    fn an_export_draws_its_script_layers() {
        let Some(document) = crate::stage_media::tests::script_scene("Exported") else {
            return;
        };
        let root = std::env::temp_dir().join(format!("kino-script-export-{}", Uuid::new_v4()));
        let library = kino_store::MediaLibrary::open(root.join("media")).unwrap();
        let mut options = ExportOptions::mp4(root.join("still.png"));
        options.format = kino_render_gpu::export::ExportOutputFormat::Png;
        options.still_time = Some(2.0);
        let scene_id = document.scenes[0].id.clone();
        let job = ExportJob::new("script-still", document.into(), scene_id, options);
        execute_export_job(&job, &StageMedia::new(&library)).unwrap();
        let still = image::open(root.join("still.png")).unwrap().to_rgba8();
        let center = still.get_pixel(still.width() / 2, still.height() / 2).0;
        assert!(
            center[1] > 200 && (120..=135).contains(&center[2]),
            "{center:?}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn record_house_memory_writes_signatures_and_steers_subsequent_proposals() {
        let _perf = crate::tests::perf_gate().read().await;
        let root = std::env::temp_dir().join(format!("kino-house-recall-{}", Uuid::new_v4()));
        let svc =
            AgentService::open(crate::types::ServiceConfig::new(root.clone())).expect("service");
        let caller = CallerContext::for_channel("test");
        let created = svc
            .call(
                crate::types::ToolVerb::Project,
                json!({ "action": "create", "name": "Alpha Campaign" }),
                caller.clone(),
            )
            .await
            .expect("create alpha");
        let pid_a = created.data["project"].as_str().expect("pid_a").to_string();

        svc.call(
            crate::types::ToolVerb::Edit,
            json!({
                "project": pid_a,
                "ops": [
                    { "op": "update_scene", "properties": { "duration": 4.0, "background": "#101218" } },
                    {
                        "op": "add_layer",
                        "layer": {
                            "type": "text",
                            "name": "HeroTitle",
                            "text": "NIGHT RUN",
                            "x": 160,
                            "y": 320,
                            "width": 1200,
                            "height": 180,
                            "fontFamily": "Big Shoulders",
                            "fontSize": 120,
                            "fontWeight": 900,
                            "fill": "#f4f4f0"
                        }
                    },
                    {
                        "op": "add_layer",
                        "layer": {
                            "type": "text",
                            "name": "CaptionLine",
                            "text": "cut hard on the drop",
                            "x": 160,
                            "y": 560,
                            "width": 900,
                            "height": 90,
                            "fontFamily": "Instrument Sans",
                            "fontSize": 48,
                            "fontWeight": 800,
                            "fill": "#e6e6e0"
                        }
                    }
                ]
            }),
            caller.clone(),
        )
        .await
        .expect("edit alpha");

        svc.agent_state()
            .update(&pid_a, |state| {
                state.deck = Some(json!({
                    "seed": 11,
                    "reroll": 0,
                    "cards": [
                        { "tag": "mask-wipe", "group": "transition" },
                        { "tag": "slow-push", "group": "camera" },
                        { "tag": "type-words", "group": "type" }
                    ],
                    "setPiece": { "kind": "technique", "name": "Split-Screen", "tags": ["Dual-Frame"] }
                }));
            })
            .await
            .expect("save deck");

        let entry_a = svc
            .store()
            .get_project_readonly(&pid_a)
            .await
            .expect("get alpha")
            .expect("alpha entry");
        let scene_a_id = entry_a.document.scenes[0].id.clone();

        record_house_memory(&svc, &entry_a.document, &scene_a_id, entry_a.revision)
            .await
            .expect("record house memory");

        let house_file = svc.house().file_of(&pid_a);
        assert!(house_file.exists(), "expected house file at {house_file:?}");
        let raw: Value =
            serde_json::from_str(&std::fs::read_to_string(&house_file).expect("read house"))
                .expect("parse house");
        assert_eq!(raw["projectId"], json!(pid_a));
        assert!(
            raw["moments"].as_array().is_some_and(|m| !m.is_empty()),
            "expected non-empty moments, got {}",
            raw["moments"]
        );
        assert!(
            raw["type"]["family"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "expected type.family, got {}",
            raw["type"]
        );
        assert_eq!(raw["fonts"], json!(["big shoulders", "instrument sans"]));
        assert_eq!(
            raw["deckCards"],
            json!([
                "mask-wipe",
                "slow-push",
                "type-words",
                "split-screen",
                "dual-frame"
            ])
        );

        // Still exports (png/jpeg) must NOT record HouseMemory even when quality is final.
        assert!(should_record_house_memory(true, ExportOutputFormat::Mp4));
        assert!(!should_record_house_memory(true, ExportOutputFormat::Png));
        assert!(!should_record_house_memory(false, ExportOutputFormat::Mp4));

        // Project A excludes itself from HouseMemory::others.
        assert!(
            svc.house()
                .others(&pid_a, Some("Alpha Campaign"))
                .is_empty(),
            "HouseMemory::others must exclude the querying project"
        );

        // Project B reads HouseMemory::others and rotates away from Project A's font pair and deck.
        let others = svc.house().others("project-b", Some("Beta Cut"));
        assert_eq!(others.len(), 1);
        let state_b = kino_store::AgentState {
            brief: Some(json!({
                "rev": 2,
                "fields": { "ask": { "text": "a hard edit AMV", "by": "you" } },
                "style": { "idea": "speed and shadow", "signatures": [{ "beat": 2 }] },
            })),
            ..kino_store::AgentState::default()
        };
        let call = crate::direction_lock::lock_call_with_house(&state_b, false, false, &others);
        let display_offer = call["input"]["fields"]["style"]["fonts"]["display"]["family"]
            .as_str()
            .expect("display offer");
        assert!(
            !display_offer.contains("Big Shoulders") && display_offer.contains("Anybody"),
            "expected direction_lock to rotate away from Big Shoulders, got {display_offer}"
        );
        let tags = crate::deck_variant::house_tags(&others, crate::deck_variant::RECENT_PROJECTS);
        assert!(tags.contains("mask-wipe"));
        assert!(tags.contains("slow-push"));
        assert!(tags.contains("type-words"));
        assert!(tags.contains("split-screen"));
        assert!(tags.contains("dual-frame"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn house_memory_optional_visual_vec_stays_bounded_and_legacy_compatible() {
        let legacy_json = json!({
            "projectId": "legacy-1",
            "name": "Legacy",
            "family": "legacy",
            "rev": 1,
            "sigVersion": 1,
            "savedAt": "2026-01-01T00:00:00.000Z",
            "moments": []
        });
        let legacy: kino_store::HouseMemoryRecord =
            serde_json::from_value(legacy_json).expect("legacy record parses");
        assert!(visual_sameness_cosine(&legacy, &legacy).is_none());

        let vec_a = kino_ml::l2_normalize(&[1.0_f32; 8]);
        let vec_b = kino_ml::l2_normalize(&[1.0_f32; 8]);
        let enc_a = kino_ml::encode_vector(&vec_a);
        let enc_b = kino_ml::encode_vector(&vec_b);
        assert!(enc_a.len() <= 4096);

        let mut rec_a = legacy.clone();
        rec_a.extra.insert("visualVecVersion".into(), json!(1));
        rec_a.extra.insert("visualVec".into(), json!(enc_a));
        let mut rec_b = legacy.clone();
        rec_b.extra.insert("visualVecVersion".into(), json!(1));
        rec_b.extra.insert("visualVec".into(), json!(enc_b));

        let roundtrip: kino_store::HouseMemoryRecord =
            serde_json::from_slice(&serde_json::to_vec(&rec_a).unwrap()).unwrap();
        let sim = visual_sameness_cosine(&roundtrip, &rec_b).expect("cosine similarity");
        assert!(sim > 0.99, "expected identical vectors near 1.0, got {sim}");
        assert!(visual_sameness_cosine(&roundtrip, &legacy).is_none());

        // Contrasting (orthogonal) SigLIP vectors yield near-0 cosine similarity.
        let vec_ortho = kino_ml::l2_normalize(&[1.0_f32, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0]);
        let mut rec_ortho = legacy.clone();
        rec_ortho.extra.insert("visualVecVersion".into(), json!(1));
        rec_ortho.extra.insert(
            "visualVec".into(),
            json!(kino_ml::encode_vector(&vec_ortho)),
        );
        let sim_ortho = visual_sameness_cosine(&roundtrip, &rec_ortho).expect("ortho similarity");
        assert!(
            sim_ortho.abs() < 0.05,
            "expected orthogonal vectors near 0.0, got {sim_ortho}"
        );

        // Live compute_house_recall_scalars compares across recent window and reports max cosine.
        let scalars = compute_house_recall_scalars(
            &roundtrip,
            &[rec_ortho, rec_b.clone()],
            RECENT_HOUSE_RECALL_WINDOW,
        );
        assert_eq!(scalars.compared_projects, 2);
        assert!(scalars.max_visual_cosine.unwrap() > 0.99);

        // Reject wrong visualVecVersion and oversized visualVec payloads cleanly.
        let mut wrong_ver = rec_a.clone();
        wrong_ver.extra.insert("visualVecVersion".into(), json!(99));
        assert!(visual_sameness_cosine(&wrong_ver, &rec_b).is_none());

        let mut oversized = rec_a.clone();
        oversized
            .extra
            .insert("visualVec".into(), json!("A".repeat(4097)));
        assert!(visual_sameness_cosine(&oversized, &rec_b).is_none());
    }

    #[test]
    fn out_is_a_folder_unless_it_names_a_file() {
        let mp4 = ExportOutputFormat::Mp4;
        let file = |out: &str| output_file(PathBuf::from(out), mp4, "Last Light");
        assert_eq!(
            file("/tmp/x/out"),
            PathBuf::from("/tmp/x/out/last-light.mp4")
        );
        assert_eq!(
            file("/tmp/x/out/"),
            PathBuf::from("/tmp/x/out/last-light.mp4")
        );
        assert_eq!(file("/tmp/x/cut.mov"), PathBuf::from("/tmp/x/cut.mov"));
        // An existing folder is a folder, whatever its name looks like.
        let dir = std::env::temp_dir().join(format!("kino-out-{}.v2", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        assert_eq!(output_file(dir.clone(), mp4, ""), dir.join("video.mp4"));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            output_file(
                PathBuf::from("/tmp/frames"),
                ExportOutputFormat::PngSequenceDir,
                "a"
            ),
            PathBuf::from("/tmp/frames")
        );
    }

    #[test]
    fn mixer_config_for_mp4_uses_lossy_aac_headroom() {
        assert_eq!(
            mixer_config_for_format(ExportOutputFormat::Mp4).limiter_ceiling_db,
            -1.6
        );
        assert_eq!(
            mixer_config_for_format(ExportOutputFormat::Mov).limiter_ceiling_db,
            -1.0
        );
    }

    #[tokio::test]
    async fn render_action_queue_lists_jobs_without_starting_a_new_render() {
        let _perf = crate::tests::perf_gate().read().await;
        let root = std::env::temp_dir().join(format!("kino-render-queue-{}", Uuid::new_v4()));
        let svc =
            AgentService::open(crate::types::ServiceConfig::new(root.clone())).expect("service");
        let caller = CallerContext::for_channel("test");
        let created = svc
            .call(
                crate::types::ToolVerb::Project,
                json!({ "action": "create", "name": "Queue Test" }),
                caller.clone(),
            )
            .await
            .expect("create");
        let pid = created.data["project"].as_str().expect("pid").to_string();

        let resp = handle_render(&svc, &json!({ "action": "queue", "project": pid }), &caller)
            .await
            .expect("queue lists");
        assert_eq!(resp.data["count"], json!(0));
        assert_eq!(resp.text, "0 render job(s).");
        assert!(svc.render_jobs().read().await.is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_draft_is_half_size_or_the_size_asked_for_and_an_excerpt_is_short() {
        let wide = (1920.0, 1080.0);
        let shape = |scene, asked, fps, agent| draft_video_shape(scene, 960, asked, fps, agent);
        // Half the scene, whichever way it stands, at 30 fps or less for an agent.
        assert_eq!(
            shape(wide, (None, None), Some(60.0), true),
            (960, 540, Some(30.0))
        );
        assert_eq!(
            shape((1080.0, 1920.0), (None, None), None, true),
            (540, 960, Some(30.0))
        );
        // The size asked for keeps the scene's shape and stops at the scene's own size.
        let full = (Some(1920), Some(1080));
        assert_eq!(
            shape(wide, full, Some(24.0), true),
            (1920, 1080, Some(24.0))
        );
        assert_eq!(
            shape(wide, (Some(1280), None), Some(60.0), false),
            (1280, 720, Some(60.0))
        );
        assert_eq!(
            shape(wide, (Some(3840), Some(400)), None, true),
            (710, 400, Some(30.0))
        );
        assert_eq!(shape(wide, (Some(3840), None), None, true).0, 1920);

        let mut scene = kino_schema::create_scene();
        (scene.width, scene.height, scene.duration) = (1920.0, 1080.0, 20.0);
        let size = |input: Value, scene: &Scene| {
            asked_size(&with_options_lifted(&input), scene).map_err(|e| e.to_string())
        };
        // `size` works beside quality and in options, and wins over width.
        let small = json!({ "width": 400, "options": { "size": "720p" } });
        assert_eq!(size(small, &scene), Ok((Some(1280), Some(720))));
        assert_eq!(size(json!({ "size": "full" }), &scene), Ok(full));
        assert_eq!(size(json!({ "width": "1920" }), &scene), Ok((full.0, None)));
        assert!(size(json!({ "size": "big" }), &scene).is_err_and(|e| e.contains("1080p")));

        let excerpt = |input: Value, scene: &Scene| {
            excerpt_of(&input, scene).map_err(|error| error.to_string())
        };
        assert_eq!(excerpt(json!({}), &scene), Ok(None));
        assert_eq!(
            excerpt(json!({ "from": 3, "to": 8 }), &scene),
            Ok(Some((3.0, 8.0)))
        );
        assert!(
            excerpt(json!({ "from": 3, "to": 9 }), &scene).is_err_and(|e| e.contains("is 6 s"))
        );
        // A short film under from and to is still the film.
        scene.duration = 4.0;
        assert_eq!(excerpt(json!({ "from": 0, "to": 9 }), &scene), Ok(None));
        assert_eq!(
            excerpt_file(PathBuf::from("/tmp/cut.mp4"), (1.5, 3.0)),
            PathBuf::from("/tmp/cut-excerpt-1.5s-3s.mp4")
        );

        scene.width = 1080.0;
        scene.height = 1920.0;
        assert_eq!(
            size(json!({ "size": "720p" }), &scene),
            Ok((Some(720), Some(1280)))
        );
    }

    #[tokio::test]
    async fn render_wait_times_out_cleanly_with_next_wait_call() {
        let _perf = crate::tests::perf_gate().read().await;
        let root = std::env::temp_dir().join(format!("kino-render-wait-{}", Uuid::new_v4()));
        let svc =
            AgentService::open(crate::types::ServiceConfig::new(root.clone())).expect("service");
        svc.render_jobs().write().await.insert(
            "R-slow".to_string(),
            json!({ "id": "R-slow", "status": "running" }),
        );
        let resp = handle_render(
            &svc,
            &json!({ "action": "wait", "job": "R-slow", "timeoutSeconds": 1 }),
            &CallerContext::for_channel("test"),
        )
        .await
        .expect("wait response");
        assert_eq!(resp.data["stillRunning"], json!(true));
        assert_eq!(resp.data["timedOut"], json!(true));
        assert!(
            resp.next.as_deref().is_some_and(
                |n| n.contains("\"action\":\"wait\"") && n.contains("\"job\":\"R-slow\"")
            ),
            "unexpected next: {:?}",
            resp.next
        );
        assert!(
            resp.text.contains("instead of starting another render"),
            "unexpected text: {}",
            resp.text
        );
        // A finished job stays finished when it is canceled.
        svc.render_jobs().write().await.insert(
            "R-done".to_string(),
            json!({ "id": "R-done", "status": "completed" }),
        );
        let resp = handle_render(
            &svc,
            &json!({ "action": "cancel", "job": "R-done" }),
            &CallerContext::for_channel("test"),
        )
        .await
        .expect("cancel response");
        assert_eq!(resp.data["job"]["status"], "completed", "{}", resp.text);
        let _ = std::fs::remove_dir_all(root);
    }
}
