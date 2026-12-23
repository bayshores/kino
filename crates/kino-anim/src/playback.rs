//! Playback clocks, media time remapping, speed integrals, and scene playback duration.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, RwLock};

use crate::bend::Bent;
use kino_schema::{
    Animation, ComponentPlayback, ComponentVisibility, Document, Layer, LayerType, MAX_TIME,
    MediaFreeze, MediaInterpolation, MediaPitch,
};
use kino_text::FontRegistry;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::AnimError;
use crate::behavior::loops;
use crate::components::{
    apply_component_overrides, has_overrides, merge_overrides, overrides_under,
};
use crate::evaluate::{
    SpeedCurve, animates_clip_time, animates_speed, clip_time_at, enabled_animations,
    flatten_animations, has_text_range, speed_animations, total_unit_delay,
};

/// Two times this close are the same time.
pub const PLAY_END_TOLERANCE: f64 = 1e-9;
/// The held last frame is sampled just before the end so looping GIFs never wrap back to frame 0.
pub const HOLD_BEFORE_END: f64 = 2e-3;
/// Frame lookups accept up to 1 ms drift so export frame times align without dropping a frame.
pub const MEDIA_SAMPLE_TOLERANCE: f64 = 1e-3;
/// A Play range never counts past the document's time limit.
pub const MAX_PLAY_END: f64 = MAX_TIME;

pub const MIN_MEDIA_SPEED: f64 = 0.05;
pub const MAX_VOLUME: f64 = 4.0;
pub const MAX_MEDIA_SPEED: f64 = 16.0;
pub const MIN_MEDIA_FRAME_RATE: f64 = 1.0;
pub const MAX_MEDIA_FRAME_RATE: f64 = 120.0;
pub const MAX_SHUTTER_ANGLE: f64 = 360.0;

pub const MAX_PLAY_TIME: f64 = MAX_TIME;
pub const MAX_MEDIA_OFFSET: f64 = 86_400.0;
pub const MIN_PLAY_SECONDS: f64 = 1.0 / 60.0;
const SOURCE_END_MARGIN: f64 = 0.01;
const HELD_CLOCK_TOLERANCE: f64 = 1e-9;
const MIN_ELEMENT_DRIFT: f64 = 0.02;
const MIN_ELEMENT_RATE: f64 = 1.0 / 16.0;
const MAX_ELEMENT_RATE: f64 = 16.0;

/// Simpson integration step for Speed animations (1 ms).
const STEP: f64 = 1.0 / 1000.0;
/// Maximum Simpson steps per animated stretch.
const MAX_STEPS: usize = 120_000;

/// Evaluated media frame visibility, playback status, and source timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaFrameState {
    pub visible: bool,
    pub playing: bool,
    pub source_time: f64,
}

/// Resolved playback clock and visibility after applying outer-to-inner `playbackWindows`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackClock {
    pub visible: bool,
    pub time: f64,
    /// Where the layer is in the motion of its scene, whatever window holds it.
    pub scene: Bent,
}

/// Audio/video playback range inside a scene after intersecting `playbackWindows`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaPlaybackRange {
    pub start: f64,
    pub end: f64,
    pub offset: f64,
    pub duration: f64,
    pub remapped: bool,
}

/// Media element synchronization state for preview playback.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaSyncState {
    pub play: bool,
    pub source_time: f64,
    pub rate: f64,
    pub keep_pitch: bool,
}

#[inline]
fn finite_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() { value } else { fallback }
}

#[inline]
fn round_time(value: f64) -> f64 {
    (value * 1e6).round() / 1e6
}

/// The layer's constant speed (`mediaSpeed`), or `1.0` when unset.
pub fn constant_speed(layer: &Layer) -> f64 {
    match layer.media_speed {
        Some(s) if s.is_finite() && s > 0.0 => s,
        _ => 1.0,
    }
}

/// The layer's `mediaFrameRate`, or `0.0` when showing every frame.
pub fn media_frame_rate_of(layer: &Layer) -> f64 {
    match layer.media_frame_rate {
        Some(r) if r.is_finite() && r > 0.0 => r,
        _ => 0.0,
    }
}

/// True when the layer plays its file at a speed other than `1.0` (`mediaSpeed` or Speed animations).
pub fn changes_speed(layer: &Layer) -> bool {
    constant_speed(layer) != 1.0 || animates_speed(layer)
}

/// True when the layer plays its file backwards (`mediaReverse: true`).
pub fn is_reversed(layer: &Layer) -> bool {
    layer.media_reverse == Some(true)
}

/// True when the file does not simply play 1 second per scene second from `mediaOffset`.
pub fn is_remapped(layer: &Layer) -> bool {
    changes_speed(layer) || is_reversed(layer) || media_frame_rate_of(layer) > 0.0
}

/// Returns `nearest`, `blend`, or `flow` for video layers (otherwise `nearest`).
pub fn media_interpolation_of(layer: &Layer) -> MediaInterpolation {
    if layer.layer_type == LayerType::Video {
        layer
            .media_interpolation
            .unwrap_or(MediaInterpolation::Nearest)
    } else {
        MediaInterpolation::Nearest
    }
}

/// Video motion blur shutter angle in degrees (`0.0` if unset or non-video).
pub fn media_motion_blur_of(layer: &Layer) -> f64 {
    if layer.layer_type != LayerType::Video {
        return 0.0;
    }
    match layer.media_motion_blur {
        Some(a) if a.is_finite() && a > 0.0 => a.min(MAX_SHUTTER_ANGLE),
        _ => 0.0,
    }
}

/// Motion blur strength on VideoToolbox's `0..=100` scale.
pub fn motion_blur_strength(angle: f64, speed: f64) -> u32 {
    let amount = (angle / 3.6) * speed.abs();
    if amount.is_nan() || amount <= 0.0 {
        return 0;
    }
    (amount.round() as i64).clamp(1, 100) as u32
}

