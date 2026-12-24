//! Shared pure helpers for `kino-audio-plan`: rounding, dB/power math, cue management,
//! video audible range computation, volume churn detection, safe areas, and animation builders.

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_anim::{
    EvalContext, MIN_PLAY_SECONDS, MediaPlaybackRange, constant_speed, effective_media_duration,
    enabled_animations, evaluate_layer, is_reversed, media_playback_range, media_sound_time,
    volume_at,
};
use kino_schema::{
    AnimatedValues, Animation, Cue, CueKind, Document, EasingSpec, Layer, LayerRole, LayerType,
    MediaFreeze, Scene, TimedAnimation, VisibilityAnimation, create_layer,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::AudioPlanError;
use crate::sync::footage_cue_time;

pub const MIN_SOUND_SECONDS: f64 = 1e-3;
pub const CHURN_TURNS: usize = 3;
pub const CHURN_SECONDS: f64 = 10.0;
pub const DUCK_SECONDS: f64 = 0.5;
pub const BED_SECONDS: f64 = 3.0;
/// The fade every new bed gets at its end.
pub const TAIL_FADE: &str = "Auto tail fade";
pub const CHURN_DB: f64 = 1.5;
pub const CHURN_SILENT: f64 = 0.02;
pub const CHURN_STEP: f64 = 0.05;
pub const DUCK_BACK_DB: f64 = 0.5;
pub const MUSIC_SHARE: f64 = 0.3;

pub const MUSIC_CUE_KINDS: [CueKind; 3] = [CueKind::Beat, CueKind::Onset, CueKind::Accent];
pub const ALL_CUE_KINDS: [CueKind; 6] = [
    CueKind::Marker,
    CueKind::Beat,
    CueKind::Onset,
    CueKind::Accent,
    CueKind::Word,
    CueKind::Line,
];

/// Generate a fresh UUID string using `kino_schema::create_layer`.
pub fn new_id() -> String {
    create_layer(LayerType::Audio).id
}

/// Round to `places` decimal places.
#[inline]
pub fn round_places(value: f64, places: i32) -> f64 {
    if !value.is_finite() {
        return value;
    }
    let scale = 10f64.powi(places);
    let r = (value * scale).round() / scale;
    if r == 0.0 { 0.0 } else { r }
}

#[inline]
pub fn round3(value: f64) -> f64 {
    round_places(value, 3)
}

#[inline]
pub fn round2(value: f64) -> f64 {
    round_places(value, 2)
}

#[inline]
pub fn round1(value: f64) -> f64 {
    round_places(value, 1)
}

#[inline]
pub fn round4(value: f64) -> f64 {
    round_places(value, 4)
}

/// Convert linear volume multiplier to decibels (clamped at 1e-6).
#[inline]
pub fn db_from_volume(volume: f64) -> f64 {
    20.0 * volume.max(1e-6).log10()
}

/// Convert decibels to linear amplitude multiplier.
#[inline]
pub fn volume_from_db(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// Sum loudness levels in LUFS/dB by power (`10 * log10(sum(10^(v/10)))`).
pub fn power_sum(values: &[f64]) -> f64 {
    let sum: f64 = values
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .map(|v| 10f64.powf(v / 10.0))
        .sum();
    if sum <= 0.0 {
        f64::NEG_INFINITY
    } else {
        10.0 * sum.log10()
    }
}

/// Format a signed number (`+1.5` or `-2.3`).
pub fn signed_str(value: f64) -> String {
    if value >= 0.0 {
        format!("+{value}")
    } else {
        format!("{value}")
    }
}

/// Compute the median of a slice of finite floats (0.0 when empty).
pub fn median_f64(values: &[f64]) -> f64 {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return 0.0;
    }
    sorted.sort_by(|a, b| a.total_cmp(b));
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    }
}

/// Layer enabled state (`extra.enabled != false`).
pub fn layer_enabled(layer: &Layer) -> bool {
    layer.extra.get("enabled").and_then(Value::as_bool) != Some(false)
}

/// Returns `layer.extra["fitMusic"]` if present as a string.
pub fn fit_music_head(layer: &Layer) -> Option<&str> {
    layer.extra.get("fitMusic").and_then(Value::as_str)
}

pub fn set_fit_music_head(layer: &mut Layer, head: Option<&str>) {
    match head {
        Some(id) => {
            layer
                .extra
                .insert("fitMusic".to_string(), Value::String(id.to_string()));
        }
        None => {
            layer.extra.remove("fitMusic");
        }
    }
}

