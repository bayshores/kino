//! Automated footage edit planner (`compose_footage`, `plan_edit`, `footage_ops`, `footage_cues`):
//! seam-locked cuts, beat-range pacing, onset-dense burst passages, impact snapping, deck card
//! insertion, burned-in subtitle/watermark cropping, and face/saliency framing.
//! Ported from all 13 modules in `engine/footage/` (`plan.js`, `layout.js`, `burned.js`,
//! `cards.js`, `cuts.js`, `pace.js`, `refPace.js`, `moments.js`, `ops.js`, `treatments.js`,
//! `lines.js`, `cueShows.js`, `faceParts.js`).

use std::collections::BTreeMap;

use kino_schema::{Brand, Cue, CueKind, Rhythm};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::BlocksError;
use crate::formats::{RectBox, parse_format, safe_area};
use crate::looks::{
    ResolvedStyle, custom_anim, entrance_anim, hash_seed, kv_map, layers_to_add_ops, round_n,
    shape_layer_val, style_for, text_layer_val, video_layer_val,
};

// ---------------------------------------------------------------------------
// Data models
// ---------------------------------------------------------------------------

/// Normalized box `[x, y, w, h]` in `0..=1` coordinates of a source frame.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormBox {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default = "default_weight")]
    pub weight: f64,
    #[serde(default)]
    pub kind: Option<SubjectKind>,
}

fn default_weight() -> f64 {
    1.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubjectKind {
    Face,
    Person,
    Object,
    Saliency,
}

/// Detected burned-in caption or watermark region on a source clip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BurnedRegion {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default)]
    pub start: f64,
    #[serde(default)]
    pub end: f64,
    #[serde(default)]
    pub kind: String, // "subtitle" | "watermark" | "logo" | "bar"
}

/// One scored candidate moment inside a source clip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FootageMoment {
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub energy: f64,
    #[serde(default)]
    pub motion: f64,
    #[serde(default)]
    pub face_score: f64,
    #[serde(default)]
    pub speech_score: f64,
    #[serde(default)]
    pub sharpness: f64,
    #[serde(default)]
    pub label: Option<String>,
}

/// One spoken word with start/end time on a clip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WordTiming {
    pub word: String,
    pub start: f64,
    pub end: f64,
}

/// One source video clip supplied to `compose_footage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FootageClip {
    pub id: String,
    pub src: String,
    pub width: f64,
    pub height: f64,
    pub duration: f64,
    #[serde(default)]
    pub subjects: Vec<NormBox>,
    #[serde(default)]
    pub burned: Vec<BurnedRegion>,
    #[serde(default)]
    pub moments: Vec<FootageMoment>,
    #[serde(default)]
    pub words: Vec<WordTiming>,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Music / rhythm timing input for footage editing.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FootageAudio {
    #[serde(default)]
    pub src: Option<String>,
    #[serde(default)]
    pub bpm: Option<f64>,
    #[serde(default)]
    pub offset: f64,
    #[serde(default)]
    pub beats: Vec<f64>,
    #[serde(default)]
    pub onsets: Vec<f64>,
    #[serde(default)]
    pub impacts: Vec<f64>,
}

/// Optional deck title/intertitle card inserted between footage shots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckCardInput {
    pub title: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub position: Option<String>, // "opening" | "middle" | "closing"
}

/// Full input to `compose_footage` / `plan_edit`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FootagePlanInput {
    #[serde(default)]
    pub scene_id: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub look: Option<String>,
    #[serde(default)]
    pub brand: Option<Brand>,
    #[serde(default)]
    pub seed: Option<u32>,
    #[serde(default)]
    pub target_duration: Option<f64>,
    #[serde(default)]
    pub pace: Option<String>, // "fast" | "steady" | "slow" | "music"
    #[serde(default)]
    pub clips: Vec<FootageClip>,
    #[serde(default)]
    pub audio: Option<FootageAudio>,
    #[serde(default)]
    pub cards: Vec<DeckCardInput>,
    #[serde(default)]
    pub lines: Vec<String>,
    #[serde(default)]
    pub crop_burned: Option<bool>,
}

/// One planned timeline item: either a seam-locked footage cut or an inserted deck card.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedShot {
    pub index: usize,
    pub kind: String, // "clip" | "card"
    pub id: String,
    pub start: f64,
    pub end: f64,
    pub duration: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_in: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_out: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<RectBox>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cropped_burned: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapped_to_impact: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
}

/// Result returned by `compose_footage` / `plan_edit`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FootageEditResult {
    pub scene_id: String,
    pub width: f64,
    pub height: f64,
    pub duration: f64,
    pub look: String,
    pub shots: Vec<PlannedShot>,
    pub cut_times: Vec<f64>,
    pub cues: Vec<Cue>,
    pub layers: Vec<Value>,
    pub operations: Vec<Value>,
    pub style: ResolvedStyle,
}

// ---------------------------------------------------------------------------
// 1. Face / Saliency Framing (`engine/footage/layout.js`, `faceParts.js`, `cueShows.js`)
// ---------------------------------------------------------------------------

