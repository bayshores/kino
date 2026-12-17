//! Creative planning and measurement helpers: `style_spec`, `subject_room`, `move_picks`,
//! `ask_words`, `board_measure`, `cut_facts`, `scene_shots`, `source_view`, and `type_kinds`.
//! Ported from `engine/{styleSpec,subjectRoom,movePicks,askWords,boardMeasure,cutFacts,
//! sceneShots,sourceView,typeKinds}.js`.

use std::collections::BTreeSet;

use kino_schema::{Layer, LayerType, Scene};
use serde::{Deserialize, Serialize};

use crate::formats::{RectBox, is_portrait_frame, safe_area};
use crate::looks::round_n;

// ---------------------------------------------------------------------------
// 1. Style Spec (`engine/styleSpec.js`)
// ---------------------------------------------------------------------------

/// Style family direction lock extracted from a user brief or style prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectionLock {
    pub family: String,
    pub look: String,
    pub pace_min: f64,
    pub pace_max: f64,
    pub type_scale: f64,
    pub notes: Vec<String>,
}

/// Numeric signature ranges for one visual direction family.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureRanges {
    pub cut_min: f64,
    pub cut_max: f64,
    pub motion_share_min: f64,
    pub motion_share_max: f64,
    pub contrast_min: f64,
}

const KNOWN_FAMILIES: [(&str, &str, SignatureRanges); 5] = [
    (
        "crisp",
        "crisp",
        SignatureRanges {
            cut_min: 1.4,
            cut_max: 3.4,
            motion_share_min: 0.25,
            motion_share_max: 0.65,
            contrast_min: 4.5,
        },
    ),
    (
        "editorial",
        "editorial",
        SignatureRanges {
            cut_min: 1.8,
            cut_max: 4.2,
            motion_share_min: 0.18,
            motion_share_max: 0.5,
            contrast_min: 5.0,
        },
    ),
    (
        "bold",
        "bold",
        SignatureRanges {
            cut_min: 0.6,
            cut_max: 2.2,
            motion_share_min: 0.4,
            motion_share_max: 0.85,
            contrast_min: 6.0,
        },
    ),
    (
        "calm",
        "calm",
        SignatureRanges {
            cut_min: 2.4,
            cut_max: 5.5,
            motion_share_min: 0.12,
            motion_share_max: 0.4,
            contrast_min: 4.5,
        },
    ),
    (
        "data",
        "data",
        SignatureRanges {
            cut_min: 1.6,
            cut_max: 3.6,
            motion_share_min: 0.2,
            motion_share_max: 0.55,
            contrast_min: 5.0,
        },
    ),
];

/// Return the matched style family name if `text` explicitly names a direction family.
pub fn names_family(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    for (fam, _, _) in KNOWN_FAMILIES {
        if lower.contains(fam) {
            return Some(fam);
        }
    }
    if lower.contains("minimal") || lower.contains("quiet") || lower.contains("soft") {
        return Some("calm");
    }
    if lower.contains("magazine") || lower.contains("serif") || lower.contains("warm") {
        return Some("editorial");
    }
    if lower.contains("hype")
        || lower.contains("kinetic")
        || lower.contains("fast")
        || lower.contains("punchy")
    {
        return Some("bold");
    }
    if lower.contains("chart") || lower.contains("metric") || lower.contains("dashboard") {
        return Some("data");
    }
    None
}

/// Signature quantitative bounds for a visual family.
pub fn signature_ranges(family: &str) -> SignatureRanges {
    let lower = family.trim().to_ascii_lowercase();
    KNOWN_FAMILIES
        .iter()
        .find(|(f, _, _)| *f == lower)
        .map(|(_, _, r)| *r)
        .unwrap_or(KNOWN_FAMILIES[0].2)
}

/// Derive a direction lock from free-form creative prompt text.
pub fn direction_lock(prompt: &str) -> DirectionLock {
    let family = names_family(prompt).unwrap_or("crisp");
    let ranges = signature_ranges(family);
    let type_scale = match family {
        "bold" => 1.15,
        "editorial" => 1.05,
        "calm" => 0.94,
        _ => 1.0,
    };
    DirectionLock {
        family: family.to_string(),
        look: family.to_string(),
        pace_min: ranges.cut_min,
        pace_max: ranges.cut_max,
        type_scale,
        notes: vec![
            format!("family: {family}"),
            format!("cuts: {:.1}s to {:.1}s", ranges.cut_min, ranges.cut_max),
        ],
    }
}

