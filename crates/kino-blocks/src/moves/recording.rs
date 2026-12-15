//! Screen-recording move (`screen-recording`) and cursor move (`cursor`):
//! clamped spring click zooms, smoothed cursor path, click rings, typing speed ramps,
//! and compact recording telemetry normalization.
//! Ported from `engine/recording.js`, `engine/blocks/moves/cursor.js`,
//! and `engine/blocks/moves/recording.js`.

use std::collections::BTreeMap;

use kino_schema::{Cue, CueKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::formats::RectBox;
use crate::looks::{
    bool_param, custom_anim, entrance_anim, f64_param, kv_map, path_layer_val, round_n,
    shape_layer_val, str_param, video_layer_val,
};
use crate::moves::kit::{MoveContext, MoveInfo, MoveResult, finalize_move};

/// Default click zoom factor on screen recordings (`1.9x`).
pub const DEFAULT_CLICK_ZOOM: f64 = 1.9;
/// Default minimum gap between click zooms so camera does not thrash.
pub const DEFAULT_ZOOM_HOLD: f64 = 1.1;

/// One pointer sample `[t, x, y]` (normalized `0..=1` or pixel coordinates).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CursorSample {
    pub t: f64,
    pub x: f64,
    pub y: f64,
}

/// One click event in a screen recording.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClickEvent {
    pub t: f64,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub button: Option<String>,
}

/// One typing burst window in a screen recording.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TypingRun {
    pub start: f64,
    pub end: f64,
    pub keys: usize,
}

/// Compact screen recording telemetry.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingData {
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(default)]
    pub height: Option<f64>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub cursor: Vec<CursorSample>,
    #[serde(default)]
    pub clicks: Vec<ClickEvent>,
    #[serde(default)]
    pub key_times: Vec<f64>,
}

/// Clamped spring settle time in seconds from stiffness/damping (`engine/blocks/moves/recording.js`).
pub fn spring_seconds(stiffness: f64, damping: f64) -> f64 {
    let k = stiffness.clamp(40.0, 600.0);
    let d = damping.clamp(8.0, 80.0);
    let omega = k.sqrt();
    let zeta = d / (2.0 * omega);
    let settle = (4.2 / (zeta * omega).max(0.5)).clamp(0.18, 1.25);
    round_n(settle, 3)
}

/// Canonical cubic bezier easing array approximating a clamped spring zoom curve.
pub fn spring_ease(stiffness: f64, damping: f64) -> [f64; 4] {
    let k = stiffness.clamp(40.0, 600.0);
    let d = damping.clamp(8.0, 80.0);
    let zeta = d / (2.0 * k.sqrt());
    // Higher damping -> critically damped (no overshoot), lower -> crisp slight overshoot
    let y2 = if zeta >= 1.0 {
        1.0
    } else {
        round_n(1.0 + (1.0 - zeta).min(0.35) * 0.22, 3)
    };
    let x1 = round_n(
        (0.18 + (1.0 - (k - 40.0) / 560.0) * 0.12).clamp(0.12, 0.35),
        3,
    );
    let x2 = round_n((0.22 + zeta.min(1.4) * 0.14).clamp(0.18, 0.45), 3);
    [x1, 0.85, x2, y2]
}

/// Thin a cursor sample list by dropping colinear / near-stationary points within `tol`.
pub fn thin_path(samples: &[CursorSample], tol: f64) -> Vec<CursorSample> {
    if samples.len() <= 2 {
        return samples.to_vec();
    }
    let min_dist = tol.max(0.001);
    let mut out = Vec::with_capacity(samples.len());
    out.push(samples[0]);
    for &s in &samples[1..samples.len() - 1] {
        let prev = *out.last().unwrap();
        let dt = (s.t - prev.t).abs();
        let dist = (s.x - prev.x).hypot(s.y - prev.y);
        if dist >= min_dist || dt >= 0.4 {
            out.push(s);
        }
    }
    out.push(*samples.last().unwrap());
    out
}

