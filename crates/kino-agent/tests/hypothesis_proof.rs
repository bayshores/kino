//! End-to-end hypothesis proof and real Metal-rendered visual verification tests.
//!
//! Exercises the real non-mocked pipeline (`kino-agent` -> `kino-render-gpu` Metal GPU ->
//! `kino-audio` 48 kHz DSP -> `kino-quality`) using only locally generated synthetic media
//! inside isolated temporary directories (zero network calls, zero audio playback).
//!
//! Set `KINO_HYPOTHESIS_OUT_DIR=/path/to/dir` to also write the three Metal-rendered
//! contact sheets (`craft-showcase.png`, `dna-transfer-ab.png`, `five-saas-trailers.png`).

#[path = "support/saas_board.rs"]
mod saas_board;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use image::{RgbaImage, imageops};
use kino_agent::stage_media::StageMedia;
use kino_agent::{AgentService, CallerContext, ServiceConfig, ToolVerb};
use kino_audio::{
    AudioMixer, DecodedClipCache, MixerConfig, MixerTrack, OUTPUT_SAMPLE_RATE, StereoAudio,
    WavSampleFormat, encode_wav_bytes, linear_to_db, time_stretch_wsola, write_wav_file,
};
use kino_audio_plan::sfx::{is_game_pack_sfx_id, is_game_pack_sfx_source};
use kino_blocks::{CompiledShotSlot, pacing_curve_from_slots, pearson_correlation};
use kino_quality::{CheckContext, CheckOptions, Severity, check_scene};
use kino_render_gpu::{GpuCompositor, RenderFrameOptions};
use kino_schema::{
    AccentDna, ActDna, ActRole, AudioFxRack, CameraCurveDna, CameraMoveKind, ColorSpace,
    DirectionDna, Document, GradeDna, GradePolarity, LayerType, MediaPitch, OklabBand, Paint,
    REF_DNA_VERSION, RefDna, ReverbFx, Scene, ShotDna, ShotScale, SidechainDuckFx, SoundDna,
    TransitionDna, TransitionKind, TypeAnchorZone, TypeBackdropStyle, TypeDna, TypeRevealKind,
    create_layer_with_id, create_scene_with_id,
};
use kino_store::agent_state::HouseFingerprint;
use kino_store::{HouseMemoryRecord, MediaRecord, Store};
use kino_text::FontRegistry;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

// ------------------------------------------------------------------------- Test Harness Helpers

struct TempDataDir(PathBuf);

impl TempDataDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("kino-{prefix}-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDataDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn hypothesis_out_dir() -> Option<PathBuf> {
    std::env::var_os("KINO_HYPOTHESIS_OUT_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn save_contact_sheet(name: &str, img: &RgbaImage) -> Option<PathBuf> {
    let dir = hypothesis_out_dir()?;
    std::fs::create_dir_all(&dir).expect("create KINO_HYPOTHESIS_OUT_DIR");
    let path = dir.join(name);
    img.save(&path).expect("save contact sheet PNG");
    Some(path)
}

fn open_offline_service(dir: &Path) -> (Arc<Store>, AgentService) {
    let root = repo_root();
    seed_offline_foundry_fonts(dir, &root);
    let store = Arc::new(Store::open(dir).expect("open store"));
    let mut cfg = ServiceConfig::new(dir);
    cfg.repo_root = Some(root);
    cfg.no_outside = true;
    let svc = AgentService::new(Arc::clone(&store), cfg).expect("open AgentService");
    (store, svc)
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn face_key_hash(id: &str, version: &str, weight: u16, style: &str, subset: &str) -> String {
    let text = |s: &str| serde_json::to_string(s).unwrap_or_default();
    sha256_hex(
        format!(
            "{{\"id\":{},\"version\":{},\"weight\":{weight},\"style\":{},\"subset\":{}}}",
            text(id),
            text(version),
            text(style),
            text(subset)
        )
        .as_bytes(),
    )
}

/// Populate `<data_dir>/fonts/faces/` with locally available TTF binaries for every family in
/// `assets/foundry-fonts.json` so `StageMedia` and `ToolVerb::Check` load open-foundry faces
/// cleanly with zero network access and distinct visual silhouettes per typographic category.
fn seed_offline_foundry_fonts(data_dir: &Path, root: &Path) {
    let catalog_path = root.join("assets").join("foundry-fonts.json");
    let Ok(raw) = std::fs::read_to_string(&catalog_path) else {
        return;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&raw) else {
        return;
    };
    let Some(families) = parsed["families"].as_array() else {
        return;
    };

    let inter_bold = std::fs::read(root.join("assets/fonts/Inter-700.ttf")).expect("Inter-700.ttf");
    let inter_reg = std::fs::read(root.join("assets/fonts/Inter-400.ttf")).expect("Inter-400.ttf");
    let load_sys = |path: &str, fallback: &Vec<u8>| -> Vec<u8> {
        std::fs::read(path).unwrap_or_else(|_| fallback.clone())
    };
    let serif_ttf = load_sys(
        "/System/Library/Fonts/Supplemental/BigCaslon.ttf",
        &inter_reg,
    );
    let serif_bold_ttf = load_sys(
        "/System/Library/Fonts/Supplemental/Georgia Bold.ttf",
        &inter_bold,
    );
    let condensed_ttf = load_sys(
        "/System/Library/Fonts/Supplemental/Arial Narrow Bold.ttf",
        &inter_bold,
    );
    let display_heavy_ttf = load_sys(
        "/System/Library/Fonts/Supplemental/Arial Black.ttf",
        &inter_bold,
    );
    let mono_ttf = load_sys(
        "/System/Library/Fonts/Supplemental/Andale Mono.ttf",
        &inter_reg,
    );
    let rounded_ttf = load_sys(
        "/System/Library/Fonts/Supplemental/Arial Rounded Bold.ttf",
        &inter_bold,
    );

    let faces_dir = data_dir.join("fonts").join("faces");
    std::fs::create_dir_all(&faces_dir).expect("mkdir fonts/faces");

    let mut written_blobs: HashSet<String> = HashSet::new();
    for fam in families {
        let Some(id) = fam["id"].as_str() else {
            continue;
        };
        let Some(family) = fam["family"].as_str() else {
            continue;
        };
        let version = fam["version"].as_str().unwrap_or("1.0.0");
        let category = fam["category"].as_str().unwrap_or("sans-serif");
        let classes: Vec<String> = fam["classes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|s| s.to_ascii_lowercase())
            .collect();
        let is_serif = category == "serif" || classes.iter().any(|c| c.contains("serif"));
        let is_mono = category == "monospace" || classes.iter().any(|c| c.contains("mono"));
        let is_condensed = classes
            .iter()
            .any(|c| c.contains("cond") || c.contains("narrow"));
        let is_display = category == "display" || classes.iter().any(|c| c.contains("display"));
        let is_rounded = classes
            .iter()
            .any(|c| c.contains("round") || c.contains("quirky"));

        let mut weights: Vec<(u16, String)> = fam["faces"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|f| {
                let w = f["weight"].as_u64()? as u16;
                let s = f["style"].as_str().unwrap_or("normal").to_string();
                Some((w, s))
            })
            .collect();
        if !weights.iter().any(|(w, s)| *w == 400 && s == "normal") {
            weights.push((400, "normal".to_string()));
        }
        if !weights.iter().any(|(w, s)| *w == 700 && s == "normal") {
            weights.push((700, "normal".to_string()));
        }

        for (weight, style) in weights {
            let base_bytes: &Vec<u8> = if is_mono {
                &mono_ttf
            } else if is_serif {
                if weight >= 600 {
                    &serif_bold_ttf
                } else {
                    &serif_ttf
                }
            } else if is_condensed {
                &condensed_ttf
            } else if is_display && weight >= 600 {
                &display_heavy_ttf
            } else if is_rounded {
                &rounded_ttf
            } else if weight >= 600 {
                &inter_bold
            } else {
                &inter_reg
            };
            // Append an inert trailing tag unique to (id, weight, style) so FontRegistry's
            // (path, size, mtime) file_cache never aliases two different foundry families.
            let mut bytes = base_bytes.clone();
            bytes.extend_from_slice(format!("\0{id}:{weight}:{style}").as_bytes());
            let blob_hash = sha256_hex(&bytes);
            if written_blobs.insert(blob_hash.clone()) {
                let _ = std::fs::write(faces_dir.join(format!("{blob_hash}.ttf")), &bytes);
            }
            let subset = "latin";
            let key = face_key_hash(id, version, weight, &style, subset);
            let record = json!({
                "id": format!("{id}/{version}/{weight}/{style}/{subset}"),
                "catalogId": id,
                "version": version,
                "family": family,
                "weight": weight,
                "style": style,
                "subset": subset,
                "defaultSubset": subset,
                "unicodeRange": "U+0000-00FF",
                "hash": blob_hash,
            });
            let _ = std::fs::write(
                faces_dir.join(format!("{key}.json")),
                serde_json::to_vec(&record).unwrap(),
            );
        }
    }
}

fn synth_stereo_sine(sr: u32, dur_s: f64, freq_l: f64, freq_r: f64, amp: f32) -> StereoAudio {
    let frames = (dur_s * sr as f64).round() as usize;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    for i in 0..frames {
        let t = i as f64 / sr as f64;
        left.push(amp * (2.0 * PI * freq_l * t).sin() as f32);
        right.push(amp * (2.0 * PI * freq_r * t).sin() as f32);
    }
    StereoAudio::new(left, right, sr, sr, 2)
}

fn synth_music_bed(sr: u32, dur_s: f64, bpm: f64) -> StereoAudio {
    let frames = (dur_s * sr as f64).round() as usize;
    let beat_s = 60.0 / bpm;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    for i in 0..frames {
        let t = i as f64 / sr as f64;
        let beat_pos = t % beat_s;
        let kick_env = (-beat_pos * 18.0).exp();
        let kick_freq = 55.0 + 75.0 * (-beat_pos * 28.0).exp();
        let kick = 0.28 * kick_env * (2.0 * PI * kick_freq * beat_pos).sin();
        let pad_l = 0.10 * (2.0 * PI * 220.0 * t).sin() + 0.06 * (2.0 * PI * 330.0 * t).sin();
        let pad_r = 0.10 * (2.0 * PI * 220.5 * t).sin() + 0.06 * (2.0 * PI * 440.0 * t).sin();
        left.push((kick + pad_l) as f32);
        right.push((kick + pad_r) as f32);
    }
    StereoAudio::new(left, right, sr, sr, 2)
}

fn synth_sfx_wav(path: &Path, dur_s: f64, freq_start: f64, freq_end: f64, amp: f32) {
    let sr = OUTPUT_SAMPLE_RATE;
    let frames = (dur_s * sr as f64).round() as usize;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    let mut phase = 0.0_f64;
    for i in 0..frames {
        let frac = i as f64 / frames.max(1) as f64;
        let freq = freq_start + (freq_end - freq_start) * frac;
        phase += 2.0 * PI * freq / sr as f64;
        let env = (frac * PI).sin().powf(0.6) * (-frac * 2.5).exp();
        let s = (amp as f64 * env * phase.sin()) as f32;
        left.push(s);
        right.push(s);
    }
    let audio = StereoAudio::new(left, right, sr, sr, 2);
    write_wav_file(path, &audio, WavSampleFormat::Pcm16).expect("write synth sfx wav");
}

/// Generate a crisp 1280x720 synthetic SaaS B-roll MP4 using `ffmpeg` lavfi (with stereo audio
/// track so J/L-cut timing and audio mixing work on real video media, and full-frame 16:9 bleed
/// at 1920x1080 stays within 1.5x without triggering `soft_upscale`).
fn generate_synthetic_mp4(path: &Path, video_filter: &str, audio_freq: f64, duration_s: u32) {
    let ffmpeg = kino_schema::tools::media_tool("ffmpeg");
    let audio_src = format!("sine=frequency={audio_freq}:sample_rate=48000:duration={duration_s}");
    let status = Command::new(&ffmpeg)
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            video_filter,
            "-f",
            "lavfi",
            "-i",
            &audio_src,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "96k",
            "-shortest",
        ])
        .arg(path)
        .status()
        .expect("run ffmpeg to create synthetic MP4");
    assert!(
        status.success(),
        "ffmpeg failed generating synthetic clip {}",
        path.display()
    );
}

struct SeededPool {
    foley_vec: Vec<f32>,
    impact_vec: Vec<f32>,
}

/// Seed 4 real synthetic SaaS B-roll MP4 clips, 1 real 120 BPM WAV music bed, 5 editorial SFX
/// WAVs (with CLAP vectors), and 1 Kenney game-pack decoy WAV into `svc.media()`.
async fn seed_real_synthetic_saas_pool(svc: &AgentService) -> SeededPool {
    let media_dir = svc.media().media_root().to_path_buf();
    std::fs::create_dir_all(&media_dir).expect("mkdir media root");

    // 4 visually distinct neutral-midtone synthetic SaaS B-roll clips (so both bright daylight
    // and nocturnal dark DNA color grades visibly transform the rendered pixels).
    let clips = [
        (
            "11111111-1111-4111-8111-111111111101.mp4",
            "workspace.mp4",
            "color=c=#868c96:s=1280x720:d=14:r=24,\
             drawgrid=w=160:h=120:t=2:c=white@0.18,\
             drawbox=x=80+mod(t*44\\,220):y=108:w=500:h=300:c=#cfd6e0@0.75:t=fill,\
             drawbox=x=660:y=240:w=480:h=320:c=#535e70@0.80:t=fill,\
             drawbox=x=120:y=500:w=1040:h=36:c=#a5b0c0@0.70:t=fill",
            220.0,
            json!({ "width": 1280.0, "height": 720.0, "duration": 14.0, "scale": "ws", "motion": 0.24, "luma": 0.56, "faces": [[0.36, 0.22, 0.24, 0.34]], "hasAudio": true }),
        ),
        (
            "11111111-1111-4111-8111-111111111102.mp4",
            "dashboard.mp4",
            "color=c=#788290:s=1280x720:d=14:r=24,\
             drawbox=x=72:y=64:w=1136:h=84:c=#9ca6b5@0.85:t=fill,\
             drawbox=x=72:y=184:w=344:h=456:c=#5c6675@0.85:t=fill,\
             drawbox=x=456:y=184:w=752:h=208:c=#bcc5d1@0.80:t=fill,\
             drawbox=x=456+mod(t*56\\,280):y=428:w=360:h=212:c=#6f7c91@0.85:t=fill",
            262.0,
            json!({ "width": 1280.0, "height": 720.0, "duration": 14.0, "scale": "ui", "motion": 0.46, "luma": 0.50, "hasAudio": true }),
        ),
        (
            "11111111-1111-4111-8111-111111111103.mp4",
            "founder.mp4",
            "color=c=#807a74:s=1280x720:d=14:r=24,\
             drawbox=x=420+mod(t*32\\,120):y=88:w=360:h=544:c=#b5aba0@0.80:t=fill,\
             drawbox=x=490+mod(t*32\\,120):y=144:w=220:h=220:c=#d9cec2@0.85:t=fill,\
             drawbox=x=80:y=520:w=1120:h=136:c=#5e5852@0.75:t=fill",
            294.0,
            json!({ "width": 1280.0, "height": 720.0, "duration": 14.0, "scale": "cu", "motion": 0.64, "luma": 0.48, "faces": [[0.38, 0.18, 0.22, 0.35]], "hasAudio": true }),
        ),
        (
            "11111111-1111-4111-8111-111111111104.mp4",
            "detail.mp4",
            "color=c=#6e7782:s=1280x720:d=14:r=24,\
             drawgrid=w=80:h=80:t=2:c=white@0.20,\
             drawbox=x=160+mod(t*128\\,560):y=120:w=320:h=480:c=#aeb9c7@0.78:t=fill,\
             drawbox=x=640-mod(t*88\\,360):y=260:w=440:h=180:c=#d4dbe4@0.75:t=fill",
            330.0,
            json!({ "width": 1280.0, "height": 720.0, "duration": 14.0, "scale": "ecu", "motion": 0.84, "luma": 0.46, "hasAudio": true }),
        ),
    ];

    for (id, name, filter, freq, extra) in clips {
        let mp4_path = media_dir.join(id);
        generate_synthetic_mp4(&mp4_path, filter, freq, 14);
        let size = std::fs::metadata(&mp4_path)
            .map(|m| m.len())
            .unwrap_or(1024);
        let mut rec = MediaRecord {
            id: id.to_string(),
            name: Some(name.to_string()),
            mime: Some("video/mp4".to_string()),
            src: Some(format!("/api/media/{id}")),
            size: Some(size),
            project_id: None,
            used_in_projects: None,
            extra: extra
                .as_object()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect(),
        };
        rec.extra.insert("type".to_string(), json!("video"));
        svc.media()
            .write_record(id, &rec)
            .await
            .expect("write video media record");
    }

    // Real 32-second 120 BPM WAV music bed.
    let bed_id = "22222222-2222-4222-8222-222222222201.wav";
    let bed_path = media_dir.join(bed_id);
    let bed_audio = synth_music_bed(OUTPUT_SAMPLE_RATE, 32.0, 120.0);
    write_wav_file(&bed_path, &bed_audio, WavSampleFormat::Pcm16).expect("write bed.wav");
    let bed_size = std::fs::metadata(&bed_path)
        .map(|m| m.len())
        .unwrap_or(1024);
    let mut bed_rec = MediaRecord {
        id: bed_id.to_string(),
        name: Some("bed.wav".to_string()),
        mime: Some("audio/wav".to_string()),
        src: Some(format!("/api/media/{bed_id}")),
        size: Some(bed_size),
        project_id: None,
        used_in_projects: None,
        extra: BTreeMap::from([
            ("type".to_string(), json!("audio")),
            ("duration".to_string(), json!(32.0)),
        ]),
    };
    bed_rec.extra.insert("bpm".to_string(), json!(120.0));
    svc.media()
        .write_record(bed_id, &bed_rec)
        .await
        .expect("write bed record");

    // 512-d CLAP-style vectors for tactile foley vs cinema sub impact/riser.
    let mut foley_vec = vec![0.0_f32; 512];
    foley_vec[0] = 1.0;
    foley_vec[1] = 0.25;
    let mut impact_vec = vec![0.0_f32; 512];
    impact_vec[256] = 1.0;
    impact_vec[257] = 0.35;
    let mut riser_vec = vec![0.0_f32; 512];
    riser_vec[256] = 0.85;
    riser_vec[258] = 0.50;

    let sfx_items = [
        (
            "33333333-3333-4333-8333-333333333301.wav",
            "paper-foley-click.wav",
            0.35,
            1800.0,
            600.0,
            json!({ "duration": 0.35, "source": "editorial-foley", "category": "foley", "tags": ["foley", "paper", "click", "shutter", "tactile"], "clapVec": foley_vec }),
        ),
        (
            "33333333-3333-4333-8333-333333333302.wav",
            "cinema-sub-impact.wav",
            0.72,
            110.0,
            38.0,
            json!({ "duration": 0.72, "source": "editorial-cinema", "category": "impact", "tags": ["sub", "impact", "boom", "low", "drop"], "clapVec": impact_vec }),
        ),
        (
            "33333333-3333-4333-8333-333333333303.wav",
            "cinema-riser-swell.wav",
            0.65,
            140.0,
            880.0,
            json!({ "duration": 0.65, "source": "editorial-cinema", "category": "riser", "tags": ["riser", "swell", "build", "dark"], "clapVec": riser_vec }),
        ),
        (
            "33333333-3333-4333-8333-333333333304.wav",
            "cinematic-whip-whoosh.wav",
            0.48,
            520.0,
            180.0,
            json!({ "duration": 0.48, "source": "editorial-cinema", "category": "whoosh", "tags": ["whip", "whoosh", "sweep", "air", "warm"] }),
        ),
        (
            "33333333-3333-4333-8333-333333333305.wav",
            "dry-percussive-snap.wav",
            0.25,
            1200.0,
            240.0,
            json!({ "duration": 0.25, "source": "editorial-cinema", "category": "hit", "tags": ["percussive", "snap", "rim", "hit", "mechanical"] }),
        ),
        // Decoy Kenney sci-fi game-pack SFX with identical CLAP vector to impact: MUST NEVER be selected!
        (
            "33333333-3333-4333-8333-333333333399.wav",
            "kenney-scifi-laser-small-1.wav",
            0.30,
            2200.0,
            300.0,
            json!({ "duration": 0.30, "source": "kenney-scifi", "pack": "kenney-scifi", "tags": ["laser", "zap", "foley", "impact", "click", "whoosh"], "clapVec": impact_vec }),
        ),
    ];

    for (id, name, dur, f0, f1, extra) in sfx_items {
        let wav_path = media_dir.join(id);
        synth_sfx_wav(&wav_path, dur, f0, f1, 0.45);
        let size = std::fs::metadata(&wav_path)
            .map(|m| m.len())
            .unwrap_or(1024);
        let mut rec = MediaRecord {
            id: id.to_string(),
            name: Some(name.to_string()),
            mime: Some("audio/wav".to_string()),
            src: Some(format!("/api/media/{id}")),
            size: Some(size),
            project_id: None,
            used_in_projects: None,
            extra: extra
                .as_object()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect(),
        };
        rec.extra.insert("type".to_string(), json!("audio"));
        svc.media()
            .write_record(id, &rec)
            .await
            .expect("write sfx record");
    }

    SeededPool {
        foley_vec,
        impact_vec,
    }
}

// ------------------------------------------------------------------------- Pixel & Audio Metrics

fn mean_rgb_diff(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let mut sum = 0u64;
    let mut count = 0u64;
    for (pa, pb) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        sum += u64::from(pa[0].abs_diff(pb[0]))
            + u64::from(pa[1].abs_diff(pb[1]))
            + u64::from(pa[2].abs_diff(pb[2]));
        count += 3;
    }
    sum as f64 / count.max(1) as f64
}