/// Audio pitch behavior (`keep` or `follow`).
pub fn media_pitch_of(layer: &Layer) -> MediaPitch {
    layer.media_pitch.unwrap_or(MediaPitch::Keep)
}

/// Piecewise speed integral map built with 1 ms Simpson's rule steps.
enum SpeedPiece {
    Constant {
        from: f64,
        to: f64,
        before: f64,
        speed: f64,
    },
    Ramping {
        from: f64,
        to: f64,
        before: f64,
        step: f64,
        speeds: Vec<f64>,
        sums: Vec<f64>,
    },
}

struct SpeedMap {
    /// The clip with only the animations its speed depends on.
    layer: Layer,
    curve: SpeedCurve,
    start: f64,
    pieces: Vec<SpeedPiece>,
}

/// Speed maps kept between calls. A check reads one clip's file time thousands of times, and each
/// map takes thousands of steps to build. Keyed by everything a map is built from (see
/// `SpeedMap::fits`), so a changed clip never reads an old map.
static SPEED_MAPS: RwLock<VecDeque<Arc<SpeedMap>>> = RwLock::new(VecDeque::new());
/// The most speed maps kept, oldest dropped first.
const MAX_SPEED_MAPS: usize = 32;

/// The animations a clip's speed depends on: speed changes, Hide and Show (a Hide restarts what
/// later moves may claim), and groups, which may hold either.
fn shapes_speed(animation: &&Animation) -> bool {
    match animation {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            t.from.contains_key("speed") || t.to.contains_key("speed")
        }
        Animation::Hide(_) | Animation::Show(_) | Animation::Composed(_) => true,
        _ => false,
    }
}

/// The clip's speed map, or `None` when no animation changes its speed.
fn speed_map(layer: &Layer) -> Option<Arc<SpeedMap>> {
    if !animates_speed(layer) {
        return None;
    }
    let kept = |maps: &VecDeque<Arc<SpeedMap>>| maps.iter().find(|map| map.fits(layer)).cloned();
    if let Ok(maps) = SPEED_MAPS.read()
        && let Some(map) = kept(&maps)
    {
        return Some(map);
    }
    let map = Arc::new(SpeedMap::build(layer));
    if let Ok(mut maps) = SPEED_MAPS.write()
        && kept(&maps).is_none()
    {
        while maps.len() >= MAX_SPEED_MAPS {
            maps.pop_front();
        }
        maps.push_back(map.clone());
    }
    Some(map)
}

impl SpeedMap {
    /// Whether this map was built from the same speed, start and animations as `layer` has.
    fn fits(&self, layer: &Layer) -> bool {
        self.layer.layer_type == layer.layer_type
            && self.layer.media_speed == layer.media_speed
            && self.layer.media_start.to_bits() == layer.media_start.to_bits()
            && self
                .layer
                .animations
                .iter()
                .eq(layer.animations.iter().filter(shapes_speed))
    }

    fn build(clip: &Layer) -> Self {
        let mut own = Layer {
            animations: Vec::new(),
            ..clip.clone()
        };
        own.animations = clip
            .animations
            .iter()
            .filter(shapes_speed)
            .cloned()
            .collect();
        let layer = &own;
        let curve = SpeedCurve::new(layer);
        let anims = speed_animations(layer);
        let start = finite_or(layer.media_start, 0.0);
        let mut edges = vec![start];
        let mut spans: Vec<(f64, f64)> = Vec::with_capacity(anims.len());
        for anim in &anims {
            let from = finite_or(anim.start(), 0.0);
            let dur = match anim {
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                    finite_or(t.duration, 0.0).max(0.0)
                }
                _ => 0.0,
            };
            let to = from + dur;
            spans.push((from, to));
            if from > start {
                edges.push(from);
            }
            if to > start {
                edges.push(to);
            }
        }
        edges.sort_by(|a, b| a.total_cmp(b));
        edges.dedup();