/// Exponential moving-average smoothing of cursor samples (`smoothing` in `0..=0.95`).
pub fn smooth_cursor(samples: &[CursorSample], smoothing: f64) -> Vec<CursorSample> {
    if samples.len() <= 2 {
        return samples.to_vec();
    }
    let alpha = (1.0 - smoothing.clamp(0.0, 0.92)).clamp(0.08, 1.0);
    let mut out = Vec::with_capacity(samples.len());
    let mut x = samples[0].x;
    let mut y = samples[0].y;
    out.push(samples[0]);
    for &s in &samples[1..] {
        x = x + (s.x - x) * alpha;
        y = y + (s.y - y) * alpha;
        out.push(CursorSample {
            t: round_n(s.t, 3),
            x: round_n(x, 4),
            y: round_n(y, 4),
        });
    }
    out
}

/// Group rapid keystroke timestamps into typing runs (`max_gap` default 0.55s, min 3 keys).
pub fn typing_runs(key_times: &[f64], max_gap: f64) -> Vec<TypingRun> {
    if key_times.is_empty() {
        return Vec::new();
    }
    let mut sorted = key_times.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let gap = max_gap.max(0.15);
    let mut runs = Vec::new();
    let mut start = sorted[0];
    let mut end = sorted[0];
    let mut keys = 1usize;
    for &t in &sorted[1..] {
        if t - end <= gap {
            end = t;
            keys += 1;
        } else {
            if keys >= 3 && end > start + 0.25 {
                runs.push(TypingRun {
                    start: round_n(start, 3),
                    end: round_n(end, 3),
                    keys,
                });
            }
            start = t;
            end = t;
            keys = 1;
        }
    }
    if keys >= 3 && end > start + 0.25 {
        runs.push(TypingRun {
            start: round_n(start, 3),
            end: round_n(end, 3),
            keys,
        });
    }
    runs
}

/// True when the cursor has not moved for at least `idle_secs` around `t`.
pub fn cursor_hidden(samples: &[CursorSample], t: f64, idle_secs: f64) -> bool {
    if samples.len() < 2 {
        return false;
    }
    let window = idle_secs.max(0.4);
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut count = 0usize;
    for s in samples {
        if s.t >= t - window && s.t <= t {
            min_x = min_x.min(s.x);
            max_x = max_x.max(s.x);
            min_y = min_y.min(s.y);
            max_y = max_y.max(s.y);
            count += 1;
        }
    }
    count >= 2 && (max_x - min_x).hypot(max_y - min_y) < 0.002
}

/// Compact raw recording telemetry by thinning the cursor path and sorting clicks/keys.
pub fn compact_recording(raw: &RecordingData) -> RecordingData {
    let mut cursor = raw.cursor.clone();
    cursor.sort_by(|a, b| a.t.total_cmp(&b.t));
    let thinned = thin_path(&cursor, 0.004);
    let mut clicks = raw.clicks.clone();
    clicks.sort_by(|a, b| a.t.total_cmp(&b.t));
    let mut key_times = raw.key_times.clone();
    key_times.sort_by(|a, b| a.total_cmp(b));
    RecordingData {
        width: raw.width,
        height: raw.height,
        duration: raw.duration,
        cursor: thinned,
        clicks,
        key_times,
    }
}

/// One planned clamped spring zoom segment centered around a click.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoomSegment {
    pub start: f64,
    pub peak: f64,
    pub end: f64,
    pub focus_x: f64,
    pub focus_y: f64,
    pub zoom: f64,
}

