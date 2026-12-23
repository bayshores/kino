//! Phase 8 Full Golden-Scene Metal GPU Parity Suite.
//!
//! Loads all frozen golden fixtures from `fixtures/golden_all.json.gz`, parses every document
//! into `kino_schema::Document`, renders every sampled frame through a single reused
//! `kino_render_gpu::GpuCompositor` on Metal, validates buffer integrity and visible contrast,
//! compares each with its reference PNG under `fixtures/golden-frames/` and fails when one differs
//! more than `fixtures/golden-frame-limits.json` allows,
//! and runs `kino_quality::check_scene` with `GpuFrameProvider` on a representative set of
//! golden scenes so all 13 pixel rules execute end-to-end on real fixtures.

#![cfg(target_os = "macos")]

use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use kino_parity::{fixtures_dir, read_fixture_json, read_fixture_json_gz, repo_root};
use kino_quality::{CheckContext, CheckOptions, check_scene};
use kino_render_gpu::raster_cache::decode_image_to_rgba;
use kino_render_gpu::{
    CubeLut, ExternalLayerSource, ExternalRgbaFrame, GpuCompositor, GpuFrameProvider,
    RenderFrameOptions,
};
use kino_schema::{Document, parse_document_value};
use kino_text::{FontRegistrationMetadata, FontRegistry, FontStyle};
use serde_json::{Value, json};

const GOLDEN_LUT_KEY: &str = "/api/media/00000000-0000-4000-8000-00000000c0be.cube";
const CHANNEL_TOLERANCE: u8 = 8;
/// Today's difference per picture, as measured on one graphics chip.
const LIMITS: &str = "golden-frame-limits.json";
/// Room for other graphics chips, which round edges a little differently: 5% of the recorded
/// number, plus 1 point of changed pixels and 0.25 of average color difference.
const CHIP_SHARE: f64 = 1.05;
const CHIP_CHANGED_PERCENT: f64 = 1.0;
const CHIP_MEAN_DELTA: f64 = 0.25;

/// Synthesizes deterministic golden video, GIF, subject cut-out, and inline data-URI
/// images for GPU parity tests.
struct GoldenMediaSource {
    video_frames: Vec<ExternalRgbaFrame>,
    subject_frames: Vec<ExternalRgbaFrame>,
    gif_frames: Vec<ExternalRgbaFrame>,
    tilted_picture: ExternalRgbaFrame,
}

impl GoldenMediaSource {
    fn new() -> Self {
        let width = 320u32;
        let height = 90u32;

        let mut video_frames = Vec::with_capacity(60);
        let mut subject_frames = Vec::with_capacity(60);
        for frame in 0..60usize {
            let bar_x = 10 + 5 * frame;
            let bg = [(30 + 3 * frame) as u8, 60u8, (200 - 2 * frame) as u8, 255u8];
            let mut rgba = Vec::with_capacity((width * height * 4) as usize);
            let mut subj = Vec::with_capacity((width * height * 4) as usize);
            for _y in 0..height {
                for x in 0..width as usize {
                    let is_bar = x >= bar_x && x < bar_x + 6;
                    if is_bar {
                        rgba.extend_from_slice(&[255, 255, 255, 255]);
                        subj.extend_from_slice(&[255, 255, 255, 255]);
                    } else {
                        rgba.extend_from_slice(&bg);
                        subj.extend_from_slice(&[0, 0, 0, 0]);
                    }
                }
            }
            video_frames.push(make_ext_frame(width, height, rgba, 0x1000 + frame as u64));
            subject_frames.push(make_ext_frame(width, height, subj, 0x2000 + frame as u64));
        }

        let mut gif_frames = Vec::with_capacity(10);
        for frame in 0..10usize {
            let bar_x = 8 + 30 * frame;
            let bg = [
                (240 - 20 * frame) as u8,
                (120 + 10 * frame) as u8,
                (40 + 15 * frame) as u8,
                255u8,
            ];
            let mut rgba = Vec::with_capacity((width * height * 4) as usize);
            for _y in 0..height {
                for x in 0..width as usize {
                    let is_bar = x >= bar_x && x < bar_x + 10;
                    if is_bar {
                        rgba.extend_from_slice(&[0, 0, 0, 255]);
                    } else {
                        rgba.extend_from_slice(&bg);
                    }
                }
            }
            gif_frames.push(make_ext_frame(width, height, rgba, 0x3000 + frame as u64));
        }

        // Deterministic tilted picture fixture formula.
        let tw = 200u32;
        let th = 120u32;
        let mut tilted_rgba = Vec::with_capacity((tw * th * 4) as usize);
        for y in 0..th {
            for x in 0..tw {
                let line = x % 8 == 0 || y % 8 == 0;
                let check = ((x / 4) + (y / 4)) % 2 == 1;
                if line {
                    tilted_rgba.extend_from_slice(&[17, 24, 39, 255]);
                } else if check {
                    tilted_rgba.extend_from_slice(&[245, 183, 0, 255]);
                } else {
                    tilted_rgba.extend_from_slice(&[47, 111, 223, 255]);
                }
            }
        }
        let tilted_picture = make_ext_frame(tw, th, tilted_rgba, 0x4000);

        Self {
            video_frames,
            subject_frames,
            gif_frames,
            tilted_picture,
        }
    }
}