fn mean_luminance(rgba: &[u8]) -> f64 {
    let mut sum = 0.0_f64;
    let mut count = 0u64;
    for px in rgba.as_chunks::<4>().0 {
        let luma =
            (0.2126 * f64::from(px[0]) + 0.7152 * f64::from(px[1]) + 0.0722 * f64::from(px[2]))
                / 255.0;
        sum += luma;
        count += 1;
    }
    sum / count.max(1) as f64
}

fn mean_chroma(rgba: &[u8]) -> f64 {
    let mut sum = 0.0_f64;
    let mut count = 0u64;
    for px in rgba.as_chunks::<4>().0 {
        let hi = px[0].max(px[1]).max(px[2]);
        let lo = px[0].min(px[1]).min(px[2]);
        sum += f64::from(hi - lo) / 255.0;
        count += 1;
    }
    sum / count.max(1) as f64
}

fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * width + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
}

fn rgba_to_image(rgba: Vec<u8>, width: u32, height: u32) -> RgbaImage {
    RgbaImage::from_raw(width, height, rgba).expect("valid RGBA image dimensions")
}

/// Centered spatial perceptual-color + luminance grid feature vector (8x6 grid x 4 channels = 192-d).
/// Encodes `(L - 0.5, R - G, (R + G)/2 - B, local_luma_std - 0.12)` per cell, L2-normalized.
/// Identical scenes score ~1.0; contrasting palettes, polarities, and layouts diverge clearly.
fn frame_perceptual_grid_vec(rgba: &[u8], width: u32, height: u32) -> Vec<f64> {
    const GX: usize = 8;
    const GY: usize = 6;
    let mut feat = Vec::with_capacity(GX * GY * 4);
    let cell_w = (width as usize / GX).max(1);
    let cell_h = (height as usize / GY).max(1);

    for cy in 0..GY {
        let y0 = cy * cell_h;
        let y1 = if cy + 1 == GY {
            height as usize
        } else {
            (cy + 1) * cell_h
        };
        for cx in 0..GX {
            let x0 = cx * cell_w;
            let x1 = if cx + 1 == GX {
                width as usize
            } else {
                (cx + 1) * cell_w
            };
            let mut sum_l = 0.0_f64;
            let mut sum_l2 = 0.0_f64;
            let mut sum_rg = 0.0_f64;
            let mut sum_yb = 0.0_f64;
            let mut n = 0.0_f64;
            for y in (y0..y1).step_by(2) {
                for x in (x0..x1).step_by(2) {
                    let i = (y * width as usize + x) * 4;
                    let r = f64::from(rgba[i]) / 255.0;
                    let g = f64::from(rgba[i + 1]) / 255.0;
                    let b = f64::from(rgba[i + 2]) / 255.0;
                    let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                    sum_l += l;
                    sum_l2 += l * l;
                    sum_rg += r - g;
                    sum_yb += 0.5 * (r + g) - b;
                    n += 1.0;
                }
            }
            let n = n.max(1.0);
            let mean_l = sum_l / n;
            let var_l = (sum_l2 / n - mean_l * mean_l).max(0.0);
            feat.push(mean_l - 0.5);
            feat.push(sum_rg / n);
            feat.push(sum_yb / n);
            feat.push(var_l.sqrt() - 0.12);
        }
    }
    let norm = feat.iter().map(|v| v * v).sum::<f64>().sqrt();
    if norm > 1e-9 {
        for v in &mut feat {
            *v /= norm;
        }
    }
    feat
}

fn cosine_sim(a: &[f64], b: &[f64]) -> f64 {
    assert_eq!(a.len(), b.len());
    let dot: f64 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let na = a.iter().map(|x| x * x).sum::<f64>().sqrt();
    let nb = b.iter().map(|y| y * y).sum::<f64>().sqrt();
    if na <= 1e-9 || nb <= 1e-9 {
        0.0
    } else {
        dot / (na * nb)
    }
}

fn rms(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum_sq / samples.len() as f64).sqrt()
}

fn tone_magnitude_at(samples: &[f32], sample_rate: u32, freq_hz: f64) -> f64 {
    let n = samples.len();
    if n == 0 {
        return 0.0;
    }
    let w = 2.0 * PI * freq_hz / sample_rate as f64;
    let coeff = 2.0 * w.cos();
    let mut s_prev = 0.0_f64;
    let mut s_prev2 = 0.0_f64;
    for &x in samples {
        let s = f64::from(x) + coeff * s_prev - s_prev2;
        s_prev2 = s_prev;
        s_prev = s;
    }
    let power = s_prev2 * s_prev2 + s_prev * s_prev - coeff * s_prev * s_prev2;
    (2.0 * power.max(0.0).sqrt()) / n as f64
}

fn dominant_frequency_hz(samples: &[f32], sample_rate: u32, min_hz: f64, max_hz: f64) -> f64 {
    let mut best_f = min_hz;
    let mut best_mag = -1.0_f64;
    let mut f = min_hz;
    while f <= max_hz {
        let mag = tone_magnitude_at(samples, sample_rate, f);
        if mag > best_mag {
            best_mag = mag;
            best_f = f;
        }
        f += 4.0;
    }
    let fine_lo = (best_f - 4.0).max(min_hz);
    let fine_hi = (best_f + 4.0).min(max_hz);
    let mut ff = fine_lo;
    while ff <= fine_hi {
        let mag = tone_magnitude_at(samples, sample_rate, ff);
        if mag > best_mag {
            best_mag = mag;
            best_f = ff;
        }
        ff += 0.25;
    }
    best_f
}