        let mut pieces = Vec::with_capacity(edges.len());
        let mut before = 0.0;
        for index in 0..edges.len() {
            let from = edges[index];
            let to = if index + 1 < edges.len() {
                edges[index + 1]
            } else {
                f64::INFINITY
            };
            let middle = if to.is_finite() {
                (from + to) / 2.0
            } else {
                from + 1.0
            };
            let ramping = to.is_finite()
                && spans
                    .iter()
                    .any(|&(s_from, s_to)| s_to > s_from && s_from < middle && s_to > middle);
            if !ramping {
                let speed = curve.at(layer, middle);
                pieces.push(SpeedPiece::Constant {
                    from,
                    to,
                    before,
                    speed,
                });
                if to.is_finite() {
                    before += speed * (to - from);
                }
                continue;
            }
            let count = (((to - from) / STEP - 1e-9).ceil() as usize).clamp(1, MAX_STEPS);
            let step = (to - from) / count as f64;
            let mut speeds = vec![0.0; count + 1];
            for (edge, slot) in speeds.iter_mut().enumerate() {
                let t = if edge == count {
                    to
                } else {
                    from + edge as f64 * step
                };
                *slot = curve.at(layer, t);
            }
            let mut sums = vec![0.0; count + 1];
            for edge in 0..count {
                let mid = curve.at(layer, from + (edge as f64 + 0.5) * step);
                sums[edge + 1] =
                    sums[edge] + (step / 6.0) * (speeds[edge] + 4.0 * mid + speeds[edge + 1]);
            }
            let total = sums[count];
            pieces.push(SpeedPiece::Ramping {
                from,
                to,
                before,
                step,
                speeds,
                sums,
            });
            before += total;
        }
        Self {
            layer: own,
            curve,
            start,
            pieces,
        }
    }

    fn piece_at(&self, clock: f64) -> &SpeedPiece {
        let mut found = &self.pieces[0];
        for piece in &self.pieces {
            let from = match piece {
                SpeedPiece::Constant { from, .. } | SpeedPiece::Ramping { from, .. } => *from,
            };
            if from > clock {
                break;
            }
            found = piece;
        }
        found
    }

    fn read_until(&self, clock: f64) -> f64 {
        if clock.partial_cmp(&self.start) != Some(std::cmp::Ordering::Greater) {
            return 0.0;
        }
        match self.piece_at(clock) {
            SpeedPiece::Constant {
                from,
                before,
                speed,
                ..
            } => before + speed * (clock - from),
            SpeedPiece::Ramping {
                from,
                to,
                before,
                step,
                speeds,
                sums,
            } => {
                let last = sums.len() - 1;
                if clock >= *to {
                    return before + sums[last];
                }
                let edge = (((clock - from) / step).floor() as usize).min(last - 1);
                let edge_from = from + edge as f64 * step;
                let width = clock - edge_from;
                if width.is_nan() || width <= 0.0 {
                    return before + sums[edge];
                }
                before
                    + sums[edge]
                    + (width / 6.0)
                        * (speeds[edge]
                            + 4.0 * self.curve.at(&self.layer, edge_from + width / 2.0)
                            + self.curve.at(&self.layer, clock))
            }
        }
    }

    fn clock_for(&self, amount: f64) -> f64 {
        if amount.is_nan() || amount <= 0.0 {
            return self.start;
        }
        for piece in &self.pieces {
            match piece {
                SpeedPiece::Constant {
                    from,
                    to,
                    before,
                    speed,
                } => {
                    let after = if to.is_finite() {
                        before + speed * (to - from)
                    } else if *speed > 0.0 {
                        f64::INFINITY
                    } else {
                        *before
                    };
                    if amount > after {
                        continue;
                    }
                    return if *speed > 0.0 {
                        from + (amount - before) / speed
                    } else {
                        *from
                    };
                }
                SpeedPiece::Ramping {
                    from,
                    to,
                    before,
                    step,
                    sums,
                    ..
                } => {
                    let last = sums.len() - 1;
                    if amount > before + sums[last] {
                        continue;
                    }
                    let mut low = 0usize;
                    let mut high = last;
                    while high - low > 1 {
                        let middle = (low + high) >> 1;
                        if before + sums[middle] >= amount {
                            high = middle;
                        } else {
                            low = middle;
                        }
                    }
                    let mut early = from + low as f64 * step;
                    let mut late = if high == last {
                        *to
                    } else {
                        from + high as f64 * step
                    };
                    for _ in 0..48 {
                        if late - early <= 1e-12 {
                            break;
                        }
                        let middle = (early + late) / 2.0;
                        if self.read_until(middle) >= amount {
                            late = middle;
                        } else {
                            early = middle;
                        }
                    }
                    return late;
                }
            }
        }
        f64::INFINITY
    }
}

/// Seconds of the file that Play reads in its first `local` seconds (before `mediaReverse`).
pub fn file_seconds_played(layer: &Layer, local: f64) -> f64 {
    if local.is_nan() || local <= 0.0 {
        return 0.0;
    }
    let Some(map) = speed_map(layer) else {
        return constant_speed(layer) * local;
    };
    map.read_until(map.start + local)
}

/// Seconds of Play needed to read `amount` seconds of the file (inverse of `file_seconds_played`).
pub fn play_seconds_for(layer: &Layer, amount: f64) -> f64 {
    if amount.is_nan() || amount <= 0.0 {
        return 0.0;
    }
    if !amount.is_finite() {
        return f64::INFINITY;
    }
    let Some(map) = speed_map(layer) else {
        return amount / constant_speed(layer);
    };
    map.clock_for(amount) - map.start
}

/// Clip speed at `clock` seconds on the layer's own clock.
pub fn speed_at_clock(layer: &Layer, clock: f64) -> f64 {
    match speed_map(layer) {
        None => constant_speed(layer),
        Some(map) => map.curve.at(&map.layer, clock),
    }
}

/// Clip speed when Play reaches `file_time` seconds in the source file.
pub fn speed_at_file_time(layer: &Layer, file_time: f64) -> f64 {
    let offset = finite_or(layer.media_offset, 0.0).max(0.0);
    let local = play_seconds_for(layer, (file_time - offset).max(0.0));
    let start = finite_or(layer.media_start, 0.0);
    speed_at_clock(layer, start + if local.is_finite() { local } else { 0.0 })
}

/// Stepped play time for choppy clips (`mediaFrameRate`), rounded down to a whole `1/rate` step.
pub fn stepped_play_time(layer: &Layer, local: f64, tolerance: f64) -> f64 {
    let rate = media_frame_rate_of(layer);
    if rate.is_nan() || rate <= 0.0 || !local.is_finite() {
        return local;
    }
    (((local + tolerance) * rate).floor() / rate).max(0.0)
}

/// Video and audio always have a Play range; images (GIFs) have one when `mediaDuration > 0`.
pub fn has_media_play(layer: &Layer) -> bool {
    match layer.layer_type {
        LayerType::Video | LayerType::Audio => true,
        LayerType::Image => layer.media_duration > 0.0,
        _ => false,
    }
}

/// Effective duration of Play in scene seconds (`f64::INFINITY` if open-ended).
pub fn effective_media_duration(layer: &Layer) -> f64 {
    let stored = if layer.media_duration > 0.0 {
        layer.media_duration
    } else {
        f64::INFINITY
    };
    if !matches!(layer.layer_type, LayerType::Video | LayerType::Audio)
        || layer.media_source_duration.is_nan()
        || layer.media_source_duration <= 0.0
    {
        return stored;
    }
    // Clip time keys pick each frame themselves, so the file cannot run out under them.
    if stored.is_finite() && animates_clip_time(layer) {
        return stored;
    }
    let offset = finite_or(layer.media_offset, 0.0).max(0.0);
    stored.min(play_seconds_for(
        layer,
        (layer.media_source_duration - offset).max(0.0),
    ))
}