fn make_ext_frame(width: u32, height: u32, rgba: Vec<u8>, tag: u64) -> ExternalRgbaFrame {
    let mut hasher = DefaultHasher::new();
    width.hash(&mut hasher);
    height.hash(&mut hasher);
    tag.hash(&mut hasher);
    ExternalRgbaFrame {
        width,
        height,
        rgba: Arc::new(rgba),
        premultiplied: true,
        content_hash: hasher.finish(),
    }
}

impl ExternalLayerSource for GoldenMediaSource {
    fn video_frame(
        &self,
        _layer_id: &str,
        src: &str,
        source_time: f64,
        _width: u32,
        _height: u32,
    ) -> Option<ExternalRgbaFrame> {
        let idx = ((source_time.max(0.0) * 30.0).floor() as usize).min(59);
        if src.ends_with("golden-subject.webm") {
            Some(self.subject_frames[idx].clone())
        } else if src.ends_with("golden.mp4") {
            Some(self.video_frames[idx].clone())
        } else {
            None
        }
    }

    fn image_frame(
        &self,
        _layer_id: &str,
        src: &str,
        source_time: f64,
        _width: u32,
        _height: u32,
    ) -> Option<ExternalRgbaFrame> {
        if src.ends_with("golden.gif") {
            let idx = ((source_time.max(0.0) * 10.0).floor() as usize) % self.gif_frames.len();
            Some(self.gif_frames[idx].clone())
        } else if src.starts_with("data:image/png;base64,") {
            Some(self.tilted_picture.clone())
        } else {
            None
        }
    }
}

/// Builds the deterministic 9-point 3D `.cube` LUT for golden GPU tests.
fn build_golden_lut() -> CubeLut {
    let size = 9usize;
    let mut table = Vec::with_capacity(size * size * size * 3);
    let denom = (size - 1) as f64;
    for b_idx in 0..size {
        let b = b_idx as f64 / denom;
        for g_idx in 0..size {
            let g = g_idx as f64 / denom;
            for r_idx in 0..size {
                let r = r_idx as f64 / denom;
                let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                let out_r = (r * 0.8 + 0.2 * y).clamp(0.0, 1.0) as f32;
                let out_g = (g * 0.9 + 0.04 * (1.0 - y)).clamp(0.0, 1.0) as f32;
                let out_b = (b * 0.75 + 0.12 * (1.0 - y)).clamp(0.0, 1.0) as f32;
                table.push(out_r);
                table.push(out_g);
                table.push(out_b);
            }
        }
    }
    CubeLut {
        title: "Golden teal and orange".to_string(),
        kind: kino_render_gpu::lut::CubeLutKind::Lut3D,
        size,
        domain_min: [0.0, 0.0, 0.0],
        domain_max: [1.0, 1.0, 1.0],
        table,
    }
}