fn hard_error_findings(check_data: &Value) -> Vec<Value> {
    check_data["findings"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter(|f| f["severity"] == "error" && f["waived"] != true)
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn load_foundry_family_set(root: &Path) -> HashSet<String> {
    let raw = std::fs::read_to_string(root.join("assets/foundry-fonts.json"))
        .expect("read assets/foundry-fonts.json");
    let parsed: Value = serde_json::from_str(&raw).expect("parse foundry-fonts.json");
    parsed["families"]
        .as_array()
        .expect("families array")
        .iter()
        .filter_map(|f| f["family"].as_str())
        .map(|s| s.to_ascii_lowercase())
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn build_house_record_from_scene(
    doc: &Document,
    scene: &Scene,
    dna: &DirectionDna,
    grammar_id: &str,
    opening_device: &str,
    ending_device: &str,
    display_font: &str,
    body_font: &str,
) -> HouseMemoryRecord {
    let scene_bg = match &scene.background {
        Paint::Solid(hex) => hex.clone(),
        _ => String::new(),
    };
    let mut extra = BTreeMap::new();
    extra.insert("grammarId".to_string(), json!(grammar_id));
    extra.insert(
        "fonts".to_string(),
        json!([
            display_font.to_ascii_lowercase(),
            body_font.to_ascii_lowercase()
        ]),
    );
    let mut rec = HouseMemoryRecord {
        project_id: doc.id.clone(),
        name: doc.name.clone(),
        family: String::new(),
        rev: 1,
        sig_version: 2,
        saved_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        moments: Vec::new(),
        struct_version: Some(2),
        structure: Some(json!({
            "grammarId": grammar_id,
            "narrativeForm": dna.narrative_form,
            "openingDevice": opening_device,
            "endingDevice": ending_device,
            "worldPolarity": dna.world_polarity.as_str(),
            "dnaStyleVec": serde_json::to_value(dna.style_vec).unwrap_or(Value::Null),
        })),
        type_version: Some(2),
        type_sig: Some(json!({
            "family": display_font,
            "display": display_font,
            "body": body_font,
            "reveal": dna.typography.dominant_reveal,
        })),
        extra,
    };
    rec.set_fingerprint(&HouseFingerprint {
        world_polarity: Some(dna.world_polarity.as_str().to_string()),
        primary_bg_hex: (!scene_bg.is_empty()).then_some(scene_bg),
        display_fonts: vec![display_font.to_string()],
        body_fonts: vec![body_font.to_string()],
        dominant_reveal: Some(format!("{:?}", dna.typography.dominant_reveal).to_ascii_lowercase()),
        narrative_form: Some(dna.narrative_form.clone()),
        opening_device: Some(opening_device.to_string()),
        ending_device: Some(ending_device.to_string()),
        dna_style_vec: Some(dna.style_vec),
        ..HouseFingerprint::default()
    });
    rec
}

// =========================================================================
// HYPOTHESIS A: Rendered Craft & Cinema Audio Proof
// =========================================================================

#[tokio::test]
async fn hypothesis_a_rendered_craft_and_cinema_audio_proof() {
    let tmp = TempDataDir::new("hyp-a");
    let (store, svc) = open_offline_service(tmp.path());
    let caller = CallerContext::for_channel("hypothesis-proof");
    let _pool = seed_real_synthetic_saas_pool(&svc).await;

    // 1. Build a real showcase scene through AgentService with:
    //    - colorSpace: "linear-hdr"
    //    - AgX pyramidal halation + organic silver-halide grain
    //    - GPU procedural light-leaks
    //    - Repeater geometric accent bar
    //    - Diamond glowing wipe
    //    - Per-letter kinetic text stagger + textStyleRanges inline color/weight
    let created = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "create", "name": "Cinema Craft Showcase" }),
            caller.clone(),
        )
        .await
        .expect("create showcase project");
    assert!(created.ok, "create failed: {}", created.text);
    let pid = created.data["project"].as_str().expect("pid").to_string();

    let showcase_ops = vec![
        json!({
            "op": "update_scene",
            "properties": {
                "width": 1280,
                "height": 720,
                "duration": 3.0,
                "background": "#0b0d13",
                "backgroundEnabled": true,
                "colorSpace": "linear-hdr",
                "finish": {
                    "halation": 0.85,
                    "grain": 0.35,
                    "blackLift": 0.02
                }
            }
        }),
        json!({
            "op": "add_layer",
            "id": "light-leak-fx",
            "layerType": "rect",
            "properties": {
                "name": "Optical Light Leaks",
                "x": 0,
                "y": 0,
                "width": 1280,
                "height": 720,
                "opacity": 0.26,
                "blendMode": "screen",
                "fillEnabled": false,
                "animations": [
                    {
                        "id": "fx-leaks",
                        "name": "Light Leaks",
                        "kind": "effect",
                        "effect": "light-leaks",
                        "easing": "linear",
                        "start": 0.0,
                        "duration": 3.0,
                        "from": { "opacity": 0.28, "size": 720.0, "count": 2.0, "seed": 7.0 },
                        "to": { "opacity": 0.34, "size": 720.0, "count": 2.0, "seed": 7.0 }
                    }
                ]
            }
        }),
        json!({
            "op": "add_layer",
            "id": "hdr-beacon",
            "layerType": "rect",
            "properties": {
                "name": "HDR Highlight Core",
                "x": 140,
                "y": 110,
                "width": 110,
                "height": 110,
                "cornerRadius": 12,
                "fill": "#ffffff"
            }
        }),
        json!({
            "op": "add_layer",
            "id": "diamond-wipe-card",
            "layerType": "rect",
            "properties": {
                "name": "Diamond Glowing Wipe",
                "x": 860,
                "y": 90,
                "width": 300,
                "height": 180,
                "fill": "#1e40af",
                "reveal": {
                    "progress": 0.54,
                    "shape": "diamond",
                    "centerX": 0.5,
                    "centerY": 0.5,
                    "softness": 0.03,
                    "edgeColor": "#ff5a1f",
                    "edgeWidth": 26.0
                }
            }
        }),
        json!({
            "op": "add_layer",
            "id": "repeater-rail",
            "layerType": "rect",
            "properties": {
                "name": "Repeater Cadence Markers",
                "x": 140,
                "y": 560,
                "width": 36,
                "height": 36,
                "cornerRadius": 6,
                "fill": "#facc15",
                "repeatCopies": 6.0,
                "repeatX": 84.0,
                "repeatStartOpacity": 1.0,
                "repeatEndOpacity": 0.25
            }
        }),
        json!({
            "op": "add_layer",
            "id": "kinetic-title",
            "layerType": "text",
            "properties": {
                "name": "Kinetic Showcase Headline",
                "role": "headline",
                "text": "CINEMA CRAFT",
                "x": 140,
                "y": 310,
                "width": 1000,
                "height": 130,
                "fontFamily": "Sporting Grotesque",
                "fontWeight": 400,
                "fontSize": 96,
                "fill": "#f5f5f2",
                "textAlign": "left",
                "textStyleRanges": [
                    {
                        "start": 7,
                        "end": 12,
                        "style": {
                            "fill": "#ff6a45",
                            "fontWeight": 700
                        }
                    }
                ],
                "animations": [
                    {
                        "id": "title-stagger",
                        "name": "Letter stagger rise",
                        "kind": "in",
                        "start": 0.05,
                        "duration": 0.35,
                        "easing": "smooth",
                        "unit": "letters",
                        "stagger": 0.075,
                        "order": "forward",
                        "textClip": true,
                        "from": { "y": 385.0, "opacity": 0.0 },
                        "to": { "y": 310.0, "opacity": 1.0 }
                    }
                ]
            }
        }),
        json!({
            "op": "add_layer",
            "id": "craft-caption",
            "layerType": "text",
            "properties": {
                "name": "Showcase Caption",
                "role": "subhead",
                "text": "Linear HDR optics and kinetic typography",
                "x": 140,
                "y": 465,
                "width": 960,
                "height": 56,
                "fontFamily": "Absans",
                "fontWeight": 400,
                "fontSize": 36,
                "fill": "#d8dee9",
                "textAlign": "left"
            }
        }),
    ];

    let edit_resp = svc
        .call(
            ToolVerb::Edit,
            json!({
                "project": pid,
                "ops": showcase_ops
            }),
            caller.clone(),
        )
        .await
        .expect("edit showcase scene");
    assert!(edit_resp.ok, "edit showcase failed: {}", edit_resp.text);

    // Run real kino-quality check on the showcase scene -> 0 hard defects.
    let check_resp = svc
        .call(
            ToolVerb::Check,
            json!({ "project": pid, "pixels": false }),
            caller.clone(),
        )
        .await
        .expect("check showcase");
    let hard_errors = hard_error_findings(&check_resp.data);
    assert!(
        hard_errors.is_empty(),
        "Hypothesis A showcase had hard Severity::Error defects: {hard_errors:#?}"
    );

    let entry = store
        .get_project_readonly(&pid)
        .await
        .expect("load showcase")
        .expect("exists");
    let doc = &entry.document;
    let scene_id = &doc.scenes[0].id;
    assert_eq!(doc.scenes[0].color_space, ColorSpace::LinearHdr);

    // Render 4 sequential Metal GPU frames at 640x360 with full HDR finish + grain.
    let stage_media = StageMedia::new(svc.media());
    let mut comp = stage_media
        .compositor(doc)
        .expect("init Metal GPU compositor");
    let render_opts = RenderFrameOptions {
        width: Some(640),
        height: Some(360),
        include_finish: true,
        no_grain: false,
        ..RenderFrameOptions::default()
    };
    let sample_times = [0.18, 0.48, 0.78, 1.35];
    let mut frames: Vec<Vec<u8>> = Vec::with_capacity(sample_times.len());
    for &t in &sample_times {
        let rgba = comp
            .render_frame_rgba(doc, scene_id, t, &render_opts, Some(&stage_media))
            .expect("Metal GPU render frame");
        assert_eq!(rgba.len(), 640 * 360 * 4);
        frames.push(rgba);
    }

    // Measure sequential frame-to-frame pixel differences across the per-letter stagger.
    let diff_01 = mean_rgb_diff(&frames[0], &frames[1]);
    let diff_12 = mean_rgb_diff(&frames[1], &frames[2]);
    let diff_23 = mean_rgb_diff(&frames[2], &frames[3]);
    assert!(
        diff_01 > 0.8 && diff_12 > 0.8 && diff_23 > 0.8,
        "stagger frames must measurably differ across time: d01={diff_01:.3}, d12={diff_12:.3}, d23={diff_23:.3}"
    );

    // Verify wide red/orange HDR pyramidal halation scatter outside the bright HDR beacon.
    // Compare isolated beacon + dark background with halation ON vs OFF at 14px outside the edge.
    let mut hal_doc_off = (**doc).clone();
    hal_doc_off.scenes[0]
        .layers
        .retain(|l| l.id == "hdr-beacon");
    hal_doc_off.scenes[0].finish = None;
    let mut hal_doc_on = hal_doc_off.clone();
    hal_doc_on.scenes[0].finish = doc.scenes[0].finish.clone();
    let hal_opts = RenderFrameOptions {
        width: Some(640),
        height: Some(360),
        include_finish: true,
        no_grain: true,
        ..RenderFrameOptions::default()
    };
    let buf_no_hal = comp
        .render_frame_rgba(&hal_doc_off, scene_id, 1.0, &hal_opts, None)
        .expect("render no-halation probe");
    let buf_with_hal = comp
        .render_frame_rgba(&hal_doc_on, scene_id, 1.0, &hal_opts, None)
        .expect("render halation probe");
    // Beacon is at 140..250 in 1280x720 -> 70..125 in 640x360; sample 14px left at x=56, y=82.
    let px_off = pixel_at(&buf_no_hal, 640, 56, 82);
    let px_on = pixel_at(&buf_with_hal, 640, 56, 82);
    let red_scatter_delta = i32::from(px_on[0]) - i32::from(px_off[0]);
    let green_scatter_delta = i32::from(px_on[1]) - i32::from(px_off[1]);
    let blue_scatter_delta = i32::from(px_on[2]) - i32::from(px_off[2]);
    let warm_bias = i32::from(px_on[0]) - i32::from(px_on[2]);
    assert!(
        red_scatter_delta >= 18
            && red_scatter_delta > green_scatter_delta + 10
            && green_scatter_delta >= blue_scatter_delta,
        "AgX pyramidal halation must cast wide warm red/orange scatter 14px outside highlight: off={px_off:?}, on={px_on:?}, delta=({red_scatter_delta},{green_scatter_delta},{blue_scatter_delta})"
    );

    // Save 2x2 craft-showcase.png contact sheet (1280x720) when KINO_HYPOTHESIS_OUT_DIR is set.
    let mut grid = RgbaImage::new(1280, 720);
    let placements = [(0, 0), (640, 0), (0, 360), (640, 360)];
    for (rgba, (ox, oy)) in frames.into_iter().zip(placements) {
        let tile = rgba_to_image(rgba, 640, 360);
        imageops::replace(&mut grid, &tile, ox, oy);
    }
    let saved_a = save_contact_sheet("craft-showcase.png", &grid);

    // 2. Real 48 kHz Cinema Audio DSP Proof through kino-audio::AudioMixer (zero audio playback).
    let sr = OUTPUT_SAMPLE_RATE;

    // 2a. FDN reverb tail ring-out > 0.4s past clip end.
    let burst = Arc::new(synth_stereo_sine(sr, 0.25, 440.0, 660.0, 0.5));
    let mut rev_mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    rev_mixer.add_track(MixerTrack::new("hit", burst).with_audio_fx(AudioFxRack {
        reverb: Some(ReverbFx {
            mix: 0.45,
            decay_s: 1.5,
            damping: 0.3,
            pre_delay_ms: 10.0,
            room_size: 1.0,
            tail_s: Some(1.6),
        }),
        ..AudioFxRack::default()
    }));
    let rev_out = rev_mixer.render_all(1.5);
    let wav_bytes = encode_wav_bytes(&rev_out, WavSampleFormat::Pcm16).expect("encode WAV");
    assert!(wav_bytes.len() > 44);
    let tail_rms = rms(&rev_out.left[(0.70 * sr as f64) as usize..(0.90 * sr as f64) as usize])
        .max(rms(
            &rev_out.right[(0.70 * sr as f64) as usize..(0.90 * sr as f64) as usize]
        ));
    let tail_db = linear_to_db(tail_rms);
    assert!(
        tail_rms > 0.008 && tail_db > -42.0,
        "FDN reverb tail > 0.4s past clip end too weak: rms={tail_rms:.5} ({tail_db:.1} dBFS)"
    );

    // 2b. WSOLA 1.5x pitch preservation (< 2% error on 440 Hz fundamental).
    let sine_440 = Arc::new(synth_stereo_sine(sr, 2.0, 440.0, 440.0, 0.4));
    let stretched = time_stretch_wsola(&sine_440, 1.5);
    let wsola_freq = dominant_frequency_hz(
        &stretched.left[(0.2 * sr as f64) as usize..(0.9 * sr as f64) as usize],
        sr,
        200.0,
        900.0,
    );
    let wsola_err_pct = ((wsola_freq - 440.0).abs() / 440.0) * 100.0;
    assert!(
        wsola_err_pct < 2.0,
        "WSOLA 1.5x pitch error exceeded 2%: {wsola_freq:.2} Hz ({wsola_err_pct:.2}%)"
    );

    // Also verify AudioMixer MediaPitch::Keep path at 1.5x speed.
    let mut keep_layer = create_layer_with_id(LayerType::Audio, "wsola-keep");
    keep_layer.media_start = 0.0;
    keep_layer.media_duration = 1.2;
    keep_layer.media_source_duration = 2.0;
    keep_layer.media_speed = Some(1.5);
    keep_layer.media_pitch = Some(MediaPitch::Keep);
    let keep_range = kino_anim::media_playback_range(&keep_layer, 1.5).expect("playback range");
    let mut keep_mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    keep_mixer.add_track(MixerTrack::from_layer(keep_layer, keep_range, sine_440, sr));
    let keep_out = keep_mixer.render_all(1.2);
    let keep_freq = dominant_frequency_hz(
        &keep_out.left[(0.2 * sr as f64) as usize..(0.9 * sr as f64) as usize],
        sr,
        200.0,
        900.0,
    );
    let keep_err_pct = ((keep_freq - 440.0).abs() / 440.0) * 100.0;
    assert!(
        keep_err_pct < 2.0,
        "Mixer MediaPitch::Keep 1.5x error exceeded 2%: {keep_freq:.2} Hz ({keep_err_pct:.2}%)"
    );

    // 2c. 1-4 kHz midrange sidechain vocal ducking (>= 4 dB dip at 2 kHz, <= 1.5 dB at 80 Hz).
    let sc_dur = 2.0;
    let sc_frames = (sc_dur * sr as f64) as usize;
    let mut music_l = Vec::with_capacity(sc_frames);
    let mut music_r = Vec::with_capacity(sc_frames);
    for i in 0..sc_frames {
        let t = i as f64 / sr as f64;
        let s = (0.35 * (2.0 * PI * 80.0 * t).sin() + 0.35 * (2.0 * PI * 2000.0 * t).sin()) as f32;
        music_l.push(s);
        music_r.push(s);
    }
    let music_bed = Arc::new(StereoAudio::new(music_l, music_r, sr, sr, 2));
    let voice_trig = Arc::new(synth_stereo_sine(sr, 0.8, 440.0, 440.0, 0.4));
    let mut sc_mixer = AudioMixer::new(MixerConfig {
        limiter_enabled: false,
        ..MixerConfig::default()
    });
    sc_mixer.add_track(
        MixerTrack::new("voice", voice_trig)
            .with_id("voice")
            .with_start(0.6)
            .with_duration(0.8)
            .with_voice_trigger(true),
    );
    sc_mixer.add_track(
        MixerTrack::new("music", music_bed)
            .with_id("music")
            .with_duration(sc_dur)
            .with_audio_fx(AudioFxRack {
                sidechain: Some(SidechainDuckFx {
                    source_layer_id: Some("voice".to_string()),
                    threshold_db: -24.0,
                    ratio: 6.0,
                    attack_ms: 8.0,
                    release_ms: 100.0,
                    max_reduction_db: 10.0,
                    midrange_only: true,
                    mid_low_hz: 1000.0,
                    mid_high_hz: 4000.0,
                    fullband_mix: 0.0,
                }),
                ..AudioFxRack::default()
            }),
    );
    let sc_out = sc_mixer.render_all(sc_dur);
    let pre = (0.15 * sr as f64) as usize..(0.40 * sr as f64) as usize;
    let duck = (0.85 * sr as f64) as usize..(1.10 * sr as f64) as usize;
    let mid_drop_db = linear_to_db(
        tone_magnitude_at(&sc_out.left[pre.clone()], sr, 2000.0)
            / tone_magnitude_at(&sc_out.left[duck.clone()], sr, 2000.0).max(1e-9),
    );
    let bass_delta_db = linear_to_db(
        tone_magnitude_at(&sc_out.left[pre], sr, 80.0)
            / tone_magnitude_at(&sc_out.left[duck], sr, 80.0).max(1e-9),
    )
    .abs();
    assert!(
        mid_drop_db >= 4.0,
        "midrange sidechain dip at 2 kHz must be >= 4 dB, got {mid_drop_db:.2} dB"
    );
    assert!(
        bass_delta_db <= 1.5,
        "80 Hz bass delta during midrange ducking must be <= 1.5 dB, got {bass_delta_db:.2} dB"
    );

    // 2d. J-cut audioLead: 0.5 early onset through AudioMixer::from_scene.
    let jcut_wav = tmp.path().join("jcut-src.wav");
    write_wav_file(
        &jcut_wav,
        &synth_stereo_sine(sr, 4.0, 440.0, 440.0, 0.5),
        WavSampleFormat::Pcm16,
    )
    .expect("write jcut wav");
    let mut j_scene = create_scene_with_id("jcut-scene");
    j_scene.duration = 3.2;
    let mut j_vid = create_layer_with_id(LayerType::Video, "j-shot");
    j_vid.name = "J-Cut Shot".to_string();
    j_vid.src = "jcut-src.wav".to_string();
    j_vid.media_start = 1.0;
    j_vid.media_duration = 1.0;
    j_vid.media_offset = 1.0;
    j_vid.media_source_duration = 4.0;
    j_vid.audio_lead_s = 0.5;
    j_scene.layers.push(j_vid);
    let cache = DecodedClipCache::default();
    let mut j_mix = AudioMixer::from_scene(
        &j_scene,
        |_| Some(jcut_wav.clone()),
        &cache,
        MixerConfig {
            limiter_enabled: false,
            ..MixerConfig::default()
        },
    );
    assert!(
        j_mix.problems.is_empty(),
        "j-cut mix problems: {:?}",
        j_mix.problems
    );
    let j_rendered = j_mix.mixer.render_all(3.0);
    let pre_lead_rms =
        rms(&j_rendered.left[(0.10 * sr as f64) as usize..(0.35 * sr as f64) as usize]);
    let during_lead_rms =
        rms(&j_rendered.left[(0.58 * sr as f64) as usize..(0.92 * sr as f64) as usize]);
    assert!(
        pre_lead_rms < 1e-4,
        "audio before J-cut lead must be silent: {pre_lead_rms:.5}"
    );
    assert!(
        during_lead_rms > 0.2,
        "J-cut audioLead=0.5 must start audio 0.5s before video start: {during_lead_rms:.5}"
    );

    // 2e. Verify 0 Kenney game/sci-fi SFX in automatic sound placement (`notes try kind:sound`
    //     and `place_sounds` automatic placement against the pool containing the Kenney decoy).
    let sound_aud = svc
        .call(
            ToolVerb::Notes,
            json!({ "action": "try", "project": pid, "kind": "sound" }),
            caller.clone(),
        )
        .await
        .expect("notes try kind sound");
    assert!(sound_aud.ok, "sound audition failed: {}", sound_aud.text);
    let mut kenney_hits = 0usize;
    let mut total_auto_sfx = 0usize;
    if let Some(opts) = sound_aud.data["round"]["options"].as_array() {
        for opt in opts {
            if let Some(resolved) = opt["resolvedSfx"].as_array() {
                for item in resolved {
                    total_auto_sfx += 1;
                    let name = item["name"].as_str().unwrap_or("");
                    let src = item["src"].as_str().unwrap_or("");
                    if is_game_pack_sfx_id(name)
                        || is_game_pack_sfx_source(src)
                        || name.to_ascii_lowercase().contains("kenney")
                        || name.to_ascii_lowercase().contains("laser")
                        || src.contains("333333333399")
                    {
                        kenney_hits += 1;
                    }
                }
            }
        }
    }
    assert!(
        total_auto_sfx > 0,
        "expected automatic SFX placement to resolve editorial SFX"
    );
    assert_eq!(
        kenney_hits, 0,
        "Kenney game/sci-fi SFX leaked into automatic placement"
    );

    println!("\n=== HYPOTHESIS A: RENDERED CRAFT & CINEMA AUDIO PROOF ===");
    println!("  GPU Adapter            : {}", comp.adapter_name());
    println!("  Color Space            : LinearHdr (AgX pyramidal halation + silver-halide grain)");
    println!(
        "  Stagger frame diffs    : d01={diff_01:.2}, d12={diff_12:.2}, d23={diff_23:.2} mean RGB"
    );
    println!(
        "  HDR halation @14px out : off={px_off:?} -> on={px_on:?} (dR=+{red_scatter_delta}, R-B=+{warm_bias})"
    );
    println!("  Hard quality errors    : {}", hard_errors.len());
    println!("  FDN reverb tail @+0.45s: {tail_db:.2} dBFS (rms={tail_rms:.4})");
    println!(
        "  WSOLA 1.5x pitch       : direct={wsola_freq:.2} Hz ({wsola_err_pct:.2}% err), mixer={keep_freq:.2} Hz ({keep_err_pct:.2}% err)"
    );
    println!(
        "  Sidechain vocal duck   : 2 kHz dip={mid_drop_db:.2} dB, 80 Hz delta={bass_delta_db:.2} dB"
    );
    println!("  J-cut audioLead=0.5s   : pre={pre_lead_rms:.5}, during_lead={during_lead_rms:.4}");
    println!("  Auto SFX Kenney leaks  : {kenney_hits}/{total_auto_sfx}");
    if let Some(p) = saved_a {
        println!("  Contact sheet PNG      : {}", p.display());
    }
}