pub fn cut_words_extra(layer: &Layer) -> Vec<usize> {
    layer
        .extra
        .get("cutWords")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_u64().map(|n| n as usize))
                .collect()
        })
        .unwrap_or_default()
}

pub fn set_cut_words_extra(layer: &mut Layer, indices: &[usize]) {
    if indices.is_empty() {
        layer.extra.remove("cutWords");
    } else {
        layer.extra.insert(
            "cutWords".to_string(),
            Value::Array(indices.iter().map(|&i| json!(i)).collect()),
        );
    }
}

pub fn cut_ripple_extra(layer: &Layer) -> Option<bool> {
    layer.extra.get("cutRipple").and_then(Value::as_bool)
}

pub fn set_cut_ripple_extra(layer: &mut Layer, ripple: Option<bool>) {
    match ripple {
        Some(v) => {
            layer.extra.insert("cutRipple".to_string(), Value::Bool(v));
        }
        None => {
            layer.extra.remove("cutRipple");
        }
    }
}

pub fn set_heard_with_extra(layer: &mut Layer, names: Option<&[String]>) {
    match names {
        Some(list) if !list.is_empty() => {
            layer.extra.insert(
                "heardWith".to_string(),
                Value::Array(list.iter().cloned().map(Value::String).collect()),
            );
        }
        _ => {
            layer.extra.remove("heardWith");
        }
    }
}

/// Build a blank `TimedAnimation` with defaults.
pub fn make_timed_animation(
    name: impl Into<String>,
    start: f64,
    duration: f64,
    easing: EasingSpec,
    from: AnimatedValues,
    to: AnimatedValues,
) -> TimedAnimation {
    TimedAnimation {
        id: new_id(),
        name: name.into(),
        start: round3(start),
        duration: round3(duration),
        easing,
        intensity: None,
        from,
        to,
        unit: None,
        stagger: None,
        delays: None,
        order: None,
        order_seed: None,
        scatter: None,
        range: None,
        smoothing: None,
        smoothing_intensity: None,
        text_anchor: None,
        text_clip: None,
        anchor: None,
        motion_path: None,
        enabled: None,
        shadow_channels: None,
        from_current: None,
        preset: None,
        discrete: None,
        keys: None,
        behavior: None,
        fill: None,
        extra: BTreeMap::new(),
    }
}

/// Build a custom Volume animation.
pub fn make_volume_anim(
    name: impl Into<String>,
    start: f64,
    duration: f64,
    easing: &str,
    from_vol: f64,
    to_vol: f64,
) -> Animation {
    let mut from = BTreeMap::new();
    from.insert("volume".to_string(), json!(from_vol));
    let mut to = BTreeMap::new();
    to.insert("volume".to_string(), json!(to_vol));
    Animation::Custom(make_timed_animation(
        name,
        start,
        duration.max(0.001),
        EasingSpec::Named(easing.to_string()),
        from,
        to,
    ))
}

/// Build a custom Lowpass animation.
pub fn make_lowpass_anim(
    name: impl Into<String>,
    start: f64,
    duration: f64,
    easing: &str,
    from_hz: f64,
    to_hz: f64,
) -> Animation {
    let mut from = BTreeMap::new();
    from.insert("lowpass".to_string(), json!(from_hz));
    let mut to = BTreeMap::new();
    to.insert("lowpass".to_string(), json!(to_hz));
    Animation::Custom(make_timed_animation(
        name,
        start,
        duration.max(0.001),
        EasingSpec::Named(easing.to_string()),
        from,
        to,
    ))
}

/// Build a custom Speed animation.
pub fn make_speed_anim(
    name: impl Into<String>,
    start: f64,
    duration: f64,
    easing: &str,
    from_speed: f64,
    to_speed: f64,
) -> Animation {
    let mut from = BTreeMap::new();
    from.insert("speed".to_string(), json!(from_speed));
    let mut to = BTreeMap::new();
    to.insert("speed".to_string(), json!(to_speed));
    Animation::Custom(make_timed_animation(
        name,
        start,
        duration.max(0.001),
        EasingSpec::Named(easing.to_string()),
        from,
        to,
    ))
}

/// Build a Show or Hide visibility operation.
pub fn make_visibility_anim(is_show: bool, start: f64) -> Animation {
    let vis = VisibilityAnimation {
        id: new_id(),
        name: if is_show { "Show" } else { "Hide" }.to_string(),
        start: round3(start),
        enabled: None,
        extra: BTreeMap::new(),
    };
    if is_show {
        Animation::Show(vis)
    } else {
        Animation::Hide(vis)
    }
}