/// Registers bundled `.ttf` fonts into a `FontRegistry`, with aliases for bundled `.woff2`-only
/// families (`Montserrat`, `Noto Serif`) and italic fallback so every golden text layer resolves.
fn register_golden_fonts(reg: &mut FontRegistry) {
    let fonts_dir = repo_root().join("assets").join("fonts");

    let aliases = vec![
        "Montserrat".to_string(),
        "Noto Serif".to_string(),
        "sans-serif".to_string(),
        "serif".to_string(),
        "system-ui".to_string(),
    ];

    for (file, weight) in [
        ("Inter-400.ttf", 400.0),
        ("Inter-500.ttf", 500.0),
        ("Inter-600.ttf", 600.0),
        ("Inter-700.ttf", 700.0),
    ] {
        let path = fonts_dir.join(file);
        if path.exists() {
            reg.register_file(
                &path,
                FontRegistrationMetadata {
                    id: Some(format!("golden-inter-{weight:.0}-normal")),
                    family: Some("Inter".to_string()),
                    aliases: aliases.clone(),
                    weight: Some(weight),
                    style: Some(FontStyle::Normal),
                    ..Default::default()
                },
            )
            .expect("register Inter normal font");
            reg.register_file(
                &path,
                FontRegistrationMetadata {
                    id: Some(format!("golden-inter-{weight:.0}-italic")),
                    family: Some("Inter".to_string()),
                    aliases: aliases.clone(),
                    weight: Some(weight),
                    style: Some(FontStyle::Italic),
                    ..Default::default()
                },
            )
            .expect("register Inter italic fallback font");
        }
    }

    for (file, family, weight) in [
        ("PlusJakartaSans-SemiBold.ttf", "Plus Jakarta Sans", 600.0),
        ("DMMono-Regular.ttf", "DM Mono", 400.0),
        ("DMMono-Medium.ttf", "DM Mono", 500.0),
        ("JetBrainsMono-Regular.ttf", "JetBrains Mono", 400.0),
        ("JetBrainsMono-Bold.ttf", "JetBrains Mono", 700.0),
    ] {
        // The interface faces live with the UI crate, not with the fonts offered for videos.
        let path = repo_root().join("crates/kino-ui/fonts").join(file);
        if path.exists() {
            let _ = reg.register_file(
                &path,
                FontRegistrationMetadata {
                    id: Some(format!("golden-{file}")),
                    family: Some(family.to_string()),
                    weight: Some(weight),
                    style: Some(FontStyle::Normal),
                    ..Default::default()
                },
            );
        }
    }
}

struct FrameIntegrity {
    min_luma: u8,
    max_luma: u8,
    opaque_pixels: usize,
    total_pixels: usize,
}

fn inspect_frame(rgba: &[u8], width: u32, height: u32) -> FrameIntegrity {
    let total_pixels = (width as usize) * (height as usize);
    assert_eq!(
        rgba.len(),
        total_pixels * 4,
        "exact RGBA buffer size for {width}x{height}"
    );
    let mut min_luma = 255u8;
    let mut max_luma = 0u8;
    let mut opaque_pixels = 0usize;
    for px in rgba.as_chunks::<4>().0 {
        let luma =
            ((u16::from(px[0]) * 54 + u16::from(px[1]) * 183 + u16::from(px[2]) * 19) >> 8) as u8;
        min_luma = min_luma.min(luma);
        max_luma = max_luma.max(luma);
        if px[3] > 0 {
            opaque_pixels += 1;
        }
    }
    FrameIntegrity {
        min_luma,
        max_luma,
        opaque_pixels,
        total_pixels,
    }
}

struct DiffStats {
    width: u32,
    height: u32,
    mismatch_pct: f64,
    max_delta: u8,
    mean_delta: f64,
}

fn unpremultiply_rgba(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(rgba.len());
    for px in rgba.as_chunks::<4>().0 {
        let a = px[3];
        if a == 255 || a == 0 {
            out.extend_from_slice(px);
        } else {
            let af = f32::from(a) / 255.0;
            out.push((f32::from(px[0]) / af).round().clamp(0.0, 255.0) as u8);
            out.push((f32::from(px[1]) / af).round().clamp(0.0, 255.0) as u8);
            out.push((f32::from(px[2]) / af).round().clamp(0.0, 255.0) as u8);
            out.push(a);
        }
    }
    out
}