/// Compute a cover-fill rectangle (preserving source aspect, covering entire frame) centered on `(focus_x, focus_y)`.
pub fn cover_box(
    src_w: f64,
    src_h: f64,
    frame_w: f64,
    frame_h: f64,
    focus_x: f64,
    focus_y: f64,
) -> RectBox {
    let sw = src_w.max(1.0);
    let sh = src_h.max(1.0);
    let scale = (frame_w / sw).max(frame_h / sh);
    let w = (sw * scale).round();
    let h = (sh * scale).round();
    let min_x = frame_w - w;
    let min_y = frame_h - h;
    let target_x = frame_w * 0.5 - focus_x.clamp(0.0, 1.0) * w;
    let target_y = frame_h * 0.5 - focus_y.clamp(0.0, 1.0) * h;
    RectBox::new(
        target_x.clamp(min_x.min(0.0), 0.0).round(),
        target_y.clamp(min_y.min(0.0), 0.0).round(),
        w,
        h,
    )
}

/// Compute a letterboxed fit rectangle centered inside `frame_w x frame_h`.
pub fn fit_box(src_w: f64, src_h: f64, frame_w: f64, frame_h: f64) -> RectBox {
    let sw = src_w.max(1.0);
    let sh = src_h.max(1.0);
    let scale = (frame_w / sw).min(frame_h / sh);
    let w = (sw * scale).round();
    let h = (sh * scale).round();
    RectBox::new(
        ((frame_w - w) * 0.5).round(),
        ((frame_h - h) * 0.5).round(),
        w,
        h,
    )
}

/// Pick the highest-priority face box from `subjects`, if any.
pub fn pick_face(subjects: &[NormBox]) -> Option<NormBox> {
    subjects
        .iter()
        .filter(|s| s.kind == Some(SubjectKind::Face))
        .max_by(|a, b| (a.w * a.h * a.weight).total_cmp(&(b.w * b.h * b.weight)))
        .copied()
}

/// Return normalized `(x, y)` focal point of a face part (`eyes`, `nose`, `mouth`, `center`).
pub fn face_part_point(face: NormBox, part: &str) -> (f64, f64) {
    let cx = face.x + face.w * 0.5;
    let ry = match part.trim().to_ascii_lowercase().as_str() {
        "eyes" => 0.36,
        "nose" => 0.54,
        "mouth" => 0.72,
        _ => 0.45,
    };
    (
        round_n(cx.clamp(0.0, 1.0), 4),
        round_n((face.y + face.h * ry).clamp(0.0, 1.0), 4),
    )
}

/// Compute weighted centroid `(focus_x, focus_y)` across detected faces and saliency boxes.
pub fn subjects_in(subjects: &[NormBox]) -> (f64, f64) {
    if let Some(face) = pick_face(subjects) {
        return face_part_point(face, "eyes");
    }
    if subjects.is_empty() {
        return (0.5, 0.46);
    }
    let mut sum_w = 0.0;
    let mut sx = 0.0;
    let mut sy = 0.0;
    for s in subjects {
        let w = (s.w * s.h * s.weight.max(0.1)).max(0.001);
        sx += (s.x + s.w * 0.5) * w;
        sy += (s.y + s.h * 0.5) * w;
        sum_w += w;
    }
    (
        round_n((sx / sum_w).clamp(0.05, 0.95), 4),
        round_n((sy / sum_w).clamp(0.05, 0.95), 4),
    )
}

/// Frame a shot onto `frame_w x frame_h` honoring face/saliency focus and optional burned-in crop.
pub fn shot_layout(
    clip: &FootageClip,
    frame_w: f64,
    frame_h: f64,
    crop_burned: bool,
) -> (RectBox, bool) {
    let (fx, fy) = subjects_in(&clip.subjects);
    let base = cover_box(clip.width, clip.height, frame_w, frame_h, fx, fy);
    if crop_burned
        && !clip.burned.is_empty()
        && let Some(cropped) = crop_past_marks(base, frame_w, frame_h, &clip.burned)
    {
        return (cropped, true);
    }
    (base, false)
}

/// Alias matching JS `frameShot`.
pub fn frame_shot(clip: &FootageClip, frame_w: f64, frame_h: f64) -> RectBox {
    shot_layout(clip, frame_w, frame_h, true).0
}

/// Map a visual tag/cue label to human-readable description (`engine/footage/cueShows.js`).
pub fn cue_shows(tags: &[String]) -> String {
    if tags.is_empty() {
        return "footage beat".to_string();
    }
    tags.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
}

// ---------------------------------------------------------------------------
// 2. Burned-in Subtitle / Mark Cropping (`engine/footage/burned.js`)
// ---------------------------------------------------------------------------

/// Summary facts about burned-in subtitles and marks on a clip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BurnedTextFacts {
    pub has_subtitles: bool,
    pub has_marks: bool,
    pub bottom_band: f64,
    pub top_band: f64,
}

/// Measure top and bottom burned-in bands (`0.0..=0.45`) from detected regions.
pub fn burned_text_facts(regions: &[BurnedRegion]) -> BurnedTextFacts {
    let mut has_subtitles = false;
    let mut has_marks = false;
    let mut bottom_band = 0.0f64;
    let mut top_band = 0.0f64;
    for r in regions {
        let lower = r.kind.to_ascii_lowercase();
        let is_sub = lower.contains("sub") || lower.contains("cap") || r.y >= 0.68;
        if is_sub {
            has_subtitles = true;
            bottom_band = bottom_band.max((1.0 - r.y).clamp(0.0, 0.42));
        } else {
            has_marks = true;
            if r.y < 0.25 {
                top_band = top_band.max((r.y + r.h).clamp(0.0, 0.35));
            } else if r.y + r.h > 0.78 {
                bottom_band = bottom_band.max((1.0 - r.y).clamp(0.0, 0.35));
            }
        }
    }
    BurnedTextFacts {
        has_subtitles,
        has_marks,
        bottom_band: round_n(bottom_band, 4),
        top_band: round_n(top_band, 4),
    }
}