/// Extract numeric volume from an animation's `from` or `to` map.
pub fn anim_from_volume(anim: &Animation) -> Option<f64> {
    match anim {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            t.from.get("volume").and_then(Value::as_f64)
        }
        _ => None,
    }
}

pub fn anim_to_volume(anim: &Animation) -> Option<f64> {
    match anim {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            t.to.get("volume").and_then(Value::as_f64)
        }
        _ => None,
    }
}

pub fn anim_touches_volume(anim: &Animation) -> bool {
    match anim {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            t.from.contains_key("volume") || t.to.contains_key("volume")
        }
        _ => false,
    }
}

pub fn anim_duration(anim: &Animation) -> f64 {
    match anim {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t.duration,
        Animation::Counter(c) => c.duration,
        Animation::Effect(e) => e.duration,
        Animation::Composed(c) => c
            .animations
            .iter()
            .map(|m| m.start() + anim_duration(m))
            .fold(0.0_f64, f64::max),
        _ => 0.0,
    }
}

pub fn set_anim_id(anim: &mut Animation, id: String) {
    match anim {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t.id = id,
        Animation::Hide(v) | Animation::Show(v) => v.id = id,
        Animation::ChangeText(c) => c.id = id,
        Animation::Counter(c) => c.id = id,
        Animation::Composed(c) => c.id = id,
        Animation::Effect(e) => e.id = id,
    }
}

pub fn set_anim_start(anim: &mut Animation, start: f64) {
    match anim {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t.start = start,
        Animation::Hide(v) | Animation::Show(v) => v.start = start,
        Animation::ChangeText(c) => c.start = start,
        Animation::Counter(c) => c.start = start,
        Animation::Composed(c) => c.start = start,
        Animation::Effect(e) => e.start = start,
    }
}

/// Build a `Cue` with common defaults.
pub fn make_cue(name: impl Into<String>, time: f64, kind: CueKind) -> Cue {
    Cue {
        name: name.into(),
        time,
        kind,
        layer: None,
        media: None,
        weight: None,
        band: None,
        rank: None,
        downbeat: None,
        fitted: None,
        extra: BTreeMap::new(),
    }
}

/// Lowercase ASCII slug from any text: `"Ship faster!" -> "ship-faster"`.
pub fn cue_slug(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut prev_dash = true;
    for ch in text.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    let clipped = if trimmed.len() > max {
        &trimmed[..max]
    } else {
        trimmed
    };
    clipped.trim_end_matches('-').to_string()
}

/// Filter options for `with_cues`.
#[derive(Debug, Clone, Default)]
pub struct RemoveCuesFilter {
    pub kinds: Vec<CueKind>,
    pub prefix: Option<String>,
    pub names: Vec<String>,
}

/// Return the cue list after removing matching cues and adding/replacing `add`, sorted by time.
pub fn with_cues(existing: Option<&[Cue]>, add: Vec<Cue>, remove: &RemoveCuesFilter) -> Vec<Cue> {
    let kinds: HashSet<CueKind> = remove.kinds.iter().copied().collect();
    let names: HashSet<&str> = remove.names.iter().map(String::as_str).collect();
    let adding: HashSet<&str> = add.iter().map(|c| c.name.as_str()).collect();
    let mut result: Vec<Cue> = existing
        .unwrap_or(&[])
        .iter()
        .filter(|cue| {
            if names.contains(cue.name.as_str()) || adding.contains(cue.name.as_str()) {
                return false;
            }
            if kinds.contains(&cue.kind) {
                if let Some(prefix) = &remove.prefix
                    && !cue.name.starts_with(prefix.as_str())
                {
                    return true;
                }
                return false;
            }
            true
        })
        .cloned()
        .collect();
    result.extend(add);
    result.sort_by(|a, b| a.time.total_cmp(&b.time));
    result
}

/// Replacement mode for `set_cues`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CueReplace {
    All(bool),
    Kind(CueKind),
}

/// Input entry for `set_cues`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCueInput {
    pub name: String,
    #[serde(default)]
    pub time: Option<f64>,
    #[serde(default)]
    pub kind: Option<CueKind>,
    #[serde(default)]
    pub layer: Option<String>,
    #[serde(default)]
    pub media: Option<f64>,
}

/// Parameters for the `set_cues` operation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetCuesOp {
    #[serde(default)]
    pub cues: Vec<SetCueInput>,
    #[serde(default)]
    pub replace: Option<CueReplace>,
    #[serde(default)]
    pub remove: Vec<String>,
}