fn compare_with_reference_png(ref_path: &Path, actual_rgba: &[u8], w: u32, h: u32) -> DiffStats {
    let png_bytes = fs::read(ref_path).unwrap_or_else(|e| {
        panic!(
            "The reference picture {} is missing or unreadable ({e}). Put it back from git, or \
             remove its scene from golden_all.json.gz.",
            ref_path.display()
        )
    });
    let decoded = decode_image_to_rgba(&png_bytes)
        .unwrap_or_else(|e| panic!("decode reference PNG {}: {e}", ref_path.display()));
    assert_eq!(
        (decoded.width, decoded.height),
        (w, h),
        "reference PNG {} dimension mismatch: ref={}x{} vs gpu={}x{}",
        ref_path.display(),
        decoded.width,
        decoded.height,
        w,
        h
    );

    // Reference PNGs are mostly opaque (a == 255); unpremultiply any semi-transparent pixels so
    // both buffers are compared in matching channel representation.
    let ref_straight = unpremultiply_rgba(&decoded.rgba);
    let act_straight = unpremultiply_rgba(actual_rgba);

    let total_pixels = (w as usize) * (h as usize);
    let mut mismatched = 0usize;
    let mut max_delta = 0u8;
    let mut delta_sum = 0u64;

    for (rp, ap) in ref_straight
        .as_chunks::<4>()
        .0
        .iter()
        .zip(act_straight.as_chunks::<4>().0.iter())
    {
        let mut px_max = 0u8;
        for ch in 0..4 {
            let d = rp[ch].abs_diff(ap[ch]);
            px_max = px_max.max(d);
            delta_sum += u64::from(d);
        }
        if px_max > CHANNEL_TOLERANCE {
            mismatched += 1;
        }
        max_delta = max_delta.max(px_max);
    }

    DiffStats {
        width: w,
        height: h,
        mismatch_pct: (mismatched as f64 / total_pixels.max(1) as f64) * 100.0,
        max_delta,
        mean_delta: delta_sum as f64 / (total_pixels.max(1) as f64 * 4.0),
    }
}

/// One plain line for each picture that differs from its reference more than its limit allows,
/// and for each limit without a picture.
fn golden_problems(rows: &[(String, DiffStats)], limits: &Value) -> Vec<String> {
    let mut problems = Vec::new();
    for (name, diff) in rows {
        let measured = format!(
            "\"{name}\": {{\"changedPercent\": {:.2}, \"meanDelta\": {:.2}}}",
            diff.mismatch_pct, diff.mean_delta
        );
        let limit = |key: &str| limits[name][key].as_f64();
        let (Some(changed), Some(mean)) = (limit("changedPercent"), limit("meanDelta")) else {
            problems.push(format!("{name} has no limit. Add {measured}"));
            continue;
        };
        if diff.mismatch_pct > changed * CHIP_SHARE + CHIP_CHANGED_PERCENT
            || diff.mean_delta > mean * CHIP_SHARE + CHIP_MEAN_DELTA
        {
            problems.push(format!(
                "{name} changed: {changed}% of its pixels differed (average {mean}), now {measured}"
            ));
        }
    }
    for name in limits.as_object().expect("limits by picture").keys() {
        if !rows.iter().any(|(row, _)| row == name) {
            problems.push(format!("{name} has a limit but was not drawn. Remove it."));
        }
    }
    problems
}

#[test]
fn a_changed_picture_is_reported() {
    let path = fixtures_dir().join("golden-frames/easings@0.5.png");
    let picture = decode_image_to_rgba(&fs::read(&path).unwrap()).unwrap();
    let (w, h) = (picture.width, picture.height);
    let limits = json!({ "easings": { "changedPercent": 0.0, "meanDelta": 0.0 } });
    let problems = |rgba: &[u8]| {
        let diff = compare_with_reference_png(&path, rgba, w, h);
        golden_problems(&[("easings".to_string(), diff)], &limits)
    };

    let mut rgba = picture.rgba.to_vec();
    assert_eq!(problems(&rgba), Vec::<String>::new());

    // A 60 by 60 square in inverted colors, on a picture of 480 by 270.
    for y in 0..60 {
        for x in 0..60 {
            let at = (y * w as usize + x) * 4;
            for channel in &mut rgba[at..at + 3] {
                *channel = 255 - *channel;
            }
        }
    }
    let found = problems(&rgba);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("easings changed"), "{found:?}");
}