/// Structured style context bundle derived from a prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StyleContext {
    pub lock: DirectionLock,
    pub ranges: SignatureRanges,
    pub summary: String,
}

pub fn style_context(prompt: &str) -> StyleContext {
    let lock = direction_lock(prompt);
    let ranges = signature_ranges(&lock.family);
    let summary = style_line(&lock);
    StyleContext {
        lock,
        ranges,
        summary,
    }
}

/// Compact one-line description of a `DirectionLock`.
pub fn style_line(lock: &DirectionLock) -> String {
    format!(
        "{} look, cuts {:.1}-{:.1}s, type scale {:.2}x",
        lock.family, lock.pace_min, lock.pace_max, lock.type_scale
    )
}

// ---------------------------------------------------------------------------
// 2. Subject Room (`engine/subjectRoom.js`)
// ---------------------------------------------------------------------------

/// Clear margin room around a subject box inside a frame (`top`, `bottom`, `left`, `right`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubjectRoom {
    pub top: f64,
    pub bottom: f64,
    pub left: f64,
    pub right: f64,
    pub best_side: &'static str,
    pub best_rect: RectBox,
}

/// Measure available negative space on each side of `subject` inside `frame`'s safe area.
pub fn subject_room(frame_w: f64, frame_h: f64, subject: RectBox) -> SubjectRoom {
    let safe = safe_area(frame_w, frame_h);
    let top = (subject.y - safe.y).max(0.0);
    let bottom = (safe.bottom() - subject.bottom()).max(0.0);
    let left = (subject.x - safe.x).max(0.0);
    let right = (safe.right() - subject.right()).max(0.0);

    let candidates = [
        (
            "top",
            top * safe.width,
            RectBox::new(safe.x, safe.y, safe.width, top),
        ),
        (
            "bottom",
            bottom * safe.width,
            RectBox::new(safe.x, subject.bottom().max(safe.y), safe.width, bottom),
        ),
        (
            "left",
            left * safe.height,
            RectBox::new(safe.x, safe.y, left, safe.height),
        ),
        (
            "right",
            right * safe.height,
            RectBox::new(subject.right().max(safe.x), safe.y, right, safe.height),
        ),
    ];
    let best = candidates
        .iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .copied()
        .unwrap_or(candidates[0]);

    SubjectRoom {
        top: round_n(top, 1),
        bottom: round_n(bottom, 1),
        left: round_n(left, 1),
        right: round_n(right, 1),
        best_side: best.0,
        best_rect: best.2,
    }
}

/// Plan a text placement box in the largest clear side around `subject`.
pub fn plan_around(frame_w: f64, frame_h: f64, subject: RectBox, pad: f64) -> RectBox {
    let room = subject_room(frame_w, frame_h, subject);
    let r = room.best_rect;
    let p = pad.max(0.0);
    RectBox::new(
        (r.x + p).round(),
        (r.y + p).round(),
        (r.width - p * 2.0).max(40.0).round(),
        (r.height - p * 2.0).max(32.0).round(),
    )
}

/// Compute a smooth follow offset `(dx, dy)` keeping a floating callout anchored next to `subject`.
pub fn plan_follow(
    frame_w: f64,
    frame_h: f64,
    subject: RectBox,
    offset_x: f64,
    offset_y: f64,
) -> (f64, f64) {
    let safe = safe_area(frame_w, frame_h);
    let x = (subject.cx() + offset_x).clamp(safe.x, safe.right());
    let y = (subject.cy() + offset_y).clamp(safe.y, safe.bottom());
    (round_n(x, 1), round_n(y, 1))
}

// ---------------------------------------------------------------------------
// 3. Move Picks (`engine/movePicks.js`)
// ---------------------------------------------------------------------------