// =========================================================================
// HYPOTHESIS B: True Inspiration DNA Transfer on Identical SaaS B-Roll
// =========================================================================

#[tokio::test]
async fn hypothesis_b_dna_transfer_on_identical_saas_b_roll() {
    let tmp = TempDataDir::new("hyp-b");
    let (store, svc) = open_offline_service(tmp.path());
    let caller = CallerContext::for_channel("hypothesis-proof");
    let pool = seed_real_synthetic_saas_pool(&svc).await;
    let foundry_names = load_foundry_family_set(&repo_root());

    // Ref A: Bright Daylight Swiss Editorial Print film (slow-then-burst, bright warm paper
    // Oklab targets, editorial serif geometry, L-cuts, crisp tactile foley SFX).
    let mut ref_a = RefDna {
        version: REF_DNA_VERSION,
        ref_id: "yt:ref-daylight-swiss-a".to_string(),
        source_size: 4_000_000,
        source_mtime: 1_750_000_001,
        duration_s: 16.0,
        fps: 24.0,
        arc: vec![
            ActDna {
                role: ActRole::Intro,
                start_frac: 0.0,
                end_frac: 0.56,
                cuts_per_10s: 2.8,
                shot_len_p10: 2.2,
                shot_len_p50: 3.4,
                shot_len_p90: 4.4,
                motion_energy: 0.18,
                graphic_ratio: 0.22,
                loudness_lufs: -17.0,
            },
            ActDna {
                role: ActRole::Drop,
                start_frac: 0.56,
                end_frac: 0.82,
                cuts_per_10s: 11.0,
                shot_len_p10: 0.45,
                shot_len_p50: 0.78,
                shot_len_p90: 1.25,
                motion_energy: 0.72,
                graphic_ratio: 0.30,
                loudness_lufs: -12.0,
            },
            ActDna {
                role: ActRole::Outro,
                start_frac: 0.82,
                end_frac: 1.0,
                cuts_per_10s: 3.0,
                shot_len_p10: 1.8,
                shot_len_p50: 2.8,
                shot_len_p90: 3.6,
                motion_energy: 0.22,
                graphic_ratio: 0.20,
                loudness_lufs: -16.5,
            },
        ],
        shots: vec![
            ShotDna {
                start_s: 0.0,
                dur_s: 3.6,
                scale: ShotScale::Ws,
                camera: CameraCurveDna {
                    kind: CameraMoveKind::Static,
                    ..CameraCurveDna::default()
                },
                ..ShotDna::default()
            },
            ShotDna {
                start_s: 3.6,
                dur_s: 3.2,
                scale: ShotScale::Ms,
                camera: CameraCurveDna {
                    kind: CameraMoveKind::Pan,
                    ..CameraCurveDna::default()
                },
                ..ShotDna::default()
            },
        ],
        transitions: vec![
            TransitionDna {
                at_s: 3.6,
                kind: TransitionKind::HardCut,
                dur_s: 0.0,
                ..TransitionDna::default()
            },
            TransitionDna {
                at_s: 6.8,
                kind: TransitionKind::Dissolve,
                dur_s: 0.35,
                ..TransitionDna::default()
            },
        ],
        grade: GradeDna {
            shadows: OklabBand::new(0.46, 0.015, 0.042),
            midtones: OklabBand::new(0.80, 0.018, 0.055),
            highlights: OklabBand::new(0.97, 0.010, 0.030),
            chroma: 0.09,
            black_lift: 0.14,
            white_rolloff: 0.28,
            split_tone_hue_deg: 44.0,
            contrast_s: 0.38,
            softness: 0.14,
            halation: 0.06,
            grain: 0.12,
            polarity: GradePolarity::Light,
            per_act: vec![],
        },
        typography: TypeDna {
            weight: 0.115,
            width: 0.72,
            slant: 0.0,
            corners: 0.30,
            contrast: 0.76,
            rough: 0.04,
            dots: 0.01,
            display_height_frac: 0.08,
            caption_height_frac: 0.04,
            lowercase_share: 0.15,
            anchor_zone: TypeAnchorZone::Bottom,
            backdrop_style: TypeBackdropStyle::Card,
            dominant_reveal: TypeRevealKind::Words,
            text_share: 0.25,
            hold_median_s: 1.8,
        },
        sound: SoundDna {
            bpm: 96.0,
            beat_lock_ratio: 0.42,
            beat_phase_ms: 0.0,
            jl_lead_ms: 0.0,
            jl_trail_ms: 340.0,
            dropout_before_drop: 0.0,
            integrated_lufs: -16.0,
            dynamic_range_lu: 9.0,
            accents: vec![AccentDna {
                offset_from_cut_s: 0.0,
                dur_s: 0.35,
                rel_db: -6.0,
                label: "crisp tactile foley click".to_string(),
                clap_vec: pool.foley_vec.clone(),
            }],
        },
        ..RefDna::default()
    };
    ref_a.refresh_style_vec();
    kino_store::dna_cache::save_ref_dna(tmp.path(), &ref_a).expect("save ref A");

    // Ref B: Nocturnal Kinetic Halation Montage (fast front-loaded drops, deep cool shadows
    // with warm halation, condensed heavy display geometry, whip-pan/flash transitions, J-cuts,
    // sub-impact SFX).
    let mut ref_b = RefDna {
        version: REF_DNA_VERSION,
        ref_id: "yt:ref-nocturnal-kinetic-b".to_string(),
        source_size: 5_000_000,
        source_mtime: 1_750_000_002,
        duration_s: 16.0,
        fps: 30.0,
        arc: vec![
            ActDna {
                role: ActRole::Drop,
                start_frac: 0.0,
                end_frac: 0.46,
                cuts_per_10s: 13.5,
                shot_len_p10: 0.42,
                shot_len_p50: 0.72,
                shot_len_p90: 1.05,
                motion_energy: 0.92,
                graphic_ratio: 0.35,
                loudness_lufs: -9.5,
            },
            ActDna {
                role: ActRole::Breath,
                start_frac: 0.46,
                end_frac: 0.72,
                cuts_per_10s: 3.2,
                shot_len_p10: 1.7,
                shot_len_p50: 2.6,
                shot_len_p90: 3.4,
                motion_energy: 0.28,
                graphic_ratio: 0.15,
                loudness_lufs: -15.0,
            },
            ActDna {
                role: ActRole::Climax,
                start_frac: 0.72,
                end_frac: 1.0,
                cuts_per_10s: 14.0,
                shot_len_p10: 0.40,
                shot_len_p50: 0.68,
                shot_len_p90: 1.0,
                motion_energy: 0.96,
                graphic_ratio: 0.42,
                loudness_lufs: -8.5,
            },
        ],
        shots: vec![
            ShotDna {
                start_s: 0.0,
                dur_s: 0.8,
                scale: ShotScale::Cu,
                camera: CameraCurveDna {
                    kind: CameraMoveKind::Whip,
                    ..CameraCurveDna::default()
                },
                ..ShotDna::default()
            },
            ShotDna {
                start_s: 0.8,
                dur_s: 0.7,
                scale: ShotScale::Ecu,
                camera: CameraCurveDna {
                    kind: CameraMoveKind::SpeedRamp,
                    ..CameraCurveDna::default()
                },
                ..ShotDna::default()
            },
        ],
        transitions: vec![
            TransitionDna {
                at_s: 0.8,
                kind: TransitionKind::WhipPan,
                dur_s: 0.22,
                ..TransitionDna::default()
            },
            TransitionDna {
                at_s: 1.5,
                kind: TransitionKind::Flash,
                dur_s: 0.24,
                ..TransitionDna::default()
            },
            TransitionDna {
                at_s: 2.3,
                kind: TransitionKind::WhipPan,
                dur_s: 0.22,
                ..TransitionDna::default()
            },
        ],
        grade: GradeDna {
            shadows: OklabBand::new(0.06, -0.020, -0.055),
            midtones: OklabBand::new(0.20, -0.018, -0.045),
            highlights: OklabBand::new(0.68, 0.035, 0.048),
            chroma: 0.18,
            black_lift: 0.01,
            white_rolloff: 0.68,
            split_tone_hue_deg: 215.0,
            contrast_s: 0.86,
            softness: 0.08,
            halation: 0.56,
            grain: 0.34,
            polarity: GradePolarity::Dark,
            per_act: vec![],
        },
        typography: TypeDna {
            weight: 0.22,
            width: 0.46,
            slant: 0.0,
            corners: 0.82,
            contrast: 0.10,
            rough: 0.04,
            dots: 0.01,
            display_height_frac: 0.10,
            caption_height_frac: 0.045,
            lowercase_share: 0.0,
            anchor_zone: TypeAnchorZone::Center,
            backdrop_style: TypeBackdropStyle::Scrim,
            dominant_reveal: TypeRevealKind::Letters,
            text_share: 0.35,
            hold_median_s: 1.4,
        },
        sound: SoundDna {
            bpm: 138.0,
            beat_lock_ratio: 0.92,
            beat_phase_ms: -15.0,
            jl_lead_ms: 280.0,
            jl_trail_ms: 0.0,
            dropout_before_drop: 0.45,
            integrated_lufs: -9.5,
            dynamic_range_lu: 5.0,
            accents: vec![AccentDna {
                offset_from_cut_s: -0.02,
                dur_s: 0.72,
                rel_db: -2.0,
                label: "deep sub impact riser".to_string(),
                clap_vec: pool.impact_vec.clone(),
            }],
        },
        ..RefDna::default()
    };
    ref_b.refresh_style_vec();
    kino_store::dna_cache::save_ref_dna(tmp.path(), &ref_b).expect("save ref B");

    // Drive BOTH edits through the exact real kino-agent tool path on identical SaaS B-roll.
    let run_dna_transfer = |name: &str, ref_id: &str, seed: u64| {
        let svc = &svc;
        let caller = &caller;
        let store = &store;
        let name = name.to_string();
        let ref_id = ref_id.to_string();
        async move {
            let created = svc
                .call(
                    ToolVerb::Project,
                    json!({ "action": "create", "name": name }),
                    caller.clone(),
                )
                .await
                .expect("create project");
            assert!(created.ok, "create failed: {}", created.text);
            let pid = created.data["project"].as_str().expect("pid").to_string();

            let r1 = svc
                .call(
                    ToolVerb::Edit,
                    json!({
                        "project": pid,
                        "ops": [{
                            "op": "compose",
                            "from": "dna",
                            "ref": ref_id,
                            "footage": ["workspace.mp4", "dashboard.mp4", "founder.mp4", "detail.mp4"],
                            "music": "bed.wav",
                            "duration": 16.0,
                            "seed": seed,
                            "title": "Ship with confidence",
                            "end": "Start free today"
                        }]
                    }),
                    caller.clone(),
                )
                .await
                .expect("compose from dna");
            assert!(r1.ok, "compose failed: {}", r1.text);

            let r2 = svc
                .call(
                    ToolVerb::Edit,
                    json!({
                        "project": pid,
                        "ops": [{ "op": "color_match", "to": "dna", "optics": true }]
                    }),
                    caller.clone(),
                )
                .await
                .expect("color_match to dna");
            assert!(r2.ok, "color_match failed: {}", r2.text);

            let r3 = svc
                .call(
                    ToolVerb::Edit,
                    json!({
                        "project": pid,
                        "ops": [{ "op": "set_font", "from": "dna" }]
                    }),
                    caller.clone(),
                )
                .await
                .expect("set_font from dna");
            assert!(r3.ok, "set_font failed: {}", r3.text);

            let r4 = svc
                .call(
                    ToolVerb::Edit,
                    json!({
                        "project": pid,
                        "ops": [{ "op": "place_sounds", "from": "dna" }]
                    }),
                    caller.clone(),
                )
                .await
                .expect("place_sounds from dna");
            assert!(r4.ok, "place_sounds failed: {}", r4.text);

            // Real first-pass quality check (zero retry loops).
            let chk = svc
                .call(
                    ToolVerb::Check,
                    json!({ "project": pid, "pixels": false }),
                    caller.clone(),
                )
                .await
                .expect("check");
            let errors = hard_error_findings(&chk.data);

            let doc = store
                .get_project_readonly(&pid)
                .await
                .expect("load project")
                .expect("exists")
                .document;
            (pid, doc, errors)
        }
    };

    let (_pid_a, doc_a, errors_a) = run_dna_transfer(
        "SaaS Transfer Ref A (Daylight Swiss)",
        "yt:ref-daylight-swiss-a",
        101,
    )
    .await;
    let (_pid_b, doc_b, errors_b) = run_dna_transfer(
        "SaaS Transfer Ref B (Nocturnal Kinetic)",
        "yt:ref-nocturnal-kinetic-b",
        202,
    )
    .await;

    let scene_a = &doc_a.scenes[0];
    let scene_b = &doc_b.scenes[0];

    // 1. Pacing curve correlation < 0.50 and shot-length CV >= 0.45.
    let slots_a: Vec<CompiledShotSlot> =
        serde_json::from_value(scene_a.footage.as_ref().unwrap()["slots"].clone()).unwrap();
    let slots_b: Vec<CompiledShotSlot> =
        serde_json::from_value(scene_b.footage.as_ref().unwrap()["slots"].clone()).unwrap();
    let cv_a = scene_a.footage.as_ref().unwrap()["pacingCv"]
        .as_f64()
        .unwrap();
    let cv_b = scene_b.footage.as_ref().unwrap()["pacingCv"]
        .as_f64()
        .unwrap();
    let pacing_corr = pearson_correlation(
        &pacing_curve_from_slots(&slots_a, 16.0, 32),
        &pacing_curve_from_slots(&slots_b, 16.0, 32),
    );
    assert!(
        cv_a >= 0.45 && cv_b >= 0.45,
        "shot-length CVs below 0.45: A={cv_a:.3}, B={cv_b:.3}"
    );
    assert!(
        pacing_corr < 0.50,
        "pacing curve correlation must be < 0.50, got {pacing_corr:.3}"
    );

    // 2. Render 3 real Metal GPU keyframes (opening, hero beat, ending) from BOTH edits!
    let stage_media = StageMedia::new(svc.media());
    let mut comp = GpuCompositor::new().expect("init Metal GPU compositor");
    let kf_times = [0.65_f64, 7.2_f64, 14.8_f64];
    let render_opts = RenderFrameOptions {
        width: Some(640),
        height: Some(360),
        include_finish: true,
        no_grain: false,
        ..RenderFrameOptions::default()
    };

    stage_media.prepare(&mut comp, &doc_a);
    let mut frames_a: Vec<Vec<u8>> = Vec::with_capacity(3);
    for &t in &kf_times {
        frames_a.push(
            comp.render_frame_rgba(&doc_a, &scene_a.id, t, &render_opts, Some(&stage_media))
                .expect("render Ref A keyframe"),
        );
    }

    stage_media.prepare(&mut comp, &doc_b);
    let mut frames_b: Vec<Vec<u8>> = Vec::with_capacity(3);
    for &t in &kf_times {
        frames_b.push(
            comp.render_frame_rgba(&doc_b, &scene_b.id, t, &render_opts, Some(&stage_media))
                .expect("render Ref B keyframe"),
        );
    }

    // Measure real rendered pixel luminance across the 3 keyframes of Ref A vs Ref B!
    let luma_a: f64 =
        frames_a.iter().map(|f| mean_luminance(f)).sum::<f64>() / frames_a.len() as f64;
    let luma_b: f64 =
        frames_b.iter().map(|f| mean_luminance(f)).sum::<f64>() / frames_b.len() as f64;
    let luma_diff = (luma_a - luma_b).abs();

    // Save 2x3 dna-transfer-ab.png (1920x720) before assertions so visual evidence is always captured.
    let mut sheet = RgbaImage::new(640 * 3, 360 * 2);
    for (col, rgba) in frames_a.iter().enumerate() {
        let tile = rgba_to_image(rgba.clone(), 640, 360);
        imageops::replace(&mut sheet, &tile, (col * 640) as i64, 0);
    }
    for (col, rgba) in frames_b.iter().enumerate() {
        let tile = rgba_to_image(rgba.clone(), 640, 360);
        imageops::replace(&mut sheet, &tile, (col * 640) as i64, 360);
    }
    let saved_b = save_contact_sheet("dna-transfer-ab.png", &sheet);

    let pol_a = scene_a.footage.as_ref().unwrap()["worldPolarity"]
        .as_str()
        .unwrap();
    let pol_b = scene_b.footage.as_ref().unwrap()["worldPolarity"]
        .as_str()
        .unwrap();
    assert_ne!(
        pol_a, pol_b,
        "expected distinct GradePolarity: A={pol_a}, B={pol_b}"
    );
    assert_eq!(scene_a.color_space, ColorSpace::LinearHdr);
    assert_eq!(scene_b.color_space, ColorSpace::LinearHdr);

    // 3. Distinct open-foundry font families (neither Inter/Montserrat/Anton).
    let banned = ["inter", "montserrat", "anton"];
    let font_a = scene_a
        .layers
        .iter()
        .find(|l| l.layer_type == LayerType::Text)
        .expect("text A")
        .font_family
        .clone();
    let font_b = scene_b
        .layers
        .iter()
        .find(|l| l.layer_type == LayerType::Text)
        .expect("text B")
        .font_family
        .clone();
    assert_ne!(
        font_a, font_b,
        "expected distinct fonts: A={font_a}, B={font_b}"
    );
    assert!(
        !banned.contains(&font_a.to_ascii_lowercase().as_str())
            && !banned.contains(&font_b.to_ascii_lowercase().as_str()),
        "banned default font used: A={font_a}, B={font_b}"
    );
    assert!(
        foundry_names.contains(&font_a.to_ascii_lowercase())
            && foundry_names.contains(&font_b.to_ascii_lowercase()),
        "fonts must be from open foundry: A={font_a}, B={font_b}"
    );

    // 4. Distinct optical transition distributions & J/L-cut offsets.
    let optical_count = |slots: &[CompiledShotSlot]| {
        slots
            .iter()
            .filter(|s| {
                matches!(
                    s.optical_transition.as_deref(),
                    Some("whip-pan" | "whip-zoom" | "film-burn")
                )
            })
            .count()
    };
    let opt_a = optical_count(&slots_a);
    let opt_b = optical_count(&slots_b);
    let max_trail_a = scene_a
        .layers
        .iter()
        .map(|l| l.audio_trail_s)
        .fold(0.0_f64, f64::max);
    let max_lead_b = scene_b
        .layers
        .iter()
        .map(|l| l.audio_lead_s)
        .fold(0.0_f64, f64::max);
    assert!(
        opt_b > opt_a,
        "expected kinetic optical transitions B ({opt_b}) > A ({opt_a})"
    );
    assert!(
        max_trail_a > 0.05,
        "expected L-cut audioTrail on Ref A, got {max_trail_a}"
    );
    assert!(
        max_lead_b > 0.05,
        "expected J-cut audioLead on Ref B, got {max_lead_b}"
    );

    // 5. Distinct non-game CLAP-matched SFX (zero Kenney game-pack leaks).
    let sfx_srcs = |scene: &Scene| -> HashSet<String> {
        scene
            .layers
            .iter()
            .filter(|l| l.layer_type == LayerType::Audio && l.id.starts_with("sfx-dna-"))
            .map(|l| l.src.clone())
            .collect()
    };
    let sfx_a = sfx_srcs(scene_a);
    let sfx_b = sfx_srcs(scene_b);
    assert!(!sfx_a.is_empty() && !sfx_b.is_empty());
    assert_ne!(
        sfx_a, sfx_b,
        "expected distinct CLAP-matched SFX: A={sfx_a:?}, B={sfx_b:?}"
    );
    for src in sfx_a.iter().chain(sfx_b.iter()) {
        assert!(
            !src.contains("333333333399")
                && !is_game_pack_sfx_source(src)
                && !src.to_ascii_lowercase().contains("kenney")
                && !src.to_ascii_lowercase().contains("laser"),
            "game-pack SFX leaked: {src}"
        );
    }

    println!("\n=== HYPOTHESIS B: DNA TRANSFER ON IDENTICAL SAAS B-ROLL ===");
    println!("  Pacing correlation     : {pacing_corr:.3} (threshold < 0.50)");
    println!("  Shot-length CV         : Ref A={cv_a:.3}, Ref B={cv_b:.3} (threshold >= 0.45)");
    println!("  Grade polarity         : Ref A={pol_a}, Ref B={pol_b}");
    println!(
        "  Rendered mean luma     : Ref A={luma_a:.3}, Ref B={luma_b:.3}, delta={luma_diff:.3} (threshold > 0.25)"
    );
    println!("  Open-foundry fonts     : Ref A={font_a}, Ref B={font_b}");
    println!("  Optical transitions    : Ref A={opt_a}, Ref B={opt_b}");
    println!(
        "  J/L-cut offsets        : Ref A audioTrail={max_trail_a:.2}s, Ref B audioLead={max_lead_b:.2}s"
    );
    println!("  CLAP SFX pools         : Ref A={sfx_a:?}, Ref B={sfx_b:?}");
    println!(
        "  First-pass hard errors : Ref A={}, Ref B={}",
        errors_a.len(),
        errors_b.len()
    );
    if let Some(p) = saved_b {
        println!("  Contact sheet PNG      : {}", p.display());
    }

    assert!(
        luma_diff > 0.25,
        "rendered pixel mean luminance difference must exceed 0.25 (Ref A={luma_a:.3}, Ref B={luma_b:.3}, diff={luma_diff:.3})"
    );
    assert!(
        errors_a.is_empty() && errors_b.is_empty(),
        "Hypothesis B had hard Severity::Error defects on first pass: A={errors_a:#?}, B={errors_b:#?}"
    );
}