/// Return `[start, end]` intervals where burned-in subtitles are active.
pub fn subtitle_ranges(regions: &[BurnedRegion]) -> Vec<(f64, f64)> {
    let mut ranges: Vec<(f64, f64)> = regions
        .iter()
        .filter(|r| r.end > r.start)
        .map(|r| (round_n(r.start, 3), round_n(r.end, 3)))
        .collect();
    ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
    ranges
}

/// Scale & shift `box_rect` vertically to push a bottom burned-in band past the frame bottom edge.
pub fn crop_past(
    box_rect: RectBox,
    frame_w: f64,
    frame_h: f64,
    bottom_band: f64,
) -> Option<RectBox> {
    if bottom_band <= 0.01 || bottom_band > 0.34 {
        return None;
    }
    let zoom = (1.0 / (1.0 - bottom_band - 0.015)).clamp(1.02, 1.48);
    let nw = (box_rect.width * zoom).round();
    let nh = (box_rect.height * zoom).round();
    let nx = (box_rect.x - (nw - box_rect.width) * 0.5)
        .clamp(frame_w - nw, 0.0)
        .round();
    // Anchor top so the bottom band is pushed below `frame_h`
    let ny = box_rect.y.clamp(frame_h - nh, 0.0).round();
    Some(RectBox::new(nx, ny, nw, nh))
}

/// Crop past both top watermarks and bottom burned-in subtitles when safe (<= 34% total crop).
pub fn crop_past_marks(
    box_rect: RectBox,
    frame_w: f64,
    frame_h: f64,
    regions: &[BurnedRegion],
) -> Option<RectBox> {
    let facts = burned_text_facts(regions);
    let total_band = facts.top_band + facts.bottom_band;
    if total_band <= 0.01 || total_band > 0.38 {
        return None;
    }
    if facts.top_band <= 0.01 {
        return crop_past(box_rect, frame_w, frame_h, facts.bottom_band);
    }
    let zoom = (1.0 / (1.0 - total_band - 0.02)).clamp(1.03, 1.55);
    let nw = (box_rect.width * zoom).round();
    let nh = (box_rect.height * zoom).round();
    let nx = (box_rect.x - (nw - box_rect.width) * 0.5)
        .clamp(frame_w - nw, 0.0)
        .round();
    let ny = (-(facts.top_band + 0.01) * nh)
        .clamp(frame_h - nh, 0.0)
        .round();
    Some(RectBox::new(nx, ny, nw, nh))
}

/// Return a vertical shift in pixels that moves clean content out of a burned band.
pub fn clean_shift(frame_h: f64, bottom_band: f64) -> f64 {
    round_n(-(bottom_band.clamp(0.0, 0.35) * frame_h), 1)
}

// ---------------------------------------------------------------------------
// 3. Beat-Range Pacing, Impact Snapping & Speech (`pace.js`, `refPace.js`, `cuts.js`, `moments.js`)
// ---------------------------------------------------------------------------

/// Beat-range pace bounds `(min_shot_s, target_shot_s, max_shot_s)`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaceProfile {
    pub name: &'static str,
    pub min_shot: f64,
    pub target_shot: f64,
    pub max_shot: f64,
    pub burst_shot: f64,
}

/// Return default pacing bounds for a named pace mode (`fast`, `steady`, `slow`, `music`).
pub fn default_pace(mode: Option<&str>) -> PaceProfile {
    match mode
        .map(str::trim)
        .unwrap_or("steady")
        .to_ascii_lowercase()
        .as_str()
    {
        "fast" => PaceProfile {
            name: "fast",
            min_shot: 0.45,
            target_shot: 1.0,
            max_shot: 1.8,
            burst_shot: 0.35,
        },
        "slow" => PaceProfile {
            name: "slow",
            min_shot: 1.8,
            target_shot: 3.2,
            max_shot: 5.0,
            burst_shot: 1.2,
        },
        "music" => PaceProfile {
            name: "music",
            min_shot: 0.5,
            target_shot: 1.5,
            max_shot: 2.8,
            burst_shot: 0.42,
        },
        _ => PaceProfile {
            name: "steady",
            min_shot: 1.0,
            target_shot: 2.0,
            max_shot: 3.4,
            burst_shot: 0.65,
        },
    }
}

/// Synthesize a regular beat grid from `bpm` and `offset` across `0..=duration`.
pub fn beat_grid(bpm: f64, offset: f64, duration: f64) -> Vec<f64> {
    if bpm <= 10.0 || duration <= 0.0 {
        return Vec::new();
    }
    let step = 60.0 / bpm;
    let mut beats = Vec::new();
    let mut t = offset.max(0.0);
    while t <= duration + 1e-6 {
        beats.push(round_n(t, 3));
        t += step;
    }
    beats
}