/// Classify shot kinds from tags or scene content (`talking`, `action`, `screen`, `broll`, `title`).
pub fn shot_kinds(tags: &[&str]) -> Vec<&'static str> {
    let mut kinds = Vec::new();
    for t in tags {
        let lower = t.to_ascii_lowercase();
        let k = if lower.contains("talk") || lower.contains("face") || lower.contains("speaker") {
            "talking"
        } else if lower.contains("screen") || lower.contains("ui") || lower.contains("app") {
            "screen"
        } else if lower.contains("action") || lower.contains("sport") || lower.contains("fast") {
            "action"
        } else if lower.contains("title") || lower.contains("text") || lower.contains("card") {
            "title"
        } else {
            "broll"
        };
        if !kinds.contains(&k) {
            kinds.push(k);
        }
    }
    if kinds.is_empty() {
        kinds.push("broll");
    }
    kinds
}

/// Assign narrative roles (`hook`, `beat`, `detail`, `payoff`) across a sequence of `count` shots.
pub fn shot_roles(count: usize) -> Vec<&'static str> {
    if count == 0 {
        return Vec::new();
    }
    if count == 1 {
        return vec!["hook"];
    }
    let mut roles = Vec::with_capacity(count);
    for i in 0..count {
        let r = if i == 0 {
            "hook"
        } else if i + 1 == count {
            "payoff"
        } else if i % 2 == 1 {
            "detail"
        } else {
            "beat"
        };
        roles.push(r);
    }
    roles
}

/// Recommend move names tailored to a shot kind and narrative role.
pub fn picks_for(kind: &str, role: &str) -> Vec<&'static str> {
    match (kind, role) {
        ("screen", _) => vec![
            "screen-recording",
            "window-punch-in",
            "cursor",
            "lift-focus",
        ],
        ("title", "hook") => vec!["word-panel", "push-through-type", "headline-write"],
        ("title", _) => vec!["headline-write", "masked-type", "type-on"],
        ("talking", "hook") => vec!["punch-in", "caption-words", "perceive-insert"],
        ("talking", _) => vec!["caption-words", "draw-on", "status-line"],
        ("action", "hook") => vec!["whip-pan", "velocity", "rgb-split-hit", "flash"],
        ("action", _) => vec!["speed-ramp", "freeze-shutter", "shake", "accent-hit"],
        (_, "payoff") => vec!["logo-settle", "headline-write", "light-sweep"],
        _ => vec!["punch-in", "light-leak", "zoom-blur"],
    }
}

/// Pick one recommended move list per shot across a storyboard.
pub fn board_picks(shot_tag_lists: &[Vec<String>]) -> Vec<Vec<&'static str>> {
    let roles = shot_roles(shot_tag_lists.len());
    shot_tag_lists
        .iter()
        .enumerate()
        .map(|(i, tags)| {
            let refs: Vec<&str> = tags.iter().map(String::as_str).collect();
            let kinds = shot_kinds(&refs);
            picks_for(kinds[0], roles[i])
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 4. Ask Words (`engine/askWords.js`)
// ---------------------------------------------------------------------------

const STOP_WORDS: [&str; 18] = [
    "the", "and", "for", "with", "that", "this", "from", "into", "your", "about", "make", "video",
    "clip", "edit", "some", "more", "very", "just",
];

/// Extract meaningful lowercase content keywords from a user's creative ask.
pub fn ask_words(ask: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in ask.chars().chain(std::iter::once(' ')) {
        if ch.is_alphanumeric() || ch == '-' {
            cur.push(ch.to_ascii_lowercase());
        } else if !cur.is_empty() {
            if cur.len() >= 3 && !STOP_WORDS.contains(&cur.as_str()) && seen.insert(cur.clone()) {
                out.push(cur.clone());
            }
            cur.clear();
        }
    }
    out
}

/// Return keywords from `ask` that match any token in `candidates`.
pub fn ask_matches(ask: &str, candidates: &[&str]) -> Vec<String> {
    let words = ask_words(ask);
    let cand_lower: Vec<String> = candidates.iter().map(|c| c.to_ascii_lowercase()).collect();
    words
        .into_iter()
        .filter(|w| {
            cand_lower
                .iter()
                .any(|c| c.contains(w.as_str()) || w.contains(c.as_str()))
        })
        .collect()
}

/// Summarize matched creative ask terms into one concise status line.
pub fn ask_line(ask: &str, matched: &[String]) -> String {
    if matched.is_empty() {
        format!("Ask: \"{}\"", ask.trim())
    } else {
        format!("Matched ask cues: {}", matched.join(", "))
    }
}

// ---------------------------------------------------------------------------
// 5. Board Measure (`engine/boardMeasure.js`)
// ---------------------------------------------------------------------------

/// Input shot descriptor for storyboard measurements.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShotMeasureInput {
    pub id: String,
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub words: usize,
    #[serde(default)]
    pub subject: Option<RectBox>,
}

/// Measured timing, safe-zone, and text-fit facts for one shot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShotMeasure {
    pub id: String,
    pub duration: f64,
    pub portrait: bool,
    pub safe_area: RectBox,
    pub reading_seconds: f64,
    pub fits_reading: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clear_side: Option<String>,
}