// =========================================================================
// HYPOTHESIS C: 10 Consecutive SaaS Startup Trailers Diversity & First-Try-Right
// =========================================================================

/// A sweep over ten films, minutes long: `cargo test -p kino-agent --test hypothesis_proof -- --ignored`.
#[tokio::test]
#[ignore = "a sweep, run by hand"]
async fn hypothesis_c_ten_consecutive_saas_trailers_diversity_and_first_try_right() {
    let tmp = TempDataDir::new("hyp-c");
    let (store, svc) = open_offline_service(tmp.path());
    let caller = CallerContext::for_channel("hypothesis-proof");
    let _pool = seed_real_synthetic_saas_pool(&svc).await;
    let foundry_names = load_foundry_family_set(&repo_root());
    let banned = ["inter", "montserrat", "anton"];

    let startups = [
        (
            "PulseDB",
            "Make a 16s launch trailer for our instant serverless Postgres engine",
        ),
        (
            "Looma",
            "Launch video for our live multiplayer design review canvas",
        ),
        (
            "Kestrel",
            "Product teaser for zero-config developer docs with instant search",
        ),
        (
            "Vellum",
            "Trailer for clean editorial contract workflows for legal teams",
        ),
        (
            "Tarmac",
            "Launch cut for automated release trains and CI deployment pipelines",
        ),
        (
            "Halcyon",
            "Product film for calm incident response and on-call scheduling",
        ),
        (
            "Cinder",
            "Teaser video for high-throughput build caching across monorepos",
        ),
        (
            "AetherGrid",
            "Launch trailer for real-time edge compute routing and telemetry",
        ),
        (
            "Bristle",
            "Product cut for visual regression testing on component libraries",
        ),
        (
            "Driftwood",
            "Launch teaser for long-term cold storage and instant log replay",
        ),
    ];

    let stage_media = StageMedia::new(svc.media());
    let mut comp = GpuCompositor::new().expect("init Metal GPU compositor");
    let hero_opts = RenderFrameOptions {
        width: Some(480),
        height: Some(270),
        include_finish: true,
        no_grain: false,
        ..RenderFrameOptions::default()
    };

    let mut display_fonts: HashSet<String> = HashSet::new();
    let mut opening_counts: HashMap<String, usize> = HashMap::new();
    let mut ending_counts: HashMap<String, usize> = HashMap::new();
    let mut rhythm_curves: Vec<Vec<f64>> = Vec::new();
    let mut hero_vecs: Vec<Vec<f64>> = Vec::new();
    let mut hero_lumas: Vec<f64> = Vec::new();
    let mut non_dark_metadata_count = 0usize;
    let mut non_dark_pixel_count = 0usize;
    let mut total_hard_errors = 0usize;
    let mut first_pass_error_details: Vec<String> = Vec::new();
    let mut max_tool_calls = 0usize;
    let mut max_cheat_sheet_tokens = 0usize;
    let mut first_five_tiles: Vec<Vec<Vec<u8>>> = Vec::new();
    let mut summary_rows: Vec<String> = Vec::new();

    for (idx, (name, ask)) in startups.iter().enumerate() {
        let mut tool_calls = 0usize;

        // 1. project create
        let created = svc
            .call(
                ToolVerb::Project,
                json!({ "action": "create", "name": name }),
                caller.clone(),
            )
            .await
            .expect("project create");
        tool_calls += 1;
        assert!(created.ok, "{name} create failed: {}", created.text);
        let pid = created.data["project"].as_str().expect("pid").to_string();

        // 2. notes brief -> verify compact Pre-Action Cheat Sheet (< 600 tokens).
        let brief = svc
            .call(
                ToolVerb::Notes,
                json!({ "action": "brief", "project": pid, "ask": ask }),
                caller.clone(),
            )
            .await
            .expect("notes brief");
        tool_calls += 1;
        assert!(brief.ok, "{name} brief failed: {}", brief.text);
        let approx_tokens = brief.text.len().div_ceil(4);
        max_cheat_sheet_tokens = max_cheat_sheet_tokens.max(approx_tokens);
        assert!(
            brief.text.contains("creative cheat sheet"),
            "{name}: notes brief missing Pre-Action Cheat Sheet: {}",
            brief.text
        );
        assert!(
            approx_tokens < 600,
            "{name}: Pre-Action Cheat Sheet exceeded 600 tokens (~{approx_tokens})"
        );

        // 3. notes try auto:true -> verify 3 contrasting executable sketches.
        let tries = svc
            .call(
                ToolVerb::Notes,
                json!({ "action": "try", "project": pid, "auto": true }),
                caller.clone(),
            )
            .await
            .expect("notes try auto");
        tool_calls += 1;
        assert!(tries.ok, "{name} notes try auto failed: {}", tries.text);
        let sketch_opts = tries.data["round"]["options"]
            .as_array()
            .expect("sketch options");
        assert_eq!(
            sketch_opts.len(),
            3,
            "{name}: expected 3 executable sketches"
        );
        let mut sketch_fonts = HashSet::new();
        let mut sketch_pols = HashSet::new();
        for (si, opt) in sketch_opts.iter().enumerate() {
            let ops = opt["ops"].as_array().expect("sketch ops");
            assert!(!ops.is_empty(), "{name} sketch {si} missing executable ops");
            sketch_fonts.insert(opt["fonts"]["display"].as_str().unwrap_or("").to_string());
            sketch_pols.insert(opt["polarity"].as_str().unwrap_or("").to_string());
        }
        assert_eq!(
            sketch_fonts.len(),
            3,
            "{name}: 3 sketches must use 3 distinct display fonts"
        );
        assert!(
            sketch_pols.len() >= 2,
            "{name}: 3 sketches must span >= 2 polarities"
        );

        // 4. The storyboard comes before the cut: save it, ask, and the person says yes in kino
        // (their yes is not a tool call of the agent).
        let boarded = json!({ "project": pid, "ops": saas_board::storyboard_ops(name) });
        let boarded = svc.call(ToolVerb::Edit, boarded, caller.clone()).await;
        let boarded = boarded.expect("board");
        assert!(boarded.ok, "{name} board failed: {}", boarded.text);
        let ask = json!({ "action": "checkpoint", "project": pid, "id": "board" });
        let asked = svc.call(ToolVerb::Notes, ask, caller.clone()).await;
        let asked = asked.expect("checkpoint");
        assert!(asked.ok, "{name} checkpoint failed: {}", asked.text);
        tool_calls += 2;
        let person = CallerContext::for_channel("desktop");
        let yes = json!({ "action": "approve", "project": pid, "id": "C1" });
        let yes = svc.call(ToolVerb::Notes, yes, person).await;
        let yes = yes.expect("the person's yes");
        assert!(yes.ok, "{name} approval failed: {}", yes.text);

        // 5. compose (using shared synthetic B-roll + shared HouseMemory repulsion).
        let composed = svc
            .call(
                ToolVerb::Edit,
                json!({
                    "project": pid,
                    "ops": [{
                        "op": "compose",
                        "footage": ["workspace.mp4", "dashboard.mp4", "founder.mp4", "detail.mp4"],
                        "music": "bed.wav",
                        "duration": 16.0,
                        "title": name
                    }]
                }),
                caller.clone(),
            )
            .await
            .expect("compose");
        tool_calls += 1;
        assert!(composed.ok, "{name} compose failed: {}", composed.text);

        // 6. check -> verify 0 hard Severity::Error defects on very first build (0 retry loops!).
        let checked = svc
            .call(
                ToolVerb::Check,
                json!({ "project": pid, "pixels": false }),
                caller.clone(),
            )
            .await
            .expect("check");
        tool_calls += 1;
        let hard_errs = hard_error_findings(&checked.data);
        max_tool_calls = max_tool_calls.max(tool_calls);

        let entry = store
            .get_project_readonly(&pid)
            .await
            .expect("load project")
            .expect("exists");
        let doc = &entry.document;
        let scene = &doc.scenes[0];
        assert_eq!(scene.color_space, ColorSpace::LinearHdr);

        // Also run direct kino-quality check_scene with loaded fonts for strict Error check.
        let mut reg = FontRegistry::with_bundled();
        stage_media.register_fonts(&mut reg, doc);
        let direct_report = check_scene(
            doc,
            scene,
            &CheckOptions::default(),
            &CheckContext {
                output_fps: 30.0,
                real_edit: true,
                fonts: Some(&reg),
                ..CheckContext::default()
            },
        )
        .expect("direct check_scene");
        let direct_errors: Vec<_> = direct_report
            .findings
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .collect();
        if !hard_errs.is_empty() || !direct_errors.is_empty() {
            total_hard_errors += hard_errs.len().max(direct_errors.len());
            first_pass_error_details.push(format!(
                "{name} (font={}): tool_errors={hard_errs:?}, direct_errors={:?}",
                scene
                    .layers
                    .iter()
                    .find(|l| l.layer_type == LayerType::Text)
                    .map(|l| l.font_family.as_str())
                    .unwrap_or("?"),
                direct_errors
                    .iter()
                    .map(|e| format!("{}: {}", e.rule, e.message))
                    .collect::<Vec<_>>()
            ));
        }

        let footage = scene.footage.as_ref().expect("scene.footage metadata");
        let cv = footage["pacingCv"].as_f64().expect("pacingCv");
        assert!(cv >= 0.45, "{name}: shot-length CV {cv:.3} < 0.45");
        let slots: Vec<CompiledShotSlot> =
            serde_json::from_value(footage["slots"].clone()).expect("slots");
        rhythm_curves.push(pacing_curve_from_slots(&slots, 16.0, 32));

        let pol = footage["worldPolarity"].as_str().expect("worldPolarity");
        if pol != "dark" {
            non_dark_metadata_count += 1;
        }
        let opening = footage["openingDevice"].as_str().expect("openingDevice");
        let ending = footage["endingDevice"].as_str().expect("endingDevice");
        let grammar_id = footage["grammarId"].as_str().unwrap_or("");
        *opening_counts.entry(opening.to_string()).or_insert(0) += 1;
        *ending_counts.entry(ending.to_string()).or_insert(0) += 1;

        let disp_font = scene
            .layers
            .iter()
            .find(|l| l.layer_type == LayerType::Text)
            .expect("text layer")
            .font_family
            .clone();
        let body_font = footage["bodyFamily"].as_str().unwrap_or("Absans");
        assert!(
            !banned.contains(&disp_font.to_ascii_lowercase().as_str()),
            "{name}: banned default font used: {disp_font}"
        );
        assert!(
            foundry_names.contains(&disp_font.to_ascii_lowercase()),
            "{name}: display font {disp_font} not in assets/foundry-fonts.json"
        );
        display_fonts.insert(disp_font.clone());

        // Render real Metal GPU frames (3 keyframes for first 5 trailers, hero frame for all 10).
        stage_media.prepare(&mut comp, doc);
        let kf_times = [0.65_f64, 7.2_f64, 14.8_f64];
        let mut trailer_frames = Vec::new();
        for (ki, &t) in kf_times.iter().enumerate() {
            if idx < 5 || ki == 0 {
                let rgba = comp
                    .render_frame_rgba(doc, &scene.id, t, &hero_opts, Some(&stage_media))
                    .expect("render trailer Metal GPU frame");
                trailer_frames.push(rgba);
            }
        }
        let hero_rgba = &trailer_frames[0];
        let hero_luma = mean_luminance(hero_rgba);
        let hero_chroma = mean_chroma(hero_rgba);
        hero_lumas.push(hero_luma);
        // Visibly non-dark in rendered pixels: either a bright light/paper world (luma >= 0.42)
        // or a vivid chromatic world (e.g. emerald green / terracotta, luma >= 0.25 & chroma >= 0.18).
        if hero_luma >= 0.42 || (hero_luma >= 0.25 && hero_chroma >= 0.18) {
            non_dark_pixel_count += 1;
        }
        hero_vecs.push(frame_perceptual_grid_vec(hero_rgba, 480, 270));
        if idx < 5 {
            first_five_tiles.push(trailer_frames);
        }

        // Persist this shipped trailer's 6-axis fingerprint into shared HouseMemory for the next brief.
        let state = svc.agent_state().read(&pid).await.expect("read state");
        let dna: DirectionDna = serde_json::from_value(
            state
                .extra
                .get("directionDna")
                .cloned()
                .expect("directionDna"),
        )
        .expect("parse directionDna");
        let house_rec = build_house_record_from_scene(
            doc, scene, &dna, grammar_id, opening, ending, &disp_font, body_font,
        );
        svc.house().record(house_rec).expect("record HouseMemory");

        summary_rows.push(format!(
            "  {:2}. {:10} | grammar={:22} | pol={:9} | luma={:.3} | chroma={:.3} | font={:20} | cv={:.2} | calls={}",
            idx + 1,
            name,
            grammar_id,
            pol,
            hero_luma,
            hero_chroma,
            disp_font,
            cv,
            tool_calls
        ));
    }

    // Save 5x3 five-saas-trailers.png (1440x1350) when KINO_HYPOTHESIS_OUT_DIR is set.
    let mut five_sheet = RgbaImage::new(480 * 3, 270 * 5);
    for (row, tiles) in first_five_tiles.into_iter().enumerate() {
        for (col, rgba) in tiles.into_iter().enumerate() {
            let tile = rgba_to_image(rgba, 480, 270);
            imageops::replace(
                &mut five_sheet,
                &tile,
                (col * 480) as i64,
                (row * 270) as i64,
            );
        }
    }
    let saved_c = save_contact_sheet("five-saas-trailers.png", &five_sheet);

    // Pairwise rendered-frame visual similarity (45 pairs across 10 trailers).
    let mut vis_sims: Vec<f64> = Vec::with_capacity(45);
    for i in 0..hero_vecs.len() {
        for j in (i + 1)..hero_vecs.len() {
            vis_sims.push(cosine_sim(&hero_vecs[i], &hero_vecs[j]));
        }
    }
    vis_sims.sort_by(f64::total_cmp);
    let median_vis_sim = vis_sims[vis_sims.len() / 2];
    let max_vis_sim = *vis_sims.last().unwrap_or(&0.0);
    let min_vis_sim = *vis_sims.first().unwrap_or(&0.0);

    // Pairwise rhythm-curve correlation (45 pairs across 10 trailers).
    let mut rhythm_corrs: Vec<f64> = Vec::with_capacity(45);
    for i in 0..rhythm_curves.len() {
        for j in (i + 1)..rhythm_curves.len() {
            rhythm_corrs.push(pearson_correlation(&rhythm_curves[i], &rhythm_curves[j]));
        }
    }
    rhythm_corrs.sort_by(f64::total_cmp);
    let median_rhythm_corr = rhythm_corrs[rhythm_corrs.len() / 2];

    let max_open = opening_counts.values().copied().max().unwrap_or(0);
    let max_end = ending_counts.values().copied().max().unwrap_or(0);
    let max_open_share = max_open as f64 / startups.len() as f64;
    let max_end_share = max_end as f64 / startups.len() as f64;
    let non_dark_meta_share = non_dark_metadata_count as f64 / startups.len() as f64;
    let non_dark_px_share = non_dark_pixel_count as f64 / startups.len() as f64;

    println!("\n=== HYPOTHESIS C: 10 CONSECUTIVE SAAS STARTUP TRAILERS ===");
    for row in &summary_rows {
        println!("{row}");
    }
    println!(
        "  Distinct display fonts : {} / 10 (threshold >= 7)",
        display_fonts.len()
    );
    println!(
        "  Non-dark worlds        : metadata={non_dark_metadata_count}/10 ({:.0}%), rendered_pixels={non_dark_pixel_count}/10 ({:.0}%) (threshold >= 35% / >= 4)",
        non_dark_meta_share * 100.0,
        non_dark_px_share * 100.0
    );
    println!(
        "  Opening/Ending repeat  : open_max={:.0}% ({opening_counts:?}), end_max={:.0}% ({ending_counts:?}) (threshold <= 20%)",
        max_open_share * 100.0,
        max_end_share * 100.0
    );
    println!(
        "  Visual grid cosine sim : min={min_vis_sim:.3}, median={median_vis_sim:.3}, max={max_vis_sim:.3} (threshold median < 0.80)"
    );
    println!("  Rhythm curve corr (med): {median_rhythm_corr:.3} (threshold < 0.60)");
    println!(
        "  First-pass hard errors : {total_hard_errors} across all 10 trailers (threshold == 0)"
    );
    println!("  Max tool calls/trailer : {max_tool_calls} (threshold <= 8)");
    println!("  Max cheat sheet tokens : ~{max_cheat_sheet_tokens} (threshold < 600)");
    if let Some(p) = saved_c {
        println!("  Contact sheet PNG      : {}", p.display());
    }

    assert!(
        display_fonts.len() >= 7,
        "expected >= 7 distinct display font families, got {} ({display_fonts:?})",
        display_fonts.len()
    );
    assert!(
        non_dark_metadata_count >= 4 && non_dark_pixel_count >= 4,
        "expected >= 4 visibly non-dark worlds (meta={non_dark_metadata_count}/10, pixels={non_dark_pixel_count}/10, lumas={hero_lumas:?})"
    );
    assert!(
        max_open_share <= 0.20,
        "opening-device max repeat share {:.0}% > 20%: {opening_counts:?}",
        max_open_share * 100.0
    );
    assert!(
        max_end_share <= 0.20,
        "ending-device max repeat share {:.0}% > 20%: {ending_counts:?}",
        max_end_share * 100.0
    );
    assert!(
        median_vis_sim < 0.80,
        "median pairwise rendered-frame visual similarity {median_vis_sim:.3} >= 0.80 (max={max_vis_sim:.3})"
    );
    assert!(
        median_rhythm_corr < 0.60,
        "median pairwise rhythm-curve correlation {median_rhythm_corr:.3} >= 0.60"
    );
    assert_eq!(
        total_hard_errors,
        0,
        "expected 0 hard Severity::Error defects across all 10 trailers:\n{}",
        first_pass_error_details.join("\n")
    );
    assert!(
        max_tool_calls <= 8,
        "tool calls per trailer exceeded 8: {max_tool_calls}"
    );
}