/// Resolve usable beat timestamps from `FootageAudio` (explicit beats or synthesized BPM grid).
pub fn edit_beats(audio: &FootageAudio, duration: f64) -> Vec<f64> {
    if !audio.beats.is_empty() {
        let mut b: Vec<f64> = audio
            .beats
            .iter()
            .copied()
            .filter(|t| *t >= 0.0 && *t <= duration + 0.05)
            .map(|t| round_n(t, 3))
            .collect();
        b.sort_by(|a, b| a.total_cmp(b));
        b.dedup();
        return b;
    }
    if let Some(bpm) = audio.bpm {
        return beat_grid(bpm, audio.offset, duration);
    }
    Vec::new()
}

/// Snap a candidate cut time `t` to the nearest impact or beat within `tolerance` seconds.
pub fn snap_to_impact(t: f64, impacts: &[f64], beats: &[f64], tolerance: f64) -> (f64, bool) {
    let tol = tolerance.max(0.04);
    let mut best_imp: Option<(f64, f64)> = None;
    for &imp in impacts {
        let d = (imp - t).abs();
        if d <= tol && best_imp.is_none_or(|(bd, _)| d < bd) {
            best_imp = Some((d, imp));
        }
    }
    if let Some((_, imp)) = best_imp {
        return (round_n(imp, 3), true);
    }
    let mut best_beat: Option<(f64, f64)> = None;
    for &b in beats {
        let d = (b - t).abs();
        if d <= tol && best_beat.is_none_or(|(bd, _)| d < bd) {
            best_beat = Some((d, b));
        }
    }
    if let Some((_, b)) = best_beat {
        return (round_n(b, 3), true);
    }
    (round_n(t, 3), false)
}

/// Identify onset-dense burst passages `[start, end]` where rapid cuts heighten musical energy.
pub fn burst_passages(onsets: &[f64], duration: f64) -> Vec<(f64, f64)> {
    if onsets.len() < 4 || duration <= 1.0 {
        return Vec::new();
    }
    let mut sorted = onsets.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let mut passages = Vec::new();
    let mut i = 0usize;
    while i < sorted.len() {
        let start = sorted[i];
        let mut j = i;
        while j + 1 < sorted.len() && sorted[j + 1] - sorted[j] <= 0.42 {
            j += 1;
        }
        if j - i >= 3 && sorted[j] - start >= 0.8 {
            passages.push((round_n(start, 3), round_n(sorted[j].min(duration), 3)));
            i = j + 1;
        } else {
            i += 1;
        }
    }
    passages
}

/// Partition the timeline into coarse 4-bar / 8-second song sections.
pub fn song_sections(beats: &[f64], duration: f64) -> Vec<(f64, f64)> {
    if duration <= 0.0 {
        return Vec::new();
    }
    let mut bounds = vec![0.0];
    if beats.len() >= 8 {
        let mut idx = 8usize;
        while idx < beats.len() {
            let b = beats[idx];
            if b > *bounds.last().unwrap() + 2.0 && b < duration - 1.5 {
                bounds.push(round_n(b, 3));
            }
            idx += 8;
        }
    } else {
        let mut t = 6.0;
        while t < duration - 2.0 {
            bounds.push(round_n(t, 3));
            t += 6.0;
        }
    }
    bounds.push(round_n(duration, 3));
    bounds.windows(2).map(|w| (w[0], w[1])).collect()
}

/// Merge impacts and strong downbeats (every 4th beat) into accent timestamps.
pub fn accent_times(beats: &[f64], impacts: &[f64]) -> Vec<f64> {
    let mut out: Vec<f64> = impacts.iter().map(|t| round_n(*t, 3)).collect();
    for (i, &b) in beats.iter().enumerate() {
        if i % 4 == 0 {
            out.push(round_n(b, 3));
        }
    }
    out.sort_by(|a, b| a.total_cmp(b));
    out.dedup();
    out
}

/// Plan seam-locked cut boundaries `[0.0, t1, t2, ..., duration]` honoring pace bounds,
/// onset-dense burst passages, and beat/impact snapping.
pub fn phrase_plan(
    duration: f64,
    pace: PaceProfile,
    beats: &[f64],
    onsets: &[f64],
    impacts: &[f64],
) -> Vec<(f64, bool, bool)> {
    let total = duration.max(pace.min_shot);
    let bursts = burst_passages(onsets, total);
    let mut cuts: Vec<(f64, bool, bool)> = vec![(0.0, false, false)];
    let mut cur = 0.0;

    while cur + pace.min_shot < total - 0.15 {
        let in_burst = bursts.iter().any(|&(bs, be)| cur >= bs && cur < be);
        let step = if in_burst {
            pace.burst_shot
        } else {
            pace.target_shot
        };
        let raw_next = (cur + step).min(total);
        if total - raw_next < pace.min_shot * 0.75 {
            break;
        }
        let tol = (step * 0.28).clamp(0.08, 0.35);
        let (snapped, hit) = snap_to_impact(raw_next, impacts, beats, tol);
        let next_t = if snapped > cur + pace.min_shot * 0.7 && snapped < total - 0.2 {
            snapped
        } else {
            round_n(raw_next, 3)
        };
        cuts.push((next_t, hit, in_burst));
        cur = next_t;
    }
    cuts.push((round_n(total, 3), false, false));
    cuts
}