fn media_source_offset(layer: &Layer, local: f64, duration: f64, picture: bool) -> f64 {
    let shown = if picture {
        stepped_play_time(layer, local, MEDIA_SAMPLE_TOLERANCE)
    } else {
        local
    };
    let span = if duration.is_finite() {
        file_seconds_played(layer, duration)
    } else {
        f64::INFINITY
    };
    let read = file_seconds_played(layer, shown.min(duration));
    let along = if is_reversed(layer) && span.is_finite() {
        span - read
    } else {
        read
    };
    along.max(0.0).min((span - HOLD_BEFORE_END).max(0.0))
}

/// Maps a layer clock `time` to media source time and Play visibility. `clipTime` keys choose the
/// source time when the layer has them. A clip is over at its end time, as the next one is on at
/// its start time (both up to [`MEDIA_SAMPLE_TOLERANCE`] early), so two that meet never share a
/// frame. [`media_shown`] knows where a scene ends.
pub fn media_frame_state(layer: &Layer, time: f64) -> MediaFrameState {
    let mut state = plain_frame_state(layer, time);
    if animates_clip_time(layer) {
        let shown = clip_time_at(layer, time, state.source_time);
        let length = layer.media_source_duration;
        state.source_time = if length > 0.0 {
            shown.min((length - HOLD_BEFORE_END).max(0.0))
        } else {
            shown
        };
    }
    state
}

/// The clip as its offset, speed and direction play it, before any `clipTime` keys.
fn plain_frame_state(layer: &Layer, mut time: f64) -> MediaFrameState {
    if !has_media_play(layer) {
        return MediaFrameState {
            visible: true,
            playing: false,
            source_time: 0.0,
        };
    }
    let start = finite_or(layer.media_start, 0.0);
    if time < start && time >= start - MEDIA_SAMPLE_TOLERANCE {
        time = start;
    }
    let offset = finite_or(layer.media_offset, 0.0).max(0.0);
    let duration = effective_media_duration(layer);
    let freeze = layer.media_freeze;
    let show_first = matches!(freeze, MediaFreeze::First | MediaFreeze::Both);
    let show_last = matches!(freeze, MediaFreeze::Last | MediaFreeze::Both);

    if !is_remapped(layer) {
        let last_local_time = (duration - HOLD_BEFORE_END).max(0.0);
        if time < start {
            return MediaFrameState {
                visible: show_first,
                playing: false,
                source_time: offset,
            };
        }
        if time >= start + duration - MEDIA_SAMPLE_TOLERANCE {
            return MediaFrameState {
                visible: show_last,
                playing: false,
                source_time: offset + last_local_time,
            };
        }
        return MediaFrameState {
            visible: true,
            playing: true,
            source_time: offset + (time - start).min(last_local_time),
        };
    }

    if time < start {
        return MediaFrameState {
            visible: show_first,
            playing: false,
            source_time: offset + media_source_offset(layer, 0.0, duration, true),
        };
    }
    if time >= start + duration - MEDIA_SAMPLE_TOLERANCE {
        return MediaFrameState {
            visible: show_last,
            playing: false,
            source_time: offset + media_source_offset(layer, duration, duration, true),
        };
    }
    MediaFrameState {
        visible: true,
        playing: true,
        source_time: offset + media_source_offset(layer, time - start, duration, true),
    }
}

/// Whether a clip's picture is on at the layer's own `clock`. At the end of the scene, or of a
/// component held on its last frame, nothing comes next: the clips that end there stay.
pub fn media_shown(layer: &Layer, clock: f64, scene_end: Option<f64>) -> bool {
    let held = layer.playback_windows.iter().filter(|window| window.hold);
    let last = held.map(|window| window.end).chain(scene_end);
    let last = last.fold(f64::INFINITY, f64::min);
    let clock = if clock >= last - PLAY_END_TOLERANCE {
        clock.min(last - HOLD_BEFORE_END)
    } else {
        clock
    };
    media_frame_state(layer, clock).visible
}

/// Editing canvas frame timestamp where Play begins (end of stretch for reversed clips).
pub fn media_design_time(layer: &Layer) -> f64 {
    if !has_media_play(layer) {
        return 0.0;
    }
    if animates_clip_time(layer) {
        return media_frame_state(layer, finite_or(layer.media_start, 0.0)).source_time;
    }
    let offset = finite_or(layer.media_offset, 0.0).max(0.0);
    if is_remapped(layer) {
        let dur = effective_media_duration(layer);
        offset + media_source_offset(layer, 0.0, dur, true)
    } else {
        offset
    }
}

/// Picks a frame index from video frames extracted every `1/fps` starting at `first_frame_time`.
pub fn video_frame_index(source_time: f64, first_frame_time: f64, fps: f64, count: usize) -> isize {
    if count == 0 {
        return -1;
    }
    let index = ((source_time - first_frame_time + MEDIA_SAMPLE_TOLERANCE) * fps).floor() as isize;
    index.clamp(0, count as isize - 1)
}

/// Picks a looping GIF frame index given frame delays in seconds.
pub fn gif_frame_index(durations: &[f64], source_time: f64) -> isize {
    if durations.is_empty() {
        return -1;
    }
    let total: f64 = durations
        .iter()
        .map(|&d| if d > 0.0 { d } else { 0.0 })
        .sum();
    if total.is_nan() || total <= 0.0 {
        return 0;
    }
    let mut local = (source_time + MEDIA_SAMPLE_TOLERANCE).max(0.0) % total;
    for (index, &d) in durations.iter().enumerate() {
        let length = if d > 0.0 { d } else { 0.0 };
        if local < length {
            return index as isize;
        }
        local -= length;
    }
    durations.len() as isize - 1
}