/// Apply `set_cues` to `document` in place.
pub fn apply_set_cues(document: &mut Document, op: &SetCuesOp) -> Result<(), AudioPlanError> {
    let existing = document.cues.as_deref().unwrap_or(&[]);
    let missing: Vec<&str> = op
        .remove
        .iter()
        .map(String::as_str)
        .filter(|name| !existing.iter().any(|c| c.name == *name))
        .collect();
    if !missing.is_empty() {
        let shown: Vec<&str> = missing.into_iter().take(3).collect();
        return Err(AudioPlanError::Plan(format!(
            "No cue named {}.",
            shown.join(", ")
        )));
    }

    let mut added = Vec::with_capacity(op.cues.len());
    for (index, cue) in op.cues.iter().enumerate() {
        let kind = cue.kind.unwrap_or(CueKind::Marker);
        if cue.layer.is_none() && cue.media.is_none() {
            let time = cue.time.ok_or_else(|| {
                AudioPlanError::Plan(format!("set_cues cues[{index}] must have a finite time."))
            })?;
            added.push(make_cue(cue.name.clone(), time, kind));
        } else {
            let media = cue.media.ok_or_else(|| {
                AudioPlanError::Plan(format!(
                    "set_cues cues[{index}] media must be seconds into the clip's file, 0 or more."
                ))
            })?;
            if !media.is_finite() || media < 0.0 {
                return Err(AudioPlanError::Plan(format!(
                    "set_cues cues[{index}] media must be seconds into the clip's file, 0 or more."
                )));
            }
            let layer_id = cue.layer.as_deref().ok_or_else(|| {
                AudioPlanError::Plan(format!(
                    "set_cues cues[{index}] needs layer when media is set."
                ))
            })?;
            let placed = footage_cue_time(document, layer_id, media)?;
            let mut c = make_cue(cue.name.clone(), round3(placed.time).max(0.0), kind);
            c.layer = Some(placed.layer_id);
            c.media = Some(media);
            added.push(c);
        }
    }

    let kinds = match &op.replace {
        Some(CueReplace::All(true)) => ALL_CUE_KINDS.to_vec(),
        Some(CueReplace::Kind(k)) => vec![*k],
        _ => Vec::new(),
    };
    let next = with_cues(
        document.cues.as_deref(),
        added,
        &RemoveCuesFilter {
            kinds,
            prefix: None,
            names: op.remove.clone(),
        },
    );
    document.cues = if next.is_empty() { None } else { Some(next) };
    Ok(())
}

// ---------------------------------------------------------------- Video sound

/// Walk layer outward through parent groups (cycle-safe).
fn layer_chain<'a>(layers: &'a [Layer], layer: &'a Layer) -> Vec<&'a Layer> {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let mut chain = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut current: Option<&Layer> = Some(layer);
    while let Some(item) = current {
        if !seen.insert(item.id.as_str()) {
            break;
        }
        chain.push(item);
        current = item
            .parent_id
            .as_deref()
            .and_then(|pid| by_id.get(pid).copied());
    }
    chain
}

fn chain_drawn_at(chain: &[&Layer], time: f64) -> bool {
    let ctx = EvalContext::default();
    chain.iter().all(|item| {
        if !item.visible {
            return false;
        }
        // Sound goes by the scene's own clock, whatever bends time for the picture.
        let straight;
        let item = if item.time_bends.is_empty() {
            item
        } else {
            straight = Layer {
                time_bends: Vec::new(),
                ..(*item).clone()
            };
            &straight
        };
        evaluate_layer(item, time, &ctx).is_ok_and(|l| l.visible)
    })
}

fn switch_times(chain: &[&Layer]) -> Vec<f64> {
    let mut times = Vec::new();
    for item in chain {
        for anim in enabled_animations(&item.animations).unwrap_or_default() {
            if matches!(anim, Animation::Show(_) | Animation::Hide(_)) && anim.start().is_finite() {
                times.push(anim.start());
            }
        }
        for win in &item.playback_windows {
            if win.start.is_finite() {
                times.push(win.start);
            }
            if win.end.is_finite() {
                times.push(win.end);
            }
        }
    }
    if let Some(layer) = chain.first() {
        let start = if layer.media_start.is_finite() {
            layer.media_start
        } else {
            0.0
        };
        let end = start + effective_media_duration(layer);
        if start.is_finite() {
            times.push(start);
        }
        if end.is_finite() {
            times.push(end);
        }
    }
    times
}