/// Re-export portrait helper for storyboard measurements.
pub fn is_portrait(width: f64, height: f64) -> bool {
    is_portrait_frame(width, height)
}

/// Measure duration, safe area, reading fit, and clear subject side for every shot in a board.
pub fn shot_measures(frame_w: f64, frame_h: f64, shots: &[ShotMeasureInput]) -> Vec<ShotMeasure> {
    let portrait = is_portrait(frame_w, frame_h);
    let safe = safe_area(frame_w, frame_h);
    shots
        .iter()
        .map(|s| {
            let duration = round_n((s.end - s.start).max(0.0), 3);
            let reading_seconds = if s.words == 0 {
                0.0
            } else {
                round_n(
                    0.2 * (s.words as f64) + if s.words <= 9 { 1.6 } else { 2.4 },
                    2,
                )
            };
            let clear_side = s
                .subject
                .map(|sub| subject_room(frame_w, frame_h, sub).best_side.to_string());
            ShotMeasure {
                id: s.id.clone(),
                duration,
                portrait,
                safe_area: safe,
                reading_seconds,
                fits_reading: duration + 1e-6 >= reading_seconds,
                clear_side,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 6. Cut Facts (`engine/cutFacts.js`)
// ---------------------------------------------------------------------------

/// Pacing summary across a sequence of cut timestamps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaceFacts {
    pub shot_count: usize,
    pub total_duration: f64,
    pub mean_shot: f64,
    pub min_shot: f64,
    pub max_shot: f64,
    pub cuts_per_minute: f64,
    pub level: String,
}

/// Beat-alignment summary for cuts against a beat grid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeatCutFacts {
    pub total_cuts: usize,
    pub on_beat: usize,
    pub share: f64,
    pub tolerance: f64,
}

/// Classify average shot length into `"fast"`, `"steady"`, or `"slow"`.
pub fn frame_level(mean_shot_secs: f64) -> &'static str {
    if mean_shot_secs < 1.3 {
        "fast"
    } else if mean_shot_secs <= 3.0 {
        "steady"
    } else {
        "slow"
    }
}

/// Compute pacing metrics from sorted shot boundary times `[0.0, t1, t2, ..., total]`.
pub fn pace_facts(cut_times: &[f64]) -> PaceFacts {
    if cut_times.len() < 2 {
        return PaceFacts {
            shot_count: 0,
            total_duration: 0.0,
            mean_shot: 0.0,
            min_shot: 0.0,
            max_shot: 0.0,
            cuts_per_minute: 0.0,
            level: "steady".to_string(),
        };
    }
    let mut lengths = Vec::with_capacity(cut_times.len() - 1);
    for w in cut_times.windows(2) {
        let len = (w[1] - w[0]).max(0.0);
        if len > 1e-6 {
            lengths.push(len);
        }
    }
    let shot_count = lengths.len();
    if shot_count == 0 {
        return PaceFacts {
            shot_count: 0,
            total_duration: 0.0,
            mean_shot: 0.0,
            min_shot: 0.0,
            max_shot: 0.0,
            cuts_per_minute: 0.0,
            level: "steady".to_string(),
        };
    }
    let total: f64 = lengths.iter().sum();
    let mean = total / (shot_count as f64);
    let min_s = lengths.iter().copied().fold(f64::INFINITY, f64::min);
    let max_s = lengths.iter().copied().fold(0.0f64, f64::max);
    let cpm = if total > 0.0 {
        ((shot_count.saturating_sub(1)) as f64) * 60.0 / total
    } else {
        0.0
    };
    PaceFacts {
        shot_count,
        total_duration: round_n(total, 3),
        mean_shot: round_n(mean, 3),
        min_shot: round_n(min_s, 3),
        max_shot: round_n(max_s, 3),
        cuts_per_minute: round_n(cpm, 1),
        level: frame_level(mean).to_string(),
    }
}

/// Alias matching JS `cutFacts(cuts)` returning pacing metrics.
pub fn cut_facts(cut_times: &[f64]) -> PaceFacts {
    pace_facts(cut_times)
}

/// Measure how many internal cuts fall within `tolerance` seconds of a beat timestamp.
pub fn cuts_on_beats(cut_times: &[f64], beats: &[f64], tolerance: f64) -> BeatCutFacts {
    let tol = tolerance.max(0.02);
    // Ignore t=0 start and final end boundary
    let internal: Vec<f64> = if cut_times.len() > 2 {
        cut_times[1..cut_times.len() - 1].to_vec()
    } else {
        Vec::new()
    };
    let on_beat = internal
        .iter()
        .filter(|&&c| beats.iter().any(|&b| (c - b).abs() <= tol))
        .count();
    let share = if internal.is_empty() {
        1.0
    } else {
        round_n(on_beat as f64 / internal.len() as f64, 3)
    };
    BeatCutFacts {
        total_cuts: internal.len(),
        on_beat,
        share,
        tolerance: tol,
    }
}

pub fn pace_line(facts: &PaceFacts) -> String {
    format!(
        "{} shots, avg {:.2}s ({:.2}-{:.2}s), {} pace",
        facts.shot_count, facts.mean_shot, facts.min_shot, facts.max_shot, facts.level
    )
}

pub fn cut_lines(cut_times: &[f64]) -> Vec<String> {
    cut_times
        .windows(2)
        .enumerate()
        .map(|(i, w)| {
            format!(
                "Shot {}: {:.2}s -> {:.2}s ({:.2}s)",
                i + 1,
                w[0],
                w[1],
                (w[1] - w[0]).max(0.0)
            )
        })
        .collect()
}

pub fn beat_line(facts: &BeatCutFacts) -> String {
    format!(
        "{}/{} cuts on beat ({:.0}% within {:.0}ms)",
        facts.on_beat,
        facts.total_cuts,
        facts.share * 100.0,
        facts.tolerance * 1000.0
    )
}

// ---------------------------------------------------------------------------
// 7. Scene Shots (`engine/sceneShots.js`)
// ---------------------------------------------------------------------------

/// One extracted visual shot span from a `Scene`'s video/image layers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneShot {
    pub layer_id: String,
    pub name: String,
    pub src: String,
    pub start: f64,
    pub end: f64,
    pub duration: f64,
}