/// Plan non-overlapping clamped click zoom segments from recording clicks.
pub fn auto_zooms(
    clicks: &[ClickEvent],
    duration: f64,
    zoom: f64,
    hold: f64,
    settle: f64,
) -> Vec<ZoomSegment> {
    if clicks.is_empty() {
        return Vec::new();
    }
    let z = zoom.clamp(1.15, 3.2);
    let hold_s = hold.max(0.45);
    let settle_s = settle.clamp(0.18, 1.0);
    let mut sorted = clicks.to_vec();
    sorted.sort_by(|a, b| a.t.total_cmp(&b.t));

    let mut segs: Vec<ZoomSegment> = Vec::new();
    for c in sorted {
        let start = (c.t - settle_s * 0.45).max(0.0);
        let peak = c.t.max(start + 0.08);
        let end = (c.t + hold_s + settle_s).min(duration.max(c.t + 0.4));
        if let Some(last) = segs.last_mut()
            && start < last.end + 0.25
        {
            // Merge nearby clicks into an extended clamped zoom pan
            last.end = round_n(last.end.max(end), 3);
            last.focus_x = round_n((last.focus_x + c.x) * 0.5, 4);
            last.focus_y = round_n((last.focus_y + c.y) * 0.5, 4);
            continue;
        }
        segs.push(ZoomSegment {
            start: round_n(start, 3),
            peak: round_n(peak, 3),
            end: round_n(end, 3),
            focus_x: round_n(c.x.clamp(0.05, 0.95), 4),
            focus_y: round_n(c.y.clamp(0.05, 0.95), 4),
            zoom: round_n(z, 3),
        });
    }
    segs
}

/// SVG path for a crisp vector cursor pointer (`arrow`, `hand`, `dot`, `ring`).
pub fn pointer_path(style: &str) -> &'static str {
    match style {
        "hand" => {
            "M12 2C13.1 2 14 2.9 14 4V11H15.5C16.6 11 17.5 11.9 17.5 13V18.5C17.5 21 15.5 23 13 23H9C6.8 23 5 21.2 5 19V13.5C5 12.4 5.9 11.5 7 11.5H10V4C10 2.9 10.9 2 12 2Z"
        }
        "dot" => "M16 4A12 12 0 1 1 15.99 4Z",
        "ring" => "M16 3A13 13 0 1 1 15.99 3Z",
        _ => "M3 2L22 14L13.5 15.8L17.2 24.5L13.6 26L9.8 17.4L3 23Z",
    }
}

/// Clamp zoomed `(x, y)` translation so the recording frame never exposes empty canvas edges.
pub fn clamp_zoom_offset(box_rect: RectBox, focus_nx: f64, focus_ny: f64, zoom: f64) -> (f64, f64) {
    let max_dx = box_rect.width * (zoom - 1.0) * 0.5;
    let max_dy = box_rect.height * (zoom - 1.0) * 0.5;
    let raw_dx = (0.5 - focus_nx.clamp(0.0, 1.0)) * box_rect.width * (zoom - 1.0);
    let raw_dy = (0.5 - focus_ny.clamp(0.0, 1.0)) * box_rect.height * (zoom - 1.0);
    (
        round_n(box_rect.x + raw_dx.clamp(-max_dx, max_dx), 1),
        round_n(box_rect.y + raw_dy.clamp(-max_dy, max_dy), 1),
    )
}

fn parse_recording_from_params(
    params: &BTreeMap<String, Value>,
    default_dur: f64,
) -> RecordingData {
    if let Some(rec_val) = params.get("recording")
        && let Ok(rec) = serde_json::from_value::<RecordingData>(rec_val.clone())
    {
        return compact_recording(&rec);
    }
    // Synthesize a clean deterministic default cursor & click demo if none supplied
    let mut rec = RecordingData {
        width: Some(1920.0),
        height: Some(1080.0),
        duration: Some(default_dur),
        cursor: vec![
            CursorSample {
                t: 0.0,
                x: 0.25,
                y: 0.35,
            },
            CursorSample {
                t: default_dur * 0.3,
                x: 0.62,
                y: 0.44,
            },
            CursorSample {
                t: default_dur * 0.65,
                x: 0.48,
                y: 0.64,
            },
            CursorSample {
                t: default_dur,
                x: 0.72,
                y: 0.52,
            },
        ],
        clicks: vec![
            ClickEvent {
                t: round_n(default_dur * 0.3, 3),
                x: 0.62,
                y: 0.44,
                button: Some("left".to_string()),
            },
            ClickEvent {
                t: round_n(default_dur * 0.68, 3),
                x: 0.48,
                y: 0.64,
                button: Some("left".to_string()),
            },
        ],
        key_times: Vec::new(),
    };
    if let Some(clicks_val) = params.get("clicks")
        && let Ok(clicks) = serde_json::from_value::<Vec<ClickEvent>>(clicks_val.clone())
        && !clicks.is_empty()
    {
        rec.clicks = clicks;
    }
    compact_recording(&rec)
}