/// Stretches `[start, end]` where `layer` (or an ancestor group) is hidden.
pub fn hidden_spans(layers: &[Layer], layer: &Layer, start: f64, end: f64) -> Vec<(f64, f64)> {
    if end.partial_cmp(&start) != Some(std::cmp::Ordering::Greater) {
        return Vec::new();
    }
    let chain = layer_chain(layers, layer);
    let mut times = vec![start, end];
    for t in switch_times(&chain) {
        if t > start && t < end {
            times.push(t);
        }
    }
    times.sort_by(|a, b| a.total_cmp(b));
    times.dedup();
    let mut spans: Vec<(f64, f64)> = Vec::new();
    for pair in times.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        if chain_drawn_at(&chain, (from + to) / 2.0) {
            continue;
        }
        if let Some(last) = spans.last_mut()
            && (last.1 - from).abs() < 1e-12
        {
            last.1 = to;
            continue;
        }
        spans.push((from, to));
    }
    spans
}

/// True when the layer and every group around it have `visible == true`. A clip that is not only
/// feeds a program: its start and end are no cut of the film.
pub fn shown_with_groups(layers: &[Layer], layer: &Layer) -> bool {
    layer_chain(layers, layer).iter().all(|item| item.visible)
}

/// True when `time` falls inside one of `ranges`.
pub fn heard_at(ranges: &[MediaPlaybackRange], time: f64) -> bool {
    ranges.iter().any(|r| time >= r.start && time < r.end)
}

/// Shifts a clip's audio playback range by its first-class J-cut (`audio_lead_s`) and
/// L-cut (`audio_trail_s`) handles, clamping cleanly to `[0, scene_duration]` and
/// `layer.media_source_duration` when known.
pub fn apply_jl_cut_range(
    layer: &Layer,
    range: MediaPlaybackRange,
    scene_duration: f64,
) -> MediaPlaybackRange {
    let lead = if layer.audio_lead_s.is_finite() && layer.audio_lead_s > 0.0 {
        layer.audio_lead_s
    } else {
        0.0
    };
    let trail = if layer.audio_trail_s.is_finite() && layer.audio_trail_s > 0.0 {
        layer.audio_trail_s
    } else {
        0.0
    };
    if lead == 0.0 && trail == 0.0 {
        return range;
    }

    let speed = constant_speed(layer).max(0.01);
    let scene_limit = if scene_duration.is_finite() && scene_duration > 0.0 {
        scene_duration
    } else {
        f64::INFINITY
    };

    let new_start = (range.start - lead).max(0.0);
    let actual_lead = (range.start - new_start).max(0.0);
    let new_offset = if is_reversed(layer) {
        range.offset
    } else {
        (range.offset - actual_lead * speed).max(0.0)
    };

    let mut new_end = (range.end + trail).min(scene_limit);
    if layer.media_source_duration.is_finite() && layer.media_source_duration > 0.0 {
        let max_play = ((layer.media_source_duration - new_offset).max(0.0)) / speed;
        new_end = new_end.min(new_start + max_play);
    }
    let new_end = new_end.max(new_start);

    MediaPlaybackRange {
        start: new_start,
        end: new_end,
        offset: new_offset,
        duration: (new_end - new_start).max(0.0),
        remapped: range.remapped,
    }
}

/// Computes the scheduled audio playback window for an `Audio` or `Video` layer,
/// honoring first-class J/L-cut `audio_lead_s` and `audio_trail_s` handles.
pub fn audio_playback_range(layer: &Layer, scene_duration: f64) -> Option<MediaPlaybackRange> {
    let base = media_playback_range(layer, scene_duration)?;
    let adjusted = apply_jl_cut_range(layer, base, scene_duration);
    if adjusted.duration >= MIN_SOUND_SECONDS {
        Some(adjusted)
    } else {
        None
    }
}