/// Extract ordered media shot intervals from a `Scene`.
pub fn scene_shots(scene: &Scene) -> Vec<SceneShot> {
    let mut shots = Vec::new();
    for layer in &scene.layers {
        if !matches!(layer.layer_type, LayerType::Video | LayerType::Image) {
            continue;
        }
        let start = layer.media_start.max(0.0);
        let clip_len = if layer.media_duration > 0.0 {
            layer.media_duration
        } else {
            (scene.duration - start).max(0.1)
        };
        let end = (start + clip_len).min(scene.duration.max(start + 0.1));
        shots.push(SceneShot {
            layer_id: layer.id.clone(),
            name: layer.name.clone(),
            src: layer.src.clone(),
            start: round_n(start, 3),
            end: round_n(end, 3),
            duration: round_n((end - start).max(0.0), 3),
        });
    }
    shots.sort_by(|a, b| {
        a.start
            .total_cmp(&b.start)
            .then_with(|| a.layer_id.cmp(&b.layer_id))
    });
    shots
}

/// Compute representative midpoint sample timestamps for contact-sheet tiles of each shot.
pub fn shot_tiles(shots: &[SceneShot]) -> Vec<(String, f64)> {
    shots
        .iter()
        .map(|s| (s.layer_id.clone(), round_n((s.start + s.end) * 0.5, 3)))
        .collect()
}

// ---------------------------------------------------------------------------
// 8. Source View (`engine/sourceView.js`)
// ---------------------------------------------------------------------------