/// Execute the `screen-recording` move: video frame, clamped spring click zooms,
/// smoothed vector cursor, animated click rings, typing speed ramps, and click cues.
pub fn run_screen_recording(
    info: &MoveInfo,
    resolved_from: &str,
    params: &BTreeMap<String, Value>,
    ctx: &MoveContext,
    seed: u32,
) -> MoveResult {
    let t0 = round_n(ctx.start.max(0.0), 3);
    let dur = round_n(
        ctx.duration
            .unwrap_or_else(|| f64_param(params, "duration", 4.5))
            .max(1.2),
        3,
    );
    let box_rect = ctx.target_box("full");
    let src = str_param(params, "src", str_param(params, "media", "recording.mp4"));
    let zoom_factor = f64_param(params, "zoom", DEFAULT_CLICK_ZOOM).clamp(1.1, 3.0);
    let hold = f64_param(params, "hold", DEFAULT_ZOOM_HOLD).clamp(0.4, 3.0);
    let stiffness = f64_param(params, "stiffness", 190.0);
    let damping = f64_param(params, "damping", 26.0);
    let smoothing = f64_param(params, "smoothing", 0.55);
    let show_cursor = bool_param(params, "cursor", true);
    let show_rings = bool_param(params, "clickRings", true);
    let pointer_style = str_param(params, "pointerStyle", "arrow");

    let rec = parse_recording_from_params(params, dur);
    let settle = spring_seconds(stiffness, damping);
    let ease_curve = spring_ease(stiffness, damping);
    let zooms = auto_zooms(&rec.clicks, dur, zoom_factor, hold, settle);
    let smoothed = smooth_cursor(&rec.cursor, smoothing);
    let typing = typing_runs(&rec.key_times, 0.55);

    let pfx = format!("sr-{seed:06x}");
    let mut video_anims = Vec::new();
    let mut cues = Vec::new();

    for (i, z) in zooms.iter().enumerate() {
        let (tx, ty) = clamp_zoom_offset(box_rect, z.focus_x, z.focus_y, z.zoom);
        let z_in_start = round_n(t0 + z.start, 3);
        let z_in_dur = round_n((z.peak - z.start).max(settle * 0.5).min(settle), 3);
        let z_out_start = round_n((t0 + z.end - settle).max(z_in_start + z_in_dur + 0.15), 3);
        let z_out_dur = round_n(settle.min((t0 + dur - z_out_start).max(0.15)), 3);

        video_anims.push(json!({
            "id": format!("{pfx}-zin-{i}"),
            "name": format!("Click Zoom In {}", i + 1),
            "kind": "custom",
            "start": z_in_start,
            "duration": z_in_dur,
            "easing": ease_curve,
            "from": { "x": box_rect.x, "y": box_rect.y, "scaleX": 1.0, "scaleY": 1.0 },
            "to": { "x": tx, "y": ty, "scaleX": z.zoom, "scaleY": z.zoom }
        }));
        video_anims.push(json!({
            "id": format!("{pfx}-zout-{i}"),
            "name": format!("Click Zoom Out {}", i + 1),
            "kind": "custom",
            "start": z_out_start,
            "duration": z_out_dur,
            "easing": ease_curve,
            "from": { "x": tx, "y": ty, "scaleX": z.zoom, "scaleY": z.zoom },
            "to": { "x": box_rect.x, "y": box_rect.y, "scaleX": 1.0, "scaleY": 1.0 }
        }));
        cues.push(Cue {
            name: format!("click-{}", i + 1),
            time: round_n(t0 + z.peak, 3),
            kind: CueKind::Marker,
            layer: Some(format!("{pfx}-video")),
            media: Some(z.peak),
            weight: Some(1.0),
            band: None,
            rank: None,
            downbeat: None,
            fitted: None,
            extra: BTreeMap::new(),
        });
    }

    // Typing speed-ramp metadata cues
    for (i, run) in typing.iter().enumerate() {
        cues.push(Cue {
            name: format!("typing-{}", i + 1),
            time: round_n(t0 + run.start, 3),
            kind: CueKind::Marker,
            layer: Some(format!("{pfx}-video")),
            media: Some(run.start),
            weight: Some(0.6),
            band: None,
            rank: None,
            downbeat: None,
            fitted: None,
            extra: BTreeMap::new(),
        });
    }

    let mut layers = Vec::new();
    // Background frame/bezel
    layers.push(shape_layer_val(
        &format!("{pfx}-frame"),
        "rectangle",
        "Recording Frame",
        box_rect,
        &ctx.style.palette.surface,
        Some(ctx.style.spacing.radius),
        "ui",
        vec![],
    ));

    // Recording video layer
    layers.push(video_layer_val(
        &format!("{pfx}-video"),
        "Screen Recording",
        src,
        box_rect,
        t0,
        0.0,
        Some(dur),
        "hero",
        video_anims,
    ));

    // Click ring burst layers
    if show_rings {
        for (i, c) in rec.clicks.iter().enumerate() {
            let rx = box_rect.x + c.x.clamp(0.0, 1.0) * box_rect.width;
            let ry = box_rect.y + c.y.clamp(0.0, 1.0) * box_rect.height;
            let ring_sz = (48.0 * ctx.style.scale).round().max(24.0);
            let ring_box = RectBox::new(rx - ring_sz * 0.5, ry - ring_sz * 0.5, ring_sz, ring_sz);
            let ct = round_n(t0 + c.t, 3);
            layers.push(shape_layer_val(
                &format!("{pfx}-ring-{i}"),
                "ellipse",
                &format!("Click Ring {}", i + 1),
                ring_box,
                &ctx.style.palette.accent,
                None,
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-ring-pop-{i}"),
                    "Click Ring Burst",
                    ct,
                    0.34,
                    "expo-out",
                    kv_map(&[
                        ("opacity", json!(0.85)),
                        ("scaleX", json!(0.35)),
                        ("scaleY", json!(0.35)),
                    ]),
                    kv_map(&[
                        ("opacity", json!(0.0)),
                        ("scaleX", json!(1.9)),
                        ("scaleY", json!(1.9)),
                    ]),
                )],
            ));
        }
    }

    // Smoothed vector cursor layer
    if show_cursor && !smoothed.is_empty() {
        let cur_sz = (32.0 * ctx.style.scale).round().max(18.0);
        let first = smoothed[0];
        let start_x = round_n(box_rect.x + first.x * box_rect.width, 1);
        let start_y = round_n(box_rect.y + first.y * box_rect.height, 1);
        let mut cursor_anims = Vec::new();
        for (i, pair) in smoothed.windows(2).enumerate() {
            let seg_dur = (pair[1].t - pair[0].t).max(0.05);
            let x0 = round_n(box_rect.x + pair[0].x * box_rect.width, 1);
            let y0 = round_n(box_rect.y + pair[0].y * box_rect.height, 1);
            let x1 = round_n(box_rect.x + pair[1].x * box_rect.width, 1);
            let y1 = round_n(box_rect.y + pair[1].y * box_rect.height, 1);
            cursor_anims.push(custom_anim(
                &format!("{pfx}-cur-{i}"),
                "Cursor Move",
                t0 + pair[0].t,
                seg_dur,
                "smooth",
                kv_map(&[("x", json!(x0)), ("y", json!(y0))]),
                kv_map(&[("x", json!(x1)), ("y", json!(y1))]),
            ));
        }
        layers.push(path_layer_val(
            &format!("{pfx}-cursor"),
            "Pointer Cursor",
            RectBox::new(start_x, start_y, cur_sz, cur_sz),
            pointer_path(pointer_style),
            "#FFFFFF",
            Some("#0B0E14"),
            2.0,
            "ui",
            cursor_anims,
        ));
    }

    finalize_move(
        info,
        resolved_from,
        params,
        ctx,
        seed,
        t0,
        dur,
        layers,
        Vec::new(),
        cues,
    )
}

