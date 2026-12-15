//! Change Text & Counter schedule evaluation and active outgoing/incoming drawing states.
//!
//! Ported 1:1 from `engine/textChange.js`, `engine/textChangeDraw.js`, and
//! `engine/counterSchedule.js` (`fittedEffect`, `textScheduleAt`).

use serde::{Deserialize, Serialize};

use crate::counter::{
    CounterSpec, counter_format_of, counter_state_at, counter_steps, counter_text_at,
};
use crate::easing::{
    Easing, TextRangeSelector, TextUnitOrder, easing_at, text_range_progress, total_unit_delay,
    unit_delay,
};
use crate::layout::{layout_text, text_units};
use crate::registry::FontRegistry;
use crate::utf16::{display_text, grapheme_spans};
use crate::{TextCase, TextLayoutInput, TextUnitBox, TextUnitMode};

/// Time tolerance for frame-boundary visibility swaps (`VISIBILITY_TIME_TOLERANCE = 1e-3`).
pub const VISIBILITY_TIME_TOLERANCE: f64 = 1e-3;

/// Default duration of a new text effect in seconds.
pub const DEFAULT_TEXT_EFFECT_SECONDS: f64 = 0.6;

/// Default Slide travel distance in pixels when scene dimensions are unknown.
pub const DEFAULT_SLIDE_DISTANCE: f64 = 80.0;

/// Maximum text effect stagger in seconds.
pub const MAX_TEXT_EFFECT_STAGGER: f64 = 60.0;

/// Maximum slide travel distance in pixels.
pub const MAX_SLIDE_DISTANCE: f64 = 1_000_000.0;

/// Supported Change Text / Counter In and Out presets (`textChange.js`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TextEffectPreset {
    // Out presets
    FadeOut,
    ShrinkOut,
    BlurOut,
    // In presets
    FadeIn,
    SlideUp,
    SlideDown,
    SlideLeft,
    SlideRight,
    GrowIn,
    BlurIn,
    RotateIn,
}

impl TextEffectPreset {
    pub fn is_out(self) -> bool {
        matches!(self, Self::FadeOut | Self::ShrinkOut | Self::BlurOut)
    }

    pub fn is_in(self) -> bool {
        !self.is_out()
    }

    pub fn is_slide(self) -> bool {
        matches!(
            self,
            Self::SlideUp | Self::SlideDown | Self::SlideLeft | Self::SlideRight
        )
    }
}

/// Computes Slide travel distance in a scene (8% of scene width/height clamped to `40..=240`, default 80).
pub fn slide_distance(scene_width: f64, scene_height: f64, preset: TextEffectPreset) -> f64 {
    let size = match preset {
        TextEffectPreset::SlideLeft | TextEffectPreset::SlideRight => scene_width,
        _ => scene_height,
    };
    let scaled = if size.is_finite() && size > 0.0 {
        size * 0.08
    } else {
        DEFAULT_SLIDE_DISTANCE
    };
    scaled.clamp(40.0, 240.0)
}

/// In or Out effect applied to a string in Change Text or Counter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextEffect {
    pub preset: TextEffectPreset,
    pub duration: f64,
    #[serde(default)]
    pub easing: Easing,
    #[serde(default = "default_intensity")]
    pub intensity: u8,
    #[serde(default)]
    pub unit: TextUnitMode,
    #[serde(default)]
    pub stagger: f64,
    #[serde(default)]
    pub order: TextUnitOrder,
    #[serde(default = "default_seed")]
    pub order_seed: u64,
    #[serde(default)]
    pub distance: Option<f64>,
    #[serde(default)]
    pub smoothing: Option<Easing>,
    #[serde(default = "default_intensity")]
    pub smoothing_intensity: u8,
    #[serde(default)]
    pub range: Vec<TextRangeSelector>,
}

fn default_intensity() -> u8 {
    50
}

fn default_seed() -> u64 {
    1
}