/// Convert normalized subject box `[nx, ny, nw, nh]` (`0..=1`) into pixel space of `source_w x source_h`.
pub fn subject_box(source_w: f64, source_h: f64, norm: [f64; 4]) -> RectBox {
    RectBox::new(
        round_n(norm[0].clamp(0.0, 1.0) * source_w, 1),
        round_n(norm[1].clamp(0.0, 1.0) * source_h, 1),
        round_n(norm[2].clamp(0.0, 1.0) * source_w, 1),
        round_n(norm[3].clamp(0.0, 1.0) * source_h, 1),
    )
}

/// Share of `inner` rectangle area that lies inside `outer` (`0.0..=1.0`).
pub fn inside_share(inner: RectBox, outer: RectBox) -> f64 {
    let area = inner.area();
    if area <= 1e-6 {
        return 0.0;
    }
    let ix0 = inner.x.max(outer.x);
    let iy0 = inner.y.max(outer.y);
    let ix1 = inner.right().min(outer.right());
    let iy1 = inner.bottom().min(outer.bottom());
    let inter = (ix1 - ix0).max(0.0) * (iy1 - iy0).max(0.0);
    round_n((inter / area).clamp(0.0, 1.0), 4)
}

/// Project a normalized source subject `[nx, ny, nw, nh]` onto a scene layer's rectangle.
pub fn subject_on_scene(layer: &Layer, norm_subject: [f64; 4]) -> RectBox {
    let lw = layer.width * layer.scale_x;
    let lh = layer.height * layer.scale_y;
    RectBox::new(
        round_n(layer.x + norm_subject[0] * lw, 1),
        round_n(layer.y + norm_subject[1] * lh, 1),
        round_n(norm_subject[2] * lw, 1),
        round_n(norm_subject[3] * lh, 1),
    )
}

/// Compute which normalized region `[x, y, w, h]` of the source media is visible inside `frame_w x frame_h`.
pub fn crop_on_source(layer_box: RectBox, frame_w: f64, frame_h: f64) -> [f64; 4] {
    if layer_box.width <= 1e-6 || layer_box.height <= 1e-6 {
        return [0.0, 0.0, 1.0, 1.0];
    }
    let vx0 = ((-layer_box.x) / layer_box.width).clamp(0.0, 1.0);
    let vy0 = ((-layer_box.y) / layer_box.height).clamp(0.0, 1.0);
    let vx1 = ((frame_w - layer_box.x) / layer_box.width).clamp(0.0, 1.0);
    let vy1 = ((frame_h - layer_box.y) / layer_box.height).clamp(0.0, 1.0);
    [
        round_n(vx0, 4),
        round_n(vy0, 4),
        round_n((vx1 - vx0).max(0.0), 4),
        round_n((vy1 - vy0).max(0.0), 4),
    ]
}

// ---------------------------------------------------------------------------
// 9. Type Kinds (`engine/typeKinds.js`)
// ---------------------------------------------------------------------------

/// One face of a kind pair: its family and weight.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct KindFace {
    pub family: &'static str,
    pub weight: u32,
}

/// One display and caption pair of a kind, and why it suits the kind.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct KindPair {
    pub display: KindFace,
    pub caption: KindFace,
    pub why: &'static str,
}

/// One kind of edit: what it is and its two pairs (`KIND_FACES[kind]`).
pub struct KindEntry {
    pub kind: &'static str,
    pub about: &'static str,
    pub pairs: [KindPair; 2],
}

const fn face(family: &'static str, weight: u32) -> KindFace {
    KindFace { family, weight }
}