/// Parts of a video layer's playback range in which its sound is heard,
/// extended by first-class J-cut (`audio_lead_s`) and L-cut (`audio_trail_s`) handles.
pub fn audible_ranges(
    layers: &[Layer],
    layer: &Layer,
    scene_duration: f64,
) -> Vec<MediaPlaybackRange> {
    let Some(range) = media_playback_range(layer, scene_duration) else {
        return Vec::new();
    };
    let mut parts = Vec::new();
    let mut from = range.start;
    let push_part = |parts: &mut Vec<MediaPlaybackRange>, from: f64, to: f64| {
        if to - from >= MIN_SOUND_SECONDS {
            if range.remapped {
                parts.push(MediaPlaybackRange {
                    start: from,
                    end: to,
                    offset: media_sound_time(layer, from),
                    duration: to - from,
                    remapped: true,
                });
            } else {
                parts.push(MediaPlaybackRange {
                    start: from,
                    end: to,
                    offset: range.offset + (from - range.start),
                    duration: to - from,
                    remapped: false,
                });
            }
        }
    };
    for (span_start, span_end) in hidden_spans(layers, layer, range.start, range.end) {
        push_part(&mut parts, from, span_start);
        from = span_end;
    }
    push_part(&mut parts, from, range.end);

    if parts.is_empty() {
        return parts;
    }

    let lead = if layer.audio_lead_s.is_finite() && layer.audio_lead_s > 0.0 {
        layer.audio_lead_s
    } else {
        0.0
    };
    let trail = if layer.audio_trail_s.is_finite() && layer.audio_trail_s > 0.0 {
        layer.audio_trail_s
    } else {
        0.0
    };
    if lead > 0.0 || trail > 0.0 {
        let speed = constant_speed(layer).max(0.01);
        let scene_limit = if scene_duration.is_finite() && scene_duration > 0.0 {
            scene_duration
        } else {
            f64::INFINITY
        };
        if lead > 0.0 {
            let first = &mut parts[0];
            let new_start = (first.start - lead).max(0.0);
            let actual_lead = (first.start - new_start).max(0.0);
            if !is_reversed(layer) {
                first.offset = (first.offset - actual_lead * speed).max(0.0);
            }
            first.start = new_start;
            if layer.media_source_duration.is_finite() && layer.media_source_duration > 0.0 {
                let max_play = ((layer.media_source_duration - first.offset).max(0.0)) / speed;
                first.end = first.end.min(first.start + max_play);
            }
            first.duration = (first.end - first.start).max(0.0);
        }
        if trail > 0.0
            && let Some(last) = parts.last_mut()
        {
            let mut new_end = (last.end + trail).min(scene_limit);
            if layer.media_source_duration.is_finite() && layer.media_source_duration > 0.0 {
                let max_play = ((layer.media_source_duration - last.offset).max(0.0)) / speed;
                new_end = new_end.min(last.start + max_play);
            }
            last.end = new_end.max(last.start);
            last.duration = (last.end - last.start).max(0.0);
        }
        parts.retain(|p| p.duration >= MIN_SOUND_SECONDS);
    }

    parts
}

// ---------------------------------------------------------------- volume_churn helpers

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VolumeTurn {
    pub time: f64,
    pub volume: f64,
}

fn churn_db_of(volume: f64) -> f64 {
    20.0 * volume.max(1e-4).log10()
}

fn without_ducks(samples: &[(f64, f64)], effects: &[MediaPlaybackRange]) -> Vec<(f64, f64)> {
    if effects.is_empty() {
        return samples.to_vec();
    }
    let mut out = samples.to_vec();
    let mut i = 1;
    while i < out.len() {
        let before = out[i - 1];
        let level = churn_db_of(before.1) - DUCK_BACK_DB;
        if churn_db_of(out[i].1).partial_cmp(&level) != Some(std::cmp::Ordering::Less) {
            i += 1;
            continue;
        }
        let mut back = i;
        while back < out.len()
            && churn_db_of(out[back].1) < level
            && out[back].0 - before.0 <= DUCK_SECONDS + 1e-6
        {
            back += 1;
        }
        if back >= out.len()
            || out[back].0 - before.0 > DUCK_SECONDS + 1e-6
            || churn_db_of(out[back].1) > churn_db_of(before.1) + DUCK_BACK_DB
        {
            i += 1;
            continue;
        }
        if !effects
            .iter()
            .any(|span| span.start < out[back].0 && span.end > before.0)
        {
            i += 1;
            continue;
        }
        for sample in out.iter_mut().take(back).skip(i) {
            sample.1 = before.1;
        }
        i = back + 1;
    }
    out
}

/// Direction turns of `layer`'s volume over `[start, end]`.
pub fn volume_turns(
    layer: &Layer,
    start: f64,
    end: f64,
    effects: &[MediaPlaybackRange],
) -> Vec<VolumeTurn> {
    let mut sampled = Vec::new();
    let mut time = start;
    while time < end - 1e-6 {
        sampled.push((time, volume_at(layer, time)));
        time += CHURN_STEP;
    }
    sampled.push((end, volume_at(layer, (end - 0.001).max(start))));
    let samples = without_ducks(&sampled, effects);
    if samples.is_empty() {
        return Vec::new();
    }
    let mut turns: Vec<VolumeTurn> = Vec::new();
    let mut extreme = samples[0];
    let mut direction: i32 = 0;
    for &(t, v) in &samples {
        let change = churn_db_of(v) - churn_db_of(extreme.1);
        if direction == 0 {
            if change.abs() >= CHURN_DB {
                direction = if change > 0.0 { 1 } else { -1 };
                extreme = (t, v);
            }
        } else if (direction as f64) * change > 0.0 {
            extreme = (t, v);
        } else if -(direction as f64) * change >= CHURN_DB {
            turns.push(VolumeTurn {
                time: extreme.0,
                volume: extreme.1,
            });
            direction = -direction;
            extreme = (t, v);
        }
    }
    if !turns.is_empty() && samples[0].1 <= CHURN_SILENT {
        turns.remove(0);
    }
    if !turns.is_empty() && samples.last().is_some_and(|s| s.1 <= CHURN_SILENT) && direction < 0 {
        turns.pop();
    }
    turns
}