impl TextEffect {
    /// Creates a new default text effect (0.6 s, smooth, layer unit, forward order).
    pub fn new(preset: TextEffectPreset, scene_width: f64, scene_height: f64) -> Self {
        Self {
            preset,
            duration: DEFAULT_TEXT_EFFECT_SECONDS,
            easing: Easing::default(),
            intensity: 50,
            unit: TextUnitMode::Layer,
            stagger: 0.0,
            order: TextUnitOrder::Forward,
            order_seed: 1,
            distance: preset
                .is_slide()
                .then(|| slide_distance(scene_width, scene_height, preset)),
            smoothing: None,
            smoothing_intensity: 50,
            range: Vec::new(),
        }
    }
}

/// A Change Text operation swapping a layer's string at `start` seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextChangeOp {
    pub id: String,
    pub start: f64,
    pub text: String,
    #[serde(default)]
    pub overlap: bool,
    #[serde(default)]
    pub out: Option<TextEffect>,
    #[serde(default, rename = "in")]
    pub into: Option<TextEffect>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

/// A Counter operation with optional per-step `out` and `in` text effects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CounterOp {
    pub spec: CounterSpec,
    #[serde(default)]
    pub out: Option<TextEffect>,
    #[serde(default, rename = "in")]
    pub into: Option<TextEffect>,
}

/// Either a Change Text operation or a Counter operation on a text layer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TextTimelineOp {
    ChangeText(TextChangeOp),
    Counter(CounterOp),
}

impl TextTimelineOp {
    pub fn start(&self) -> f64 {
        match self {
            Self::ChangeText(op) => op.start,
            Self::Counter(op) => op.spec.start,
        }
    }

    pub fn enabled(&self) -> bool {
        match self {
            Self::ChangeText(op) => op.enabled,
            Self::Counter(op) => op.spec.enabled,
        }
    }
}

fn default_enabled() -> bool {
    true
}

/// Scheduled timing for an In or Out effect on a string.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledEffect {
    pub effect: TextEffect,
    pub start: f64,
}

/// One string entry in a layer's text timeline schedule.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledTextString {
    pub key: String,
    pub index: usize,
    pub text: String,
    pub appear: f64,
    pub disappear: f64,
    pub into: Option<ScheduledEffect>,
    pub out: Option<ScheduledEffect>,
}

/// Timeline span of one Change Text operation (`textChangeSpans`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextChangeSpan {
    pub start: f64,
    pub end: f64,
    pub out_end: f64,
}

/// Visual state of a single unit modified by Change Text / Counter effects (`applyTextEffect`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextUnitVisualState {
    pub x: f64,
    pub y: f64,
    pub scale_x: f64,
    pub scale_y: f64,
    pub rotation: f64,
    pub opacity: f64,
    pub blur: f64,
}

impl Default for TextUnitVisualState {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation: 0.0,
            opacity: 1.0,
            blur: 0.0,
        }
    }
}

/// Active unit state for one drawn string at time `t`.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveTextUnitDrawing {
    pub unit: TextUnitBox,
    pub state: TextUnitVisualState,
}

/// Active outgoing or incoming string drawn at time `t` (`textDrawingsAt`).
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveTextDrawing {
    pub key: String,
    pub index: usize,
    pub text: String,
    pub mode: TextUnitMode,
    /// True if this string is currently playing an Out effect (outgoing).
    pub is_outgoing: bool,
    /// True if this string is currently playing an In effect (incoming).
    pub is_incoming: bool,
    pub units: Vec<ActiveTextUnitDrawing>,
}

/// Counts text units without fonts (for fast fallback or when fonts are unavailable).
pub fn units_without_fonts(text: &str, text_case: TextCase, mode: TextUnitMode) -> usize {
    let display = display_text(text, text_case);
    let paragraphs: Vec<&str> = display.split('\n').collect();
    match mode {
        TextUnitMode::Layer => 1,
        TextUnitMode::Letters => paragraphs
            .iter()
            .map(|p| grapheme_spans(p).len())
            .sum::<usize>()
            .max(1),
        TextUnitMode::Words => paragraphs
            .iter()
            .map(|p| p.split_whitespace().count())
            .sum::<usize>()
            .max(1),
        TextUnitMode::Lines => paragraphs.len().max(1),
    }
}