/// Ordered outer-to-inner playback window and time bend resolution.
pub fn resolve_playback(layer: &Layer, time: f64) -> PlaybackClock {
    let mut clock = time;
    let mut scene = Bent::straight(time);
    let mut visible = layer.visible;
    let mut bends = layer.time_bends.iter().peekable();
    for (place, window) in layer.playback_windows.iter().enumerate() {
        while let Some(bend) = bends.next_if(|bend| bend.inside <= place) {
            clock = Bent::straight(clock).by(&bend.knots).time;
            scene = scene.by(&bend.knots);
        }
        if clock + MEDIA_SAMPLE_TOLERANCE < window.start
            && !matches!(
                window.visibility,
                ComponentVisibility::Before | ComponentVisibility::Both
            )
        {
            visible = false;
        }
        if clock + MEDIA_SAMPLE_TOLERANCE >= window.end
            && !matches!(
                window.visibility,
                ComponentVisibility::After | ComponentVisibility::Both
            )
        {
            visible = false;
        }
        if window.hold {
            clock = clock.clamp(window.start, window.end);
        }
    }
    for bend in bends {
        clock = Bent::straight(clock).by(&bend.knots).time;
        scene = scene.by(&bend.knots);
    }
    PlaybackClock {
        visible,
        time: clock,
        scene,
    }
}

/// The clock a layer's sound keeps, whatever bends the time of the picture.
pub fn resolve_sound(layer: &Layer, time: f64) -> f64 {
    (layer.playback_windows.iter())
        .filter(|window| window.hold)
        .fold(time, |clock, window| clock.clamp(window.start, window.end))
}

/// Media plays once inside its source windows; held visual frames never repeat audio.
pub fn media_playback_range(layer: &Layer, duration: f64) -> Option<MediaPlaybackRange> {
    let media_start = finite_or(layer.media_start, 0.0);
    let media_offset = finite_or(layer.media_offset, 0.0).max(0.0);
    let mut start = media_start.max(0.0);
    let play_duration = effective_media_duration(layer);
    let mut end = if play_duration.is_finite() {
        media_start + play_duration
    } else {
        duration
    };
    end = end.min(duration);
    for window in &layer.playback_windows {
        start = start.max(window.start);
        end = end.min(window.end);
    }
    if end.partial_cmp(&start) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    if !is_remapped(layer) {
        return Some(MediaPlaybackRange {
            start,
            end,
            offset: media_offset + start - media_start,
            duration: end - start,
            remapped: false,
        });
    }
    Some(MediaPlaybackRange {
        start,
        end,
        offset: media_sound_time(layer, start),
        duration: end - start,
        remapped: true,
    })
}

/// The first and last second a layer is on screen, or heard: a clip's media time, less what its
/// Hide and Show steps take off either end. `None` when it never is.
pub fn shown_range(layer: &Layer, duration: f64) -> Option<(f64, f64)> {
    let (mut from, mut to) = match layer.layer_type {
        LayerType::Video | LayerType::Audio => {
            media_playback_range(layer, duration).map(|range| (range.start, range.end))?
        }
        _ => (0.0, duration),
    };
    for (a, b) in crate::evaluate::hidden_ranges(&layer.animations, duration) {
        if a <= from {
            from = from.max(b);
        } else if b >= to {
            to = to.min(a);
        }
    }
    if to <= from {
        return None;
    }
    crate::bend::shown_again(layer, (from, to), duration)
}

/// Source timestamp (seconds) that a video/audio layer's sound plays at layer clock `time`.
/// Unlike picture frames, sound does not apply `mediaFrameRate` stepping.
pub fn media_sound_time(layer: &Layer, time: f64) -> f64 {
    let offset = finite_or(layer.media_offset, 0.0).max(0.0);
    let duration = effective_media_duration(layer);
    let local = (time - finite_or(layer.media_start, 0.0))
        .max(0.0)
        .min(duration);
    if !is_remapped(layer) {
        return offset + local;
    }
    offset + media_source_offset(layer, local, duration, false)
}

/// `media_scene_time` and `media_sound_time` for many times on one layer: builds the clip's speed
/// map once (each of those calls builds it three times), same answers.
pub struct MediaClock<'a> {
    layer: &'a Layer,
    map: Option<Arc<SpeedMap>>,
    remapped: bool,
    start: f64,
    offset: f64,
    duration: f64,
    span: f64,
}

impl<'a> MediaClock<'a> {
    pub fn new(layer: &'a Layer) -> Self {
        let map = speed_map(layer);
        let mut clock = Self {
            layer,
            map,
            remapped: is_remapped(layer),
            start: finite_or(layer.media_start, 0.0),
            offset: finite_or(layer.media_offset, 0.0).max(0.0),
            duration: f64::INFINITY,
            span: f64::INFINITY,
        };
        let stored = if layer.media_duration > 0.0 {
            layer.media_duration
        } else {
            f64::INFINITY
        };
        clock.duration = if !matches!(layer.layer_type, LayerType::Video | LayerType::Audio)
            || layer.media_source_duration.is_nan()
            || layer.media_source_duration <= 0.0
        {
            stored
        } else {
            stored
                .min(clock.play_seconds_for((layer.media_source_duration - clock.offset).max(0.0)))
        };
        if clock.duration.is_finite() {
            clock.span = clock.file_seconds_played(clock.duration);
        }
        clock
    }

    fn file_seconds_played(&self, local: f64) -> f64 {
        if local.is_nan() || local <= 0.0 {
            return 0.0;
        }
        match &self.map {
            None => constant_speed(self.layer) * local,
            Some(map) => map.read_until(map.start + local),
        }
    }

    fn play_seconds_for(&self, amount: f64) -> f64 {
        if amount.is_nan() || amount <= 0.0 {
            return 0.0;
        }
        if !amount.is_finite() {
            return f64::INFINITY;
        }
        match &self.map {
            None => amount / constant_speed(self.layer),
            Some(map) => map.clock_for(amount) - map.start,
        }
    }

    /// The layer's shown length (`effective_media_duration`).
    pub fn duration(&self) -> f64 {
        self.duration
    }

    /// The file time whose sound plays at scene `time` (`media_sound_time`).
    pub fn sound_time(&self, time: f64) -> f64 {
        let local = (time - self.start).max(0.0).min(self.duration);
        if !self.remapped {
            return self.offset + local;
        }
        let read = self.file_seconds_played(local);
        let along = if is_reversed(self.layer) && self.span.is_finite() {
            self.span - read
        } else {
            read
        };
        self.offset + along.max(0.0).min((self.span - HOLD_BEFORE_END).max(0.0))
    }

