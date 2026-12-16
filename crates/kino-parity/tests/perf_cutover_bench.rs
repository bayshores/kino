//! Phase 8 cutover performance benchmark suite:
//! - Agent calls (1 project vs 30 projects, 60 animated layers each, 10 runs after warmup):
//!   `status`, `inspect`, `check`, `edit` medians, `30-proj / 1-proj` ratios, and `perf-budget.json` counters.
//! - 1080p streaming MP4 export FPS (60 frames at 1920x1080 rendered by `GpuCompositor` and
//!   piped through `FfmpegPipeEncoder` with VideoToolbox and libx264).
//!
//! Run in release mode:
//!   CARGO_BUILD_JOBS=4 nice -n 10 cargo test --release -p kino-parity --test perf_cutover_bench -- --ignored --nocapture

#![cfg(target_os = "macos")]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use kino_agent::{AgentService, CallerContext, ServiceConfig, ToolVerb};
use kino_render_gpu::FfmpegPipeConfig;
use kino_render_gpu::compositor::{GpuCompositor, RenderFrameOptions};
use kino_render_gpu::ffmpeg_pipe::{
    FfmpegPipeEncoder, Mp4CodecChoice, PipeEncodeSpec, PipeQuality,
};
use kino_schema::{
    Animation, Document, LayerType, Paint, create_document, create_layer_with_id,
    create_scene_with_id,
};
use kino_store::{PerfSnapshot, global_perf_counters};
use kino_text::FontRegistrationMetadata;
use serde_json::{Value, json};
use uuid::Uuid;

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn median_ms(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    samples[samples.len() / 2]
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

struct AgentBenchSummary {
    status_ms: f64,
    inspect_ms: f64,
    check_ms: f64,
    edit_ms: f64,
    budgets: BTreeMap<String, PerfSnapshot>,
}

async fn bench_agent_calls(project_count: usize) -> AgentBenchSummary {
    let temp = TempDir::new(&format!("kino-cutover-agent-{project_count}"));
    let svc = AgentService::open(ServiceConfig::new(&temp.0)).expect("open AgentService");
    let caller = CallerContext {
        client: Some("perf".to_string()),
        session_id: Some("perf-1".to_string()),
        agent_name: Some("PerfBench".to_string()),
        ..CallerContext::default()
    };

    for p_idx in 0..project_count {
        let id = format!("perf-{p_idx}");
        let created = svc
            .call(
                ToolVerb::Project,
                json!({
                    "action": "create",
                    "id": id,
                    "name": format!("Perf {p_idx}"),
                    "width": 1920,
                    "height": 1080,
                    "duration": 6
                }),
                caller.clone(),
            )
            .await
            .expect("create perf project");
        assert!(created.ok, "create {id}: {}", created.text);

        let ops: Vec<Value> = (0..60usize)
            .map(|i| {
                let mut props = json!({
                    "x": 40 + (i % 10) * 180,
                    "y": 60 + (i / 10) * 160,
                    "width": 160,
                    "height": 120,
                });
                let layer_type = if i % 3 != 0 {
                    props["fill"] = json!("#3CC8B4");
                    "rectangle"
                } else {
                    props["text"] = json!(format!("Line {i}"));
                    props["fontSize"] = json!(48);
                    props["fill"] = json!("#F0F0F0");
                    "text"
                };
                json!({
                    "op": "add_layer",
                    "layerType": layer_type,
                    "name": format!("layer {i}"),
                    "properties": props,
                    "animations": [{
                        "preset": "preset-fade",
                        "start": (i % 12) as f64 * 0.2,
                        "duration": 0.6
                    }]
                })
            })
            .collect();

        let edited = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": id, "ops": ops }),
                caller.clone(),
            )
            .await
            .expect("seed 60 layers");
        assert!(edited.ok, "seed {id}: {}", edited.text);
    }

    let project = "perf-0";

    // Warmup 3 iterations per verb so allocator caches and CPU clocks stabilize.
    for w in 0..3usize {
        assert!(
            svc.call(
                ToolVerb::Status,
                json!({ "project": project }),
                caller.clone()
            )
            .await
            .unwrap()
            .ok
        );
        assert!(
            svc.call(
                ToolVerb::Inspect,
                json!({ "project": project, "targets": ["s1"] }),
                caller.clone()
            )
            .await
            .unwrap()
            .ok
        );
        assert!(
            svc.call(
                ToolVerb::Check,
                json!({ "project": project, "pixels": false }),
                caller.clone()
            )
            .await
            .unwrap()
            .ok
        );
        assert!(
            svc.call(
                ToolVerb::Edit,
                json!({ "project": project, "ops": [{ "op": "update_layer", "layer": "layer 1", "properties": { "x": 280 + w } }] }),
                caller.clone()
            )
            .await
            .unwrap()
            .ok
        );
    }

    // Measure exact tests/perf-budget.json counters.
    let mut budgets = BTreeMap::new();
    for (verb, payload, exp_store_writes, exp_doc_texts, max_state_writes) in [
        (
            ToolVerb::Status,
            json!({ "project": project }),
            0u64,
            0u64,
            1u64,
        ),
        (
            ToolVerb::Inspect,
            json!({ "project": project, "targets": ["s1"] }),
            0,
            0,
            1,
        ),
        (
            ToolVerb::Check,
            json!({ "project": project, "pixels": false }),
            0,
            0,
            1,
        ),
        (
            ToolVerb::Edit,
            json!({ "project": project, "ops": [{ "op": "update_layer", "layer": "layer 1", "properties": { "x": 300 } }] }),
            1,
            1,
            2,
        ),
    ] {
        let before = global_perf_counters().snapshot();
        let resp = svc.call(verb, payload, caller.clone()).await.unwrap();
        assert!(resp.ok, "{} failed: {}", verb.as_str(), resp.text);
        let delta = global_perf_counters().snapshot().delta(&before);
        assert_eq!(delta.store_parses, 0, "{} storeParses", verb.as_str());
        assert_eq!(
            delta.store_writes,
            exp_store_writes,
            "{} storeWrites",
            verb.as_str()
        );
        assert_eq!(
            delta.store_document_texts,
            exp_doc_texts,
            "{} storeDocumentTexts",
            verb.as_str()
        );
        assert!(
            delta.state_writes <= max_state_writes,
            "{} stateWrites={} > {}",
            verb.as_str(),
            delta.state_writes,
            max_state_writes
        );
        assert_eq!(
            delta.font_registries_built,
            0,
            "{} fontRegistriesBuilt",
            verb.as_str()
        );
        budgets.insert(verb.as_str().to_string(), delta);
    }

    // Measure 10 timed runs per verb after warmup.
    let iters = 10usize;
    let mut status_samples = Vec::with_capacity(iters);
    let mut inspect_samples = Vec::with_capacity(iters);
    let mut check_samples = Vec::with_capacity(iters);
    let mut edit_samples = Vec::with_capacity(iters);

    for _ in 0..iters {
        let t0 = Instant::now();
        assert!(
            svc.call(
                ToolVerb::Status,
                json!({ "project": project }),
                caller.clone()
            )
            .await
            .unwrap()
            .ok
        );
        status_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    for _ in 0..iters {
        let t0 = Instant::now();
        assert!(
            svc.call(
                ToolVerb::Inspect,
                json!({ "project": project, "targets": ["s1"] }),
                caller.clone()
            )
            .await
            .unwrap()
            .ok
        );
        inspect_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    for _ in 0..iters {
        let t0 = Instant::now();
        assert!(
            svc.call(
                ToolVerb::Check,
                json!({ "project": project, "pixels": false }),
                caller.clone()
            )
            .await
            .unwrap()
            .ok
        );
        check_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    for i in 0..iters {
        let t0 = Instant::now();
        assert!(
            svc.call(
                ToolVerb::Edit,
                json!({ "project": project, "ops": [{ "op": "update_layer", "layer": "layer 1", "properties": { "x": 310 + i } }] }),
                caller.clone()
            )
            .await
            .unwrap()
            .ok
        );
        edit_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }

    AgentBenchSummary {
        status_ms: median_ms(status_samples),
        inspect_ms: median_ms(inspect_samples),
        check_ms: median_ms(check_samples),
        edit_ms: median_ms(edit_samples),
        budgets,
    }
}

fn register_bench_font(comp: &mut GpuCompositor) -> String {
    let candidates = [
        "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/SFNS.ttf",
    ];
    for path in candidates {
        if Path::new(path).exists() {
            let meta = FontRegistrationMetadata {
                family: Some("KinoPerfSans".to_string()),
                weight: Some(600.0),
                ..FontRegistrationMetadata::default()
            };
            if comp.fonts_mut().register_file(path, meta).is_ok() {
                return "KinoPerfSans".to_string();
            }
        }
    }
    "sans-serif".to_string()
}

/// 1080p moving-bars + title scene matching `scripts/perf.mjs` (`exportScene4s`).
fn build_export_bars_doc(title: &str, family: &str) -> Document {
    let mut scene = create_scene_with_id("perf-export");
    scene.name = "perf export".to_string();
    scene.width = 1920.0;
    scene.height = 1080.0;
    scene.duration = 2.0;
    scene.background = Paint::Solid("#101114".to_string());

    let mut layers = Vec::with_capacity(13);
    for idx in 0..12usize {
        let mut bar = create_layer_with_id(LayerType::Rectangle, format!("bar-{idx}"));
        bar.name = format!("Moving bar {}", idx + 1);
        bar.x = 120.0 + idx as f64 * 137.0;
        bar.y = 310.0;
        bar.width = 86.0;
        bar.height = 420.0;
        bar.radius = 22.0;
        bar.fill = Paint::Solid(if idx % 2 == 1 { "#3CC8B4" } else { "#FF6B4A" }.to_string());
        let anim: Animation = serde_json::from_value(json!({
            "id": format!("move-{idx}"),
            "name": "move",
            "kind": "custom",
            "start": 0.0,
            "duration": 2.0,
            "easing": "smooth",
            "from": { "y": 310.0 },
            "to": { "y": 150.0 + (idx % 4) as f64 * 90.0 }
        }))
        .expect("bar move animation");
        bar.animations.push(anim);
        layers.push(bar);
    }

    let mut title_layer = create_layer_with_id(LayerType::Text, "title");
    title_layer.name = "Title".to_string();
    title_layer.text = format!("kino / {title}");
    title_layer.x = 120.0;
    title_layer.y = 75.0;
    title_layer.width = 1650.0;
    title_layer.height = 120.0;
    title_layer.font_family = family.to_string();
    title_layer.font_weight = 600.0;
    title_layer.font_size = 86.0;
    title_layer.fill = Paint::Solid("#F0F0F0".to_string());
    layers.push(title_layer);

    scene.layers = layers;
    let mut doc = create_document();
    doc.scenes = vec![scene];
    doc
}

fn bench_streaming_mp4(
    comp: &mut GpuCompositor,
    doc: &Document,
    codec: Mp4CodecChoice,
    fast_preset: bool,
    quality: PipeQuality,
    frames: usize,
    out_path: &Path,
) -> (f64, f64, u64) {
    let config = FfmpegPipeConfig::default();
    let mut spec = PipeEncodeSpec::mp4(1920, 1080, 30.0, out_path);
    spec.mp4_codec = codec;
    spec.fast_preset = fast_preset;
    spec.quality = quality;
    spec.frame_count = Some(frames);

    let render_opts = RenderFrameOptions {
        width: Some(1920),
        height: Some(1080),
        ..RenderFrameOptions::default()
    };

    let t0 = Instant::now();
    let mut encoder = FfmpegPipeEncoder::spawn(&config, &spec).expect("spawn ffmpeg pipe encoder");
    for i in 0..frames {
        let rgba = comp
            .render_frame_rgba(doc, "perf-export", i as f64 / 30.0, &render_opts, None)
            .expect("render 1080p frame");
        encoder.write_frame(&rgba).expect("write pipe frame");
    }
    let stats = encoder.finish().expect("finish streaming mp4");
    let elapsed_s = t0.elapsed().as_secs_f64();
    assert_eq!(stats.frames_written, frames);
    assert!(stats.size_bytes > 1024, "mp4 must be non-empty");
    let fps = frames as f64 / elapsed_s;
    (elapsed_s, fps, stats.size_bytes)
}

#[tokio::test]
#[ignore]
async fn bench_phase8_cutover_suite() {
    // 1. Agent calls: 1 project vs 30 projects (60 animated layers each, 10 runs after warmup).
    let one = bench_agent_calls(1).await;
    let thirty = bench_agent_calls(30).await;

    let status_ratio = thirty.status_ms / one.status_ms;
    let inspect_ratio = thirty.inspect_ms / one.inspect_ms;
    let check_ratio = thirty.check_ms / one.check_ms;
    let edit_ratio = thirty.edit_ms / one.edit_ms;

    println!(
        "AGENT 1-proj (60 layers):  status={:.2}ms inspect={:.2}ms check={:.2}ms edit={:.2}ms",
        one.status_ms, one.inspect_ms, one.check_ms, one.edit_ms
    );
    println!(
        "AGENT 30-proj (60 layers): status={:.2}ms inspect={:.2}ms check={:.2}ms edit={:.2}ms",
        thirty.status_ms, thirty.inspect_ms, thirty.check_ms, thirty.edit_ms
    );
    println!(
        "AGENT 30/1 ratios:         status={:.2}x inspect={:.2}x check={:.2}x edit={:.2}x",
        status_ratio, inspect_ratio, check_ratio, edit_ratio
    );

    // 2. 1080p streaming MP4 export FPS (60 frames through GpuCompositor + FfmpegPipeEncoder).
    let temp = TempDir::new("kino-cutover-mp4");
    let mut comp = GpuCompositor::new().expect("init GpuCompositor");
    let family = register_bench_font(&mut comp);
    let doc_warm = build_export_bars_doc("warmup", &family);
    let doc_vt = build_export_bars_doc("videotoolbox", &family);
    let doc_x264_fast = build_export_bars_doc("libx264-draft", &family);
    let doc_x264_std = build_export_bars_doc("libx264-final", &family);

    // Warm up GPU pipelines + ffmpeg encoder once (untimed).
    let warm_mp4 = temp.0.join("warm.mp4");
    let _ = bench_streaming_mp4(
        &mut comp,
        &doc_warm,
        Mp4CodecChoice::Auto,
        true,
        PipeQuality::Draft,
        10,
        &warm_mp4,
    );
    let _ = fs::remove_file(&warm_mp4);

    let vt_mp4 = temp.0.join("vt-60f.mp4");
    let (vt_s, vt_fps, vt_bytes) = bench_streaming_mp4(
        &mut comp,
        &doc_vt,
        Mp4CodecChoice::H264Videotoolbox,
        false,
        PipeQuality::Standard,
        60,
        &vt_mp4,
    );
    let _ = fs::remove_file(&vt_mp4);

    let x264_draft_mp4 = temp.0.join("x264-draft-60f.mp4");
    let (x264_draft_s, x264_draft_fps, x264_draft_bytes) = bench_streaming_mp4(
        &mut comp,
        &doc_x264_fast,
        Mp4CodecChoice::Libx264,
        true,
        PipeQuality::Draft,
        60,
        &x264_draft_mp4,
    );
    let _ = fs::remove_file(&x264_draft_mp4);

    let x264_final_mp4 = temp.0.join("x264-final-60f.mp4");
    let (x264_final_s, x264_final_fps, x264_final_bytes) = bench_streaming_mp4(
        &mut comp,
        &doc_x264_std,
        Mp4CodecChoice::Libx264,
        false,
        PipeQuality::Standard,
        60,
        &x264_final_mp4,
    );
    let _ = fs::remove_file(&x264_final_mp4);

    println!(
        "EXPORT 1080p 60f MP4: VideoToolbox={:.1} fps ({:.2}s, {} B), libx264-draft={:.1} fps ({:.2}s, {} B), libx264-final={:.1} fps ({:.2}s, {} B)",
        vt_fps,
        vt_s,
        vt_bytes,
        x264_draft_fps,
        x264_draft_s,
        x264_draft_bytes,
        x264_final_fps,
        x264_final_s,
        x264_final_bytes
    );

    let budget_json = |map: &BTreeMap<String, PerfSnapshot>| -> Value {
        let mut obj = serde_json::Map::new();
        for (k, v) in map {
            obj.insert(
                k.clone(),
                json!({
                    "storeParses": v.store_parses,
                    "storeWrites": v.store_writes,
                    "storeDocumentTexts": v.store_document_texts,
                    "stateWrites": v.state_writes,
                    "fontRegistriesBuilt": v.font_registries_built,
                }),
            );
        }
        Value::Object(obj)
    };

    let report = json!({
        "calls": {
            "1": {
                "status": round2(one.status_ms),
                "inspect": round2(one.inspect_ms),
                "check": round2(one.check_ms),
                "edit": round2(one.edit_ms),
            },
            "30": {
                "status": round2(thirty.status_ms),
                "inspect": round2(thirty.inspect_ms),
                "check": round2(thirty.check_ms),
                "edit": round2(thirty.edit_ms),
            },
            "ratio_30_over_1": {
                "status": round2(status_ratio),
                "inspect": round2(inspect_ratio),
                "check": round2(check_ratio),
                "edit": round2(edit_ratio),
            },
        },
        "perfBudgetCounters": {
            "1": budget_json(&one.budgets),
            "30": budget_json(&thirty.budgets),
        },
        "streamingMp4Export1080p60f": {
            "videotoolbox": {
                "seconds": round2(vt_s),
                "framesPerSecond": round2(vt_fps),
                "bytes": vt_bytes,
            },
            "libx264Draft": {
                "seconds": round2(x264_draft_s),
                "framesPerSecond": round2(x264_draft_fps),
                "bytes": x264_draft_bytes,
            },
            "libx264Final": {
                "seconds": round2(x264_final_s),
                "framesPerSecond": round2(x264_final_fps),
                "bytes": x264_final_bytes,
            },
        }
    });
    println!(
        "CUTOVER_BENCH_JSON:{}",
        serde_json::to_string(&report).unwrap()
    );
}