/// Counts how many units `text` produces on `base_input` (using `fonts` if supplied).
pub fn text_unit_count(
    base_input: &TextLayoutInput,
    text: &str,
    mode: TextUnitMode,
    fonts: Option<&FontRegistry>,
) -> usize {
    if mode == TextUnitMode::Layer {
        return 1;
    }
    if let Some(reg) = fonts {
        let mut copy = base_input.clone();
        copy.text = text.to_string();
        if text != base_input.text {
            copy.text_style_ranges.clear();
        }
        if let Ok(layout) = layout_text(&copy, reg) {
            return text_units(&layout, mode).len().max(1);
        }
    }
    units_without_fonts(text, base_input.text_case, mode)
}

/// Total duration of a text effect on `count` units (`duration + totalUnitDelay`).
pub fn text_effect_length(effect: &TextEffect, count: usize) -> f64 {
    let dur = if effect.duration.is_finite() {
        effect.duration.max(0.0)
    } else {
        0.0
    };
    dur + total_unit_delay(
        effect.stagger,
        effect.order,
        !effect.range.is_empty(),
        count,
    )
}

/// Maximum duration of a Change Text's effects without stagger (`textChangeEffectSeconds`).
pub fn text_change_effect_seconds(op: &TextChangeOp) -> f64 {
    let out = op.out.as_ref().map_or(0.0, |e| {
        if e.duration.is_finite() {
            e.duration.max(0.0)
        } else {
            0.0
        }
    });
    let into = op.into.as_ref().map_or(0.0, |e| {
        if e.duration.is_finite() {
            e.duration.max(0.0)
        } else {
            0.0
        }
    });
    if op.overlap {
        out.max(into)
    } else {
        out + into
    }
}

/// Shortens an effect's `duration` and `stagger` proportionally so it fits within `interval` seconds
/// (`fittedEffect` in `counterSchedule.js`).
pub fn fitted_effect(effect: &TextEffect, interval: f64, count: usize) -> TextEffect {
    let len = text_effect_length(effect, count);
    if interval.partial_cmp(&len) != Some(std::cmp::Ordering::Less) || len <= 0.0 {
        return effect.clone();
    }
    let factor = interval.max(0.0) / len;
    let mut next = effect.clone();
    next.duration = if effect.duration.is_finite() {
        effect.duration * factor
    } else {
        0.0
    };
    next.stagger = if effect.stagger.is_finite() {
        effect.stagger * factor
    } else {
        0.0
    };
    next
}

/// Checks if a Change Text operation's start time fits inside `0..=scene_duration`.
pub fn text_change_time_problem(op: &TextChangeOp, scene_duration: f64) -> Option<String> {
    if !op.start.is_finite() {
        return Some("Change text needs a start time in seconds.".to_string());
    }
    if op.start < 0.0 || op.start > scene_duration {
        return Some(format!(
            "Change text at {} s is outside the scene, which lasts {} s. Use a start from 0 to {} seconds.",
            op.start, scene_duration, scene_duration
        ));
    }
    None
}

/// Whether `entry` is drawn at layer clock time `clock` (`isStringDrawn`).
#[inline]
pub fn is_string_drawn(entry: &ScheduledTextString, clock: f64) -> bool {
    let t = clock + VISIBILITY_TIME_TOLERANCE;
    entry.appear <= t && t < entry.disappear
}