/// Returns the worst churn run (>= 3 turns within 10 s), or `None`.
pub fn churn_run(layer: &Layer, scene: &Scene) -> Option<Vec<VolumeTurn>> {
    let range = media_playback_range(layer, scene.duration)?;
    if range.end - range.start < BED_SECONDS {
        return None;
    }
    let has_pump = layer
        .animations
        .iter()
        .any(|a| a.name() == "Pump down" || a.name() == "Pump up");
    let steady_owned;
    let steady: &Layer = if has_pump {
        let mut copy = layer.clone();
        copy.animations
            .retain(|a| a.name() != "Pump down" && a.name() != "Pump up");
        steady_owned = copy;
        &steady_owned
    } else {
        layer
    };

    let mut effects = Vec::new();
    for other in &scene.layers {
        if other.id == layer.id
            || other.src.is_empty()
            || other.layer_type != LayerType::Audio
            || !layer_enabled(other)
            || other.volume.is_nan()
            || other.volume <= 0.0
        {
            continue;
        }
        if let Some(span) = media_playback_range(other, scene.duration)
            && span.end - span.start < BED_SECONDS
        {
            effects.push(span);
        }
    }

    let turns = volume_turns(steady, range.start, range.end, &effects);
    let mut worst: Option<Vec<VolumeTurn>> = None;
    let mut j = 0;
    for i in 0..turns.len() {
        while j + 1 < turns.len() && turns[j + 1].time - turns[i].time <= CHURN_SECONDS {
            j += 1;
        }
        let len = j - i + 1;
        if len >= CHURN_TURNS && worst.as_ref().is_none_or(|w| len > w.len()) {
            worst = Some(turns[i..=j].to_vec());
        }
    }
    worst
}

/// Words in a sound layer's name that say what it is.
const MUSIC_WORDS: [&str; 9] = [
    "music",
    "song",
    "soundtrack",
    "bgm",
    "instrumental",
    "score",
    "tune",
    "theme",
    "melody",
];
const EFFECT_WORDS: [&str; 7] = [
    "sfx", "foley", "ambience", "ambient", "atmos", "effect", "effects",
];

/// Whether a sound layer says it is music (`Some(true)`) or an effect (`Some(false)`): by its
/// role `music` or `sfx`, else by the `sfx-` id kino gives the effects it places, else by a word
/// in its name.
pub fn told_music(layer: &Layer) -> Option<bool> {
    match layer.role {
        Some(LayerRole::Music) => return Some(true),
        Some(LayerRole::Sfx) => return Some(false),
        _ => {}
    }
    if layer.id.starts_with("sfx-") {
        return Some(false);
    }
    let named = |words: &[&str]| {
        layer
            .name
            .split(|c: char| !c.is_alphanumeric())
            .any(|part| words.iter().any(|word| part.eq_ignore_ascii_case(word)))
    };
    if named(&MUSIC_WORDS) {
        return Some(true);
    }
    named(&EFFECT_WORDS).then_some(false)
}

/// Whether make_sound wrote the layer's sound. It is an effect until the layer says it is music.
pub fn made_sound(layer: &Layer) -> bool {
    layer.extra.contains_key("soundCode")
}

/// Whether a sound is an effect, not a song: it says so, or make_sound wrote it and nothing says
/// it is music. A steady beat or a saved song shape does not make it a song.
pub fn is_effect(layer: &Layer) -> bool {
    told_music(layer).map_or_else(|| made_sound(layer), |music| !music)
}

/// Whether a layer's role says it is an effect, so nobody is listened for in it.
pub fn only_effects(layer: &Layer) -> bool {
    layer.role == Some(LayerRole::Sfx)
}

