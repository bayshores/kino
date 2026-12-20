//! match_color {sceneId, layerId | layerIds, toId, at?} (`backend/agent/color-operation.mjs`, with
//! the math of `engine/effects/colorMatch.js`): grades footage so its color matches a reference
//! shot.
//!
//! Each layer (video or image) is sampled at 3 moments of its shown span, the reference at `at`
//! (scene seconds) or 3 moments of its own span. Frames come from the files through the stage's
//! media reader (the frames lift_dark draws from), at most 96 pixels wide, one FFmpeg at a time; a
//! file over 2048 pixels on its long side is refused (kino never decodes 4K). The grade is two
//! ordinary effects on the layer, named "Color match" (color-wheels) and "Color match saturation"
//! (hue-saturation); running match_color again on a layer replaces them. The match reads the
//! files' own pixels, so another grade already on the layer or the reference is not counted.
//!
//! The math is ported from ArtCraft's FilmCraft (github.com/storytold, MIT OR Apache-2.0, (c) the
//! ArtCraft authors), filmcraft/crates/render/src/color_match.rs, through colorMatch.js.

use std::collections::BTreeMap;

use kino_anim::create_effect_animation;
use kino_anim::playback::{media_frame_state, media_playback_range};
use kino_render_gpu::ExternalLayerSource;
use kino_schema::{Animation, Document, Layer, LayerType, Scene};
use kino_store::parse_media_source;
use serde_json::{Value, json};

use crate::reach_ops::Reached;
use crate::stage_media::StageMedia;

pub const HELP: &str = "match_color {layer | layers, to, at?}: grades footage (video or image layers) so its color matches the reference layer `to`: mixed sources read as one grade. kino reads 3 small frames of each layer (and of `to`, or its one frame at scene time `at`), measures shadows, midtones, highlights and saturation in Oklab, and solves the grade with skin tones kept within 8 degrees of hue. It adds two ordinary effects to each layer: color-wheels named \"Color match\" and hue-saturation named \"Color match saturation\"; running it again replaces them. It reads the files' own pixels, so another grade on the layer or on `to` is not counted; files over 2048 px are refused (import a 1080p copy). The receipt's color gives each layer's parameters and the color distance before and after.";

const WHEELS_NAME: &str = "Color match";
const SATURATION_NAME: &str = "Color match saturation";
const GRAIN_NAME: &str = "Color match grain";
const HALATION_NAME: &str = "Color match halation";
const ROLLOFF_NAME: &str = "Color match rolloff";
const MATCH_WIDTH: f64 = 96.0;
const MAX_SIDE: f64 = 2048.0;
const MAX_LAYERS: usize = 12;
const UNKNOWNS: usize = 10;
const LIMIT: f64 = 0.5;
const REGULARIZE: f64 = 0.02;
const LUMA: [f64; 3] = [0.2126, 0.7152, 0.0722];

/// JavaScript's Math.round (halves round up), to 2 and 3 decimals.
fn round2(value: f64) -> f64 {
    (value * 100.0 + 0.5).floor() / 100.0
}