/// Builds the full Change Text schedule for layers without Counters (`textChangeSchedule`).
pub fn text_change_schedule(
    base_input: &TextLayoutInput,
    ops: &[TextChangeOp],
    fonts: Option<&FontRegistry>,
) -> Vec<ScheduledTextString> {
    let mut ordered: Vec<(usize, &TextChangeOp)> = ops
        .iter()
        .enumerate()
        .filter(|(_, op)| op.enabled && op.start.is_finite())
        .collect();
    ordered.sort_by(|(ai, a), (bi, b)| a.start.total_cmp(&b.start).then_with(|| ai.cmp(bi)));

    let mut strings = vec![ScheduledTextString {
        key: "base".to_string(),
        index: 0,
        text: base_input.text.clone(),
        appear: f64::NEG_INFINITY,
        disappear: f64::INFINITY,
        into: None,
        out: None,
    }];

    for (_, op) in ordered {
        let prev_text = strings.last().unwrap().text.clone();
        let out_len = op.out.as_ref().map_or(0.0, |eff| {
            let count = text_unit_count(base_input, &prev_text, eff.unit, fonts);
            text_effect_length(eff, count)
        });
        let in_start = if op.overlap {
            op.start
        } else {
            op.start + out_len
        };
        if let Some(prev) = strings.last_mut() {
            prev.out = op.out.as_ref().map(|eff| ScheduledEffect {
                effect: eff.clone(),
                start: op.start,
            });
            prev.disappear = op.start + out_len;
        }
        strings.push(ScheduledTextString {
            key: op.id.clone(),
            index: strings.len(),
            text: op.text.clone(),
            appear: in_start,
            disappear: f64::INFINITY,
            into: op.into.as_ref().map(|eff| ScheduledEffect {
                effect: eff.clone(),
                start: in_start,
            }),
            out: None,
        });
    }
    strings
}

/// Computes timeline spans `(id, TextChangeSpan)` for all Change Text operations (`textChangeSpans`).
pub fn text_change_spans(
    base_input: &TextLayoutInput,
    ops: &[TextChangeOp],
    fonts: Option<&FontRegistry>,
) -> Vec<(String, TextChangeSpan)> {
    let mut ordered: Vec<(usize, &TextChangeOp)> = ops
        .iter()
        .enumerate()
        .filter(|(_, op)| op.start.is_finite())
        .collect();
    ordered.sort_by(|(ai, a), (bi, b)| a.start.total_cmp(&b.start).then_with(|| ai.cmp(bi)));

    let mut shown = base_input.text.clone();
    let mut spans = Vec::with_capacity(ordered.len());
    for (_, op) in ordered {
        let out_len = op.out.as_ref().map_or(0.0, |eff| {
            let count = text_unit_count(base_input, &shown, eff.unit, fonts);
            text_effect_length(eff, count)
        });
        let in_start = if op.overlap {
            op.start
        } else {
            op.start + out_len
        };
        let in_len = op.into.as_ref().map_or(0.0, |eff| {
            let count = text_unit_count(base_input, &op.text, eff.unit, fonts);
            text_effect_length(eff, count)
        });
        spans.push((
            op.id.clone(),
            TextChangeSpan {
                start: op.start,
                end: (op.start + out_len).max(in_start + in_len),
                out_end: op.start + out_len,
            },
        ));
        if op.enabled {
            shown = op.text.clone();
        }
    }
    spans
}