// =========================================================================
// HYPOTHESIS D: PHASE 5 END-TO-END CINEMA ENGINE PROOF
// (3D Camera Parallax + DOF, Spring Physics, Variable Type + Arc Text-on-Path,
//  3D Materials, Procedural WGSL Backdrops, Monocular Depth Cut, Local Optical
//  Flow Slow-Mo, and Stem-Aware 48 kHz Audio Mix, all via real AgentService!)
// =========================================================================

fn luma_at(buf: &[u8], w: u32, x: u32, y: u32) -> f64 {
    let idx = ((y * w + x) * 4) as usize;
    0.2126 * f64::from(buf[idx])
        + 0.7152 * f64::from(buf[idx + 1])
        + 0.0722 * f64::from(buf[idx + 2])
}

fn mask_centroid_x(buf: &[u8], w: u32, h: u32, pred: impl Fn([u8; 4]) -> bool) -> (f64, f64) {
    let mut sum_x = 0.0_f64;
    let mut sum_y = 0.0_f64;
    let mut count = 0usize;
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let px = [buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]];
            if pred(px) {
                sum_x += f64::from(x);
                sum_y += f64::from(y);
                count += 1;
            }
        }
    }
    assert!(count > 40, "expected visible target pixels, found {count}");
    (sum_x / count as f64, sum_y / count as f64)
}

fn horizontal_edge_peak_gradient(
    buf: &[u8],
    w: u32,
    y: u32,
    x_lo: u32,
    x_hi: u32,
    ch: usize,
) -> f64 {
    let mut max_g = 0.0_f64;
    for x in x_lo.max(1)..x_hi.min(w - 1) {
        let a = f64::from(buf[((y * w + (x - 1)) * 4) as usize + ch]);
        let b = f64::from(buf[((y * w + (x + 1)) * 4) as usize + ch]);
        max_g = max_g.max((b - a).abs() * 0.5);
    }
    max_g
}

fn synth_depth_subject_png(path: &Path, w: u32, h: u32) {
    let mut img = RgbaImage::new(w, h);
    let cx = w as f32 * 0.50;
    let body_top = h as f32 * 0.34;
    let head_cy = h as f32 * 0.27;
    let head_r = h as f32 * 0.145;
    let shoulder_rx = w as f32 * 0.145;
    let shoulder_ry = h as f32 * 0.36;

    for y in 0..h {
        for x in 0..w {
            let xf = x as f32;
            let yf = y as f32;
            let dx_h = (xf - cx) / (head_r * 0.92);
            let dy_h = (yf - head_cy) / head_r;
            let in_head = dx_h * dx_h + dy_h * dy_h <= 1.0;

            let dx_b = (xf - cx) / shoulder_rx;
            let dy_b = (yf - (body_top + shoulder_ry * 0.95)) / shoulder_ry;
            let in_torso = yf >= body_top
                && (dx_b * dx_b + dy_b * dy_b <= 1.0
                    || (yf > h as f32 * 0.58 && (xf - cx).abs() <= shoulder_rx * 0.96));

            let in_neck = yf >= head_cy + head_r * 0.55
                && yf <= body_top + 24.0
                && (xf - cx).abs() <= head_r * 0.42;

            let in_subject = in_head || in_torso || in_neck;
            let px = if in_subject {
                // Rich, evenly lit warm terracotta/amber studio silhouette (high color contrast
                // against cool midnight backdrop so monocular depth assigns near [0.05..0.22]
                // uniformly across the entire subject, while keeping natural luma ~130 for clear
                // >100 luma contrast against pure white woven typography).
                let norm_x = ((xf - cx) / shoulder_rx).clamp(-1.0, 1.0);
                let shade = (0.94 - 0.14 * norm_x).clamp(0.78, 1.04);
                let r = (224.0 * shade).clamp(0.0, 240.0) as u8;
                let g = (114.0 * shade).clamp(0.0, 145.0) as u8;
                let b = (68.0 * shade).clamp(0.0, 95.0) as u8;
                image::Rgba([r, g, b, 255])
            } else {
                // Cool dark studio backdrop with subtle radial depth gradient.
                let nx = (xf / w as f32 - 0.5) * 2.0;
                let ny = (yf / h as f32 - 0.5) * 2.0;
                let rad = (nx * nx + ny * ny).sqrt().clamp(0.0, 1.4);
                let glow = (1.0 - rad * 0.55).clamp(0.0, 1.0);
                let r = (10.0 + glow * 10.0) as u8;
                let g = (18.0 + glow * 16.0) as u8;
                let b = (36.0 + glow * 26.0) as u8;
                image::Rgba([r, g, b, 255])
            };
            img.put_pixel(x, y, px);
        }
    }
    img.save(path).expect("save synthetic depth subject PNG");
}