fn round3(value: f64) -> f64 {
    let rounded = (value * 1000.0 + 0.5).floor() / 1000.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

// ---------------------------------------------------------------- the math (colorMatch.js)

/// Linear sRGB-primaries RGB to Oklab [L, a, b] (Bjorn Ottosson, 2020). FilmCraft `oklab`.
fn oklab(rgb: [f64; 3]) -> [f64; 3] {
    let [r, g, b] = rgb.map(|v| v.max(0.0));
    let l = (0.41222147 * r + 0.53633255 * g + 0.051445995 * b).cbrt();
    let m = (0.2119035 * r + 0.6806995 * g + 0.10739696 * b).cbrt();
    let s = (0.08830246 * r + 0.28171885 * g + 0.6299787 * b).cbrt();
    [
        0.21045426 * l + 0.7936178 * m - 0.004072047 * s,
        1.9779985 * l - 2.4285922 * m + 0.4505937 * s,
        0.025904037 * l + 0.78277177 * m - 0.80867577 * s,
    ]
}

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Shadow, midtone and highlight weights of an Oklab lightness. FilmCraft `tonal_weights`.
fn tonal_weights(lightness: f64) -> [f64; 3] {
    let shadows = smoothstep(0.55, 0.15, lightness);
    let highlights = smoothstep(0.45, 0.85, lightness);
    [shadows, (1.0 - shadows - highlights).max(0.0), highlights]
}

/// How much an Oklab color looks like skin, 0 to 1. FilmCraft `skin_weight`.
fn skin_weight([lightness, a, b]: [f64; 3]) -> f64 {
    let chroma = a.hypot(b);
    if !(0.02..=0.2).contains(&chroma) || !(0.25..=0.92).contains(&lightness) {
        return 0.0;
    }
    let hue = b.atan2(a).to_degrees();
    let off = if hue < 20.0 {
        20.0 - hue
    } else if hue > 75.0 {
        hue - 75.0
    } else {
        0.0
    };
    (1.0 - off / 10.0).clamp(0.0, 1.0)
}

fn srgb_to_linear(value: f64) -> f64 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn lift_gamma_gain(value: f64, lift: f64, gamma: f64, gain: f64) -> f64 {
    let base = (gain * (value + lift * (1.0 - value))).clamp(0.0, 1.0);
    base.powf(1.0 / gamma.max(0.01))
}

fn saturation_matrix(amount: f64) -> [[f64; 3]; 3] {
    std::array::from_fn(|row| {
        std::array::from_fn(|column| {
            LUMA[column] * (1.0 - amount) + if row == column { amount } else { 0.0 }
        })
    })
}

/// The 8-bit sRGB values of RGBA frames as [r, g, b] triplets; transparent pixels are left out.
fn frame_pixels(frames: &[Vec<u8>]) -> Vec<u8> {
    let mut list = Vec::new();
    for frame in frames {
        for px in frame.as_chunks::<4>().0 {
            if px[3] >= 8 {
                list.extend_from_slice(&px[..3]);
            }
        }
    }
    list
}

struct Stats {
    bands: [[f64; 4]; 3],
    chroma: f64,
    skin: [f64; 3],
}

struct Linear(Vec<f64>);

impl Linear {
    fn new() -> Self {
        Self(
            (0..4096)
                .map(|i| srgb_to_linear(i as f64 / 4095.0))
                .collect(),
        )
    }

    fn at(&self, value: f64) -> f64 {
        self.0[(value.clamp(0.0, 1.0) * 4095.0).round() as usize]
    }
}

/// Statistics of pixels, graded by `x` when given. FilmCraft `stats`.
fn color_stats(pixels: &[u8], x: Option<&[f64]>, skin_protect: bool, linear: &Linear) -> Stats {
    let grade = x.map(|x| {
        let tables: [Vec<f64>; 3] = std::array::from_fn(|c| {
            (0..256)
                .map(|v| lift_gamma_gain(v as f64 / 255.0, x[c], 1.0 + x[3 + c], 1.0 + x[6 + c]))
                .collect()
        });
        (tables, saturation_matrix(1.0 + x[9]))
    });
    let mut sums = [[0f64; 5]; 3];
    let (mut chroma, mut chroma_weight) = (0.0, 0.0);
    let mut skin = [0f64; 3];
    let count = pixels.len() / 3;
    for px in pixels.as_chunks::<3>().0 {
        let mut rgb = [px[0], px[1], px[2]].map(|v| v as f64 / 255.0);
        if let Some((tables, matrix)) = &grade {
            let graded = [
                tables[0][px[0] as usize],
                tables[1][px[1] as usize],
                tables[2][px[2] as usize],
            ];
            rgb = std::array::from_fn(|r| {
                matrix[r][0] * graded[0] + matrix[r][1] * graded[1] + matrix[r][2] * graded[2]
            });
        }
        let lab = oklab(rgb.map(|v| linear.at(v)));
        let skinness = skin_weight(lab);
        let color_weight = if skin_protect {
            1.0 - 0.8 * skinness
        } else {
            1.0
        };
        let weights = tonal_weights(lab[0]);
        for band in 0..3 {
            let (weight, sum) = (weights[band], &mut sums[band]);
            sum[0] += weight;
            sum[1] += weight * lab[0];
            sum[2] += weight * color_weight * lab[1];
            sum[3] += weight * color_weight * lab[2];
            sum[4] += weight * color_weight;
        }
        chroma += color_weight * lab[1].hypot(lab[2]);
        chroma_weight += color_weight;
        skin[0] += skinness * lab[1];
        skin[1] += skinness * lab[2];
        skin[2] += skinness;
    }
    let total = (count as f64).max(1.0);
    Stats {
        bands: sums.map(|[w, l, a, b, cw]| {
            [
                w / total,
                l / w.max(1e-9),
                a / cw.max(1e-9),
                b / cw.max(1e-9),
            ]
        }),
        chroma: chroma / chroma_weight.max(1e-9),
        skin: [
            skin[0] / skin[2].max(1e-9),
            skin[1] / skin[2].max(1e-9),
            skin[2] / total,
        ],
    }
}

/// The differences to make zero. FilmCraft `residuals`.
fn residuals(current: &Stats, reference: &Stats) -> Vec<f64> {
    let mut list = Vec::with_capacity(10);
    for band in 0..3 {
        let weight = (current.bands[band][0].min(reference.bands[band][0]) * 3.0)
            .clamp(0.0, 1.0)
            .sqrt();
        list.push((current.bands[band][1] - reference.bands[band][1]) * weight);
        list.push((current.bands[band][2] - reference.bands[band][2]) * weight * 2.0);
        list.push((current.bands[band][3] - reference.bands[band][3]) * weight * 2.0);
    }
    list.push((current.chroma - reference.chroma) * 2.0);
    list
}

/// Gaussian elimination with partial pivoting; None when singular. FilmCraft `solve_linear`.
fn solve_linear(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let size = b.len();
    for column in 0..size {
        let mut pivot = column;
        for row in column + 1..size {
            if a[row][column].abs() > a[pivot][column].abs() {
                pivot = row;
            }
        }
        if a[pivot][column].abs() < 1e-14 {
            return None;
        }
        a.swap(column, pivot);
        b.swap(column, pivot);
        for row in column + 1..size {
            let factor = a[row][column] / a[column][column];
            for k in column..size {
                a[row][k] -= factor * a[column][k];
            }
            b[row] -= factor * b[column];
        }
    }
    let mut x = vec![0.0; size];
    for row in (0..size).rev() {
        let sum: f64 = (row + 1..size).map(|k| a[row][k] * x[k]).sum();
        x[row] = (b[row] - sum) / a[row][row];
    }
    Some(x)
}

fn skin_hue(stats: &Stats) -> f64 {
    stats.skin[1].atan2(stats.skin[0]).to_degrees()
}

fn hue_distance(a: f64, b: f64) -> f64 {
    let d = (a - b).abs() % 360.0;
    if d > 180.0 { 360.0 - d } else { d }
}

/// Solves the grade that matches `current` pixels to a target Oklab `Stats`: (x, before, after).
/// FilmCraft `solve`.
fn solve_match_to_stats(current: &[u8], target: &Stats) -> (Vec<f64>, f64, f64) {
    let linear = Linear::new();
    let cost = |x: &[f64]| {
        let r = residuals(&color_stats(current, Some(x), true, &linear), target);
        let c = r.iter().map(|v| v * v).sum::<f64>()
            + REGULARIZE.powi(2) * x.iter().map(|v| v * v).sum::<f64>();
        (r, c)
    };
    let mut x = vec![0.0; UNKNOWNS];
    let (mut r, mut c) = cost(&x);
    let before = c.sqrt();
    let mut damping = 1e-3;
    for _ in 0..12 {
        let step = 1e-2;
        let mut jacobian = vec![vec![0.0; UNKNOWNS]; r.len()];
        for j in 0..UNKNOWNS {
            let mut moved = x.clone();
            moved[j] += step;
            let (shifted, _) = cost(&moved);
            for i in 0..r.len() {
                jacobian[i][j] = (shifted[i] - r[i]) / step;
            }
        }
        let mut a = vec![vec![0.0; UNKNOWNS]; UNKNOWNS];
        let mut g = [0.0; UNKNOWNS];
        for (i, row) in jacobian.iter().enumerate() {
            for p in 0..UNKNOWNS {
                g[p] += row[p] * r[i];
                for q in 0..UNKNOWNS {
                    a[p][q] += row[p] * row[q];
                }
            }
        }
        for p in 0..UNKNOWNS {
            g[p] += REGULARIZE.powi(2) * x[p];
            a[p][p] += REGULARIZE.powi(2) + damping * (1.0 + a[p][p]);
        }
        let Some(dx) = solve_linear(a, g.iter().map(|v| -v).collect()) else {
            break;
        };
        let next: Vec<f64> = x
            .iter()
            .zip(&dx)
            .map(|(v, d)| (v + d).clamp(-LIMIT, LIMIT))
            .collect();
        let tried = cost(&next);
        if tried.1 < c {
            let improved = c - tried.1;
            (r, c) = tried;
            x = next;
            damping = (damping * 0.3).max(1e-6);
            if improved < 1e-7 {
                break;
            }
        } else {
            damping *= 10.0;
            if damping > 1e4 {
                break;
            }
        }
    }
    // The shot's skin hue moves at most 8 degrees: the cast (each wheel's channels apart from
    // their mean) is scaled down until it does.
    let start = color_stats(current, None, true, &linear);
    if start.skin[2] > 0.002 {
        let scaled = |k: f64| -> Vec<f64> {
            x.iter()
                .enumerate()
                .map(|(index, value)| {
                    if index >= 9 {
                        return *value;
                    }
                    let group = index / 3 * 3;
                    let mean = (x[group] + x[group + 1] + x[group + 2]) / 3.0;
                    mean + k * (value - mean)
                })
                .collect()
        };
        let mut k = 1.0;
        for _ in 0..8 {
            let moved = color_stats(current, Some(&scaled(k)), true, &linear);
            if hue_distance(skin_hue(&moved), skin_hue(&start)) <= 8.0 {
                break;
            }
            k *= 0.7;
        }
        x = scaled(k);
        c = cost(&x).1;
    }
    (x, before, c.sqrt())
}

/// Solves the grade that matches `current` pixels to `reference` pixels: (x, before, after).
/// FilmCraft `solve`.
fn solve_match(current: &[u8], reference: &[u8]) -> (Vec<f64>, f64, f64) {
    let linear = Linear::new();
    let target = color_stats(reference, None, true, &linear);
    solve_match_to_stats(current, &target)
}

/// Build an Oklab 3-band target `Stats` directly from a [`kino_schema::GradeDna`].
fn stats_from_grade_dna(grade: &kino_schema::GradeDna) -> Stats {
    let band = |w: f64, b: kino_schema::OklabBand| {
        [
            w,
            f64::from(b.l).clamp(0.02, 0.98),
            f64::from(b.a).clamp(-0.35, 0.35),
            f64::from(b.b).clamp(-0.35, 0.35),
        ]
    };
    Stats {
        bands: [
            band(0.30, grade.shadows),
            band(0.42, grade.midtones),
            band(0.28, grade.highlights),
        ],
        chroma: f64::from(grade.chroma).clamp(0.0, 0.35),
        skin: [0.0, 0.0, 0.0],
    }
}

/// Solve Oklab 3-band lift/gamma/gain + saturation with <= 8-degree skin protection targeting
/// a [`kino_schema::GradeDna`].
pub(crate) fn solve_match_grade_dna(
    current: &[u8],
    grade: &kino_schema::GradeDna,
) -> (Vec<f64>, f64, f64) {
    let target = stats_from_grade_dna(grade);
    solve_match_to_stats(current, &target)
}

/// True when `to` targets Directing DNA (`"dna"`) or a cached reference (`"yt:<id>"`, `"file:<hash>"`).
pub(crate) fn is_dna_target(to: &str) -> bool {
    let trimmed = to.trim();
    trimmed.eq_ignore_ascii_case("dna")
        || trimmed.starts_with("yt:")
        || trimmed.starts_with("file:")
}

/// The solved unknowns as kino effect parameters: (color-wheels parameters, saturation).
fn match_parameters(x: &[f64]) -> (BTreeMap<String, Value>, f64) {
    let mut wheels = BTreeMap::new();
    for (index, channel) in ["Red", "Green", "Blue"].iter().enumerate() {
        wheels.insert(format!("lift{channel}"), json!(round3(x[index])));
        wheels.insert(format!("gamma{channel}"), json!(round3(x[3 + index])));
        wheels.insert(format!("gain{channel}"), json!(round3(x[6 + index])));
    }
    (wheels, round3(1.0 + x[9]))
}

// ---------------------------------------------------------------- the op

/// The scene times to sample a layer at: `at`, or 3 moments inside its shown span.
fn sample_times(scene: &Scene, layer: &Layer, at: Option<f64>) -> Vec<f64> {
    if let Some(at) = at {
        return vec![at];
    }
    let range = (layer.layer_type == LayerType::Video)
        .then(|| media_playback_range(layer, scene.duration))
        .flatten();
    let (start, end) = range.map_or((0.0, scene.duration), |r| (r.start, r.end));
    [0.2, 0.5, 0.8]
        .iter()
        .map(|f| start + (end - start) * f)
        .collect()
}

/// Small frames of a layer's file at scene times `times` (video) or its one picture (image).
fn layer_frames(
    svc: &crate::AgentService,
    media: &StageMedia,
    layer: &Layer,
    times: &[f64],
) -> Result<Vec<Vec<u8>>, String> {
    if !matches!(layer.layer_type, LayerType::Video | LayerType::Image) {
        return Err(format!(
            "match_color grades video and image layers; \"{}\" is a {} layer.",
            layer.name,
            serde_json::to_value(layer.layer_type)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default()
        ));
    }
    let missing = || {
        format!(
            "\"{}\" is not in kino's media library; import the file with project {{action:\"import\", file}} and use its src.",
            layer.name
        )
    };
    let parsed = parse_media_source(&layer.src).ok_or_else(missing)?;
    if !svc.media().media_path(&parsed.id).is_file() {
        return Err(missing());
    }
    let record = svc.media().read_record(&parsed.id).ok().flatten();
    let number = |key: &str| {
        record
            .as_ref()
            .and_then(|r| r.extra.get(key))
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
    };
    let file_width = number("width").unwrap_or(layer.width);
    let file_height = number("height").unwrap_or(layer.height);
    if file_width.max(file_height) > MAX_SIDE {
        return Err(format!(
            "\"{}\" is {file_width}\u{d7}{file_height}; match_color reads files up to {MAX_SIDE} px (no 4K decoding). Import a 1080p copy and use it.",
            layer.name
        ));
    }
    let width = MATCH_WIDTH.min(file_width).max(1.0);
    let unreadable = || format!("\"{}\": its file could not be read.", layer.name);
    if layer.layer_type == LayerType::Image {
        let height = (file_height * width / file_width).round().max(1.0);
        let frame = media
            .image_frame(&layer.id, &layer.src, 0.0, width as u32, height as u32)
            .ok_or_else(unreadable)?;
        return Ok(vec![frame.rgba.to_vec()]);
    }
    let height = ((file_height * width / file_width / 2.0).round() * 2.0).max(2.0);
    // One FFmpeg at a time. A time past the file's end reads its last known moment, or its first
    // frame when that cannot be read.
    let length = number("duration")
        .or((layer.media_source_duration > 0.0).then_some(layer.media_source_duration))
        .unwrap_or(0.0);
    times
        .iter()
        .map(|&time| {
            let at = media_frame_state(layer, time).source_time;
            let seconds = if length > 0.0 {
                at.min((length - 0.1).max(0.0))
            } else {
                at
            };
            let read = |t: f64| {
                media
                    .video_frame(&layer.id, &layer.src, t, width as u32, height as u32)
                    .map(|f| f.rgba.to_vec())
            };
            read(seconds)
                .or_else(|| (seconds > 0.0).then(|| read(0.0)).flatten())
                .ok_or_else(unreadable)
        })
        .collect()
}

pub fn apply(svc: &crate::AgentService, doc: &Document, op: &Value) -> Result<Reached, String> {
    apply_with_state(svc, doc, op, None, None)
}

/// Apply `match_color` / `color_match`, supporting both layer-to-layer pixel matching and
/// `to: "yt:<id>" | "file:<hash>" | "dna"` (targeting `RefDna.grade` / `DirectionDna.grade`
/// with optional `optics: true` film grain, halation, and black-lift rolloff).
pub(crate) fn apply_with_state(
    svc: &crate::AgentService,
    doc: &Document,
    op: &Value,
    state: Option<&kino_store::AgentState>,
    active_dna: Option<&kino_schema::DirectionDna>,
) -> Result<Reached, String> {
    let scene_id = op.get("sceneId").and_then(Value::as_str).unwrap_or("");
    let si = doc
        .scenes
        .iter()
        .position(|s| s.id == scene_id)
        .or((!doc.scenes.is_empty() && scene_id.is_empty()).then_some(0))
        .ok_or_else(|| format!("No scene \"{scene_id}\"."))?;
    let scene = &doc.scenes[si];
    let to = op
        .get("toId")
        .or_else(|| op.get("to"))
        .and_then(Value::as_str)
        .ok_or("match_color needs to: a reference layer, \"dna\", or \"yt:<id>\".")?;

    if is_dna_target(to) {
        return apply_to_grade_dna(svc, doc, si, op, to, state, active_dna);
    }

    let mut ids: Vec<String> = Vec::new();
    let listed = op.get("layerIds").and_then(Value::as_array);
    for id in listed
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .chain(op.get("layerId").and_then(Value::as_str))
    {
        if !ids.iter().any(|i| i == id) {
            ids.push(id.to_string());
        }
    }
    if ids.is_empty() {
        return Err("match_color needs layer or layers: the footage to grade.".into());
    }
    let at = match op.get("at") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_f64() {
            Some(t) if t >= 0.0 => Some(t),
            _ => {
                return Err(
                    "at is the scene time (seconds) of the reference frame, a number from 0."
                        .into(),
                );
            }
        },
    };
    if ids.len() > MAX_LAYERS {
        return Err(format!(
            "match_color grades at most {MAX_LAYERS} layers at once."
        ));
    }
    if ids.iter().any(|i| i == to) {
        return Err("match_color: to is the reference shot; leave it out of layers.".into());
    }
    let find = |id: &str| {
        scene
            .layers
            .iter()
            .find(|l| l.id == id)
            .ok_or_else(|| format!("No layer \"{id}\" in this scene."))
    };
    let media = StageMedia::new(svc.media());
    let reference = find(to)?;
    let target = frame_pixels(&layer_frames(
        svc,
        &media,
        reference,
        &sample_times(scene, reference, at),
    )?);
    if target.is_empty() {
        return Err(format!(
            "\"{}\" has no visible pixels to match.",
            reference.name
        ));
    }
    let mut next = doc.clone();
    let mut report = Vec::new();
    let mut summary = Vec::new();
    for id in &ids {
        let layer = find(id)?;
        let shot = frame_pixels(&layer_frames(
            svc,
            &media,
            layer,
            &sample_times(scene, layer, None),
        )?);
        if shot.is_empty() {
            return Err(format!(
                "\"{}\" has no visible pixels to match.",
                layer.name
            ));
        }
        let (x, before, after) = solve_match(&shot, &target);
        let (wheels, saturation) = match_parameters(&x);
        let target_layer = next.scenes[si]
            .layers
            .iter_mut()
            .find(|l| &l.id == id)
            .expect("found above");
        // An earlier match on the layer is replaced.
        target_layer
            .animations
            .retain(|a| !matches!(a.name(), WHEELS_NAME | SATURATION_NAME));
        let mut add = |key: &str, effect: &str, params: BTreeMap<String, Value>, name: &str| {
            let short = &uuid::Uuid::new_v4().simple().to_string()[..8];
            let animation_id = format!("{id}-{key}-{short}");
            create_effect_animation(
                effect,
                target_layer,
                0.0,
                scene.duration,
                animation_id,
                &params,
            )
            .map(|mut made| {
                made.name = name.to_string();
                target_layer.animations.push(Animation::Effect(made));
            })
            .map_err(|e| format!("The {effect} effect could not be made: {e}"))
        };
        add("color-match", "color-wheels", wheels.clone(), WHEELS_NAME)?;
        if (saturation - 1.0).abs() >= 0.01 {
            let params = BTreeMap::from([("saturation".to_string(), json!(saturation))]);
            add(
                "color-match-saturation",
                "hue-saturation",
                params,
                SATURATION_NAME,
            )?;
        }
        let distance = [round2(before * 100.0), round2(after * 100.0)];
        summary.push(format!(
            "{} matched to {}: color distance {} \u{2192} {}",
            layer.name, reference.name, distance[0], distance[1]
        ));
        report.push(json!({ "layer": layer.name, "wheels": wheels, "saturation": saturation, "distance": distance }));
    }
    let color = json!({ "to": reference.name, "layers": report, "summary": summary.join("; ") });
    Ok(Reached {
        document: next,
        notes: vec![format!("color: {color}")],
    })
}