/// Builds the combined Change Text + Counter schedule around `clock` seconds
/// (`textScheduleAt` in `engine/counterSchedule.js`).
pub fn text_schedule_at(
    base_input: &TextLayoutInput,
    ops: &[TextTimelineOp],
    clock: f64,
    fonts: Option<&FontRegistry>,
) -> Vec<ScheduledTextString> {
    let mut ordered: Vec<(usize, &TextTimelineOp)> = ops
        .iter()
        .enumerate()
        .filter(|(_, op)| op.enabled() && op.start().is_finite())
        .collect();
    ordered.sort_by(|(ai, a), (bi, b)| a.start().total_cmp(&b.start()).then_with(|| ai.cmp(bi)));

    let now = if clock.is_finite() { clock } else { 0.0 };
    let at = now + VISIBILITY_TIME_TOLERANCE;

    let count_units = |text: &str, eff: &TextEffect| -> usize {
        if eff.stagger.is_nan() || eff.stagger <= 0.0 || eff.unit == TextUnitMode::Layer {
            1
        } else {
            text_unit_count(base_input, text, eff.unit, fonts)
        }
    };

    let mut strings = vec![ScheduledTextString {
        key: "base".to_string(),
        index: 0,
        text: base_input.text.clone(),
        appear: f64::NEG_INFINITY,
        disappear: f64::INFINITY,
        into: None,
        out: None,
    }];

    for pos in 0..ordered.len() {
        let op = ordered[pos].1;
        let next_start = ordered
            .get(pos + 1)
            .map_or(f64::INFINITY, |(_, next_op)| next_op.start());

        match op {
            TextTimelineOp::ChangeText(change) => {
                let prev_text = strings.last().unwrap().text.clone();
                let out_len = change
                    .out
                    .as_ref()
                    .map_or(0.0, |e| text_effect_length(e, count_units(&prev_text, e)));
                let in_start = if change.overlap {
                    change.start
                } else {
                    change.start + out_len
                };
                if let Some(prev) = strings.last_mut() {
                    prev.out = change.out.as_ref().map(|e| ScheduledEffect {
                        effect: e.clone(),
                        start: change.start,
                    });
                    prev.disappear = change.start + out_len;
                }
                if change.start > at {
                    break;
                }
                strings.push(ScheduledTextString {
                    key: change.id.clone(),
                    index: strings.len(),
                    text: change.text.clone(),
                    appear: in_start,
                    disappear: f64::INFINITY,
                    into: change.into.as_ref().map(|e| ScheduledEffect {
                        effect: e.clone(),
                        start: in_start,
                    }),
                    out: None,
                });
            }
            TextTimelineOp::Counter(counter_op) => {
                let c = &counter_op.spec;
                let steps = counter_steps(c.from, c.to, c.step);
                let fmt = counter_format_of(&base_input.text, c);
                let text_for = |idx: u64| counter_text_at(&fmt, idx, steps);
                let start = c.start;
                let prev_text = strings.last().unwrap().text.clone();
                let changes_at_start = prev_text != text_for(0);
                let first_step = counter_state_at(c, start).next.min(next_start);

                let start_out = if changes_at_start {
                    counter_op
                        .out
                        .as_ref()
                        .map(|e| fitted_effect(e, first_step - start, count_units(&prev_text, e)))
                } else {
                    None
                };
                let start_out_len = start_out
                    .as_ref()
                    .map_or(0.0, |e| text_effect_length(e, count_units(&prev_text, e)));

                if let Some(prev) = strings.last_mut() {
                    prev.out = start_out.map(|e| ScheduledEffect { effect: e, start });
                    prev.disappear = start + start_out_len;
                }
                if start > at {
                    break;
                }

                let make_counted = |state: crate::counter::CounterState, until: f64| {
                    let txt = text_for(state.index);
                    let into = counter_op.into.as_ref().map(|e| {
                        if state.previous.is_none() && !changes_at_start {
                            ScheduledEffect {
                                effect: e.clone(),
                                start: f64::NEG_INFINITY,
                            }
                        } else {
                            ScheduledEffect {
                                effect: fitted_effect(e, until - state.since, count_units(&txt, e)),
                                start: state.since,
                            }
                        }
                    });
                    let out = counter_op.out.as_ref().map(|e| {
                        let mut dummy = e.clone();
                        dummy.duration = dummy.duration.max(1.0);
                        ScheduledEffect {
                            effect: dummy,
                            start: f64::INFINITY,
                        }
                    });
                    ScheduledTextString {
                        key: format!("{}#{}", c.id, state.index),
                        index: 0,
                        text: txt,
                        appear: state.since,
                        disappear: f64::INFINITY,
                        into,
                        out,
                    }
                };

                if at >= next_start {
                    let mut entry = make_counted(counter_state_at(c, next_start), next_start);
                    entry.index = strings.len();
                    strings.push(entry);
                    continue;
                }

                let state = counter_state_at(c, now);
                let until = state.next.min(next_start);

                if let Some(prev_idx) = state.previous {
                    let txt = text_for(prev_idx);
                    let eff = counter_op
                        .out
                        .as_ref()
                        .map(|e| fitted_effect(e, until - state.since, count_units(&txt, e)));
                    let eff_len = eff
                        .as_ref()
                        .map_or(0.0, |e| text_effect_length(e, count_units(&txt, e)));
                    strings.push(ScheduledTextString {
                        key: format!("{}#{prev_idx}", c.id),
                        index: strings.len(),
                        text: txt,
                        appear: f64::NEG_INFINITY,
                        disappear: state.since + eff_len,
                        into: counter_op.into.as_ref().map(|e| ScheduledEffect {
                            effect: e.clone(),
                            start: f64::NEG_INFINITY,
                        }),
                        out: eff.map(|e| ScheduledEffect {
                            effect: e,
                            start: state.since,
                        }),
                    });
                }

                let mut active = make_counted(state, until);
                active.index = strings.len();
                strings.push(active);

                if state.next < next_start && next_start.is_finite() {
                    let mut final_entry = make_counted(counter_state_at(c, next_start), next_start);
                    final_entry.index = strings.len();
                    strings.push(final_entry);
                }
            }
        }
    }

    strings
}