/// Group spoken `WordTiming` entries into sentence spans separated by pauses >= `pause_gap`.
pub fn sentences(words: &[WordTiming], pause_gap: f64) -> Vec<(f64, f64, String)> {
    if words.is_empty() {
        return Vec::new();
    }
    let gap = pause_gap.max(0.25);
    let mut out = Vec::new();
    let mut start = words[0].start;
    let mut end = words[0].end;
    let mut buf = vec![words[0].word.clone()];
    for w in &words[1..] {
        let punct = buf
            .last()
            .is_some_and(|s| s.ends_with('.') || s.ends_with('!') || s.ends_with('?'));
        if punct || w.start - end >= gap {
            out.push((round_n(start, 3), round_n(end, 3), buf.join(" ")));
            start = w.start;
            end = w.end;
            buf = vec![w.word.clone()];
        } else {
            end = w.end.max(end);
            buf.push(w.word.clone());
        }
    }
    out.push((round_n(start, 3), round_n(end, 3), buf.join(" ")));
    out
}

/// Overall speech coverage span `(first_start, last_end)` of a clip's words.
pub fn speech_span(words: &[WordTiming]) -> Option<(f64, f64)> {
    let first = words.first()?;
    let last = words.last()?;
    Some((
        round_n(first.start, 3),
        round_n(last.end.max(first.start), 3),
    ))
}

/// Score and rank moments within a clip (higher energy + face + sharpness wins).
pub fn rank_moments(moments: &[FootageMoment]) -> Vec<FootageMoment> {
    let score = |m: &FootageMoment| -> f64 {
        m.energy * 0.35
            + m.motion * 0.25
            + m.face_score * 0.2
            + m.speech_score * 0.1
            + m.sharpness * 0.1
    };
    let mut ranked = moments.to_vec();
    ranked.sort_by(|a, b| {
        score(b)
            .total_cmp(&score(a))
            .then_with(|| a.start.total_cmp(&b.start))
    });
    ranked
}

/// Pick the strongest opening moment across a list of clips `(clip_index, start, end)`.
pub fn opening_moment(clips: &[FootageClip]) -> Option<(usize, f64, f64)> {
    let mut best: Option<(f64, usize, f64, f64)> = None;
    for (ci, clip) in clips.iter().enumerate() {
        for m in rank_moments(&clip.moments).into_iter().take(1) {
            let sc = m.energy * 0.4 + m.motion * 0.3 + m.face_score * 0.3;
            if best.is_none_or(|b| sc > b.0) {
                best = Some((sc, ci, m.start, m.end));
            }
        }
    }
    best.map(|(_, ci, s, e)| (ci, round_n(s, 3), round_n(e, 3)))
}

/// Select concise overlay lines distributed evenly across `shot_count` slots.
pub fn pick_lines(lines: &[String], shot_count: usize) -> Vec<Option<String>> {
    let mut assigned = vec![None; shot_count];
    if lines.is_empty() || shot_count == 0 {
        return assigned;
    }
    let step = (shot_count as f64 / lines.len() as f64).max(1.0);
    for (i, line) in lines.iter().enumerate() {
        let idx = ((i as f64) * step).floor() as usize;
        if idx < shot_count {
            assigned[idx] = Some(line.trim().to_string());
        }
    }
    assigned
}

/// Normalize card lines (`title`, optional `body`).
pub fn card_lines(card: &DeckCardInput) -> (String, String) {
    (
        card.title.trim().to_string(),
        card.body.as_deref().unwrap_or("").trim().to_string(),
    )
}

/// Resolve look name for footage editing (defaulting to `"bold"` for music/fast, else `"crisp"`).
pub fn edit_style(look: Option<&str>, pace: Option<&str>) -> String {
    if let Some(l) = look.map(str::trim).filter(|s| !s.is_empty()) {
        return l.to_string();
    }
    match pace.map(str::trim).unwrap_or("steady") {
        "fast" | "music" => "bold".to_string(),
        "slow" => "calm".to_string(),
        _ => "crisp".to_string(),
    }
}

/// Derive a clean minimal brand override for footage overlays when none is supplied.
pub fn footage_brand(name: &str, accent: Option<&str>) -> Brand {
    Brand {
        name: name.to_string(),
        colors: accent.map(|a| kino_schema::BrandColors {
            accent: Some(a.to_string()),
            ..Default::default()
        }),
        fonts: None,
        logos: None,
        motion: None,
        extra: BTreeMap::new(),
    }
}

// ---------------------------------------------------------------------------
// 4. Full Footage Edit Planner (`plan.js`, `cards.js`, `ops.js`)
// ---------------------------------------------------------------------------