fn apply_to_grade_dna(
    svc: &crate::AgentService,
    doc: &Document,
    si: usize,
    op: &Value,
    to: &str,
    state: Option<&kino_store::AgentState>,
    active_dna: Option<&kino_schema::DirectionDna>,
) -> Result<Reached, String> {
    let (grade, source_label) =
        crate::footage_compose::resolve_grade_dna(svc, state, op, to, active_dna)?;
    let optics = op.get("optics").and_then(Value::as_bool).unwrap_or(false);

    let scene = &doc.scenes[si];
    let mut ids: Vec<String> = Vec::new();
    let listed = op.get("layerIds").and_then(Value::as_array);
    for id in listed
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .chain(op.get("layerId").and_then(Value::as_str))
    {
        if !ids.iter().any(|i| i == id) {
            ids.push(id.to_string());
        }
    }
    if ids.is_empty() {
        ids = scene
            .layers
            .iter()
            .filter(|l| matches!(l.layer_type, LayerType::Video | LayerType::Image))
            .take(MAX_LAYERS)
            .map(|l| l.id.clone())
            .collect();
    }
    if ids.is_empty() {
        return Err("match_color: no video or image layers in this scene to grade.".into());
    }
    if ids.len() > MAX_LAYERS {
        return Err(format!(
            "match_color grades at most {MAX_LAYERS} layers at once."
        ));
    }

    let media = StageMedia::new(svc.media());
    let mut next = doc.clone();
    let mut report = Vec::new();
    let mut summary = Vec::new();
    let scene_duration = scene.duration;

    // Linear-HDR pipeline + optical finish on scene when optics matching is enabled.
    next.scenes[si].color_space = kino_schema::ColorSpace::LinearHdr;
    if optics {
        let mut fin = next.scenes[si].finish.clone().unwrap_or_default();
        if grade.grain > 0.01 {
            fin.grain = Some(round3(f64::from(grade.grain).clamp(0.0, 0.55)));
        }
        if grade.halation > 0.01 {
            fin.halation = Some(round3(f64::from(grade.halation).clamp(0.0, 0.75)));
        }
        if grade.black_lift > 0.005 {
            fin.black_lift = Some(round3(f64::from(grade.black_lift).clamp(0.0, 0.25)));
        }
        if grade.softness > 0.01 {
            fin.soften = Some(round3(f64::from(grade.softness).clamp(0.0, 0.45)));
        }
        next.scenes[si].finish = Some(fin);
    }

    let (_, _, _, halation_tint) = kino_blocks::world_palette_from_grade(&grade);

    for id in &ids {
        let layer = scene
            .layers
            .iter()
            .find(|l| &l.id == id)
            .ok_or_else(|| format!("No layer \"{id}\" in this scene."))?;
        let shot = layer_frames(svc, &media, layer, &sample_times(scene, layer, None))
            .ok()
            .map(|frames| frame_pixels(&frames))
            .filter(|px| !px.is_empty());

        let (wheels, saturation, contrast, distance) = if let Some(pixels) = shot {
            let (x, before, after) = solve_match_grade_dna(&pixels, &grade);
            let (mut wheels, sat) = match_parameters(&x);
            if grade.black_lift > 0.005 {
                wheels.insert(
                    "lift".to_string(),
                    json!(round3(f64::from(grade.black_lift).clamp(0.0, 0.25) * 0.45)),
                );
            }
            let contrast = round3(
                (0.88 + f64::from(grade.contrast_s).clamp(0.0, 1.0) * 0.36).clamp(0.85, 1.28),
            );
            (
                wheels,
                sat,
                contrast,
                [round2(before * 100.0), round2(after * 100.0)],
            )
        } else {
            let (wheels, sat, contrast) = kino_blocks::grade_dna_wheel_params(&grade, None);
            (wheels, sat, contrast, [0.0, 0.0])
        };

        let target_layer = next.scenes[si]
            .layers
            .iter_mut()
            .find(|l| &l.id == id)
            .expect("found above");
        target_layer.animations.retain(|a| {
            !matches!(
                a.name(),
                WHEELS_NAME | SATURATION_NAME | GRAIN_NAME | HALATION_NAME | ROLLOFF_NAME
            )
        });
        let mut add = |key: &str, effect: &str, params: BTreeMap<String, Value>, name: &str| {
            let short = &uuid::Uuid::new_v4().simple().to_string()[..8];
            let animation_id = format!("{id}-{key}-{short}");
            create_effect_animation(
                effect,
                target_layer,
                0.0,
                scene_duration,
                animation_id,
                &params,
            )
            .map(|mut made| {
                made.name = name.to_string();
                target_layer.animations.push(Animation::Effect(made));
            })
            .map_err(|e| format!("The {effect} effect could not be made: {e}"))
        };

        add("color-match", "color-wheels", wheels.clone(), WHEELS_NAME)?;
        if (saturation - 1.0).abs() >= 0.01 {
            let params = BTreeMap::from([("saturation".to_string(), json!(saturation))]);
            add(
                "color-match-saturation",
                "hue-saturation",
                params,
                SATURATION_NAME,
            )?;
        }
        if optics {
            if grade.grain > 0.02 {
                let params = BTreeMap::from([
                    (
                        "amount".to_string(),
                        json!(round3(f64::from(grade.grain).clamp(0.0, 0.55))),
                    ),
                    ("size".to_string(), json!(1.4)),
                    ("monochrome".to_string(), json!(true)),
                ]);
                add("color-match-grain", "grain", params, GRAIN_NAME)?;
            }
            if grade.halation > 0.02 {
                let params = BTreeMap::from([
                    (
                        "strength".to_string(),
                        json!(round3(f64::from(grade.halation).clamp(0.0, 0.85))),
                    ),
                    ("radius".to_string(), json!(24.0)),
                    ("color".to_string(), json!(halation_tint)),
                    ("colorMix".to_string(), json!(0.35)),
                ]);
                add("color-match-halation", "glow", params, HALATION_NAME)?;
            }
            if (contrast - 1.0).abs() >= 0.02 {
                let params = BTreeMap::from([("contrast".to_string(), json!(contrast))]);
                add("color-match-rolloff", "color-grade", params, ROLLOFF_NAME)?;
            }
        }

        summary.push(format!(
            "{} matched to {source_label} ({}{})",
            layer.name,
            grade.polarity.as_str(),
            if optics { ", optics" } else { "" }
        ));
        report.push(json!({
            "layer": layer.name,
            "polarity": grade.polarity.as_str(),
            "wheels": wheels,
            "saturation": saturation,
            "optics": optics,
            "distance": distance,
        }));
    }

    let color = json!({
        "to": source_label,
        "polarity": grade.polarity.as_str(),
        "colorSpace": "linear-hdr",
        "optics": optics,
        "layers": report,
        "summary": summary.join("; "),
    });
    Ok(Reached {
        document: next,
        notes: vec![format!("color: {color}")],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tinted(r: u8, g: u8, b: u8) -> Vec<u8> {
        (0..64u32)
            .flat_map(|i| {
                let ramp = (i * 3) as u8;
                [
                    r.saturating_add(ramp),
                    g.saturating_add(ramp),
                    b.saturating_add(ramp),
                ]
            })
            .collect()
    }

    #[test]
    fn a_tinted_shot_is_solved_toward_the_reference() {
        let (x, before, after) = solve_match(&tinted(40, 60, 120), &tinted(120, 70, 40));
        assert!(after < before * 0.5, "before {before}, after {after}");
        // The shot is blue and the reference warm: red lifts and blue drops.
        assert!(x[6] > x[8], "{x:?}");
        let (_, same_before, _) = solve_match(&tinted(80, 80, 80), &tinted(80, 80, 80));
        assert!(same_before < 1e-9);
    }

    #[test]
    fn grade_dna_solver_diverges_warm_daylight_vs_cool_nocturnal_with_skin_guard() {
        let neutral = tinted(90, 90, 90);
        let warm_paper = kino_schema::GradeDna {
            shadows: kino_schema::OklabBand::new(0.32, 0.02, 0.05),
            midtones: kino_schema::OklabBand::new(0.68, 0.03, 0.07),
            highlights: kino_schema::OklabBand::new(0.92, 0.02, 0.05),
            chroma: 0.11,
            black_lift: 0.08,
            white_rolloff: 0.35,
            contrast_s: 0.45,
            halation: 0.06,
            grain: 0.10,
            polarity: kino_schema::GradePolarity::Light,
            ..kino_schema::GradeDna::default()
        };
        let cool_nocturnal = kino_schema::GradeDna {
            shadows: kino_schema::OklabBand::new(0.14, -0.02, -0.08),
            midtones: kino_schema::OklabBand::new(0.36, -0.02, -0.06),
            highlights: kino_schema::OklabBand::new(0.78, 0.01, -0.04),
            chroma: 0.16,
            black_lift: 0.02,
            white_rolloff: 0.65,
            contrast_s: 0.85,
            halation: 0.45,
            grain: 0.35,
            polarity: kino_schema::GradePolarity::Dark,
            ..kino_schema::GradeDna::default()
        };

        let (xa, ba, aa) = solve_match_grade_dna(&neutral, &warm_paper);
        let (xb, bb, ab) = solve_match_grade_dna(&neutral, &cool_nocturnal);
        assert!(aa < ba, "warm grade should reduce residual ({ba} -> {aa})");
        assert!(ab < bb, "cool grade should reduce residual ({bb} -> {ab})");
        // Warm grade lifts red over blue; cool grade lifts blue over red.
        assert!(xa[6] - xa[8] > xb[6] - xb[8], "xa={xa:?} xb={xb:?}");
    }
}