/// Execute the standalone `cursor` move (animated pointer glide + click ring pulse).
pub fn run_cursor(
    info: &MoveInfo,
    resolved_from: &str,
    params: &BTreeMap<String, Value>,
    ctx: &MoveContext,
    seed: u32,
) -> MoveResult {
    let t0 = round_n(ctx.start.max(0.0), 3);
    let dur = round_n(
        ctx.duration
            .unwrap_or_else(|| f64_param(params, "duration", 1.4))
            .max(0.35),
        3,
    );
    let box_rect = ctx.target_box("full");
    let pointer_style = str_param(params, "style", "arrow");
    let from_x = f64_param(params, "fromX", box_rect.x + box_rect.width * 0.2);
    let from_y = f64_param(params, "fromY", box_rect.y + box_rect.height * 0.72);
    let to_x = f64_param(params, "toX", box_rect.cx());
    let to_y = f64_param(params, "toY", box_rect.cy());
    let click = bool_param(params, "click", true);
    let sz = (34.0 * ctx.style.scale).round().max(20.0);
    let pfx = format!("cur-{seed:06x}");

    let move_dur = round_n(dur * 0.62, 3);
    let mut layers = Vec::new();
    layers.push(path_layer_val(
        &format!("{pfx}-ptr"),
        "Cursor Pointer",
        RectBox::new(from_x, from_y, sz, sz),
        pointer_path(pointer_style),
        "#FFFFFF",
        Some("#0B0E14"),
        2.0,
        "ui",
        vec![
            entrance_anim(
                &format!("{pfx}-in"),
                "Cursor Appear",
                t0,
                0.16,
                "expo-out",
                kv_map(&[("opacity", json!(0.0))]),
                kv_map(&[("opacity", json!(1.0))]),
            ),
            custom_anim(
                &format!("{pfx}-glide"),
                "Cursor Glide",
                t0,
                move_dur,
                "in-out",
                kv_map(&[
                    ("x", json!(round_n(from_x, 1))),
                    ("y", json!(round_n(from_y, 1))),
                ]),
                kv_map(&[
                    ("x", json!(round_n(to_x, 1))),
                    ("y", json!(round_n(to_y, 1))),
                ]),
            ),
        ],
    ));

    if click {
        let ring_sz = (52.0 * ctx.style.scale).round().max(26.0);
        layers.push(shape_layer_val(
            &format!("{pfx}-ring"),
            "ellipse",
            "Click Ring",
            RectBox::new(to_x - ring_sz * 0.5, to_y - ring_sz * 0.5, ring_sz, ring_sz),
            &ctx.style.palette.accent,
            None,
            "decor",
            vec![custom_anim(
                &format!("{pfx}-click"),
                "Click Pulse",
                round_n(t0 + move_dur, 3),
                0.36,
                "expo-out",
                kv_map(&[
                    ("opacity", json!(0.85)),
                    ("scaleX", json!(0.3)),
                    ("scaleY", json!(0.3)),
                ]),
                kv_map(&[
                    ("opacity", json!(0.0)),
                    ("scaleX", json!(1.85)),
                    ("scaleY", json!(1.85)),
                ]),
            )],
        ));
    }

    finalize_move(
        info,
        resolved_from,
        params,
        ctx,
        seed,
        t0,
        dur,
        layers,
        Vec::new(),
        Vec::new(),
    )
}