/// Plan a complete seam-locked footage edit with beat-range pacing, impact snapping,
/// burned-in subtitle/mark cropping, face/saliency framing, and deck card insertion.
pub fn compose_footage(input: &FootagePlanInput) -> Result<FootageEditResult, BlocksError> {
    if input.clips.is_empty() && input.cards.is_empty() {
        return Err(BlocksError::InvalidInput(
            "compose_footage requires at least one clip or deck card".to_string(),
        ));
    }

    let scene_id = input
        .scene_id
        .clone()
        .unwrap_or_else(|| "scene-1".to_string());
    let format = parse_format(input.format.as_deref())?;
    let frame_w = format.width as f64;
    let frame_h = format.height as f64;
    let look_name = edit_style(input.look.as_deref(), input.pace.as_deref());
    let seed = input.seed.unwrap_or_else(|| hash_seed(&scene_id, 101));
    let style = style_for(
        Some(&look_name),
        input.brand.as_ref(),
        frame_w,
        frame_h,
        seed,
    )?;
    let crop_burned = input.crop_burned.unwrap_or(true);

    let total_clip_dur: f64 = input.clips.iter().map(|c| c.duration.max(0.5)).sum();
    let card_dur_total: f64 = input
        .cards
        .iter()
        .map(|c| c.duration.unwrap_or(1.8).clamp(0.8, 4.0))
        .sum();
    let target_dur = round_n(
        input
            .target_duration
            .unwrap_or_else(|| (total_clip_dur.min(18.0) + card_dur_total).max(2.5)),
        3,
    );

    let pace_mode = if input.audio.is_some() && input.pace.is_none() {
        Some("music")
    } else {
        input.pace.as_deref()
    };
    let pace = default_pace(pace_mode);
    let audio = input.audio.clone().unwrap_or_default();
    let beats = edit_beats(&audio, target_dur);

    // Partition cards into opening / middle / closing
    let mut opening_cards = Vec::new();
    let mut middle_cards = Vec::new();
    let mut closing_cards = Vec::new();
    for c in &input.cards {
        match c
            .position
            .as_deref()
            .unwrap_or("closing")
            .to_ascii_lowercase()
            .as_str()
        {
            "opening" | "start" => opening_cards.push(c.clone()),
            "middle" | "mid" => middle_cards.push(c.clone()),
            _ => closing_cards.push(c.clone()),
        }
    }

    let opening_len: f64 = opening_cards
        .iter()
        .map(|c| c.duration.unwrap_or(1.6))
        .sum();
    let closing_len: f64 = closing_cards
        .iter()
        .map(|c| c.duration.unwrap_or(1.8))
        .sum();
    let middle_len: f64 = middle_cards.iter().map(|c| c.duration.unwrap_or(1.4)).sum();
    let footage_span = (target_dur - opening_len - closing_len - middle_len).max(1.0);

    let phrase = phrase_plan(footage_span, pace, &beats, &audio.onsets, &audio.impacts);
    let footage_windows: Vec<(f64, f64, bool, bool)> = phrase
        .windows(2)
        .map(|w| (w[0].0, w[1].0, w[1].1, w[1].2))
        .collect();
    let mid_insert_idx = footage_windows.len() / 2;

    // Order clip selection starting from strongest opening moment if present
    let opener = opening_moment(&input.clips);
    let mut clip_cursor: Vec<f64> = vec![0.0; input.clips.len()];
    let mut shots: Vec<PlannedShot> = Vec::new();
    let mut timeline_t = 0.0f64;

    // 1. Opening deck cards
    for card in &opening_cards {
        let d = round_n(card.duration.unwrap_or(1.6).clamp(0.8, 4.0), 3);
        let (title, body) = card_lines(card);
        shots.push(PlannedShot {
            index: shots.len(),
            kind: "card".to_string(),
            id: format!("ftg-card-{}", shots.len() + 1),
            start: round_n(timeline_t, 3),
            end: round_n(timeline_t + d, 3),
            duration: d,
            clip_id: None,
            src: None,
            media_in: None,
            media_out: None,
            layout: Some(RectBox::new(0.0, 0.0, frame_w, frame_h)),
            cropped_burned: None,
            snapped_to_impact: None,
            burst: None,
            title: Some(title),
            body: if body.is_empty() { None } else { Some(body) },
            line: None,
        });
        timeline_t = round_n(timeline_t + d, 3);
    }

    // 2. Seam-locked footage cuts (+ middle deck card insertion)
    let assigned_lines = pick_lines(&input.lines, footage_windows.len());
    for (wi, &(ws, we, snapped, burst)) in footage_windows.iter().enumerate() {
        if wi == mid_insert_idx {
            for card in &middle_cards {
                let d = round_n(card.duration.unwrap_or(1.4).clamp(0.8, 4.0), 3);
                let (title, body) = card_lines(card);
                shots.push(PlannedShot {
                    index: shots.len(),
                    kind: "card".to_string(),
                    id: format!("ftg-card-{}", shots.len() + 1),
                    start: round_n(timeline_t, 3),
                    end: round_n(timeline_t + d, 3),
                    duration: d,
                    clip_id: None,
                    src: None,
                    media_in: None,
                    media_out: None,
                    layout: Some(RectBox::new(0.0, 0.0, frame_w, frame_h)),
                    cropped_burned: None,
                    snapped_to_impact: None,
                    burst: None,
                    title: Some(title),
                    body: if body.is_empty() { None } else { Some(body) },
                    line: None,
                });
                timeline_t = round_n(timeline_t + d, 3);
            }
        }

        if input.clips.is_empty() {
            continue;
        }
        let d = round_n((we - ws).max(0.25), 3);
        let clip_idx = if wi == 0 {
            opener.map(|(ci, _, _)| ci).unwrap_or(0)
        } else {
            wi % input.clips.len()
        };
        let clip = &input.clips[clip_idx];
        let mut media_in = if wi == 0 {
            opener
                .filter(|(ci, _, _)| *ci == clip_idx)
                .map(|(_, s, _)| s)
                .unwrap_or(clip_cursor[clip_idx])
        } else {
            clip_cursor[clip_idx]
        };
        if media_in + d > clip.duration {
            media_in = (clip.duration - d).max(0.0);
        }
        let media_out = round_n((media_in + d).min(clip.duration.max(media_in + 0.1)), 3);
        clip_cursor[clip_idx] = round_n((media_out + 0.25) % clip.duration.max(0.5), 3);

        let (layout, did_crop) = shot_layout(clip, frame_w, frame_h, crop_burned);
        shots.push(PlannedShot {
            index: shots.len(),
            kind: "clip".to_string(),
            id: format!("ftg-shot-{}", shots.len() + 1),
            start: round_n(timeline_t, 3),
            end: round_n(timeline_t + d, 3),
            duration: d,
            clip_id: Some(clip.id.clone()),
            src: Some(clip.src.clone()),
            media_in: Some(round_n(media_in, 3)),
            media_out: Some(media_out),
            layout: Some(layout),
            cropped_burned: Some(did_crop),
            snapped_to_impact: Some(snapped),
            burst: Some(burst),
            title: None,
            body: None,
            line: assigned_lines.get(wi).cloned().flatten(),
        });
        timeline_t = round_n(timeline_t + d, 3);
    }

    // 3. Closing deck cards
    for card in &closing_cards {
        let d = round_n(card.duration.unwrap_or(1.8).clamp(0.8, 4.0), 3);
        let (title, body) = card_lines(card);
        shots.push(PlannedShot {
            index: shots.len(),
            kind: "card".to_string(),
            id: format!("ftg-card-{}", shots.len() + 1),
            start: round_n(timeline_t, 3),
            end: round_n(timeline_t + d, 3),
            duration: d,
            clip_id: None,
            src: None,
            media_in: None,
            media_out: None,
            layout: Some(RectBox::new(0.0, 0.0, frame_w, frame_h)),
            cropped_burned: None,
            snapped_to_impact: None,
            burst: None,
            title: Some(title),
            body: if body.is_empty() { None } else { Some(body) },
            line: None,
        });
        timeline_t = round_n(timeline_t + d, 3);
    }

    let final_duration = round_n(timeline_t.max(1.0), 3);
    let mut cut_times: Vec<f64> = shots.iter().map(|s| s.start).collect();
    cut_times.push(final_duration);

    let cues = footage_cues(&shots, &beats);
    let (layers, operations) = footage_ops(
        &scene_id,
        frame_w,
        frame_h,
        final_duration,
        &style,
        &shots,
        &audio,
        &cues,
    );

    Ok(FootageEditResult {
        scene_id,
        width: frame_w,
        height: frame_h,
        duration: final_duration,
        look: style.look.clone(),
        shots,
        cut_times,
        cues,
        layers,
        operations,
        style,
    })
}