fn synth_optical_flow_mp4(work_dir: &Path, out_mp4: &Path, w: u32, h: u32) {
    let frames_dir = work_dir.join("flow-frames");
    std::fs::create_dir_all(&frames_dir).expect("mkdir flow-frames");

    // 6 razor-sharp frames at 4 fps: crisp glowing vertical prism bar stepping +48 px per frame.
    // Frame 0: bar x in [72..108] (center 90). Frame 1: bar x in [120..156] (center 138).
    // Exact midpoint t=0.5 between frame 0 and frame 1 => true center x = 114!
    let bar_w = 36u32;
    let step_x = 48u32;
    let start_x = 72u32;

    for idx in 0..6u32 {
        let mut img = RgbaImage::new(w, h);
        let bar_x0 = start_x + idx * step_x;
        let bar_x1 = bar_x0 + bar_w;
        for y in 0..h {
            for x in 0..w {
                let px = if x >= bar_x0 && x < bar_x1 && y >= 22 && y < h - 22 {
                    let core = (x >= bar_x0 + 8 && x < bar_x1 - 8) && (y >= 34 && y < h - 34);
                    if core {
                        image::Rgba([248, 252, 255, 255])
                    } else {
                        image::Rgba([56, 210, 250, 255])
                    }
                } else {
                    // Deep studio track backdrop with subtle horizontal scanlines for context.
                    let rail = if y == h / 2 || y == 20 || y == h - 20 {
                        16u8
                    } else {
                        0u8
                    };
                    image::Rgba([14 + rail / 2, 18 + rail / 2, 30 + rail, 255])
                };
                img.put_pixel(x, y, px);
            }
        }
        img.save(frames_dir.join(format!("frame_{idx:02}.png")))
            .expect("save flow frame PNG");
    }

    let ffmpeg = kino_schema::tools::media_tool("ffmpeg");
    let pattern = frames_dir.join("frame_%02d.png");
    let status = Command::new(&ffmpeg)
        .args([
            "-v",
            "error",
            "-y",
            "-framerate",
            "4",
            "-i",
            pattern.to_str().expect("pattern utf8"),
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "8",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(out_mp4)
        .status()
        .expect("run ffmpeg to build flow clip");
    assert!(status.success(), "ffmpeg failed encoding optical flow MP4");
}

fn synth_four_stem_song(sr: u32, dur_s: f64) -> (StereoAudio, Vec<usize>) {
    let n = (sr as f64 * dur_s).round() as usize;
    let mut left = vec![0.0_f32; n];
    let mut right = vec![0.0_f32; n];

    for i in 0..n {
        let t = i as f64 / sr as f64;
        // 80 Hz centered sub-bass
        let bass = 0.24 * (2.0 * PI * 80.0 * t).sin();
        // 2000 Hz centered sustained song vocal
        let vocal = 0.22 * (2.0 * PI * 2000.0 * t).sin();
        // 650 Hz wide-stereo pad (opposite phase L/R -> pure Side stereo image)
        let pad = 0.14 * (2.0 * PI * 650.0 * t).sin();
        left[i] = (bass + vocal + pad) as f32;
        right[i] = (bass + vocal - pad) as f32;
    }

    // Crisp percussive hi-hat/snare bursts every 0.30 s (5 ms exponential broadband noise bursts)
    // High-passed via 1st-order difference so drum energy sits cleanly above 3 kHz.
    let mut hit_indices = Vec::new();
    let mut lcg: u64 = 0xD1B5_4A32_D192_ED03;
    let mut hit_t = 0.25_f64;
    while hit_t < dur_s - 0.1 {
        let center = (hit_t * sr as f64).round() as usize;
        hit_indices.push(center);
        let mut prev_n = 0.0_f64;
        for k in 0..240usize {
            let idx = center + k;
            if idx >= n {
                break;
            }
            lcg = lcg.wrapping_mul(6364136223846793005).wrapping_add(1);
            let white = ((lcg >> 33) as f64 / u32::MAX as f64) * 2.0 - 1.0;
            let hp = 0.5 * (white - prev_n);
            prev_n = white;
            let env = (-((k as f64) / 40.0)).exp();
            let imp = (0.55 * hp * env) as f32;
            left[idx] += imp;
            right[idx] += imp;
        }
        hit_t += 0.30;
    }

    (StereoAudio::new(left, right, sr, sr, 2), hit_indices)
}

fn tone_mag_hz(samples: &[f32], sr: u32, freq_hz: f64) -> f64 {
    let n = samples.len().max(1);
    let mut c = 0.0_f64;
    let mut s = 0.0_f64;
    for (i, &v) in samples.iter().enumerate() {
        let ph = 2.0 * PI * freq_hz * (i as f64 / sr as f64);
        c += f64::from(v) * ph.cos();
        s += f64::from(v) * ph.sin();
    }
    2.0 * (c * c + s * s).sqrt() / n as f64
}

fn high_band_hit_rms(samples: &[f32], hit_indices: &[usize], win_lo: usize, win_hi: usize) -> f64 {
    let mut sum_sq = 0.0_f64;
    let mut count = 0usize;
    for &center in hit_indices {
        if center < win_lo || center >= win_hi {
            continue;
        }
        let lo = center.saturating_sub(16).max(4);
        let hi = (center + 200).min(samples.len().saturating_sub(1));
        for i in lo..hi {
            // 4th-order finite difference isolates sharp broadband drum transients cleanly away
            // from 80 Hz bass, 650 Hz pad, and 2000 Hz vocal sines (the vocal is 47 dB down).
            let hp: f64 = [1.0, -4.0, 6.0, -4.0, 1.0]
                .iter()
                .zip(&samples[i - 4..=i])
                .map(|(weight, sample)| weight * f64::from(*sample))
                .sum();
            sum_sq += hp * hp;
            count += 1;
        }
    }
    (sum_sq / count.max(1) as f64).sqrt()
}

#[tokio::test]
async fn hypothesis_d_phase5_camera_depth_materials_flow_stems() {
    let tmp = TempDataDir::new("hypothesis-d-phase5");
    let (store, svc) = open_offline_service(tmp.path());
    let caller = CallerContext::for_channel("hypothesis-d-agent");

    // Create project through the real AgentService.
    let created = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "create", "name": "Phase 5 Cinema Showcase" }),
            caller.clone(),
        )
        .await
        .expect("project create");
    assert!(created.ok, "project create failed: {:?}", created.text);
    let pid = created.data["project"]
        .as_str()
        .expect("project")
        .to_string();

    // Seed synthetic Phase 5 media assets into svc.media() (image for Depth Cut, 4 fps MP4 for
    // Optical Flow, 4-stem song WAV + voiceover WAV for Stem-Aware Audio Mix).
    let asset_work = tmp.path().join("synth-assets");
    std::fs::create_dir_all(&asset_work).expect("mkdir synth-assets");

    let depth_png_path = asset_work.join("studio-subject.png");
    synth_depth_subject_png(&depth_png_path, 640, 360);
    let imported_depth =
        kino_agent::media_import::import_media_file(svc.media(), &depth_png_path, Some(&pid), None)
            .await
            .expect("import studio-subject.png");
    let depth_src = imported_depth.record.src.clone().expect("depth image src");

    let flow_mp4_path = asset_work.join("flow-bar.mp4");
    synth_optical_flow_mp4(&asset_work, &flow_mp4_path, 560, 184);
    let imported_flow =
        kino_agent::media_import::import_media_file(svc.media(), &flow_mp4_path, Some(&pid), None)
            .await
            .expect("import flow-bar.mp4");
    let flow_src = imported_flow.record.src.clone().expect("flow clip src");

    let sr = OUTPUT_SAMPLE_RATE;
    let song_dur_s = 3.5;
    let (song_audio, song_hits) = synth_four_stem_song(sr, song_dur_s);
    let song_wav_path = asset_work.join("phase5-song.wav");
    write_wav_file(&song_wav_path, &song_audio, WavSampleFormat::Pcm16).expect("write song wav");
    let imported_song =
        kino_agent::media_import::import_media_file(svc.media(), &song_wav_path, Some(&pid), None)
            .await
            .expect("import phase5-song.wav");
    let song_src = imported_song.record.src.clone().expect("song src");

    // Voiceover active on [2.2, 3.2] at 340 Hz (disjoint from 80 Hz bass / 2000 Hz song vocal).
    let vo_audio = synth_stereo_sine(sr, 1.0, 340.0, 340.0, 0.32);
    let vo_wav_path = asset_work.join("phase5-vo.wav");
    write_wav_file(&vo_wav_path, &vo_audio, WavSampleFormat::Pcm16).expect("write vo wav");
    let imported_vo =
        kino_agent::media_import::import_media_file(svc.media(), &vo_wav_path, Some(&pid), None)
            .await
            .expect("import phase5-vo.wav");
    let vo_src = imported_vo.record.src.clone().expect("vo src");

    // -------------------------------------------------------------------------
    // 1. Build ALL Phase 5 scenes through real `AgentService` `edit` ops!
    // -------------------------------------------------------------------------
    let doc0 = store
        .get_project_readonly(&pid)
        .await
        .expect("read doc0")
        .expect("doc0 exists")
        .document;
    let s_cam_id = doc0.scenes[0].id.clone();

    let edit_cam = svc
        .call(
            ToolVerb::Edit,
            json!({
                "project": pid,
                "ops": [
                    {
                        "op": "update_scene",
                        "scene": s_cam_id,
                        "properties": {
                            "name": "3D Camera + Materials",
                            "width": 640,
                            "height": 360,
                            "duration": 4.0,
                            "background": "#070b14"
                        }
                    },
                    {
                        "op": "add_layer",
                        "scene": s_cam_id,
                        "layerType": "camera",
                        "id": "p5-cam",
                        "name": "Main Camera",
                        "properties": {
                            "x": 0,
                            "y": 0,
                            "z": 0,
                            "camera": {
                                "fovDeg": 50,
                                "focalLengthMm": 50,
                                "focusDistance": 0,
                                "apertureFstop": 1.8,
                                "dofStrength": 0.78,
                                "panDeg": 0
                            }
                        }
                    },
                    {
                        "op": "add_animation",
                        "scene": s_cam_id,
                        "layer": "p5-cam",
                        "kind": "custom",
                        "name": "Spring Pan",
                        "start": 0.0,
                        "duration": 1.6,
                        "easing": "spring",
                        "spring": {
                            "stiffness": 180,
                            "damping": 22,
                            "mass": 1.0,
                            "initialVelocity": 0.0
                        },
                        "from": { "x": 0.0 },
                        "to": { "x": 96.0 }
                    },
                    {
                        "op": "add_layer",
                        "scene": s_cam_id,
                        "layerType": "rectangle",
                        "id": "p5-bg",
                        "name": "Procedural Backdrop",
                        "properties": {
                            "x": -700,
                            "y": -420,
                            "z": 500,
                            "width": 2040,
                            "height": 1200,
                            "procedural": {
                                "preset": "liquid-metal",
                                "speed": 1.2,
                                "scale": 1.4,
                                "detail": 0.78,
                                "contrast": 1.32,
                                "seed": 7,
                                "colorA": "#070d1c",
                                "colorB": "#2563eb",
                                "colorC": "#ec4899",
                                "intensity": 1.2
                            }
                        }
                    },
                    {
                        "op": "add_layer",
                        "scene": s_cam_id,
                        "layerType": "rectangle",
                        "id": "p5-far-card",
                        "name": "Far Plane z450",
                        "properties": {
                            "x": 520,
                            "y": 16,
                            "z": 450,
                            "width": 175,
                            "height": 115,
                            "radius": 16,
                            "fill": "#0ea5e9"
                        }
                    },
                    {
                        "op": "add_layer",
                        "scene": s_cam_id,
                        "layerType": "rectangle",
                        "id": "p5-near-card",
                        "name": "Near Plane z0",
                        "properties": {
                            "x": 490,
                            "y": 196,
                            "z": 0,
                            "width": 104,
                            "height": 66,
                            "radius": 10,
                            "fill": "#f97316"
                        }
                    },
                    {
                        "op": "add_layer",
                        "scene": s_cam_id,
                        "layerType": "text",
                        "id": "p5-title",
                        "name": "Chrome Title",
                        "properties": {
                            "text": "CHROME",
                            "fontFamily": "Inter",
                            "fontSize": 76,
                            "fontWeight": 700,
                            "x": 42,
                            "y": 116,
                            "z": 0,
                            "width": 390,
                            "height": 100,
                            "fill": "#e2e8f0",
                            "role": "headline",
                            "material": {
                                "kind": "chrome",
                                "depthPx": 10,
                                "bevelPx": 3,
                                "metallic": 0.95,
                                "roughness": 0.14,
                                "intensity": 1.35
                            }
                        }
                    },
                    {
                        "op": "add_layer",
                        "scene": s_cam_id,
                        "layerType": "text",
                        "id": "p5-sub",
                        "name": "Frame 1 Caption",
                        "properties": {
                            "text": "3D CAMERA + DOF + LIQUID METAL",
                            "fontFamily": "Inter",
                            "fontSize": 16,
                            "fontWeight": 600,
                            "x": 44,
                            "y": 302,
                            "z": 0,
                            "width": 380,
                            "height": 28,
                            "fill": "#f8fafc",
                            "role": "subhead"
                        }
                    }
                ]
            }),
            caller.clone(),
        )
        .await
        .expect("camera scene edit");
    assert!(edit_cam.ok, "camera scene edit failed: {:?}", edit_cam.text);

    // Add Scene 2 (Monocular Depth Cut), Scene 3 (Optical Flow + Chromatic Ribbon + Ink-Bleed),
    // and Scene 4 (Stem-Aware Audio Mix) via real AgentService `edit` ops.
    let edit_more = svc
        .call(
            ToolVerb::Edit,
            json!({
                "project": pid,
                "ops": [
                    {
                        "op": "add_scene",
                        "properties": {
                            "id": "scene-depth",
                            "name": "Monocular Depth Cut",
                            "width": 640,
                            "height": 360,
                            "duration": 4.0,
                            "background": "#0c1222"
                        }
                    },
                    {
                        "op": "add_layer",
                        "scene": "scene-depth",
                        "layerType": "image",
                        "id": "depth-footage",
                        "name": "Studio Subject",
                        "properties": {
                            "src": depth_src,
                            "x": 0,
                            "y": 0,
                            "width": 640,
                            "height": 360
                        }
                    },
                    {
                        "op": "add_layer",
                        "scene": "scene-depth",
                        "layerType": "text",
                        "id": "depth-title",
                        "name": "Woven Depth Title",
                        "properties": {
                            "text": "DEPTH",
                            "fontFamily": "Inter",
                            "fontSize": 136,
                            "fontWeight": 700,
                            "textAlign": "center",
                            "x": 28,
                            "y": 116,
                            "width": 584,
                            "height": 154,
                            "fill": "#f8fafc",
                            "role": "headline",
                            "depthCut": {
                                "zThreshold": 0.48,
                                "feather": 0.06,
                                "invert": false,
                                "mediaLayerId": "depth-footage"
                            }
                        }
                    },
                    {
                        "op": "add_layer",
                        "scene": "scene-depth",
                        "layerType": "text",
                        "id": "depth-sub",
                        "name": "Depth Label",
                        "properties": {
                            "text": "MONOCULAR DEPTH CUT",
                            "fontFamily": "Inter",
                            "fontSize": 16,
                            "fontWeight": 600,
                            "x": 36,
                            "y": 24,
                            "width": 260,
                            "height": 28,
                            "fill": "#e2e8f0",
                            "role": "subhead"
                        }
                    },
                    {
                        "op": "add_scene",
                        "properties": {
                            "id": "scene-flow",
                            "name": "Optical Flow Slow-Mo",
                            "width": 640,
                            "height": 360,
                            "duration": 4.0,
                            "background": "#090d1a"
                        }
                    },
                    {
                        "op": "add_layer",
                        "scene": "scene-flow",
                        "layerType": "rectangle",
                        "id": "flow-bg",
                        "name": "Chromatic Ribbon Backdrop",
                        "properties": {
                            "x": 0,
                            "y": 0,
                            "width": 640,
                            "height": 360,
                            "procedural": {
                                "preset": "chromatic-ribbon",
                                "speed": 1.3,
                                "scale": 1.15,
                                "detail": 0.72,
                                "contrast": 1.25,
                                "seed": 11,
                                "colorA": "#090d1a",
                                "colorB": "#7c3aed",
                                "colorC": "#06b6d4",
                                "intensity": 1.2
                            }
                        }
                    },
                    {
                        "op": "add_layer",
                        "scene": "scene-flow",
                        "layerType": "video",
                        "id": "flow-clip",
                        "name": "Slow-Mo Clip",
                        "properties": {
                            "src": flow_src,
                            "x": 40,
                            "y": 148,
                            "width": 560,
                            "height": 184,
                            "radius": 12,
                            "mediaSpeed": 0.25,
                            "mediaInterpolation": "flow",
                            "mediaSourceDuration": 1.5
                        }
                    },
                    {
                        "op": "add_layer",
                        "scene": "scene-flow",
                        "layerType": "text",
                        "id": "flow-title",
                        "name": "Ink Bleed Title",
                        "properties": {
                            "text": "OPTICAL FLOW",
                            "fontFamily": "Inter",
                            "fontSize": 56,
                            "fontWeight": 700,
                            "x": 40,
                            "y": 32,
                            "width": 560,
                            "height": 74,
                            "fill": "#f8fafc",
                            "role": "headline",
                            "material": {
                                "kind": "ink-bleed",
                                "depthPx": 6,
                                "bevelPx": 2,
                                "roughness": 0.35,
                                "intensity": 1.2
                            }
                        }
                    },
                    {
                        "op": "add_layer",
                        "scene": "scene-flow",
                        "layerType": "text",
                        "id": "flow-sub",
                        "name": "Flow Label",
                        "properties": {
                            "text": "LOCAL FLOW + CHROMATIC RIBBON + INK-BLEED",
                            "fontFamily": "Inter",
                            "fontSize": 15,
                            "fontWeight": 600,
                            "x": 40,
                            "y": 110,
                            "width": 460,
                            "height": 24,
                            "fill": "#f1f5f9",
                            "role": "subhead"
                        }
                    },
                    {
                        "op": "add_scene",
                        "properties": {
                            "id": "scene-stems",
                            "name": "Stem-Aware Audio Mix",
                            "width": 640,
                            "height": 360,
                            "duration": song_dur_s,
                            "background": "#0b1020"
                        }
                    },
                    {
                        "op": "add_layer",
                        "scene": "scene-stems",
                        "layerType": "audio",
                        "id": "stems-music",
                        "name": "Music Track",
                        "properties": {
                            "src": song_src,
                            "mediaStart": 0.0,
                            "mediaDuration": song_dur_s,
                            "volume": 1.0,
                            "stemMix": {
                                "vocalsDb": 0.0,
                                "drumsDb": 0.0,
                                "bassDb": 0.0,
                                "otherDb": 0.0,
                                "duckVocalsUnderVoiceDb": 14.0,
                                "drumDropoutWindows": [[1.0, 2.0]]
                            }
                        }
                    },
                    {
                        "op": "add_layer",
                        "scene": "scene-stems",
                        "layerType": "audio",
                        "id": "stems-vo",
                        "name": "Voiceover",
                        "properties": {
                            "src": vo_src,
                            "mediaStart": 2.2,
                            "mediaDuration": 1.0,
                            "volume": 1.0,
                            "voiceCleanup": true
                        }
                    }
                ]
            }),
            caller.clone(),
        )
        .await
        .expect("depth/flow/stems scenes edit");
    assert!(
        edit_more.ok,
        "depth/flow/stems scenes edit failed: {:?}",
        edit_more.text
    );

    let doc_v1 = store
        .get_project_readonly(&pid)
        .await
        .expect("read doc_v1")
        .expect("doc_v1 exists")
        .document;

    // -------------------------------------------------------------------------
    // 2. Render Frame 1 (3D Camera t=0) + Parallax/DOF Measurement
    // -------------------------------------------------------------------------
    let tile_w = 640u32;
    let tile_h = 360u32;
    let render_opts = RenderFrameOptions {
        width: Some(tile_w),
        height: Some(tile_h),
        no_grain: true,
        include_finish: false,
        ..RenderFrameOptions::default()
    };

    let media = StageMedia::new(svc.media());
    let mut comp = media.compositor(&doc_v1).expect("init GPU compositor");

    let frame1 = comp
        .render_frame_rgba(&doc_v1, &s_cam_id, 0.0, &render_opts, Some(&media))
        .expect("render frame 1 (3D camera t=0)");
    let frame1_panned = comp
        .render_frame_rgba(&doc_v1, &s_cam_id, 1.6, &render_opts, Some(&media))
        .expect("render frame 1 panned (3D camera t=1.6)");

    let is_orange = |px: [u8; 4]| px[0] > 180 && px[1] > 75 && px[1] < 165 && px[2] < 70;
    let is_cyan = |px: [u8; 4]| px[2] > 175 && px[1] > 110 && px[0] < 70;
    let (near_x0, near_y0) = mask_centroid_x(&frame1, tile_w, tile_h, is_orange);
    let (near_x1, _) = mask_centroid_x(&frame1_panned, tile_w, tile_h, is_orange);
    let (far_x0, far_y0) = mask_centroid_x(&frame1, tile_w, tile_h, is_cyan);
    let (far_x1, _) = mask_centroid_x(&frame1_panned, tile_w, tile_h, is_cyan);

    let near_shift = (near_x1 - near_x0).abs();
    let far_shift = (far_x1 - far_x0).abs();
    let parallax_diff = near_shift - far_shift;
    assert!(
        parallax_diff > 15.0 && near_shift > far_shift * 1.5,
        "expected 3D parallax differential > 15px (near={near_shift:.1}px, far={far_shift:.1}px, diff={parallax_diff:.1}px)"
    );

    // DOF sharpness: near plane at z=0 stays razor sharp while far plane at z=450 is visibly blurred.
    let near_grad = horizontal_edge_peak_gradient(
        &frame1,
        tile_w,
        near_y0.round() as u32,
        (near_x0 as u32).saturating_sub(80),
        (near_x0 as u32 + 80).min(tile_w - 1),
        0,
    );
    let far_grad = horizontal_edge_peak_gradient(
        &frame1,
        tile_w,
        far_y0.round() as u32,
        (far_x0 as u32).saturating_sub(110),
        (far_x0 as u32 + 110).min(tile_w - 1),
        2,
    );
    assert!(
        near_grad > 90.0 && far_grad < near_grad * 0.72,
        "DOF must keep z=0 sharp (grad={near_grad:.1}) while blurring z=450 (grad={far_grad:.1})"
    );

    // -------------------------------------------------------------------------
    // 3. Render Frame 2 (Same 3D Camera panned + optical-caustics + arc textPath
    //    + animated fontWght bold + extrude 3D typography) via AgentService edit!
    // -------------------------------------------------------------------------
    let edit_frame2 = svc
        .call(
            ToolVerb::Edit,
            json!({
                "project": pid,
                "ops": [
                    {
                        "op": "update_layer",
                        "scene": s_cam_id,
                        "layer": "p5-bg",
                        "properties": {
                            "procedural": {
                                "preset": "optical-caustics",
                                "speed": 1.35,
                                "scale": 1.2,
                                "detail": 0.75,
                                "contrast": 1.25,
                                "seed": 19,
                                "colorA": "#061523",
                                "colorB": "#0891b2",
                                "colorC": "#f59e0b",
                                "intensity": 1.2
                            }
                        }
                    },
                    {
                        "op": "update_layer",
                        "scene": s_cam_id,
                        "layer": "p5-title",
                        "properties": {
                            "text": "CAUSTICS",
                            "fontSize": 56,
                            "fontWeight": 400,
                            "x": 134,
                            "y": 118,
                            "width": 390,
                            "height": 96,
                            "fill": "#fef3c7",
                            "textPath": {
                                "kind": "arc",
                                "radius": 210,
                                "alignToTangent": true
                            },
                            "material": {
                                "kind": "extrude",
                                "depthPx": 12,
                                "bevelPx": 3,
                                "lightAngleDeg": 315,
                                "metallic": 0.4,
                                "roughness": 0.25,
                                "intensity": 1.3
                            }
                        }
                    },
                    {
                        "op": "add_animation",
                        "scene": s_cam_id,
                        "layer": "p5-title",
                        "kind": "custom",
                        "name": "Variable Weight Ramp",
                        "start": 0.0,
                        "duration": 1.4,
                        "easing": "smooth",
                        "from": { "fontWght": 400.0 },
                        "to": { "fontWght": 700.0 }
                    },
                    {
                        "op": "update_layer",
                        "scene": s_cam_id,
                        "layer": "p5-sub",
                        "properties": {
                            "text": "PANNED + CAUSTICS + ARC + EXTRUDE",
                            "x": 140,
                            "y": 302,
                            "width": 410
                        }
                    }
                ]
            }),
            caller.clone(),
        )
        .await
        .expect("frame 2 edit");
    assert!(
        edit_frame2.ok,
        "frame 2 edit failed: {:?}",
        edit_frame2.text
    );

    let doc_v2 = store
        .get_project_readonly(&pid)
        .await
        .expect("read doc_v2")
        .expect("doc_v2 exists")
        .document;
    media.prepare(&mut comp, &doc_v2);
    let frame2_light = comp
        .render_frame_rgba(&doc_v2, &s_cam_id, 0.0, &render_opts, Some(&media))
        .expect("render frame 2 light weight");
    let frame2 = comp
        .render_frame_rgba(&doc_v2, &s_cam_id, 1.6, &render_opts, Some(&media))
        .expect("render frame 2 (panned + caustics + arc + extrude + bold)");
    assert!(
        mean_rgb_diff(&frame2_light, &frame2) > 5.0,
        "frame 2 camera pan + animated fontWght + caustics must visibly evolve"
    );

    // -------------------------------------------------------------------------
    // 4. Render Frame 3 (Monocular Depth Cut via StageMedia -> kino-ml::depth ->
    //    cache/depth -> ExternalDepthFrame -> GpuCompositor)
    // -------------------------------------------------------------------------
    let frame3 = comp
        .render_frame_rgba(&doc_v2, "scene-depth", 0.5, &render_opts, Some(&media))
        .expect("render frame 3 (monocular depth cut)");

    // Confirm `<data_dir>/cache/depth/` sidecar was written by StageMedia!
    let depth_cache_dir = tmp.path().join("cache").join("depth");
    let depth_files: Vec<_> = std::fs::read_dir(&depth_cache_dir)
        .expect("read cache/depth dir")
        .flatten()
        .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("bin"))
        .collect();
    assert!(
        !depth_files.is_empty(),
        "expected StageMedia to populate <data_dir>/cache/depth/*.bin"
    );

    // Compare against a control render with depthCut disabled to prove foreground occlusion!
    let mut doc_no_depth = (*doc_v2).clone();
    for sc in &mut doc_no_depth.scenes {
        if sc.id == "scene-depth" {
            for layer in &mut sc.layers {
                if layer.id == "depth-title" {
                    layer.depth_cut = None;
                }
            }
        }
    }
    let frame3_no_cut = comp
        .render_frame_rgba(
            &doc_no_depth,
            "scene-depth",
            0.5,
            &render_opts,
            Some(&media),
        )
        .expect("render frame 3 control without depth cut");

    // On the text stroke row (y in 150..225):
    // - Background columns (x in 55..205 or 435..585): white text peaks brightly (>210 luma).
    // - Foreground subject center (x in 285..355): text is occluded behind the subject so
    //   peak/mean luma stays well below the unoccluded control (>40 luma occlusion delta!).
    let mut bg_text_peak = 0.0_f64;
    let mut fg_cut_sum = 0.0_f64;
    let mut fg_nocut_sum = 0.0_f64;
    let mut fg_text_pixels = 0usize;
    for y in 148..232 {
        for x in 55..205 {
            bg_text_peak = bg_text_peak.max(luma_at(&frame3, tile_w, x, y));
        }
        for x in 435..585 {
            bg_text_peak = bg_text_peak.max(luma_at(&frame3, tile_w, x, y));
        }
        for x in 285..355 {
            let l_nocut = luma_at(&frame3_no_cut, tile_w, x, y);
            let l_cut = luma_at(&frame3, tile_w, x, y);
            if l_nocut > 215.0 {
                fg_nocut_sum += l_nocut;
                fg_cut_sum += l_cut;
                fg_text_pixels += 1;
            }
        }
    }
    assert!(
        fg_text_pixels > 200,
        "expected unoccluded text pixels crossing foreground subject center, got {fg_text_pixels}"
    );
    let fg_cut_mean = fg_cut_sum / fg_text_pixels as f64;
    let fg_nocut_mean = fg_nocut_sum / fg_text_pixels as f64;
    let depth_occlusion_delta = bg_text_peak - fg_cut_mean;
    let depth_vs_nocut_delta = fg_nocut_mean - fg_cut_mean;
    assert!(
        bg_text_peak > 210.0 && depth_occlusion_delta > 40.0 && depth_vs_nocut_delta > 40.0,
        "Depth Cut must weave text behind foreground (bg_peak={bg_text_peak:.1}, fg_cut={fg_cut_mean:.1}, fg_nocut={fg_nocut_mean:.1}, delta={depth_occlusion_delta:.1})"
    );

    // -------------------------------------------------------------------------
    // 5. Render Frame 4 (Local Optical Flow via StageMedia -> kino-platform ->
    //    GpuCompositor + chromatic-ribbon + ink-bleed typography)
    // -------------------------------------------------------------------------
    // At scene time t=0.50 s and mediaSpeed=0.25 => source_time=0.125 s (exact 0.5 midpoint
    // between 4 fps source frame 0 [bar x=72..108] and frame 1 [bar x=120..156] => midpoint x=114!).
    let frame4 = comp
        .render_frame_rgba(&doc_v2, "scene-flow", 0.5, &render_opts, Some(&media))
        .expect("render frame 4 (optical flow midpoint)");

    // Render identical scene with `mediaInterpolation: "blend"` to verify Flow sharpness > Blend!
    let mut doc_blend = (*doc_v2).clone();
    for sc in &mut doc_blend.scenes {
        if sc.id == "scene-flow" {
            for layer in &mut sc.layers {
                if layer.id == "flow-clip" {
                    layer.media_interpolation = Some(kino_schema::MediaInterpolation::Blend);
                }
            }
        }
    }
    media.prepare(&mut comp, &doc_blend);
    let frame4_blend = comp
        .render_frame_rgba(&doc_blend, "scene-flow", 0.5, &render_opts, Some(&media))
        .expect("render frame 4 blend comparison");

    // Measure midpoint bar peak luma & edge sharpness inside the video clip region (x = 40 + 114 = 154, y = 148 + 92 = 240).
    let clip_mid_y = 148 + 92;
    let mid_bar_x = 40 + 114;
    let flow_mid_luma = luma_at(&frame4, tile_w, mid_bar_x, clip_mid_y);
    let blend_mid_luma = luma_at(&frame4_blend, tile_w, mid_bar_x, clip_mid_y);
    let flow_mid_sharpness =
        horizontal_edge_peak_gradient(&frame4, tile_w, clip_mid_y, 40 + 86, 40 + 142, 0);
    let blend_mid_sharpness =
        horizontal_edge_peak_gradient(&frame4_blend, tile_w, clip_mid_y, 40 + 86, 40 + 142, 0);
    assert!(
        flow_mid_luma > 180.0
            && flow_mid_luma > blend_mid_luma + 80.0
            && flow_mid_sharpness > blend_mid_sharpness * 1.4,
        "Optical Flow must synthesize a sharp solid midpoint bar vs Blend ghosting (flow_luma={flow_mid_luma:.1}, blend_luma={blend_mid_luma:.1}, flow_sharp={flow_mid_sharpness:.1}, blend_sharp={blend_mid_sharpness:.1})"
    );

    // -------------------------------------------------------------------------
    // 6. Stem-Aware 48 kHz Audio Mix Proof (StageMedia::scene_sound_with_config
    //    -> song_parts::split, the rough way -> cache/stems -> AudioMixer::from_scene_with_stems)
    // -------------------------------------------------------------------------
    let stem_scene = doc_v2
        .scenes
        .iter()
        .find(|s| s.id == "scene-stems")
        .expect("scene-stems");
    let clip_cache = DecodedClipCache::default_budget();
    let mix = kino_agent::stage_media::scene_sound_with_config(
        svc.media(),
        stem_scene,
        &clip_cache,
        MixerConfig {
            limiter_enabled: false,
            ..MixerConfig::default()
        },
    );
    assert!(
        mix.problems.is_empty(),
        "stem scene mix problems: {:?}",
        mix.problems
    );
    let mut mixer = mix.mixer;
    let rendered_audio = mixer.render_all(song_dur_s);

    // Confirm `<data_dir>/cache/stems/<key>/{vocals,drums,bass,other}.wav` were populated!
    let stems_cache_dir = tmp.path().join("cache").join("stems");
    let stem_wav_count: usize = std::fs::read_dir(&stems_cache_dir)
        .expect("read cache/stems dir")
        .flatten()
        .filter(|e| e.path().is_dir())
        .flat_map(|dir| std::fs::read_dir(dir.path()).ok().into_iter().flatten())
        .flatten()
        .filter(|f| f.path().extension().and_then(|s| s.to_str()) == Some("wav"))
        .count();
    assert!(
        stem_wav_count >= 4,
        "expected >= 4 cached stem WAVs under cache/stems, found {stem_wav_count}"
    );

    let idx = |t: f64| (t * sr as f64).round() as usize;
    let drums_before = high_band_hit_rms(&rendered_audio.left, &song_hits, idx(0.15), idx(0.95));
    let drums_during = high_band_hit_rms(&rendered_audio.left, &song_hits, idx(1.10), idx(1.90));
    let drum_dropout_db = linear_to_db(drums_before / drums_during.max(1e-9));

    let bass_before = tone_mag_hz(&rendered_audio.left[idx(0.2)..idx(0.85)], sr, 80.0);
    let bass_during = tone_mag_hz(&rendered_audio.left[idx(1.15)..idx(1.85)], sr, 80.0);
    let bass_delta_db = linear_to_db(bass_during / bass_before.max(1e-9)).abs();

    // Vocal-only ducking under voiceover active on [2.2, 3.2]:
    let voc_before = tone_mag_hz(&rendered_audio.left[idx(0.2)..idx(0.85)], sr, 2000.0);
    let voc_under_vo = tone_mag_hz(&rendered_audio.left[idx(2.35)..idx(3.05)], sr, 2000.0);
    let voc_duck_db = linear_to_db(voc_before / voc_under_vo.max(1e-9));

    assert!(
        drum_dropout_db >= 18.0,
        "drum dropout window [1.0, 2.0] must attenuate drums >= 18 dB (got {drum_dropout_db:.2} dB, before={drums_before:.5}, during={drums_during:.6})"
    );
    assert!(
        bass_delta_db <= 1.0,
        "bass stem must stay intact during drum dropout (delta={bass_delta_db:.2} dB)"
    );
    assert!(
        voc_duck_db >= 6.0,
        "vocal-only ducking must dip song vocals under voiceover >= 6 dB (got {voc_duck_db:.2} dB, before={voc_before:.5}, under_vo={voc_under_vo:.5})"
    );

    // -------------------------------------------------------------------------
    // 7. Quality Checker Gate: 0 hard `Severity::Error` defects across all scenes!
    // -------------------------------------------------------------------------
    let mut fonts = FontRegistry::with_bundled();
    media.register_fonts(&mut fonts, &doc_v2);
    let mut hard_errors = Vec::new();
    for scene in &doc_v2.scenes {
        let report = check_scene(
            &doc_v2,
            scene,
            &CheckOptions::default(),
            &CheckContext {
                output_fps: 30.0,
                fonts: Some(&fonts),
                ..CheckContext::default()
            },
        )
        .expect("check_scene");
        for finding in report.findings {
            if finding.severity == Severity::Error {
                hard_errors.push(format!(
                    "{}: [{}] {}",
                    scene.id, finding.rule, finding.message
                ));
            }
        }
    }
    assert!(
        hard_errors.is_empty(),
        "expected 0 hard quality defects across Phase 5 scenes:\n{}",
        hard_errors.join("\n")
    );

    // -------------------------------------------------------------------------
    // 8. Export 2x2 x 640x360 = 1280x720 `phase5-cinema-showcase.png`!
    // -------------------------------------------------------------------------
    let mut sheet = RgbaImage::new(tile_w * 2, tile_h * 2);
    let t1 = rgba_to_image(frame1, tile_w, tile_h);
    let t2 = rgba_to_image(frame2, tile_w, tile_h);
    let t3 = rgba_to_image(frame3, tile_w, tile_h);
    let t4 = rgba_to_image(frame4, tile_w, tile_h);
    imageops::replace(&mut sheet, &t1, 0, 0);
    imageops::replace(&mut sheet, &t2, tile_w as i64, 0);
    imageops::replace(&mut sheet, &t3, 0, tile_h as i64);
    imageops::replace(&mut sheet, &t4, tile_w as i64, tile_h as i64);
    let saved_d = save_contact_sheet("phase5-cinema-showcase.png", &sheet);

    println!("\n=== HYPOTHESIS D: PHASE 5 CINEMA ENGINE PROOF ===");
    println!(
        "  3D Camera Parallax     : near(z=0)={near_shift:.1}px vs far(z=450)={far_shift:.1}px (diff={parallax_diff:.1}px, threshold > 15px)"
    );
    println!(
        "  3D Optical DOF         : near_grad={near_grad:.1} vs far_grad={far_grad:.1} (sharp foreground, blurred background)"
    );
    println!(
        "  Monocular Depth Cut    : bg_text_peak={bg_text_peak:.1}, fg_occluded={fg_cut_mean:.1}, fg_nocut={fg_nocut_mean:.1} (delta={depth_occlusion_delta:.1} luma, threshold > 40)"
    );
    println!(
        "  Local Optical Flow     : flow_mid_luma={flow_mid_luma:.1} (sharp={flow_mid_sharpness:.1}) vs blend_mid_luma={blend_mid_luma:.1} (sharp={blend_mid_sharpness:.1})"
    );
    println!(
        "  Stem-Aware Audio Mix   : drum_dropout={drum_dropout_db:.2} dB (bass_delta={bass_delta_db:.2} dB), vocal_duck={voc_duck_db:.2} dB, cached_wavs={stem_wav_count}"
    );
    println!(
        "  Hard Quality Defects   : 0 across all {} scenes",
        doc_v2.scenes.len()
    );
    if let Some(p) = saved_d {
        println!("  Contact sheet PNG      : {}", p.display());
    }
}