/// Applies one text effect at `amount` (`0.0` = none, `1.0` = fully applied) on top of `state`,
/// mirroring `applyTextEffect` in `engine/textChange.js`.
pub fn apply_text_effect(
    state: TextUnitVisualState,
    effect: &TextEffect,
    amount: f64,
) -> TextUnitVisualState {
    let mut next = state;
    let a = if amount.is_finite() { amount } else { 0.0 };
    let dist = effect
        .distance
        .filter(|d| d.is_finite())
        .unwrap_or(DEFAULT_SLIDE_DISTANCE)
        .max(0.0);

    match effect.preset {
        TextEffectPreset::FadeIn | TextEffectPreset::FadeOut => {
            next.opacity = state.opacity * (1.0 - a);
        }
        TextEffectPreset::SlideUp => {
            next.y = state.y + dist * a;
        }
        TextEffectPreset::SlideDown => {
            next.y = state.y - dist * a;
        }
        TextEffectPreset::SlideLeft => {
            next.x = state.x + dist * a;
        }
        TextEffectPreset::SlideRight => {
            next.x = state.x - dist * a;
        }
        TextEffectPreset::GrowIn | TextEffectPreset::ShrinkOut => {
            next.scale_x = state.scale_x * (1.0 - 0.4 * a);
            next.scale_y = state.scale_y * (1.0 - 0.4 * a);
        }
        TextEffectPreset::BlurIn | TextEffectPreset::BlurOut => {
            next.blur = (state.blur + 16.0 * a).max(0.0);
        }
        TextEffectPreset::RotateIn => {
            next.rotation = state.rotation - 90.0 * a;
        }
    }
    next
}

fn fineness(mode: TextUnitMode) -> u8 {
    match mode {
        TextUnitMode::Letters => 0,
        TextUnitMode::Words => 1,
        TextUnitMode::Lines => 2,
        TextUnitMode::Layer => 3,
    }
}

fn finer_mode(a: TextUnitMode, b: TextUnitMode) -> TextUnitMode {
    if fineness(b) < fineness(a) { b } else { a }
}

fn effect_progress_at(
    timing: &ScheduledEffect,
    unit_index: usize,
    unit_count: usize,
    clock: f64,
) -> f64 {
    let eff = &timing.effect;
    let delay = unit_delay(
        eff.stagger,
        eff.order,
        eff.order_seed,
        eff.smoothing.as_ref(),
        eff.smoothing_intensity,
        !eff.range.is_empty(),
        unit_index,
        unit_count,
    );
    let begin = timing.start + delay;
    let duration = if eff.duration.is_finite() {
        eff.duration
    } else {
        0.0
    };
    let progress = if duration <= 0.0 {
        if clock >= begin { 1.0 } else { 0.0 }
    } else {
        ((clock - begin) / duration).clamp(0.0, 1.0)
    };
    let eased = easing_at(&eff.easing, progress, eff.intensity);
    if !eff.range.is_empty() {
        text_range_progress(&eff.range, eased, unit_index, unit_count)
    } else {
        eased
    }
}