/// Alias matching JS `planEdit`.
pub fn plan_edit(input: &FootagePlanInput) -> Result<FootageEditResult, BlocksError> {
    compose_footage(input)
}

/// Build timeline `Cue` markers for every seam-locked shot cut and detected song beats.
pub fn footage_cues(shots: &[PlannedShot], beats: &[f64]) -> Vec<Cue> {
    let mut cues = Vec::new();
    for s in shots {
        let is_clip = s.kind == "clip";
        cues.push(Cue {
            name: format!("cut-{}", s.index + 1),
            time: s.start,
            kind: CueKind::Marker,
            layer: if is_clip { Some(s.id.clone()) } else { None },
            media: if is_clip {
                Some(s.media_in.unwrap_or(0.0))
            } else {
                None
            },
            weight: Some(if s.snapped_to_impact.unwrap_or(false) {
                1.0
            } else {
                0.7
            }),
            band: None,
            rank: None,
            downbeat: None,
            fitted: None,
            extra: BTreeMap::new(),
        });
    }
    for (i, &b) in beats.iter().take(64).enumerate() {
        cues.push(Cue {
            name: format!("beat-{}", i + 1),
            time: b,
            kind: CueKind::Beat,
            layer: None,
            media: None,
            weight: None,
            band: None,
            rank: None,
            downbeat: Some(i % 4 == 0),
            fitted: None,
            extra: BTreeMap::new(),
        });
    }
    cues
}