/// Whether `layer` is music in `scene`, the one answer every rule and report uses: what the layer
/// says ([`told_music`]), else `is_music` (its file has a steady beat, or is a found song), else a
/// long sound without words. A sound written by make_sound is an effect until it says it is music:
/// steps, bites and ticks keep a steady beat too.
pub fn is_music_layer(
    layer: &Layer,
    scene: &Scene,
    is_music: Option<bool>,
    has_words: bool,
) -> bool {
    if layer.layer_type != LayerType::Audio || layer.src.is_empty() || !layer_enabled(layer) {
        return false;
    }
    if is_effect(layer) {
        return false;
    }
    if told_music(layer) == Some(true) || is_music == Some(true) {
        return true;
    }
    if has_words {
        return false;
    }
    media_playback_range(layer, scene.duration)
        .is_some_and(|range| range.end - range.start >= scene.duration * MUSIC_SHARE)
}

// ---------------------------------------------------------------- Safe zones & type limits

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SafeRect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

#[inline]
pub fn is_portrait(width: f64, height: f64) -> bool {
    width > 0.0 && height / width >= 1.5
}

#[inline]
pub fn scale_of(width: f64, height: f64) -> f64 {
    width.min(height) / 1080.0
}

pub fn safe_rect(scene: &Scene) -> SafeRect {
    if is_portrait(scene.width, scene.height) {
        let top = 270.0 / 1920.0;
        let bottom = 707.0 / 1920.0;
        let left = 120.0 / 1080.0;
        let right = 120.0 / 1080.0;
        SafeRect {
            x0: left * scene.width,
            y0: top * scene.height,
            x1: scene.width * (1.0 - right),
            y1: scene.height * (1.0 - bottom),
        }
    } else {
        SafeRect {
            x0: 0.05 * scene.width,
            y0: 0.05 * scene.height,
            x1: scene.width * 0.95,
            y1: scene.height * 0.95,
        }
    }
}

pub fn type_limits_headline(scene: &Scene) -> f64 {
    let scale = scale_of(scene.width, scene.height);
    if is_portrait(scene.width, scene.height) {
        90.0 * scale
    } else {
        64.0 * scale
    }
}

/// Split a single timed media layer at `at` (for `song_move` `take_out`).
/// Inserts the second piece immediately after `layer_id` in `scene.layers`.
pub fn split_media_layer_in_place(
    scene: &mut Scene,
    layer_id: &str,
    at: f64,
    copy_id: String,
    copy_name: String,
) -> Result<String, AudioPlanError> {
    let idx = scene
        .layers
        .iter()
        .position(|l| l.id == layer_id)
        .ok_or_else(|| AudioPlanError::Plan(format!("Layer {layer_id} was not found.")))?;
    let layer = scene.layers[idx].clone();
    let start = layer.media_start;
    let duration = effective_media_duration(&layer);
    let end = start + duration;
    let reversed = is_reversed(&layer);
    if !(at >= start + MIN_PLAY_SECONDS && at <= end - MIN_PLAY_SECONDS) {
        return Err(AudioPlanError::Plan(format!(
            "at must be inside {}'s Play ({} to {}).",
            layer.name,
            round3(start),
            round3(end)
        )));
    }
    let cut_source = round_places(media_sound_time(&layer, at), 6);
    let freeze = layer.media_freeze;
    let first_freeze = match freeze {
        MediaFreeze::First | MediaFreeze::Both => MediaFreeze::First,
        _ => MediaFreeze::None,
    };
    let second_freeze = match freeze {
        MediaFreeze::Last | MediaFreeze::Both => MediaFreeze::Last,
        _ => MediaFreeze::None,
    };

    let mut first = layer.clone();
    first.media_duration = round_places(at - start, 6);
    first.media_freeze = first_freeze;
    if reversed {
        first.media_offset = cut_source;
    }

    let rest_len = duration - (at - start);
    let mut second = layer.clone();
    second.id = copy_id.clone();
    second.name = copy_name;
    second.media_start = round_places(at, 6);
    second.media_freeze = second_freeze;
    if !reversed {
        second.media_offset = cut_source;
    }
    second.media_duration =
        if !reversed && (layer.media_duration.is_nan() || layer.media_duration <= 0.0) {
            0.0
        } else {
            round_places(rest_len, 6)
        };
    for anim in &mut second.animations {
        set_anim_id(anim, new_id());
    }

    // Drop late animations on first, early animations on second that don't affect playback
    first.animations.retain(|a| a.start() < at);
    second
        .animations
        .retain(|a| a.start() + anim_duration(a) > at || anim_touches_volume(a));

    scene.layers[idx] = first;
    scene.layers.insert(idx + 1, second);
    Ok(copy_id)
}