    /// The scene time that shows `source_time` of the file (`media_scene_time`).
    pub fn scene_time(&self, source_time: f64) -> Option<f64> {
        let along = source_time - self.offset;
        if along < -1e-9 || along > self.span + 1e-9 {
            return None;
        }
        let read = if is_reversed(self.layer) && self.span.is_finite() {
            self.span - along
        } else {
            along
        };
        let local = self.play_seconds_for(read.max(0.0));
        if local.is_finite() {
            Some(self.start + local.min(self.duration))
        } else {
            None
        }
    }
}

/// Layer clock time at which Play reaches `source_time` seconds into the file, or `None` if outside.
pub fn media_scene_time(layer: &Layer, source_time: f64) -> Option<f64> {
    let start = finite_or(layer.media_start, 0.0);
    let offset = finite_or(layer.media_offset, 0.0).max(0.0);
    let duration = effective_media_duration(layer);
    let span = if duration.is_finite() {
        file_seconds_played(layer, duration)
    } else {
        f64::INFINITY
    };
    let along = source_time - offset;
    if along < -1e-9 || along > span + 1e-9 {
        return None;
    }
    let read = if is_reversed(layer) && span.is_finite() {
        span - along
    } else {
        along
    };
    let local = play_seconds_for(layer, read.max(0.0));
    if local.is_finite() {
        Some(start + local.min(duration))
    } else {
        None
    }
}

fn text_unit_count_for(
    layer: &Layer,
    unit: kino_schema::TextUnit,
    fonts: Option<&FontRegistry>,
) -> usize {
    if layer.layer_type != LayerType::Text || unit == kino_schema::TextUnit::Layer {
        return 1;
    }
    let kino_unit = match unit {
        kino_schema::TextUnit::Layer => kino_text::TextUnitMode::Layer,
        kino_schema::TextUnit::Letters => kino_text::TextUnitMode::Letters,
        kino_schema::TextUnit::Words => kino_text::TextUnitMode::Words,
        kino_schema::TextUnit::Lines => kino_text::TextUnitMode::Lines,
    };
    let text_case = match layer.text_case {
        kino_schema::TextCase::Normal => kino_text::TextCase::None,
        kino_schema::TextCase::Upper => kino_text::TextCase::Upper,
        kino_schema::TextCase::Lower => kino_text::TextCase::Lower,
    };
    if let Some(reg) = fonts {
        let style = layer_to_text_style(layer);
        if let Ok(layout) = kino_text::layout_text(&style, reg) {
            return kino_text::text_units(&layout, kino_unit).len().max(1);
        }
    }
    kino_text::units_without_fonts(&layer.text, text_case, kino_unit).max(1)
}

/// What the text engine needs to lay out a text layer. Drawing, measuring and outlining all use
/// this one conversion, so a field added to text layers is read in one place.
pub fn layer_to_text_style(layer: &Layer) -> kino_text::TextLayoutInput {
    let text_style_ranges = layer
        .text_style_ranges
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|r| kino_text::TextStyleRange {
            start: r.start,
            end: r.end,
            style: kino_text::TextStyleOverrides {
                font_family: r.style.font_family.clone(),
                font_source: r.style.font_source.clone(),
                font_weight: r.style.font_weight,
                font_style: r.style.font_style.map(|s| match s {
                    kino_schema::FontStyle::Normal => kino_text::FontStyle::Normal,
                    kino_schema::FontStyle::Italic => kino_text::FontStyle::Italic,
                }),
                font_size: r.style.font_size,
                fill: r.style.fill.as_ref().and_then(|p| match p {
                    kino_schema::Paint::Solid(s) => Some(s.clone()),
                    _ => None,
                }),
                letter_spacing: r.style.letter_spacing,
                rotation: r.style.rotation,
                baseline_shift: r.style.baseline_shift,
                scale_x: r.style.scale_x,
                scale_y: r.style.scale_y,
            },
        })
        .collect();

    let mut axes = layer.axes.clone().unwrap_or_default();
    let mut font_weight = layer.font_weight;
    let mut animated_axes = layer
        .extra
        .get("_animatedAxes")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    for prop in kino_schema::VARIABLE_FONT_AXIS_CHANNELS {
        if let Some(raw) = layer.extra.get(prop).and_then(serde_json::Value::as_f64)
            && raw.is_finite()
            && let Some(tag) = kino_schema::variable_font_axis_tag(prop)
        {
            let clamped = if let Some((lo, hi)) = kino_schema::variable_font_axis_bounds(prop) {
                raw.clamp(lo, hi)
            } else {
                raw
            };
            axes.insert(tag.to_string(), clamped);
            if prop == "fontWght" {
                font_weight = clamped;
            }
            animated_axes = true;
        }
    }

    kino_text::TextLayoutInput {
        text: layer.text.clone(),
        font: kino_text::FontSpec {
            family: layer.font_family.clone(),
            source: if layer.font_source.is_empty() {
                None
            } else {
                Some(layer.font_source.clone())
            },
            weight: font_weight,
            style: match layer.font_style {
                kino_schema::FontStyle::Normal => kino_text::FontStyle::Normal,
                kino_schema::FontStyle::Italic => kino_text::FontStyle::Italic,
            },
            axes,
            animated_axes,
        },
        font_size: layer.font_size,
        width: layer.width,
        height: layer.height,
        letter_spacing: layer.letter_spacing,
        line_height: Some(layer.line_height),
        text_align: match layer.text_align {
            kino_schema::TextAlign::Left => kino_text::TextAlign::Left,
            kino_schema::TextAlign::Center => kino_text::TextAlign::Center,
            kino_schema::TextAlign::Right => kino_text::TextAlign::Right,
        },
        vertical_align: match layer.vertical_align {
            kino_schema::VerticalAlign::Top => kino_text::VerticalAlign::Top,
            kino_schema::VerticalAlign::Middle => kino_text::VerticalAlign::Middle,
            kino_schema::VerticalAlign::Bottom => kino_text::VerticalAlign::Bottom,
        },
        text_resize: match layer.text_resize {
            kino_schema::TextResize::Fixed => kino_text::TextResize::Fixed,
            kino_schema::TextResize::Height => kino_text::TextResize::Height,
            kino_schema::TextResize::WidthHeight => kino_text::TextResize::WidthHeight,
        },
        text_case: match layer.text_case {
            kino_schema::TextCase::Normal => kino_text::TextCase::None,
            kino_schema::TextCase::Upper => kino_text::TextCase::Upper,
            kino_schema::TextCase::Lower => kino_text::TextCase::Lower,
        },
        kerning: layer.kerning,
        ligatures: layer.ligatures,
        tabular_numbers: layer.tabular_numbers.unwrap_or(false),
        fill: match &layer.fill {
            kino_schema::Paint::Solid(s) => Some(s.clone()),
            _ => None,
        },
        text_style_ranges,
        jitter: layer.jitter.as_ref().map(|j| kino_text::LetterJitter {
            rotation: j.rotation.unwrap_or(0.0),
            baseline: j.baseline.unwrap_or(0.0),
            seed: j.seed.unwrap_or(1.0) as u32,
        }),
    }
}