/// Convert planned footage shots, deck cards, and audio track into schema-valid layers and `kino_ops` operations.
#[allow(clippy::too_many_arguments)]
pub fn footage_ops(
    scene_id: &str,
    frame_w: f64,
    frame_h: f64,
    duration: f64,
    style: &ResolvedStyle,
    shots: &[PlannedShot],
    audio: &FootageAudio,
    cues: &[Cue],
) -> (Vec<Value>, Vec<Value>) {
    let mut layers = Vec::new();
    let safe = safe_area(frame_w, frame_h);

    for s in shots {
        if s.kind == "clip" {
            let box_rect = s
                .layout
                .unwrap_or_else(|| RectBox::new(0.0, 0.0, frame_w, frame_h));
            let src = s.src.as_deref().unwrap_or("clip.mp4");
            let mut anims = Vec::new();
            // Hide video layer before start and after end so seam-locked cuts are razor clean
            if s.start > 0.001 {
                anims.push(json!({
                    "id": format!("{}-show", s.id),
                    "name": "Cut In",
                    "kind": "show",
                    "start": s.start
                }));
            }
            if s.end < duration - 0.01 {
                anims.push(json!({
                    "id": format!("{}-hide", s.id),
                    "name": "Cut Out",
                    "kind": "hide",
                    "start": s.end
                }));
            }
            // Subtle punch-in on burst cuts
            if s.burst.unwrap_or(false) {
                anims.push(custom_anim(
                    &format!("{}-burst", s.id),
                    "Burst Push",
                    s.start,
                    s.duration.max(0.2),
                    "expo-out",
                    kv_map(&[("scaleX", json!(1.0)), ("scaleY", json!(1.0))]),
                    kv_map(&[("scaleX", json!(1.06)), ("scaleY", json!(1.06))]),
                ));
            }
            layers.push(video_layer_val(
                &s.id,
                &format!("Shot {}", s.index + 1),
                src,
                box_rect,
                s.start,
                s.media_in.unwrap_or(0.0),
                s.media_out,
                "hero",
                anims,
            ));

            if let Some(line) = &s.line {
                let cap_h = (style.typography.subhead_size * 2.1).max(68.0);
                let cap_box = RectBox::new(safe.x, safe.bottom() - cap_h, safe.width, cap_h);
                let mut l_anims = vec![entrance_anim(
                    &format!("{}-ln-in", s.id),
                    "Line Rise",
                    s.start,
                    (style.motion.enter_duration * 0.7)
                        .min(s.duration * 0.5)
                        .max(0.12),
                    &style.motion.enter_ease,
                    kv_map(&[("opacity", json!(0.0)), ("y", json!(cap_box.y + 20.0))]),
                    kv_map(&[("opacity", json!(1.0)), ("y", json!(cap_box.y))]),
                )];
                if s.end < duration - 0.01 {
                    l_anims.push(json!({
                        "id": format!("{}-ln-hide", s.id),
                        "name": "Line Out",
                        "kind": "hide",
                        "start": s.end
                    }));
                }
                layers.push(text_layer_val(
                    &format!("{}-line", s.id),
                    &format!("Overlay Line {}", s.index + 1),
                    line,
                    cap_box,
                    &style.typography.display_family,
                    style.typography.display_weight,
                    style.typography.subhead_size,
                    &style.palette.text,
                    "center",
                    "caption",
                    l_anims,
                ));
            }
        } else {
            // Inserted deck card
            let mut bg_anims = Vec::new();
            if s.start > 0.001 {
                bg_anims.push(json!({
                    "id": format!("{}-show", s.id),
                    "name": "Card In",
                    "kind": "show",
                    "start": s.start
                }));
            }
            if s.end < duration - 0.01 {
                bg_anims.push(json!({
                    "id": format!("{}-hide", s.id),
                    "name": "Card Out",
                    "kind": "hide",
                    "start": s.end
                }));
            }
            layers.push(shape_layer_val(
                &s.id,
                "rectangle",
                &format!("Deck Card {}", s.index + 1),
                RectBox::new(0.0, 0.0, frame_w, frame_h),
                &style.palette.bg,
                None,
                "background",
                bg_anims,
            ));
            let title = s.title.as_deref().unwrap_or("Kino");
            let mut t_anims = vec![entrance_anim(
                &format!("{}-t-in", s.id),
                "Card Title",
                s.start,
                style.motion.enter_duration.min(s.duration * 0.5).max(0.15),
                &style.motion.enter_ease,
                kv_map(&[("opacity", json!(0.0)), ("y", json!(safe.y + 24.0))]),
                kv_map(&[("opacity", json!(1.0)), ("y", json!(safe.y))]),
            )];
            if s.end < duration - 0.01 {
                t_anims.push(json!({
                    "id": format!("{}-t-hide", s.id),
                    "name": "Card Title Out",
                    "kind": "hide",
                    "start": s.end
                }));
            }
            layers.push(text_layer_val(
                &format!("{}-title", s.id),
                &format!("Deck Card Title {}", s.index + 1),
                title,
                safe,
                &style.typography.display_family,
                style.typography.display_weight,
                style.typography.display_size,
                &style.palette.text,
                "center",
                "headline",
                t_anims,
            ));
        }
    }

    if let Some(src) = &audio.src {
        layers.push(json!({
            "id": "ftg-music",
            "type": "audio",
            "name": "Music Bed",
            "src": src,
            "mediaStart": 0.0,
            "mediaOffset": 0.0,
            "mediaDuration": duration,
            "volume": 0.85,
            "animations": []
        }));
    }

    let mut ops = Vec::new();
    let mut scene_props = serde_json::Map::new();
    scene_props.insert("width".into(), json!(frame_w));
    scene_props.insert("height".into(), json!(frame_h));
    scene_props.insert("duration".into(), json!(duration));
    scene_props.insert("background".into(), json!(style.palette.bg));
    scene_props.insert(
        "footage".into(),
        json!({
            "look": style.look,
            "shots": shots.len()
        }),
    );
    ops.push(json!({
        "type": "update_scene",
        "sceneId": scene_id,
        "properties": Value::Object(scene_props)
    }));

    if let Some(bpm) = audio.bpm
        && bpm > 10.0
    {
        ops.push(json!({
            "type": "update_project",
            "properties": {
                "rhythm": Rhythm { bpm, offset: audio.offset }
            }
        }));
    }

    ops.extend(layers_to_add_ops(scene_id, &layers));

    if !cues.is_empty() {
        ops.push(json!({
            "type": "set_cues",
            "cues": cues
        }));
    }

    (layers, ops)
}