fn load_all_golden_scenes() -> Value {
    read_fixture_json_gz("golden_all.json.gz")
}

#[test]
fn golden_scenes_full_metal_gpu_parity() {
    let total_start = Instant::now();
    let dumped = load_all_golden_scenes();
    let fixtures = dumped.as_array().expect("golden fixtures array");
    assert!(
        fixtures.len() >= 38,
        "expected at least 38 golden fixtures, got {}",
        fixtures.len()
    );

    let frames_dir = fixtures_dir().join("golden-frames");
    let media = Arc::new(GoldenMediaSource::new());

    // Single reused GpuCompositor on Metal across all golden scenes + quality checks.
    let mut comp = GpuCompositor::new().expect("initialize Metal GpuCompositor");
    let adapter_name = comp.adapter_name().to_string();
    register_golden_fonts(comp.fonts_mut());
    comp.lut_cache_mut()
        .register_lut(GOLDEN_LUT_KEY, build_golden_lut());

    let mut total_entries = 0usize;
    let mut total_docs = 0usize;
    let mut total_frames_rendered = 0usize;
    let mut parsed_docs_by_name: BTreeMap<String, (Document, String)> = BTreeMap::new();
    let mut diff_rows: Vec<(String, DiffStats)> = Vec::new();

    let render_start = Instant::now();

    for entry in fixtures {
        total_entries += 1;
        let kind = entry["kind"].as_str().unwrap();
        let name = entry["name"].as_str().unwrap();

        if kind == "scene" {
            let scene_id = entry["sceneId"].as_str().unwrap();
            let out_w = entry["width"].as_u64().unwrap() as u32;
            let times = entry["times"].as_array().unwrap();
            let time_labels = entry["timeLabels"].as_array().unwrap();
            let doc: Document = parse_document_value(entry["document"].clone())
                .unwrap_or_else(|e| panic!("parse golden scene `{name}`: {e}"));
            total_docs += 1;

            let scene = doc
                .scenes
                .iter()
                .find(|s| s.id == scene_id)
                .unwrap_or_else(|| panic!("scene `{scene_id}` missing in golden `{name}`"));
            let out_h = ((scene.height * f64::from(out_w)) / scene.width.max(1.0))
                .round()
                .max(1.0) as u32;
            let has_visible_layers = scene.layers.iter().any(|l| l.visible);

            for (t_val, lbl_val) in times.iter().zip(time_labels.iter()) {
                let time = t_val.as_f64().unwrap();
                let time_label = lbl_val.as_str().unwrap();
                let opts = RenderFrameOptions {
                    width: Some(out_w),
                    height: Some(out_h),
                    ..RenderFrameOptions::default()
                };
                let rgba = comp
                    .render_frame_rgba(&doc, scene_id, time, &opts, Some(media.as_ref()))
                    .unwrap_or_else(|e| panic!("GPU render failed for `{name}`@{time_label}: {e}"));
                total_frames_rendered += 1;

                let integrity = inspect_frame(&rgba, out_w, out_h);
                assert!(
                    integrity.opaque_pixels > integrity.total_pixels / 2,
                    "`{name}`@{time_label}: frame mostly transparent ({}/{})",
                    integrity.opaque_pixels,
                    integrity.total_pixels
                );
                if has_visible_layers {
                    assert!(
                        integrity.max_luma.saturating_sub(integrity.min_luma) >= 8,
                        "`{name}`@{time_label}: flat/blank frame (min_luma={}, max_luma={})",
                        integrity.min_luma,
                        integrity.max_luma
                    );
                }

                let frame_name = format!("{name}@{time_label}");
                let ref_path = frames_dir.join(format!("{frame_name}.png"));
                let diff = compare_with_reference_png(&ref_path, &rgba, out_w, out_h);
                diff_rows.push((frame_name, diff));
            }

            parsed_docs_by_name.insert(name.to_string(), (doc, scene_id.to_string()));
        } else if kind == "sheet" {
            let columns = entry["columns"].as_u64().unwrap() as u32;
            let time_label = entry["timeLabel"].as_str().unwrap();
            let parts = entry["parts"].as_array().unwrap();
            assert!(!parts.is_empty(), "sheet `{name}` must have parts");

            let mut tiles: Vec<(u32, u32, Vec<u8>)> = Vec::with_capacity(parts.len());
            for part in parts {
                let part_name = part["name"].as_str().unwrap();
                let scene_id = part["sceneId"].as_str().unwrap();
                let out_w = part["width"].as_u64().unwrap() as u32;
                let time = part["time"].as_f64().unwrap();
                let doc: Document = parse_document_value(part["document"].clone())
                    .unwrap_or_else(|e| panic!("parse sheet part `{part_name}`: {e}"));
                total_docs += 1;

                let scene = doc
                    .scenes
                    .iter()
                    .find(|s| s.id == scene_id)
                    .unwrap_or_else(|| panic!("scene `{scene_id}` missing in `{part_name}`"));
                let out_h = ((scene.height * f64::from(out_w)) / scene.width.max(1.0))
                    .round()
                    .max(1.0) as u32;

                let opts = RenderFrameOptions {
                    width: Some(out_w),
                    height: Some(out_h),
                    ..RenderFrameOptions::default()
                };
                let rgba = comp
                    .render_frame_rgba(&doc, scene_id, time, &opts, Some(media.as_ref()))
                    .unwrap_or_else(|e| panic!("GPU render failed for `{part_name}`@{time}: {e}"));
                total_frames_rendered += 1;

                let integrity = inspect_frame(&rgba, out_w, out_h);
                assert!(
                    integrity.opaque_pixels > integrity.total_pixels / 2,
                    "`{part_name}`@{time}: tile mostly transparent"
                );
                assert!(
                    integrity.max_luma.saturating_sub(integrity.min_luma) >= 8,
                    "`{part_name}`@{time}: flat/blank tile (min_luma={}, max_luma={})",
                    integrity.min_luma,
                    integrity.max_luma
                );
                tiles.push((out_w, out_h, rgba));
            }

            let tile_w = tiles[0].0;
            let tile_h = tiles[0].1;
            let rows = (tiles.len() as u32).div_ceil(columns);
            let sheet_w = tile_w * columns;
            let sheet_h = tile_h * rows;
            let mut sheet_rgba = vec![0u8; (sheet_w * sheet_h * 4) as usize];
            for (idx, (tw, th, tile)) in tiles.iter().enumerate() {
                assert_eq!((*tw, *th), (tile_w, tile_h));
                let col = (idx as u32) % columns;
                let row = (idx as u32) / columns;
                let left = col * tile_w;
                let top = row * tile_h;
                for y in 0..tile_h {
                    let src_off = (y * tile_w * 4) as usize;
                    let dst_off = (((top + y) * sheet_w + left) * 4) as usize;
                    sheet_rgba[dst_off..dst_off + (tile_w * 4) as usize]
                        .copy_from_slice(&tile[src_off..src_off + (tile_w * 4) as usize]);
                }
            }

            let frame_name = format!("{name}@{time_label}");
            let ref_path = frames_dir.join(format!("{frame_name}.png"));
            let diff = compare_with_reference_png(&ref_path, &sheet_rgba, sheet_w, sheet_h);
            diff_rows.push((frame_name, diff));
        } else {
            panic!("unexpected golden fixture kind: {kind}");
        }
    }

    let render_elapsed_s = render_start.elapsed().as_secs_f64();

    // End-to-end kino_quality::check_scene with GpuFrameProvider reusing the SAME Metal compositor.
    let quality_start = Instant::now();
    let quality_scene_names = [
        "rectangle-corners",
        "text-layout",
        "gradients",
        "shadow-blur",
        "blend-modes",
        "masks",
        "color-grading",
        "caption-pop",
        "move-push-through-type",
        "move-karaoke-captions",
    ];

    let mut quality_fonts = FontRegistry::new();
    register_golden_fonts(&mut quality_fonts);

    let first_doc = parsed_docs_by_name[quality_scene_names[0]].0.clone();
    let mut provider = GpuFrameProvider::with_compositor(first_doc, comp).with_external(media);
    let mut quality_findings_total = 0usize;

    for scene_name in quality_scene_names {
        let (doc, scene_id) = parsed_docs_by_name
            .get(scene_name)
            .unwrap_or_else(|| panic!("missing golden scene `{scene_name}` for quality check"));
        provider.set_document(doc.clone());
        let scene = doc
            .scenes
            .iter()
            .find(|s| s.id == *scene_id)
            .expect("scene exists");
        let ctx = CheckContext::new()
            .with_frame_provider(&provider)
            .with_fonts(&quality_fonts);
        let opts = CheckOptions {
            pixels: true,
            sample_fps: Some(2.0),
            ..CheckOptions::full()
        };
        let report = check_scene(doc, scene, &opts, &ctx)
            .unwrap_or_else(|e| panic!("check_scene failed for `{scene_name}`: {e}"));
        assert_eq!(report.scene_id, *scene_id);
        quality_findings_total += report.findings.len();
    }
    let quality_elapsed_s = quality_start.elapsed().as_secs_f64();
    let total_elapsed_s = total_start.elapsed().as_secs_f64();

    // Print transparent pixel parity report.
    println!(
        "\n=== Phase 8 Golden-Scene Metal GPU Parity ({adapter_name}) ===\n\
         Entries: {total_entries} ({total_docs} docs) | Frames rendered: {total_frames_rendered} | Reference PNGs compared: {}\n\
         Render time: {render_elapsed_s:.2}s | Quality pixel check ({} scenes, {quality_findings_total} findings): {quality_elapsed_s:.2}s | Total: {total_elapsed_s:.2}s",
        diff_rows.len(),
        quality_scene_names.len()
    );
    let problems = golden_problems(&diff_rows, &read_fixture_json(LIMITS));

    if !diff_rows.is_empty() {
        let mut under_1pct = 0usize;
        let mut under_5pct = 0usize;
        let mut under_15pct = 0usize;
        let mut pct_sum = 0.0f64;
        let mut worst_pct = 0.0f64;
        let mut worst_name = String::new();
        let mut sorted = diff_rows;
        sorted.sort_by(|a, b| b.1.mismatch_pct.total_cmp(&a.1.mismatch_pct));

        println!(
            "{:<36} {:>9} {:>10} {:>10} {:>10}",
            "Frame", "Size", "Diff>8(%)", "MaxDelta", "MeanDelta"
        );
        for (fname, d) in &sorted {
            pct_sum += d.mismatch_pct;
            if d.mismatch_pct < 1.0 {
                under_1pct += 1;
            }
            if d.mismatch_pct < 5.0 {
                under_5pct += 1;
            }
            if d.mismatch_pct < 15.0 {
                under_15pct += 1;
            }
            if d.mismatch_pct >= worst_pct {
                worst_pct = d.mismatch_pct;
                worst_name = fname.clone();
            }
            println!(
                "{:<36} {:>4}x{:<4} {:>9.2}% {:>10} {:>10.2}",
                fname, d.width, d.height, d.mismatch_pct, d.max_delta, d.mean_delta
            );
        }
        let avg_pct = pct_sum / sorted.len() as f64;
        let median_pct = sorted[sorted.len() / 2].1.mismatch_pct;
        println!(
            "Summary ({} PNGs): <1%={under_1pct}, <5%={under_5pct}, <15%={under_15pct}, median={median_pct:.2}%, mean={avg_pct:.2}%, worst={worst_name} ({worst_pct:.2}%)",
            sorted.len()
        );
    }

    assert!(
        total_frames_rendered >= 80,
        "expected >= 80 rendered golden frames, got {total_frames_rendered}"
    );
    // No time limit here: the same work takes much longer on a shared CI Mac.
    assert!(
        problems.is_empty(),
        "The renderer now draws {} golden pictures differently. If you did not mean to change them, \
         fix the renderer. If you did, put the new numbers in \
         crates/kino-parity/fixtures/{LIMITS} and say why in the commit.\n  {}",
        problems.len(),
        problems.join("\n  ")
    );
}