fn effect_playback_length(
    layer: &Layer,
    effect: Option<&kino_schema::TextEffect>,
    fonts: Option<&FontRegistry>,
) -> f64 {
    let Some(fx) = effect else {
        return 0.0;
    };
    let units = text_unit_count_for(layer, fx.unit, fonts);
    let span = match fx.order {
        kino_schema::TextUnitOrder::CenterOut | kino_schema::TextUnitOrder::EdgesIn => {
            (units.saturating_sub(1)) / 2
        }
        _ => units.saturating_sub(1),
    };
    let delay = if has_text_range(fx.range.as_ref()) || units <= 1 || fx.stagger <= 0.0 {
        0.0
    } else {
        fx.stagger * span as f64
    };
    fx.duration.max(0.0) + delay
}

/// How long an animation plays in seconds, including per-unit text stagger.
pub fn animation_playback_length(
    layer: &Layer,
    animation: &Animation,
    fonts: Option<&FontRegistry>,
) -> Result<f64, AnimError> {
    match animation {
        Animation::Composed(c) => {
            let flat = flatten_animations(std::slice::from_ref(animation), false)?;
            let mut max_len = 0.0_f64;
            for member in &flat {
                let len =
                    member.start() - c.start + animation_playback_length(layer, member, fonts)?;
                max_len = max_len.max(len);
            }
            Ok(max_len)
        }
        Animation::Hide(_) | Animation::Show(_) => Ok(0.0),
        Animation::ChangeText(ct) => {
            let out_len = effect_playback_length(layer, ct.out.as_ref(), fonts);
            let mut next_layer = layer.clone();
            next_layer.text = ct.text.clone();
            let in_len = effect_playback_length(&next_layer, ct.in_effect.as_ref(), fonts);
            if ct.overlap {
                Ok(out_len.max(in_len))
            } else {
                Ok(out_len + in_len)
            }
        }
        Animation::Counter(cnt) => {
            let out_len = effect_playback_length(layer, cnt.out.as_ref(), fonts);
            let in_len = effect_playback_length(layer, cnt.in_effect.as_ref(), fonts);
            Ok(cnt.duration.max(0.0) + out_len.max(in_len))
        }
        Animation::Effect(fx) => Ok(fx.duration.max(0.0)),
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            let unit = t.unit.unwrap_or(kino_schema::TextUnit::Layer);
            let count = text_unit_count_for(layer, unit, fonts);
            Ok(t.duration + total_unit_delay(t, count))
        }
    }
}

/// Computes a scene's playback duration for component instances (memoized for plain scenes,
/// 16-level nesting and cycle checked).
pub fn get_scene_playback_duration(
    document: &Document,
    scene_id: &str,
    fonts: Option<&FontRegistry>,
    overrides: Option<&BTreeMap<String, BTreeMap<String, Value>>>,
) -> Result<f64, AnimError> {
    let scenes: HashMap<&str, &kino_schema::Scene> =
        document.scenes.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut memo: HashMap<String, f64> = HashMap::new();

    fn visit(
        id: &str,
        scenes: &HashMap<&str, &kino_schema::Scene>,
        memo: &mut HashMap<String, f64>,
        stack: &[String],
        fonts: Option<&FontRegistry>,
        level_overrides: Option<&BTreeMap<String, BTreeMap<String, Value>>>,
    ) -> Result<f64, AnimError> {
        if stack.iter().any(|s| s == id) {
            return Err(AnimError::InvalidParameter(
                "Component: recursive component cycle in playback.".to_string(),
            ));
        }
        if stack.len() >= 16 {
            return Err(AnimError::InvalidParameter(
                "Component playback nesting exceeds 16 levels.".to_string(),
            ));
        }
        let plain = !has_overrides(level_overrides);
        if plain && let Some(&cached) = memo.get(id) {
            return Ok(cached);
        }
        let scene = scenes.get(id).ok_or_else(|| {
            AnimError::InvalidParameter(format!("Component source {id} was not found."))
        })?;
        let mut duration = if scene.component_playback == Some(ComponentPlayback::Scene) {
            scene.duration
        } else {
            0.0
        };
        if scene.time_bend.is_some() {
            duration = duration.max(scene.duration);
        }
        for anim in enabled_animations(&scene.background_animations)? {
            let d = match &anim {
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t.duration,
                Animation::Effect(e) => e.duration,
                Animation::Counter(c) => c.duration,
                _ => 0.0,
            };
            duration = duration.max(anim.start() + d);
        }
        let layers = apply_component_overrides(&scene.layers, level_overrides);
        for layer in &layers {
            for anim in enabled_animations(&layer.animations)? {
                let len = animation_playback_length(layer, &anim, fonts)?;
                duration = duration.max(anim.start() + len);
                if flatten_animations(std::slice::from_ref(&anim), false)?
                    .iter()
                    .any(loops)
                {
                    duration = duration.max(scene.duration);
                }
            }
            let eff_dur = effective_media_duration(layer);
            if has_media_play(layer) && eff_dur.is_finite() {
                duration =
                    duration.max((finite_or(layer.media_start, 0.0) + eff_dur).min(MAX_PLAY_END));
            }
            if layer.layer_type == LayerType::Component
                && let Some(child_scene_id) = &layer.component_scene_id
            {
                let under = overrides_under(level_overrides, &layer.id);
                let nested = merge_overrides(layer.component_overrides.as_ref(), Some(&under));
                let mut next_stack = stack.to_vec();
                next_stack.push(id.to_string());
                let nested_ref = if nested.is_empty() {
                    None
                } else {
                    Some(&nested)
                };
                let child_dur =
                    visit(child_scene_id, scenes, memo, &next_stack, fonts, nested_ref)?;
                if child_dur > 0.0 {
                    duration = duration.max(layer.component_start.unwrap_or(0.0) + child_dur);
                }
            }
            for window in &layer.playback_windows {
                duration = duration.max(window.end);
            }
        }
        if plain {
            memo.insert(id.to_string(), duration);
        }
        Ok(duration)
    }

    visit(scene_id, &scenes, &mut memo, &[], fonts, overrides)
}