fn containing_unit_index(coarse: &[TextUnitBox], source_start: usize) -> usize {
    if coarse.is_empty() {
        return 0;
    }
    let mut low = 0usize;
    let mut high = coarse.len();
    while low < high {
        let mid = (low + high) / 2;
        if coarse[mid].source_utf16_start <= source_start {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    low.saturating_sub(1)
}

/// Evaluates all active outgoing and incoming strings and their per-unit visual states
/// at layer clock time `clock` (`textDrawingsAt` in `engine/textChangeDraw.js`).
pub fn text_drawings_at(
    base_input: &TextLayoutInput,
    ops: &[TextTimelineOp],
    clock: f64,
    base_state: TextUnitVisualState,
    fonts: &FontRegistry,
) -> Result<Vec<ActiveTextDrawing>, crate::TextError> {
    let schedule = text_schedule_at(base_input, ops, clock, Some(fonts));
    let mut active = Vec::new();

    for entry in schedule {
        if !is_string_drawn(&entry, clock) {
            continue;
        }
        let mut mode = TextUnitMode::Layer;
        if let Some(ref into) = entry.into {
            mode = finer_mode(mode, into.effect.unit);
        }
        if let Some(ref out) = entry.out {
            mode = finer_mode(mode, out.effect.unit);
        }

        let mut layer_input = base_input.clone();
        layer_input.text = entry.text.clone();
        if entry.text != base_input.text {
            layer_input.text_style_ranges.clear();
        }
        let layout = layout_text(&layer_input, fonts)?;
        let draw_units = text_units(&layout, mode);

        let in_coarse = entry.into.as_ref().and_then(|t| {
            if t.effect.unit != mode && t.effect.unit != TextUnitMode::Layer {
                Some(text_units(&layout, t.effect.unit))
            } else {
                None
            }
        });
        let out_coarse = entry.out.as_ref().and_then(|t| {
            if t.effect.unit != mode && t.effect.unit != TextUnitMode::Layer {
                Some(text_units(&layout, t.effect.unit))
            } else {
                None
            }
        });

        let mut is_incoming = false;
        let mut is_outgoing = false;
        let mut unit_drawings = Vec::with_capacity(draw_units.len());

        for (idx, unit) in draw_units.iter().enumerate() {
            let mut state = base_state;
            if let Some(ref into) = entry.into {
                let (u_idx, u_cnt) = if into.effect.unit == TextUnitMode::Layer {
                    (0, 1)
                } else if let Some(ref coarse) = in_coarse {
                    (
                        containing_unit_index(coarse, unit.source_utf16_start),
                        coarse.len().max(1),
                    )
                } else {
                    (idx, draw_units.len().max(1))
                };
                let p = effect_progress_at(into, u_idx, u_cnt, clock);
                if p < 1.0 - 1e-9 && clock >= into.start - VISIBILITY_TIME_TOLERANCE {
                    is_incoming = true;
                }
                state = apply_text_effect(state, &into.effect, 1.0 - p);
            }
            if let Some(ref out) = entry.out {
                let (u_idx, u_cnt) = if out.effect.unit == TextUnitMode::Layer {
                    (0, 1)
                } else if let Some(ref coarse) = out_coarse {
                    (
                        containing_unit_index(coarse, unit.source_utf16_start),
                        coarse.len().max(1),
                    )
                } else {
                    (idx, draw_units.len().max(1))
                };
                let p = effect_progress_at(out, u_idx, u_cnt, clock);
                if p > 1e-9 || clock >= out.start - VISIBILITY_TIME_TOLERANCE {
                    is_outgoing = true;
                }
                state = apply_text_effect(state, &out.effect, p);
            }
            unit_drawings.push(ActiveTextUnitDrawing {
                unit: unit.clone(),
                state,
            });
        }

        active.push(ActiveTextDrawing {
            key: entry.key,
            index: entry.index,
            text: entry.text,
            mode,
            is_outgoing,
            is_incoming,
            units: unit_drawings,
        });
    }

    Ok(active)
}

/// Returns the newest active text string shown at `clock` seconds (`shownTextAt`).
pub fn shown_text_at(
    base_input: &TextLayoutInput,
    ops: &[TextTimelineOp],
    clock: f64,
    fonts: Option<&FontRegistry>,
) -> String {
    let schedule = text_schedule_at(base_input, ops, clock, fonts);
    schedule
        .into_iter()
        .rfind(|s| is_string_drawn(s, clock))
        .map_or_else(|| base_input.text.clone(), |s| s.text)
}