/// The display and caption faces by the kind of edit (`KIND_FACES`), in the JS key order. Every
/// family is an SIL OFL Google family in kino's font catalog; nothing here bans a face.
pub const KIND_FACES: [KindEntry; 4] = [
    KindEntry {
        kind: "music",
        about: "a hard music edit (cut on the beat, AMV, hype)",
        pairs: [
            KindPair {
                display: face("Big Shoulders", 900),
                caption: face("Bricolage Grotesque", 800),
                why: "tall compressed black caps for one word a beat, a grotesk with ink traps for lines",
            },
            KindPair {
                display: face("Anybody", 900),
                caption: face("Schibsted Grotesk", 800),
                why: "a heavy display grotesk with sharp, odd joins that lands like a hit, a newspaper grotesk for lines",
            },
        ],
    },
    KindEntry {
        kind: "lyric",
        about: "a lyric or kinetic type video",
        pairs: [
            KindPair {
                display: face("Bodoni Moda", 900),
                caption: face("Syne", 600),
                why: "a high-contrast didone reads like a record sleeve, not a slide",
            },
            KindPair {
                display: face("Young Serif", 400),
                caption: face("Familjen Grotesk", 600),
                why: "a soft heavy retro serif with a quirky grotesk for words that move",
            },
        ],
    },
    KindEntry {
        kind: "captions",
        about: "spoken-word captions (podcast, talk, interview)",
        pairs: [
            KindPair {
                display: face("Syne", 800),
                caption: face("Bricolage Grotesque", 800),
                why: "a heavy grotesk with ink traps carries word-by-word captions without the stock caption look",
            },
            KindPair {
                display: face("Gloock", 400),
                caption: face("Schibsted Grotesk", 900),
                why: "a black newspaper grotesk for the words, a sharp serif for the hook",
            },
        ],
    },
    KindEntry {
        kind: "product",
        about: "a product, car or app spot, or a trailer",
        pairs: [
            KindPair {
                display: face("Unbounded", 700),
                caption: face("Instrument Sans", 500),
                why: "wide caps read engineered and premium, a quiet grotesk for small lines",
            },
            KindPair {
                display: face("Syne", 700),
                caption: face("Hanken Grotesk", 500),
                why: "a wide geometric headline over clean small type",
            },
        ],
    },
];

/// Every family the kind pairs name, once each in order (`KIND_FAMILIES`; check counts them as
/// kino's own picks, not a reference's).
pub fn kind_families() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for entry in &KIND_FACES {
        for pair in &entry.pairs {
            for family in [pair.display.family, pair.caption.family] {
                if !out.contains(&family) {
                    out.push(family);
                }
            }
        }
    }
    out
}

/// The same whole number for a project id every time (FNV-1a over code points, as `seedOf`).
fn kind_seed(project_id: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for character in project_id.chars() {
        hash = (hash ^ character as u32).wrapping_mul(0x0100_0193);
    }
    hash
}

/// The kind of edit words describe (`editKind`): music, lyric, captions or product, else `None`.
/// The words are tried in this order: a lyric video cut to a beat is a lyric video.
pub fn edit_kind(text: &str) -> Option<&'static str> {
    use std::sync::OnceLock;
    static WORDS: OnceLock<Vec<(&'static str, regex::Regex)>> = OnceLock::new();
    let words = WORDS.get_or_init(|| {
        [
            ("lyric", r"(?i)\blyric|kinetic type|\bchorus\b|\bverse\b|sing-?along"),
            ("captions", r"(?i)caption|subtitle|podcast|interview|talking head|\bspeech\b"),
            (
                "product",
                r"(?i)\bproduct|trailer|\bspots?\b|commercial|\bads?\b|launch|promo|\bcars?\b|\bdriv|\bapp\b",
            ),
            (
                "music",
                r"(?i)hard edit|\bamv\b|\bbeats?\b|phonk|\bhype\b|\bdrop\b|anime|\bfight|montage|music edit",
            ),
        ]
        .into_iter()
        .map(|(kind, pattern)| {
            // JS `\b` is an ASCII word boundary.
            let ascii = pattern.replace(r"\b", r"(?-u:\b)");
            (kind, regex::Regex::new(&ascii).expect("kind words compile"))
        })
        .collect()
    });
    words
        .iter()
        .find(|(_, pattern)| pattern.is_match(text))
        .map(|(kind, _)| *kind)
}

/// The display and caption faces for a kind of edit and a project (`kindFaces`): the pair the
/// project's seed picks, with the kind and what it is; `None` for no kind.
pub fn kind_faces(kind: &str, project_id: &str) -> Option<(&'static KindEntry, KindPair)> {
    let entry = KIND_FACES.iter().find(|entry| entry.kind == kind)?;
    let pair = entry.pairs[(kind_seed(project_id) as usize) % entry.pairs.len()];
    Some((entry, pair))
}