/// True for a GIF file (`.gif` extension or `data:image/gif` URL).
pub fn is_gif_layer(layer: &Layer) -> bool {
    if layer.layer_type != LayerType::Image {
        return false;
    }
    let lower = layer.src.to_ascii_lowercase();
    if lower.starts_with("data:image/gif;") || lower.starts_with("data:image/gif,") {
        return true;
    }
    let path_part = lower.split(['?', '#']).next().unwrap_or("");
    path_part.ends_with(".gif")
}

/// Largest valid `mediaOffset` for `layer`.
pub fn max_play_offset(layer: &Layer) -> f64 {
    let length = if matches!(layer.layer_type, LayerType::Video | LayerType::Audio)
        && layer.media_source_duration > 0.0
    {
        layer.media_source_duration
    } else {
        f64::INFINITY
    };
    if length.is_finite() {
        round_time(length - SOURCE_END_MARGIN).max(0.0)
    } else {
        MAX_MEDIA_OFFSET
    }
}

/// Largest Play duration (scene seconds) for `layer` at `start` and `offset`.
pub fn max_play_duration(layer: &Layer, start: f64, offset: f64) -> f64 {
    let limit = (MAX_PLAY_TIME - start).max(0.0);
    let length = if matches!(layer.layer_type, LayerType::Video | LayerType::Audio)
        && layer.media_source_duration > 0.0
    {
        layer.media_source_duration
    } else {
        f64::INFINITY
    };
    if !length.is_finite() {
        return limit;
    }
    let left = (length - offset).max(0.0);
    let playable = if is_remapped(layer) {
        let mut shifted = layer.clone();
        shifted.media_start = start;
        play_seconds_for(&shifted, left)
    } else {
        left
    };
    limit.min(round_time(playable).max(0.0))
}

fn with_element_rate(
    play: bool,
    source_time: f64,
    layer: &Layer,
    clock: f64,
    picture: bool,
) -> MediaSyncState {
    if !is_remapped(layer) {
        return MediaSyncState {
            play,
            source_time,
            rate: 1.0,
            keep_pitch: true,
        };
    }
    let keep_pitch = media_pitch_of(layer) == MediaPitch::Keep && !animates_speed(layer);
    let speed = speed_at_clock(layer, clock);
    let stepped = is_reversed(layer)
        || (picture && media_frame_rate_of(layer) > 0.0)
        || !(MIN_ELEMENT_RATE..=MAX_ELEMENT_RATE).contains(&speed);
    MediaSyncState {
        play: play && !stepped,
        source_time,
        rate: if stepped { 1.0 } else { speed },
        keep_pitch,
    }
}

/// Video preview synchronization state at scene time `time`.
pub fn video_sync_state(layer: &Layer, time: f64, design: bool, playing: bool) -> MediaSyncState {
    if design {
        return MediaSyncState {
            play: false,
            source_time: media_design_time(layer),
            rate: 1.0,
            keep_pitch: true,
        };
    }
    let clock = resolve_playback(layer, time);
    let state = media_frame_state(layer, clock.time);
    let held = (clock.time - time).abs() > HELD_CLOCK_TOLERANCE;
    // Clip time keys step freely, so a player seeks to each frame instead of playing on.
    let play = playing && clock.visible && state.playing && !held && !animates_clip_time(layer);
    with_element_rate(play, state.source_time, layer, clock.time, true)
}

/// Audio preview synchronization state at scene time `time`.
pub fn audio_sync_state(
    layer: &Layer,
    time: f64,
    scene_duration: f64,
    design: bool,
    playing: bool,
) -> MediaSyncState {
    let Some(range) = media_playback_range(layer, scene_duration) else {
        return MediaSyncState {
            play: false,
            source_time: finite_or(layer.media_offset, 0.0).max(0.0),
            rate: 1.0,
            keep_pitch: true,
        };
    };
    let local = (time - range.start).clamp(0.0, range.duration);
    let source_time = if range.remapped {
        media_sound_time(layer, range.start + local)
    } else {
        range.offset + local
    };
    let play = !design && playing && time >= range.start && time < range.end;
    with_element_rate(play, source_time, layer, range.start + local, false)
}

/// Allowed drift (file seconds) before preview seeks a playing element.
pub fn allowed_media_drift(rate: f64, drift: f64) -> f64 {
    let r = if rate.is_finite() && rate > 0.0 {
        rate
    } else {
        1.0
    };
    MIN_ELEMENT_DRIFT.max(drift * r)
}
