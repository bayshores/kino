//! Motion, timing, pacing, rhythm, and promise rules:
//! `linear_motion`, `spring_on_fade`, `same_motion`, `easing_repeat`, `bouncy_layers`,
//! `duration_band`, `exit_ratio`, `stagger_long`, `stagger_order`, `first_entrance`,
//! `speed_jump`, `judder`, `held_static`, `static_scene`, `scene_lengths`, `no_rhythm`,
//! `transitions_dense`, `off_beat`, `rhythm_arc`, `promo_basics`, `assertions`,
//! `repetitive_motion`.

use std::collections::{BTreeMap, HashSet};

use kino_anim::{animation_tree_entries, media_playback_range, volume_at};
use kino_schema::{Animation, EasingSpec, Layer, LayerType, TimedAnimation, VideoType};
use serde_json::{Value, json};

use crate::check_view::{
    CheckView, FADE_KEYS, MotionGroup, ViewItem, area, at_full_opacity, box_at, fill_colors_at,
    hex_rgba, longest_run, luminance, never_shown, paint_colors, recommended_hold, runs, sec,
};
use crate::types::{
    CheckContext, Finding, FixSpec, Rect, SampleRun, Severity, TweenChange, ViewTween,
};

const MOTION_KEYS: &[&str] = &["x", "y", "scaleX", "scaleY", "rotation"];
const COLOR_KEYS: &[&str] = &["fill", "stroke", "background", "color"];
const HOLD_KEYS: &[&str] = &["x", "y", "scaleX", "scaleY", "letterSpacing"];
const SLOW_PUSH_SEC: f64 = 2.0;
const SLOW_PUSH_SPEED: f64 = 0.04;
const SLOW_PUSH_COVER: f64 = 0.5;
const AMBIENT_DRIFT_SEC: f64 = 2.0;
const AMBIENT_DRIFT_SPEED: f64 = 0.03;

fn moves_place(tw: &ViewTween) -> bool {
    tw.keys.iter().any(|k| MOTION_KEYS.contains(&k.as_str()))
}

fn on_screen(view: &CheckView, b: Rect) -> Rect {
    Rect::new(
        b.x0.max(0.0),
        b.y0.max(0.0),
        b.x1.min(view.width),
        b.y1.min(view.height),
    )
}

pub fn is_slow_push(view: &CheckView, item: &ViewItem, tw: &ViewTween) -> bool {
    if matches!(tw.kind.as_str(), "in" | "out") || item.kind == LayerType::Text {
        return false;
    }
    if tw.duration < SLOW_PUSH_SEC - 0.5 / view.fps
        || !moves_place(tw)
        || tw.keys.iter().any(|k| k == "rotation")
    {
        return false;
    }
    let first = view.frame_at(tw.start);
    let last = view.frame_at(tw.end);
    let frame_a = view.frame_area();
    let covers =
        |i: usize| on_screen(view, box_at(item, i)).area() / frame_a >= SLOW_PUSH_COVER - 1e-9;
    if item.role.as_deref() != Some("background") && !(covers(first) && covers(last)) {
        return false;
    }
    let mut travelled = [0.0_f64; 4];
    for idx in (first + 1)..=last {
        let a = box_at(item, idx - 1);
        let b = box_at(item, idx);
        let (w, h) = (a.width(), a.height());
        let seen = on_screen(view, a);
        if w <= 0.0 || h <= 0.0 || seen.width() <= 0.0 || seen.height() <= 0.0 {
            continue;
        }
        let sx = b.width() / w;
        let sy = b.height() / h;
        let corners = [
            (seen.x0, seen.y0),
            (seen.x1, seen.y0),
            (seen.x0, seen.y1),
            (seen.x1, seen.y1),
        ];
        for (c, (px, py)) in corners.into_iter().enumerate() {
            let nx = b.x0 + (px - a.x0) * sx;
            let ny = b.y0 + (py - a.y0) * sy;
            travelled[c] += (nx - px).hypot(ny - py);
        }
    }
    let max_t = travelled.into_iter().fold(0.0_f64, f64::max);
    max_t / tw.duration <= SLOW_PUSH_SPEED * view.width.hypot(view.height)
}

pub fn is_ambient_drift(view: &CheckView, item: &ViewItem, tw: &ViewTween) -> bool {
    if matches!(tw.kind.as_str(), "in" | "out") || item.kind == LayerType::Text {
        return false;
    }
    if tw.duration < AMBIENT_DRIFT_SEC - 0.5 / view.fps
        || !moves_place(tw)
        || tw.keys.iter().any(|k| k == "rotation")
    {
        return false;
    }
    let light = item.blend_mode != "normal";
    let lines = item.fill.is_none() && item.stroke.is_some();
    if !light && !lines {
        return false;
    }
    let first = view.frame_at(tw.start);
    let last = view.frame_at(tw.end);
    let mut travelled = [0.0_f64; 4];
    for idx in (first + 1)..=last {
        let a = box_at(item, idx - 1);
        let b = box_at(item, idx);
        travelled[0] += (b.x0 - a.x0).hypot(b.y0 - a.y0);
        travelled[1] += (b.x1 - a.x1).hypot(b.y0 - a.y0);
        travelled[2] += (b.x0 - a.x0).hypot(b.y1 - a.y1);
        travelled[3] += (b.x1 - a.x1).hypot(b.y1 - a.y1);
    }
    let max_t = travelled.into_iter().fold(0.0_f64, f64::max);
    max_t / tw.duration <= AMBIENT_DRIFT_SPEED * view.width
}

pub fn is_hold_drift(view: &CheckView, item: &ViewItem, tw: &ViewTween) -> bool {
    if matches!(tw.kind.as_str(), "in" | "out") || tw.duration < 1.2 - 0.5 / view.fps {
        return false;
    }
    if tw.keys.is_empty() || tw.keys.iter().any(|k| !HOLD_KEYS.contains(&k.as_str())) {
        return false;
    }
    let first = view.frame_at(tw.start);
    let last = view.frame_at(tw.end);
    let mut fastest = 0.0_f64;
    for idx in (first + 1)..=last {
        let a = box_at(item, idx - 1);
        let b = box_at(item, idx);
        fastest = fastest
            .max((b.x0 - a.x0).abs())
            .max((b.y0 - a.y0).abs())
            .max((b.x1 - a.x1).abs())
            .max((b.y1 - a.y1).abs());
    }
    fastest * view.fps <= 2.0 * SLOW_PUSH_SPEED * view.width.hypot(view.height)
}

pub fn is_run_out_push(view: &CheckView, item: &ViewItem, tw: &ViewTween) -> bool {
    if matches!(tw.kind.as_str(), "in" | "out")
        || !moves_place(tw)
        || tw.keys.iter().any(|k| k == "rotation")
    {
        return false;
    }
    let last = view.frame_at(tw.end);
    let after = (last + 1).min(view.times.len().saturating_sub(1));
    let gone = last >= view.times.len().saturating_sub(1)
        || tw.end >= view.duration - 1.0 / view.fps
        || item.samples.opacity[after] < 0.05;
    if !gone {
        return false;
    }
    let first = view.frame_at(tw.start);
    let mut fastest = 0.0_f64;
    for idx in (first + 1)..=last {
        let a = box_at(item, idx - 1);
        let b = box_at(item, idx);
        fastest = fastest
            .max((b.x0 - a.x0).abs())
            .max((b.y0 - a.y0).abs())
            .max((b.x1 - a.x1).abs())
            .max((b.y1 - a.y1).abs());
    }
    fastest * view.fps <= SLOW_PUSH_SPEED * view.width.hypot(view.height)
}

fn judged_motions(view: &CheckView) -> Vec<MotionGroup> {
    let timed = view.speech_timed();
    view.motions()
        .into_iter()
        .filter(|m| {
            let Some(item) = view.item_by_id(&m.item_id) else {
                return false;
            };
            !item.is_mask
                && !view.is_perpetual(item)
                && m.duration > 0.0
                && !timed.contains(&item.id)
                && m.tween_indices
                    .iter()
                    .all(|&i| view.tweens[i].discrete.is_none())
        })
        .collect()
}

/// `linear_motion`: no linear easing on position, scale, or rotation (with slow-push/ambient/run-out exemptions).
pub fn linear_motion(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    for tw in &view.tweens {
        let Some(item) = view.item_by_id(&tw.item_id) else {
            continue;
        };
        if never_shown(item)
            || !tw.linear
            || tw.duration <= 0.0
            || tw.discrete.is_some()
            || tw.counter
            || !moves_place(tw)
        {
            continue;
        }
        if item.scene_camera
            || view.is_perpetual(item)
            || is_slow_push(view, item, tw)
            || is_ambient_drift(view, item, tw)
            || is_run_out_push(view, item, tw)
        {
            continue;
        }
        let severity = if tw.duration * view.fps <= 2.0 {
            Severity::Info
        } else {
            Severity::Error
        };
        let mut props = BTreeMap::new();
        props.insert("easing".to_string(), json!("smooth"));
        findings.push(
            Finding::new(
                "linear_motion",
                severity,
                format!(
                    "{} moves at a constant speed (linear easing) in \"{}\", which looks mechanical.",
                    ctx.format_item_name(Some(&item.name)),
                    tw.name
                ),
            )
            .with_item(&item.id)
            .with_tween(&tw.id)
            .with_span(sec(tw.start), sec(tw.end))
            .with_measured("linear", "eased")
            .with_fix(FixSpec::Tween {
                tween_id: tw.id.clone(),
                item_id: item.id.clone(),
                properties: props,
                auto: true,
                why: Some("uses smooth; mark the layer perpetual if it loops on purpose".to_string()),
            }),
        );
    }
    findings
}

/// `spring_on_fade`: no bounce or overshoot on opacity or color.
pub fn spring_on_fade(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    for tw in &view.tweens {
        let Some(item) = view.item_by_id(&tw.item_id) else {
            continue;
        };
        if never_shown(item) || tw.duration <= 0.0 || tw.discrete.is_some() {
            continue;
        }
        let fades = tw.keys.iter().any(|k| k == "opacity" || k == "reveal") && tw.wobbles;
        let colors = tw.keys.iter().any(|k| COLOR_KEYS.contains(&k.as_str())) && tw.overshoots;
        if !fades && !colors {
            continue;
        }
        let only_fade = tw.keys.iter().all(|k| FADE_KEYS.contains(&k.as_str()));
        let fix = if only_fade {
            let mut props = BTreeMap::new();
            props.insert("easing".to_string(), json!("smooth"));
            FixSpec::Tween {
                tween_id: tw.id.clone(),
                item_id: item.id.clone(),
                properties: props,
                auto: true,
                why: None,
            }
        } else {
            FixSpec::hint(
                "Split it: keep the spring on the move or scale, and fade with Smooth easing separately.",
            )
        };
        findings.push(
            Finding::new(
                "spring_on_fade",
                Severity::Error,
                format!(
                    "{} {}: \"{}\" uses {} easing on {}.",
                    ctx.format_item_name(Some(&item.name)),
                    if fades {
                        "flickers"
                    } else {
                        "shoots past its color"
                    },
                    tw.name,
                    tw.easing,
                    if fades { "opacity" } else { "color" }
                ),
            )
            .with_item(&item.id)
            .with_tween(&tw.id)
            .with_span(sec(tw.start), sec(tw.end))
            .with_measured(&tw.easing, "no bounce on opacity or color")
            .with_fix(fix),
        );
    }
    findings
}

/// `same_motion`: 4+ animated layers do not all share one easing and duration.
pub fn same_motion(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let list = judged_motions(view);
    let animated: HashSet<&str> = list.iter().map(|m| m.item_id.as_str()).collect();
    if animated.len() < 4 {
        return Vec::new();
    }
    let keys: HashSet<String> = list
        .iter()
        .map(|m| format!("{} {}", m.easing, sec(m.duration)))
        .collect();
    if keys.len() > 1 {
        return Vec::new();
    }
    let first = &list[0];
    vec![Finding::new(
        "same_motion",
        Severity::Info,
        format!(
            "All {} animated layers in \"{}\" move with the same easing ({}) and duration ({}s), which reads as machine-made.",
            animated.len(),
            view.scene_name,
            first.easing,
            sec(first.duration)
        ),
    )
    .with_time(sec(first.start))
    .with_measured(
        format!("{} layers, all {} {}s", animated.len(), first.easing, sec(first.duration)),
        "varied timing",
    )
    .with_fix(FixSpec::hint(
        "Give the headline a longer hero timing (0.8-1.2 s), supporting layers 0.3-0.5 s, and exits a different easing.",
    ))]
}

/// `easing_repeat`: at most 2 non-text non-move motions share an easing and duration.
pub fn easing_repeat(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if !same_motion(view, ctx).is_empty() {
        return Vec::new();
    }
    let mut groups: BTreeMap<String, Vec<MotionGroup>> = BTreeMap::new();
    for m in judged_motions(view) {
        let Some(item) = view.item_by_id(&m.item_id) else {
            continue;
        };
        if item.kind == LayerType::Text
            || item.move_id.is_some()
            || m.tween_indices
                .iter()
                .all(|&i| view.tweens[i].move_id.is_some())
        {
            continue;
        }
        let key = format!("{} {}", m.easing, sec(m.duration));
        groups.entry(key).or_default().push(m);
    }
    let mut findings = Vec::new();
    for (key, mut list) in groups {
        list.sort_by(|a, b| a.start.total_cmp(&b.start));
        let mut starts: Vec<f64> = Vec::new();
        for m in &list {
            if starts
                .last()
                .is_none_or(|&prev| m.start - prev > 1.0 / view.fps + 1e-6)
            {
                starts.push(m.start);
            }
        }
        let items: Vec<String> = {
            let mut v = Vec::new();
            for m in &list {
                if !v.contains(&m.item_id) {
                    v.push(m.item_id.clone());
                }
            }
            v
        };
        if starts.len() <= 2 || items.len() <= 2 {
            continue;
        }
        let mut parts = key.split_whitespace();
        let easing = parts.next().unwrap_or("");
        let dur = parts.next().unwrap_or("");
        findings.push(
            Finding::new(
                "easing_repeat",
                Severity::Warn,
                format!(
                    "{} separate motions share {easing} easing and {dur}s.",
                    starts.len()
                ),
            )
            .with_item(&items[0])
            .with_items(items)
            .with_time(sec(list[0].start))
            .with_measured(format!("{}", starts.len()), "at most 2")
            .with_fix(FixSpec::hint(
                "Vary duration by size and importance, and use a different easing for exits.",
            )),
        );
    }
    findings
}

/// `bouncy_layers`: at most one bouncy or elastic layer.
pub fn bouncy_layers(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut ids = Vec::new();
    for tw in &view.tweens {
        if (matches!(tw.easing.as_str(), "bounce" | "elastic") || tw.wobbles)
            && moves_place(tw)
            && let Some(item) = view.item_by_id(&tw.item_id)
            && !never_shown(item)
            && !view.is_perpetual(item)
            && !ids.contains(&item.id)
        {
            ids.push(item.id.clone());
        }
    }
    if ids.len() <= 1 {
        return Vec::new();
    }
    let names = ids
        .iter()
        .take(4)
        .filter_map(|id| {
            view.item_by_id(id)
                .map(|i| ctx.format_item_name(Some(&i.name)))
        })
        .collect::<Vec<_>>()
        .join(", ");
    vec![Finding::new(
        "bouncy_layers",
        Severity::Warn,
        format!(
            "{} layers bounce or wobble ({names}); one is a wink, more looks like confetti.",
            ids.len()
        ),
    )
    .with_item(&ids[1])
    .with_items(ids.clone())
    .with_measured(format!("{}", ids.len()), "at most 1")
    .with_fix(FixSpec::hint(
        "Keep bounce or elastic easing on the one layer that matters most; ease the rest with ease-out.",
    ))]
}

fn band_of(view: &CheckView, item: &ViewItem, m: &MotionGroup) -> (&'static str, f64, f64) {
    let unit = m
        .tween_indices
        .iter()
        .map(|&i| view.tweens[i].unit.as_str())
        .find(|&u| u != "layer");
    if unit == Some("letters") {
        return ("micro", 0.15, 0.5);
    }
    if unit.is_some() {
        return ("standard", 0.3, 1.1);
    }
    if item.role.as_deref() == Some("logo") {
        return ("logo", 0.3, 2.0);
    }
    if matches!(
        item.role.as_deref(),
        Some("hero" | "background" | "headline")
    ) {
        return ("hero", 0.5, 2.0);
    }
    if item.text.is_some() {
        let (_, head, _) = view.type_limits();
        return if view.drawn_size(item) >= head - 0.5 {
            ("hero", 0.5, 2.0)
        } else {
            ("standard", 0.3, 1.1)
        };
    }
    let frame_a = view.frame_area();
    let largest = (0..view.times.len())
        .filter(|&i| item.samples.opacity[i] > 0.05)
        .map(|i| area(box_at(item, i)) / frame_a)
        .fold(0.0_f64, f64::max);
    if largest >= 0.25 {
        ("hero", 0.5, 2.0)
    } else if largest >= 0.01 {
        ("standard", 0.3, 1.1)
    } else {
        ("micro", 0.15, 0.5)
    }
}

/// `duration_band`: animation durations within size-appropriate bands.
pub fn duration_band(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    let cut_times = view.cuts();
    let tol = 0.5 / view.fps;

    for m in judged_motions(view) {
        if m.duration > 3.0
            || m.duration <= tol
            || m.tween_indices.iter().any(|&i| view.tweens[i].counter)
            || m.tween_indices
                .iter()
                .all(|&i| view.tweens[i].move_id.is_some())
            || m.tween_indices
                .iter()
                .all(|&i| view.tweens[i].preset.as_deref() == Some("whip"))
        {
            continue;
        }
        let Some(item) = view.item_by_id(&m.item_id) else {
            continue;
        };
        if m.tween_indices
            .iter()
            .all(|&i| is_hold_drift(view, item, &view.tweens[i]))
        {
            continue;
        }
        let longest_tweens: Vec<&ViewTween> = m
            .tween_indices
            .iter()
            .map(|&i| &view.tweens[i])
            .filter(|tw| (tw.duration - m.duration).abs() < 1e-6)
            .collect();
        if !longest_tweens.is_empty()
            && longest_tweens.iter().all(|tw| is_slow_push(view, item, tw))
        {
            continue;
        }
        let (band_name, mut min_d, mut max_d) = band_of(view, item, &m);
        if m.kind == "out" {
            min_d = sec(min_d * 0.55);
            max_d = sec(max_d * 0.75);
        }
        if m.duration >= min_d - tol && m.duration <= max_d + tol {
            continue;
        }
        let fade_only = m
            .tween_indices
            .iter()
            .map(|&i| &view.tweens[i])
            .filter(|tw| tw.duration > tol)
            .all(|tw| {
                !tw.keys.is_empty() && tw.keys.iter().all(|k| FADE_KEYS.contains(&k.as_str()))
            });
        let ends_on_cut = m.kind == "out"
            && cut_times.iter().any(|&ct| {
                ct > 0.0 && (ct - (m.start + m.duration)).abs() <= 1.0 / view.fps + 1e-6
            });
        if m.duration < min_d && (fade_only || ends_on_cut) {
            continue;
        }
        let target = if m.duration < min_d { min_d } else { max_d };
        let changes: Vec<TweenChange> = longest_tweens
            .into_iter()
            .map(|tw| {
                let mut props = BTreeMap::new();
                props.insert("duration".to_string(), json!(target));
                TweenChange {
                    tween_id: tw.id.clone(),
                    item_id: item.id.clone(),
                    properties: props,
                }
            })
            .collect();
        findings.push(
            Finding::new(
                "duration_band",
                Severity::Warn,
                format!(
                    "{} takes {}s to {}; for its size that is {} ({band_name}: {min_d}-{max_d}s).",
                    ctx.format_item_name(Some(&item.name)),
                    sec(m.duration),
                    if m.kind == "out" {
                        "leave"
                    } else if m.kind == "in" {
                        "enter"
                    } else {
                        "move"
                    },
                    if m.duration < min_d {
                        "too quick"
                    } else {
                        "slow"
                    }
                ),
            )
            .with_item(&item.id)
            .with_tween(&view.tweens[m.tween_indices[0]].id)
            .with_time(sec(m.start))
            .with_measured(format!("{}s", sec(m.duration)), format!("{min_d}-{max_d}s"))
            .with_fix(FixSpec::Tweens {
                changes,
                auto: false,
            }),
        );
    }
    findings
}

/// `exit_ratio`: exits 55-75% of entrance duration (info advice).
pub fn exit_ratio(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let list = judged_motions(view);
    let mut findings = Vec::new();
    for ent in list.iter().filter(|m| m.kind == "in") {
        let Some(exit) = list
            .iter()
            .find(|m| m.item_id == ent.item_id && m.kind == "out" && m.start >= ent.start)
        else {
            continue;
        };
        if ent
            .tween_indices
            .iter()
            .chain(exit.tween_indices.iter())
            .all(|&i| view.tweens[i].move_id.is_some())
        {
            continue;
        }
        let ratio = exit.duration / ent.duration.max(1e-6);
        if (0.53..=0.77).contains(&ratio) {
            continue;
        }
        let Some(item) = view.item_by_id(&ent.item_id) else {
            continue;
        };
        findings.push(
            Finding::new(
                "exit_ratio",
                Severity::Info,
                format!(
                    "{} leaves in {}s after entering in {}s ({}%); exits read best at 55-75% of the entrance.",
                    ctx.format_item_name(Some(&item.name)),
                    sec(exit.duration),
                    sec(ent.duration),
                    (ratio * 100.0).round() as i32
                ),
            )
            .with_item(&item.id)
            .with_tween(&view.tweens[exit.tween_indices[0]].id)
            .with_time(sec(exit.start))
            .with_measured(
                format!("{}%", (ratio * 100.0).round() as i32),
                "55-75% of the entrance",
            )
            .with_fix(FixSpec::hint("Tune exit duration to 55-75% of its entrance duration.")),
        );
    }
    findings
}

fn layer_staggers(view: &CheckView) -> Vec<Vec<MotionGroup>> {
    let mut list: Vec<MotionGroup> = view
        .entrances()
        .into_iter()
        .filter(|m| !view.item_by_id(&m.item_id).is_some_and(|i| i.is_mask))
        .collect();
    list.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut groups = Vec::new();
    let mut used = HashSet::new();
    for first in 0..list.len() {
        if used.contains(&first) {
            continue;
        }
        let mut group = vec![list[first].clone()];
        for (next, candidate) in list.iter().enumerate().skip(first + 1) {
            let last = group.last().unwrap();
            let gap = candidate.start - last.start;
            let step = if group.len() > 1 {
                group[1].start - group[0].start
            } else {
                gap
            };
            if gap <= 1e-6 || gap > 0.4 + 1e-6 || (gap - step).abs() > 1.0 / view.fps + 1e-6 {
                continue;
            }
            if candidate.easing != last.easing || (candidate.duration - last.duration).abs() > 1e-6
            {
                continue;
            }
            group.push(candidate.clone());
            used.insert(next);
        }
        if group.len() >= 3 {
            groups.push(group);
        }
    }
    groups
}

/// `stagger_long`: per-unit or sibling stagger spread stays within 0.5 s.
pub fn stagger_long(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    for tw in &view.tweens {
        if tw.spread <= 0.5 + 1e-6 || tw.stagger <= 0.0 || !tw.spread.is_finite() {
            continue;
        }
        let typed_tag = match tw.unit.as_str() {
            "letters" => Some("type-letters"),
            "words" => Some("type-words"),
            _ => None,
        };
        if let Some(tag) = typed_tag
            && ctx
                .style
                .as_ref()
                .is_some_and(|s| s.backed.iter().any(|b| b == tag))
        {
            continue;
        }
        let Some(item) = view.item_by_id(&tw.item_id) else {
            continue;
        };
        if never_shown(item) || view.is_perpetual(item) {
            continue;
        }
        let mut props = BTreeMap::new();
        let new_stagger = ((tw.stagger * 0.5 / tw.spread) * 1000.0).floor() / 1000.0;
        props.insert("stagger".to_string(), json!(new_stagger.max(0.01)));
        findings.push(
            Finding::new(
                "stagger_long",
                Severity::Warn,
                format!(
                    "{}'s \"{}\" staggers over {}s; keep staggers within 0.5s.",
                    ctx.format_item_name(Some(&item.name)),
                    tw.name,
                    sec(tw.spread)
                ),
            )
            .with_item(&item.id)
            .with_tween(&tw.id)
            .with_time(sec(tw.start))
            .with_measured(format!("{}s stagger", sec(tw.spread)), "at most 0.5s")
            .with_fix(FixSpec::Tween {
                tween_id: tw.id.clone(),
                item_id: item.id.clone(),
                properties: props,
                auto: true,
                why: None,
            }),
        );
    }

    for group in layer_staggers(view) {
        let spread = group.last().unwrap().start - group[0].start;
        if spread <= 0.5 + 1e-6 {
            continue;
        }
        let ids: Vec<String> = group.iter().map(|m| m.item_id.clone()).collect();
        let gap = ((0.5 / (ids.len() - 1) as f64) * 1000.0).floor() / 1000.0;
        let gap = gap.max(0.001);
        let names = ids
            .iter()
            .take(4)
            .filter_map(|id| {
                view.item_by_id(id)
                    .map(|i| ctx.format_item_name(Some(&i.name)))
            })
            .collect::<Vec<_>>()
            .join(", ");
        let mut changes = Vec::new();
        for (idx, motion) in group.iter().enumerate() {
            for &ti in &motion.tween_indices {
                let tw = &view.tweens[ti];
                let new_start = ((group[0].start + idx as f64 * gap + (tw.start - motion.start))
                    * 1000.0)
                    .round()
                    / 1000.0;
                let mut props = BTreeMap::new();
                props.insert("start".to_string(), json!(new_start));
                changes.push(TweenChange {
                    tween_id: tw.id.clone(),
                    item_id: motion.item_id.clone(),
                    properties: props,
                });
            }
        }
        findings.push(
            Finding::new(
                "stagger_long",
                Severity::Warn,
                format!(
                    "{} layers ({names}) enter one after another over {}s; keep a stagger within 0.5s.",
                    ids.len(),
                    sec(spread)
                ),
            )
            .with_item(&ids[0])
            .with_items(ids)
            .with_time(sec(group[0].start))
            .with_measured(format!("{}s stagger", sec(spread)), "at most 0.5s")
            .with_fix(FixSpec::Tweens {
                changes,
                auto: true,
            }),
        );
    }

    findings
}

/// `stagger_order`: entrances in role order (headline -> subhead -> body -> cta).
pub fn stagger_order(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let rank_of = |role: Option<&str>| -> Option<u8> {
        match role? {
            "headline" => Some(0),
            "subhead" => Some(1),
            "body" | "caption" => Some(2),
            "cta" => Some(3),
            _ => None,
        }
    };
    let mut ents = view.entrances();
    ents.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut findings = Vec::new();
    for pair in ents.windows(2) {
        if pair[1].start - pair[0].start > 0.5 || (pair[1].start - pair[0].start).abs() < 1e-4 {
            continue;
        }
        let (Some(a), Some(b)) = (
            view.item_by_id(&pair[0].item_id),
            view.item_by_id(&pair[1].item_id),
        ) else {
            continue;
        };
        let (Some(ra), Some(rb)) = (rank_of(a.role.as_deref()), rank_of(b.role.as_deref())) else {
            continue;
        };
        if ra > rb {
            findings.push(
                Finding::new(
                    "stagger_order",
                    Severity::Warn,
                    format!(
                        "{} ({}) enters before {} ({}); entrances read best in hierarchy order.",
                        ctx.format_item_name(Some(&a.name)),
                        a.role.as_deref().unwrap_or(""),
                        ctx.format_item_name(Some(&b.name)),
                        b.role.as_deref().unwrap_or("")
                    ),
                )
                .with_item(&a.id)
                .with_other(&b.id)
                .with_time(sec(pair[0].start))
                .with_measured(
                    "lower-priority role enters first",
                    "entrances in role order",
                )
                .with_fix(FixSpec::hint(
                    "Bring the headline in before its subhead, body, or CTA.",
                )),
            );
            break;
        }
    }
    findings
}

/// `first_entrance`: first entrance after a cut falls in 0.1-0.3s window.
pub fn first_entrance(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    let timed = view.speech_timed();
    let primaries = view.primary_items();
    let all_cuts = view.cuts();
    let mut all_entrances = view.entrances();
    all_entrances.sort_by(|a, b| a.start.total_cmp(&b.start));

    for (cut, first, delay) in view.first_entrances() {
        if timed.contains(&first.item_id) {
            continue;
        }
        let index = view.frame_at(cut);
        if primaries.iter().any(|it| it.samples.opacity[index] >= 0.5) {
            continue;
        }
        if view.good_entrance_delay(delay) {
            continue;
        }
        if !first.tween_indices.is_empty()
            && first
                .tween_indices
                .iter()
                .all(|&ti| view.tweens[ti].move_id.is_some())
        {
            continue;
        }
        let Some(item) = view.item_by_id(&first.item_id) else {
            continue;
        };
        let target = sec(cut + 0.2);
        let shift = target - first.start;
        let fix = if shift < 0.0 {
            FixSpec::hint(format!(
                "Keep it when {} enters on its own beat; else start something 0.1-0.3 s after the cut ({} s).",
                ctx.format_item_name(Some(&item.name)),
                target
            ))
        } else {
            let next_cut = all_cuts
                .iter()
                .copied()
                .find(|&t| t > cut + 1e-6)
                .unwrap_or(f64::INFINITY);
            let mut moved = vec![first.clone()];
            for m in &all_entrances {
                if m.item_id == first.item_id && (m.start - first.start).abs() < 1e-6 {
                    continue;
                }
                if m.start < first.start - 1e-6 || m.start >= next_cut {
                    continue;
                }
                if m.start > moved.last().unwrap().start + shift + 1e-6 {
                    break;
                }
                moved.push(m.clone());
            }
            let mut changes = Vec::new();
            for m in &moved {
                for &ti in &m.tween_indices {
                    let tw = &view.tweens[ti];
                    let mut props = BTreeMap::new();
                    props.insert("start".to_string(), json!(sec(tw.start + shift)));
                    changes.push(TweenChange {
                        tween_id: tw.id.clone(),
                        item_id: m.item_id.clone(),
                        properties: props,
                    });
                }
            }
            FixSpec::Tweens {
                changes,
                auto: true,
            }
        };
        findings.push(
            Finding::new(
                "first_entrance",
                Severity::Warn,
                format!(
                    "The first entrance after {} ({}) begins {}; give the eye 0.1-0.3s.",
                    if cut > 0.0 {
                        format!("the cut at {}s", sec(cut))
                    } else {
                        "the start".to_string()
                    },
                    ctx.format_item_name(Some(&item.name)),
                    if delay < 0.1 {
                        "at once".to_string()
                    } else {
                        format!("{}s later", sec(delay))
                    }
                ),
            )
            .with_item(&item.id)
            .with_time(sec(first.start))
            .with_measured(format!("{}s after cut", sec(delay)), "0.1-0.3s after cut")
            .with_fix(fix),
        );
    }
    findings
}

fn wrap_angle(angle: f64) -> f64 {
    let two_pi = 2.0 * std::f64::consts::PI;
    angle - two_pi * (angle / two_pi).round()
}

fn norm4(v: [f64; 4]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2] + v[3] * v[3]).sqrt()
}

fn radius_of(item: &ViewItem, index: usize) -> f64 {
    let own = item.rest_width.hypot(item.rest_height) * 0.5;
    if own > 0.0 {
        return own;
    }
    let idx = index.min(item.samples.x0.len().saturating_sub(1));
    let w = (item.samples.x1[idx] - item.samples.x0[idx]) as f64;
    let h = (item.samples.y1[idx] - item.samples.y0[idx]) as f64;
    let s = (item.samples.scale[idx] as f64).max(1e-6);
    w.hypot(h) * 0.5 / s
}

fn parts_change(item: &ViewItem, a: usize, b: usize, radius: f64) -> [f64; 4] {
    let dx = ((item.samples.x0[b] + item.samples.x1[b] - item.samples.x0[a] - item.samples.x1[a])
        as f64)
        * 0.5;
    let dy = ((item.samples.y0[b] + item.samples.y1[b] - item.samples.y0[a] - item.samples.y1[a])
        as f64)
        * 0.5;
    let ds = ((item.samples.scale[b] - item.samples.scale[a]) as f64) * radius;
    let dt = wrap_angle((item.samples.turn[b] - item.samples.turn[a]) as f64)
        * radius
        * (item.samples.scale[b] as f64);
    [dx, dy, ds, dt]
}

fn parts_velocity(
    view: &CheckView,
    item: &ViewItem,
    index: usize,
    before: bool,
    radius: f64,
) -> Option<[f64; 4]> {
    let step: isize = if before { -1 } else { 1 };
    let i = index as isize;
    if i + 2 * step < 0 || (i + 2 * step) as usize >= view.times.len() {
        return None;
    }
    let near = parts_change(item, index, (i + step) as usize, radius);
    let far = parts_change(item, index, (i + 2 * step) as usize, radius);
    let sf = step as f64;
    Some([
        sf * (4.0 * near[0] - far[0]) * view.fps * 0.5,
        sf * (4.0 * near[1] - far[1]) * view.fps * 0.5,
        sf * (4.0 * near[2] - far[2]) * view.fps * 0.5,
        sf * (4.0 * near[3] - far[3]) * view.fps * 0.5,
    ])
}

fn tween_travel(view: &CheckView, item: &ViewItem, tw: &ViewTween, radius: f64) -> [f64; 3] {
    let mut path = [0.0_f64; 3]; // place, size, turn
    let start_f = view.frame_at(tw.start);
    let end_f = view
        .frame_at(tw.end)
        .min(view.times.len().saturating_sub(1));
    for idx in start_f..end_f {
        let ch = parts_change(item, idx, idx + 1, radius);
        path[0] += ch[0].hypot(ch[1]);
        path[1] += ch[2].abs();
        path[2] += ch[3].abs();
    }
    path
}

/// `speed_jump`: no speed jump over 5% where adjacent moves join.
pub fn speed_jump(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    const JOIN_GROUPS: [(&[&str], &[usize], usize); 3] = [
        (&["x", "y"], &[0, 1], 0),
        (&["scaleX", "scaleY"], &[2], 1),
        (&["rotation"], &[3], 2),
    ];
    const JUMP_LIMIT: f64 = 0.05;

    let mut findings = Vec::new();
    let frame = 0.5 / view.fps;

    for item in &view.items {
        if item.is_mask || never_shown(item) || view.is_perpetual(item) {
            continue;
        }
        let tweens = view.tweens_of(&item.id);
        if tweens.len() < 2 {
            continue;
        }
        let instant: HashSet<&str> = tweens
            .iter()
            .filter(|tw| tw.end - tw.start <= frame)
            .map(|tw| tw.id.as_str())
            .collect();
        let radius = radius_of(item, view.frame_at(tweens[0].start));
        let travel: BTreeMap<&str, [f64; 3]> = tweens
            .iter()
            .map(|&tw| (tw.id.as_str(), tween_travel(view, item, tw, radius)))
            .collect();

        let mut pairs: BTreeMap<(String, String), (&ViewTween, &ViewTween, [bool; 4])> =
            BTreeMap::new();
        for (keys, parts, group_idx) in JOIN_GROUPS {
            let touches = |tw: &ViewTween| tw.keys.iter().any(|k| keys.contains(&k.as_str()));
            let mut moves: Vec<&ViewTween> = tweens
                .iter()
                .copied()
                .filter(|tw| {
                    touches(tw)
                        && !instant.contains(tw.id.as_str())
                        && travel
                            .get(tw.id.as_str())
                            .is_some_and(|p| p[group_idx] > 1.0)
                })
                .collect();
            moves.sort_by(|a, b| a.start.total_cmp(&b.start));
            for w in moves.windows(2) {
                let (before, after) = (w[0], w[1]);
                if (after.start - before.end).abs() > frame
                    || after.spread > 0.0
                    || before.spread > 0.0
                    || after.handoff
                {
                    continue;
                }
                if tweens.iter().any(|tw| {
                    instant.contains(tw.id.as_str())
                        && touches(tw)
                        && (tw.start - after.start).abs() <= frame
                }) {
                    continue;
                }
                let entry = pairs
                    .entry((before.id.clone(), after.id.clone()))
                    .or_insert((before, after, [false; 4]));
                for &p in parts {
                    entry.2[p] = true;
                }
            }
        }

        let mut jumps: Vec<(&ViewTween, &ViewTween, f64)> = Vec::new();
        for (before, after, mask) in pairs.into_values() {
            let at = view.frame_at(after.start);
            let (Some(into), Some(out)) = (
                parts_velocity(view, item, at, true, radius),
                parts_velocity(view, item, at, false, radius),
            ) else {
                continue;
            };
            let masked_into = [
                if mask[0] { into[0] } else { 0.0 },
                if mask[1] { into[1] } else { 0.0 },
                if mask[2] { into[2] } else { 0.0 },
                if mask[3] { into[3] } else { 0.0 },
            ];
            let masked_out = [
                if mask[0] { out[0] } else { 0.0 },
                if mask[1] { out[1] } else { 0.0 },
                if mask[2] { out[2] } else { 0.0 },
                if mask[3] { out[3] } else { 0.0 },
            ];
            let fastest = norm4(masked_into).max(norm4(masked_out));
            if fastest < 0.02 * view.width {
                continue;
            }
            let diff = [
                masked_out[0] - masked_into[0],
                masked_out[1] - masked_into[1],
                masked_out[2] - masked_into[2],
                masked_out[3] - masked_into[3],
            ];
            let change = norm4(diff) / fastest;
            if change > JUMP_LIMIT {
                jumps.push((before, after, change));
            }
        }
        if let Some((before, after, change)) = jumps.first().copied() {
            let pct = (change * 100.0).round() as i32;
            findings.push(
                Finding::new(
                    "speed_jump",
                    Severity::Warn,
                    format!(
                        "{} changes speed by {pct}% where \"{}\" flows into \"{}\"{}.",
                        ctx.format_item_name(Some(&item.name)),
                        before.name,
                        after.name,
                        if jumps.len() > 1 {
                            format!(" (and {} more joins)", jumps.len() - 1)
                        } else {
                            String::new()
                        }
                    ),
                )
                .with_item(&item.id)
                .with_tween(&after.id)
                .with_time(sec(after.start))
                .with_measured(format!("{pct}%"), "<= 5%")
                .with_fix(FixSpec::hint(
                    "Match the speeds at the join: ease both moves the same way, or make them one move.",
                )),
            );
        }
    }
    findings
}

/// `judder`: at <=30 fps, a large layer (>20% of frame) panning >=0.14 frame widths/s without motion blur.
pub fn judder(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.output_fps > 30.5 {
        return Vec::new();
    }
    let mut findings = Vec::new();
    for item in &view.items {
        // Blur would smear the words of a filmed screen.
        if item.is_mask
            || item.kind == LayerType::Group
            || never_shown(item)
            || view.is_filmed_screen(item)
        {
            continue;
        }
        let has_blur = view.effects.iter().any(|ef| {
            ef.item_id == item.id
                && matches!(
                    ef.effect.as_str(),
                    "directional-blur" | "zoom-blur" | "spin-blur"
                )
        });
        if has_blur {
            continue;
        }
        let fast = runs(view.times.len(), |idx| {
            item.samples.opacity[idx] >= 0.5
                && view.frame_share(box_at(item, idx)) > 0.2
                && view.speed_at(item, idx) > 0.14
        });
        let Some(run) = longest_run(&fast) else {
            continue;
        };
        if (run.length as f64 / view.fps) < 0.2 {
            continue;
        }
        let from = sec(view.times[run.from]);
        let to = sec(view.times[run.to]);
        findings.push(
            Finding::new(
                "judder",
                Severity::Warn,
                format!(
                    "{} pans fast without motion blur from {from}s to {to}s at {} fps, which judders.",
                    ctx.format_item_name(Some(&item.name)),
                    ctx.output_fps.round() as i32
                ),
            )
            .with_item(&item.id)
            .with_span(from, to)
            .with_measured("pan > 0.14 frame widths/s without blur", "under 0.14 or directional motion blur")
            .with_fix(FixSpec::Smear {
                item_id: item.id.clone(),
                animations: vec![json!({
                    "start": from,
                    "duration": sec((to - from).max(0.1)),
                    "to": { "distance": 12, "angle": 0 }
                })],
                auto: true,
            }),
        );
    }
    findings
}

/// Whether something visibly moves at sample `idx` (`held_static`'s measure): a clip playing, a
/// layer marked moving (particles, typed text, a script layer whose drawn picture changed), a fade,
/// or an edge moving 1% of the frame diagonal a second (0.4% for a picture filling 30% of it).
pub fn still_motion_at(view: &CheckView, idx: usize) -> bool {
    motion_at(view, idx, true)
}

/// [`still_motion_at`] with the 0.4% bar for a large picture (`creep`) on or off (the original's
/// `motionAt(model, index, {creep})`): with it off, a slow push or drift alone does not count.
fn motion_at(view: &CheckView, idx: usize, creep: bool) -> bool {
    view.items
        .iter()
        .any(|item| layer_moving_at(view, item, idx, creep))
}

/// Whether one layer visibly moves at a sample (`layerMovingAt` with `least` 0.2% of the frame):
/// a playing video, a moving mark, an effect animating, a fade of 0.08 or travel fast enough
/// over the last half second.
fn layer_moving_at(view: &CheckView, item: &ViewItem, index: usize, creep: bool) -> bool {
    // A program's motion is seen in the finished picture, so nothing covers it.
    if crate::programs::moves_at(view, item, index) {
        return true;
    }
    // A covered layer never counts: asked last, as it is the costly test.
    moves_if_shown(view, item, index, creep) && !crate::techniques::covered_at(view, item, index)
}

fn moves_if_shown(view: &CheckView, item: &ViewItem, index: usize, creep: bool) -> bool {
    if item.is_mask || item.kind == LayerType::Group {
        return false;
    }
    let lookback = ((0.5 * view.fps).round() as usize).max(1);
    let before = index.saturating_sub(lookback);
    let time = view.times[index];
    let opacity = item.samples.opacity[index];
    let moving = item.samples.moving.as_ref().is_some_and(|m| m[index] > 0);
    if opacity < 0.05 && item.samples.opacity[before] < 0.05 && !moving {
        return false;
    }
    let rect = box_at(item, index);
    let share = view.frame_share(rect);
    if share < 0.002 || share <= 0.0 {
        return false;
    }
    if item.kind == LayerType::Video && opacity >= 0.3 && share >= 0.03 {
        // A retime that freezes the clip (to 0) stops its picture after its end.
        let frozen = view
            .retimes
            .iter()
            .filter(|entry| entry.item_id == item.id && entry.start <= time)
            .fold(
                None::<&crate::types::ViewRetime>,
                |latest, entry| match latest {
                    Some(latest) if entry.start < latest.start => Some(latest),
                    _ => Some(entry),
                },
            )
            .is_some_and(|last| last.to == 0.0 && time >= last.end);
        if !frozen {
            return true;
        }
    }
    if moving {
        return true;
    }
    if opacity >= 0.05
        && view.tweens_of(&item.id).iter().any(|tween| {
            tween
                .keys
                .iter()
                .any(|key| key.starts_with("effect.") && !key.starts_with("effect.program."))
                && time > tween.start
                && time < tween.end
        })
    {
        return true;
    }
    if before == index {
        return false;
    }
    if (opacity - item.samples.opacity[before]).abs() >= 0.08 {
        return true;
    }
    let old = box_at(item, before);
    let moved = (rect.x0 - old.x0)
        .abs()
        .max((rect.y0 - old.y0).abs())
        .max((rect.x1 - old.x1).abs())
        .max((rect.y1 - old.y1).abs());
    let speed = (moved * view.fps) / (index - before) as f64 / view.width.hypot(view.height);
    speed >= 0.01 || (creep && share >= 0.3 && speed >= 0.004)
}

/// Static hold limits for `held_static`.
const STILL_SECONDS: f64 = 1.5;
const END_HOLD: f64 = 3.0;
const END_FROZEN: f64 = 4.5;
const END_DEAD: f64 = 5.0;
const END_KEEP: f64 = 2.5;
const SOUND_STEP: f64 = 0.1;
const END_PUSH_MIN: f64 = 1.04;
const END_PUSH_MAX: f64 = 1.15;
const HOLD_EASING: [f64; 4] = [0.37, 0.0, 0.63, 1.0];
const PICTURE_MOTIONS: [&str; 2] = ["slow-push", "drift"];
const TEXT_MOTIONS: [&str; 2] = ["type-kinetic", "drift"];

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

fn run_seconds(view: &CheckView, run: &SampleRun) -> f64 {
    run.length as f64 / view.fps
}

fn union_rect(boxes: impl IntoIterator<Item = Rect>) -> Option<Rect> {
    boxes.into_iter().reduce(|all, b| {
        Rect::new(
            all.x0.min(b.x0),
            all.y0.min(b.y0),
            all.x1.max(b.x1),
            all.y1.max(b.y1),
        )
    })
}

/// The first of `items` with the largest box at `index` (the original's reduce with `>`).
fn largest_at<'a>(
    items: impl IntoIterator<Item = &'a ViewItem>,
    index: usize,
) -> Option<&'a ViewItem> {
    items.into_iter().fold(None, |best, item| match best {
        Some(best) if area(box_at(item, index)) <= area(box_at(best, index)) => Some(best),
        _ => Some(item),
    })
}

/// Total eased edge travel (frame pixels) needed over `duration` to clear the held_static speed bar
/// by 1.2 s from each end, with 10% margin (`easedHoldTravel`).
fn eased_hold_travel(view: &CheckView, rect: Rect, duration: f64) -> f64 {
    use std::f64::consts::FRAC_PI_2;
    let diagonal = view.width.hypot(view.height);
    let ends = FRAC_PI_2 * (FRAC_PI_2.min((1.2 * std::f64::consts::PI) / duration.max(1.2))).sin();
    let bar = if view.frame_share(rect) >= 0.3 {
        0.004
    } else {
        0.01
    };
    (1.1 / ends) * bar * diagonal * duration
}

/// Whether any sound plays from `from` to `to` and whether it changes there (`soundIn`).
#[derive(Clone, Copy)]
struct SoundIn {
    heard: bool,
    changes: bool,
}

/// Any audio or video layer of the scene at audible volume from `from` to `to`, and whether it
/// changes there: starts, stops, its volume moves, or a song reaches its end.
fn sound_in(view: &CheckView, from: f64, to: f64) -> SoundIn {
    let mut found = SoundIn {
        heard: false,
        changes: false,
    };
    for layer in &view.scene.layers {
        let enabled = layer
            .extra
            .get("enabled")
            .and_then(serde_json::Value::as_bool)
            != Some(false);
        let sound = matches!(
            layer.layer_type,
            kino_schema::LayerType::Audio | kino_schema::LayerType::Video
        );
        if !sound || !enabled || layer.src.is_empty() {
            continue;
        }
        let Some(range) = media_playback_range(layer, view.scene.duration) else {
            continue;
        };
        if range.end <= from + 0.05 || range.start >= to - 0.05 {
            continue;
        }
        let (mut low, mut high) = (1.0_f64, 0.0_f64);
        let mut time = from.max(range.start);
        while time < to.min(range.end) {
            let volume = volume_at(layer, time);
            low = low.min(volume);
            high = high.max(volume);
            time += SOUND_STEP;
        }
        if high < 0.08 {
            continue;
        }
        found.heard = true;
        let source = layer.media_source_duration;
        let ending = layer.layer_type == kino_schema::LayerType::Audio
            && !range.remapped
            && source > 0.0
            && range.offset + range.duration >= source - 0.5;
        if range.start > from + 0.25 || range.end < to - 0.25 || high - low >= 0.2 || ending {
            found.changes = true;
        }
    }
    found
}

fn change_hint(keep: f64) -> FixSpec {
    FixSpec::hint(format!(
        "End the scene at {keep}s (lengthen earlier shots to keep the running time), bring one more element in after {keep}s (the link or call to action), or end the song under the card."
    ))
}

/// An end card where only a slow push or drift moves for over 4.5 s, the sound not changing: it
/// reads as frozen all the same (`creepingEnd`). The finding and where its stretch starts.
fn creeping_end(view: &CheckView) -> Option<(Finding, f64)> {
    let last_index = view.times.len() - 1;
    let last = *runs(view.times.len(), |idx| {
        !motion_at(view, idx, false) && !view.in_rest(view.times[idx])
    })
    .last()?;
    if last.to != last_index {
        return None;
    }
    let from = view.times[last.from];
    let length = view.duration - from;
    if length <= END_FROZEN || from < 2.0 {
        return None;
    }
    // The song fading out over the last 2 s does not carry the seconds before it.
    let sound = sound_in(view, from, (from + 1.0).max(view.duration - 2.0));
    if sound.changes {
        return None;
    }
    let keep = sec(from + END_KEEP);
    let finding = Finding::new(
        "held_static",
        Severity::Error,
        format!(
            "From {}s to the end ({}s) only a slow push or drift moves{}: it reads as a frozen card.",
            sec(from),
            sec(length),
            if sound.heard {
                " and the sound does not change"
            } else {
                " and nothing is heard"
            }
        ),
    )
    .with_span(sec(from), sec(view.times[last.to]))
    .with_measured(
        format!(
            "only a slow creep moves from {}s to the end ({}s)",
            sec(from),
            sec(length)
        ),
        format!("an end card changes within {END_FROZEN}s"),
    )
    .with_fix(change_hint(keep));
    Some((finding, sec(from)))
}

/// The end card's push (`cardPush`): everything shown on the card grows together about the card's
/// middle, one slow eased scale per top layer, moved outward with the card.
struct CardPush {
    changes: Vec<FixSpec>,
    item_id: String,
    why: String,
}

fn card_push(view: &CheckView, run: SampleRun) -> Option<CardPush> {
    let middle = (run.from + run.to).div_ceil(2);
    let start = view.times[run.from];
    let duration = view.duration - start;
    // A cut_out's source that shows stays in: it must grow with its copy, which sits on its pixels.
    let shown: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|item| {
            !view.in_mask(item)
                && item.kind != LayerType::Group
                && !item.scene_background
                && item.samples.opacity[middle] >= 0.3
                && !crate::techniques::covered_at(view, item, middle)
                && (matches!(
                    item.kind,
                    LayerType::Image | LayerType::Video | LayerType::Text
                ) || !view.covers_frame(item))
        })
        .collect();
    if shown.is_empty() || duration < 1.2 {
        return None;
    }
    let card = union_rect(shown.iter().map(|item| box_at(item, middle)))?;
    let (cx, cy) = card.center();
    // An edge `reach` from the card's middle travels reach times (scale - 1).
    let needed = shown
        .iter()
        .map(|item| {
            let b = box_at(item, middle);
            let reach = (b.x0 - cx)
                .abs()
                .max((b.x1 - cx).abs())
                .max((b.y0 - cy).abs())
                .max((b.y1 - cy).abs());
            if reach > 0.0 {
                1.0 + eased_hold_travel(view, b, duration) / reach
            } else {
                f64::INFINITY
            }
        })
        .fold(f64::INFINITY, f64::min);
    if needed > END_PUSH_MAX {
        return None;
    }
    let scale = round3(END_PUSH_MIN.max(needed));
    let top_of = |item: &&ViewItem| -> String {
        view.chain_of(item)
            .last()
            .map_or_else(|| item.id.clone(), |top| top.id.clone())
    };
    let mut tops: Vec<String> = Vec::new();
    for item in &shown {
        let top = top_of(item);
        if !tops.contains(&top) {
            tops.push(top);
        }
    }
    // A scale animation that spans under 60% of the hold leaves the card to the cut.
    let busy = tops.iter().filter_map(|id| view.item_by_id(id)).any(|top| {
        view.chain_of(top)
            .iter()
            .flat_map(|entry| view.tweens_of(&entry.id))
            .any(|tween| {
                tween.end > start
                    && tween.keys.iter().any(|key| key.starts_with("scale"))
                    && tween.end - tween.start.max(start) < 0.6 * duration
            })
    });
    if busy {
        return None;
    }
    let changes = tops
        .iter()
        .filter_map(|top| {
            let group = union_rect(
                shown
                    .iter()
                    .filter(|item| view.chain_of(item).iter().any(|entry| entry.id == *top))
                    .map(|item| box_at(item, middle)),
            )?;
            let (gx, gy) = group.center();
            Some(FixSpec::Motion {
                technique: "slow-push".to_string(),
                item_id: top.clone(),
                start: sec(start),
                duration: sec(duration),
                easing: json!(HOLD_EASING),
                scale: Some(scale),
                // Math.round: halves go up, also below zero.
                dx: Some(((gx - cx) * (scale - 1.0) + 0.5).floor() + 0.0),
                dy: Some(((gy - cy) * (scale - 1.0) + 0.5).floor() + 0.0),
                spacing: None,
                card: true,
                auto: false,
                why: None,
            })
        })
        .collect();
    let main = largest_at(shown.iter().copied(), middle)?;
    Some(CardPush {
        changes,
        item_id: main.id.clone(),
        why: format!(
            "a slow push (scale 1 to {scale}) on the whole end card at {}s",
            sec(start)
        ),
    })
}

/// The end card finding (`stillEnd`): dead silent air is cut; a held card under sound gets a slow
/// push (marked `push`).
fn still_end(view: &CheckView, run: SampleRun, sound: SoundIn) -> Finding {
    let from = view.times[run.from];
    let length = view.duration - from;
    let dead = length > END_DEAD && !sound.heard && from >= 2.0;
    let frozen = length > END_FROZEN && sound.heard && from >= 2.0;
    let push = card_push(view, run);
    let keep = sec(from + END_KEEP);
    let push_text = push.as_ref().map_or_else(
        || "a slow push (scale 1 to 1.06) on the whole card".to_string(),
        |push| push.why.clone(),
    );
    let fix = if dead {
        FixSpec::Scene {
            properties: BTreeMap::from([("duration".to_string(), json!(keep))]),
            auto: false,
        }
    } else if frozen {
        change_hint(keep)
    } else if let Some(push) = &push {
        FixSpec::Group {
            changes: push.changes.clone(),
            auto: true,
            push: true,
            why: Some(push.why.clone()),
        }
    } else {
        FixSpec::hint(format!("Add {push_text}, or end the scene at {keep}s."))
    };
    let mut finding = Finding::new(
        "held_static",
        if dead || frozen {
            Severity::Error
        } else {
            Severity::Warn
        },
        format!(
            "Nothing moves from {}s to the end ({}s){}: the video {} on a frozen card. End the scene at {keep}s, or add {push_text}; a song ending under it also carries it.",
            sec(from),
            sec(length),
            if sound.heard {
                " and the sound does not change"
            } else {
                " and nothing is heard"
            },
            if dead { "dies" } else { "stalls" }
        ),
    )
    .with_span(sec(from), sec(view.times[run.to]))
    .with_measured(
        format!(
            "the end holds still for {}s{}",
            sec(length),
            if sound.heard { "" } else { " with no sound" }
        ),
        format!(
            "a still end card at most {END_HOLD}s{}",
            if sound.heard {
                format!(", never over {END_FROZEN}s")
            } else {
                format!(", never over {END_DEAD}s silent")
            }
        ),
    )
    .with_fix(fix);
    if let Some(push) = push {
        finding = finding.with_item(push.item_id);
    }
    finding
}

/// A cut_out copy sits on its source's pixels: a hold motion on one of them goes on the clip and
/// every copy of it, so the subject never shows twice (`withCutouts`).
fn with_cutouts(view: &CheckView, change: FixSpec) -> Vec<FixSpec> {
    let FixSpec::Motion { item_id, .. } = &change else {
        return vec![change];
    };
    let root = view
        .item_by_id(item_id)
        .and_then(|item| item.cutout_of.clone())
        .filter(|of| view.item_by_id(of).is_some())
        .unwrap_or_else(|| item_id.clone());
    let family: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|other| other.id == root || other.cutout_of.as_deref() == Some(root.as_str()))
        .collect();
    if family.len() <= 1 {
        return vec![change];
    }
    family
        .into_iter()
        .map(|other| {
            let mut copy = change.clone();
            if let FixSpec::Motion { item_id, .. } = &mut copy {
                *item_id = other.id.clone();
            }
            copy
        })
        .collect()
}

/// The motion for one hold, or `None` (`holdMotion`): the largest picture or text shown there
/// moves just fast enough for the eye, a push of 2 to 4% or a drift of at most 4% of the frame
/// diagonal, in a property nothing else animates then. The deck's techniques go first.
fn hold_motion(view: &CheckView, run: SampleRun, ctx: &CheckContext<'_>) -> Option<FixSpec> {
    let middle = (run.from + run.to).div_ceil(2);
    let main = largest_at(
        view.items.iter().filter(|item| {
            matches!(
                item.kind,
                LayerType::Image | LayerType::Video | LayerType::Text
            ) && !view.is_helper_layer(item)
                && !matches!(item.role.as_deref(), Some("decor" | "background"))
                && !item.scene_background
                && item.samples.opacity[middle] >= 0.3
                && !crate::techniques::covered_at(view, item, middle)
        }),
        middle,
    )?;
    let start = view.times[run.from];
    let end = if run.to == view.times.len() - 1 {
        view.duration
    } else {
        view.times[run.to]
    };
    let duration = end - start;
    if duration < 1.2 {
        return None;
    }
    // A screenshot frozen_screen finds still gets its stronger push instead.
    let screen = main.kind == LayerType::Image
        && main
            .src
            .as_deref()
            .and_then(|src| ctx.media_sizes.get(src))
            .is_some_and(|size| size.is_screenshot)
        || main.kind == LayerType::Image && main.name.to_ascii_lowercase().contains("screenshot");
    if screen {
        return None;
    }
    let rect = box_at(main, middle);
    let diagonal = view.width.hypot(view.height);
    let travel = eased_hold_travel(view, rect, duration);
    // Properties another animation of the layer (or a group around it) moves during the hold.
    let busy: HashSet<String> = view
        .chain_of(main)
        .iter()
        .flat_map(|entry| view.tweens_of(&entry.id))
        .filter(|tween| tween.start < end && tween.end > start)
        .flat_map(|tween| tween.keys.iter().cloned())
        .collect();
    let free = |keys: &[&str]| !keys.iter().any(|key| busy.contains(*key));
    let deck: HashSet<&str> = ctx
        .deck
        .as_ref()
        .map(|deck| deck.cards.iter().map(|card| card.tag.as_str()).collect())
        .unwrap_or_default();
    let list = if main.kind == LayerType::Text {
        TEXT_MOTIONS
    } else {
        PICTURE_MOTIONS
    };
    let order = list
        .iter()
        .filter(|tag| deck.contains(**tag))
        .chain(list.iter().filter(|tag| !deck.contains(**tag)));
    let name = ctx.format_item_name(Some(&main.name));
    let motion = |technique: &str, scale, dx, dy, spacing, why: String| FixSpec::Motion {
        technique: technique.to_string(),
        item_id: main.id.clone(),
        start: sec(start),
        duration: sec(duration),
        easing: json!(HOLD_EASING),
        scale,
        dx,
        dy,
        spacing,
        card: false,
        auto: false,
        why: Some(why),
    };
    let (safe, _) = crate::rules::layout::safe_rect(view);
    for technique in order {
        if *technique == "slow-push" && free(&["scaleX", "scaleY"]) {
            let scale = 1.0 + (2.0 * travel) / (rect.x1 - rect.x0).max(rect.y1 - rect.y0);
            if scale <= 1.04 {
                return Some(motion(
                    technique,
                    Some(round3(scale.max(1.02))),
                    None,
                    None,
                    None,
                    format!("a slow push on {name} at {}s", sec(start)),
                ));
            }
        }
        // Only a text that sizes itself to its line: in a fixed box, wider letters would wrap.
        if *technique == "type-kinetic"
            && free(&["letterSpacing"])
            && main.text_align.as_deref() == Some("center")
            && main.text_resize.as_deref() == Some("width-height")
        {
            let gaps = (main.text.as_deref().unwrap_or("").chars().count() as f64 - 1.0).max(1.0);
            let spread = (2.0 * travel) / gaps;
            let scale = f64::from(main.samples.scale[middle]);
            let size = main.font_size.unwrap_or(48.0) * if scale != 0.0 { scale } else { 1.0 };
            // Letter spacing is a percentage of the font size: at most 12% more.
            let more = (100.0 * spread) / size;
            if more <= 12.0 {
                return Some(motion(
                    technique,
                    None,
                    None,
                    None,
                    Some((more * 10.0).round() / 10.0),
                    format!("the letters of {name} spread slowly from {}s", sec(start)),
                ));
            }
        }
        if *technique == "drift" {
            let distance = travel.min(0.04 * diagonal).round();
            // A picture inside a mask or a clipping group would show its edge: it only gets the push.
            if main.kind != LayerType::Text && !main.clip_ids.is_empty() {
                continue;
            }
            let why = format!("a slow drift of {name} at {}s", sec(start));
            if main.kind != LayerType::Text && free(&["x"]) {
                return Some(motion(
                    technique,
                    None,
                    Some(-distance),
                    Some(0.0),
                    None,
                    why,
                ));
            }
            if free(&["y"]) {
                // The room above and below: to the safe area's edge, or to the nearest other thing shown.
                let others: Vec<Rect> = view
                    .items
                    .iter()
                    .filter(|item| {
                        item.id != main.id
                            && !item.is_mask
                            && item.kind != LayerType::Group
                            && !item.scene_background
                            && item.samples.opacity[middle] >= 0.3
                            && !view.covers_frame(item)
                    })
                    .map(|item| box_at(item, middle))
                    .filter(|other| other.x1 > rect.x0 && other.x0 < rect.x1)
                    .collect();
                let above = others
                    .iter()
                    .filter(|other| other.y1 <= rect.y0)
                    .map(|other| rect.y0 - other.y1)
                    .fold(rect.y0 - safe.y0, f64::min);
                let below = others
                    .iter()
                    .filter(|other| other.y0 >= rect.y1)
                    .map(|other| other.y0 - rect.y1)
                    .fold(safe.y1 - rect.y1, f64::min);
                let dy = if above >= below { -distance } else { distance };
                return Some(motion(technique, None, Some(0.0), Some(dy), None, why));
            }
        }
    }
    None
}

/// `held_static`: something visibly moves at least every 1.5s; still end card >3s warns, >4.5s / >5s silent errors.
pub fn held_static(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.duration < 3.0 || view.times.len() < 2 {
        return Vec::new();
    }
    let still: Vec<SampleRun> = runs(view.times.len(), |idx| {
        !still_motion_at(view, idx) && !view.in_rest(view.times[idx])
    })
    .into_iter()
    .filter(|r| run_seconds(view, r) > STILL_SECONDS)
    .collect();
    let Some(&last) = still.last() else {
        return creeping_end(view)
            .map(|(finding, _)| finding)
            .into_iter()
            .collect();
    };
    let end_hold = (last.to == view.times.len() - 1
        && view.duration - view.times[last.from] > END_HOLD)
        .then_some(last);
    let end_card = end_hold.and_then(|run| {
        let sound = sound_in(view, view.times[run.from], view.duration);
        (!sound.changes).then_some((run, sound))
    });
    let others: Vec<SampleRun> = match end_card {
        Some((card, _)) => still.iter().copied().filter(|run| *run != card).collect(),
        None => still,
    };
    let card = end_card.map(|(run, sound)| still_end(view, run, sound));
    // An end card that is an error stands; else a creeping end wins over a warned card, and the
    // holds after where it starts are its.
    let (end, creep_at) = match card {
        Some(card) if card.severity == Severity::Error => (Some(card), None),
        card => match creeping_end(view) {
            Some((creep, at)) => (Some(creep), Some(at)),
            None => (card, None),
        },
    };
    let rest: Vec<SampleRun> = match creep_at {
        Some(at) => others
            .into_iter()
            .filter(|run| view.times[run.to] < at)
            .collect(),
        None => others,
    };
    let mut findings: Vec<Finding> = end.into_iter().collect();
    if let Some(longest) = longest_run(&rest) {
        findings.push(held_finding(view, ctx, &rest, longest));
    }
    findings
}

/// The `held_static` finding for the holds before the end (`heldFinding`): each hold named (four
/// at most), and the largest thing shown at the longest one that just sits there.
fn held_finding(
    view: &CheckView,
    ctx: &CheckContext<'_>,
    still: &[SampleRun],
    longest: SampleRun,
) -> Finding {
    let middle = (longest.from + longest.to).div_ceil(2);
    let main = view
        .items
        .iter()
        .filter(|item| {
            !view.is_helper_layer(item)
                && item.kind != LayerType::Group
                && !item.scene_background
                && item.samples.opacity[middle] >= 0.3
                && !crate::techniques::covered_at(view, item, middle)
        })
        .fold(None::<&ViewItem>, |best, item| match best {
            Some(best) if box_at(item, middle).area() <= box_at(best, middle).area() => Some(best),
            _ => Some(item),
        });
    let seconds = |run: &SampleRun| run.length as f64 / view.fps;
    let last = view.times.len() - 1;
    let holds: Vec<String> = still
        .iter()
        .take(4)
        .map(|run| {
            format!(
                "{}s for {}s{}",
                sec(view.times[run.from]),
                sec(seconds(run)),
                if run.to == last { " (to the end)" } else { "" }
            )
        })
        .collect();
    let more = if still.len() > 4 {
        format!(" and {} more", still.len() - 4)
    } else {
        String::new()
    };
    let name = main.map(|item| ctx.format_item_name(Some(&item.name)));
    let sits = name
        .as_ref()
        .map(|name| format!("; at the longest, {name} just sits there"))
        .unwrap_or_default();
    let pixels = (0.01 * view.width.hypot(view.height)).round();
    let mut finding = Finding::new(
        "held_static",
        Severity::Warn,
        format!(
            "Nothing moves on screen at {}{more}{sits}. A held frame reads as a slide.",
            holds.join(", ")
        ),
    )
    .with_span(sec(view.times[longest.from]), sec(view.times[longest.to]))
    .with_measured(
        format!(
            "{} {} with nothing moving (longest {}s)",
            still.len(),
            if still.len() == 1 { "hold" } else { "holds" },
            sec(seconds(&longest))
        ),
        "motion at least every 1.5s",
    )
    .with_fix({
        let motions: Vec<FixSpec> = still
            .iter()
            .take(8)
            .filter_map(|run| hold_motion(view, *run, ctx))
            .flat_map(|change| with_cutouts(view, change))
            .collect();
        if motions.is_empty() {
            FixSpec::hint(format!(
                "Keep it alive through the hold: a drift of {} of at least {pixels} px a second, a slow push on a full-frame picture (scale 1 to 1.06), type that keeps building, particles or a light sweep; or cut the hold shorter.",
                name.as_deref().unwrap_or("the main layer")
            ))
        } else {
            let mut whys: Vec<&str> = Vec::new();
            for change in &motions {
                if let FixSpec::Motion { why: Some(why), .. } = change
                    && !whys.contains(&why.as_str())
                {
                    whys.push(why);
                }
            }
            let why = whys.join("; ");
            FixSpec::Group {
                changes: motions,
                auto: true,
                push: false,
                why: Some(why),
            }
        }
    });
    if let Some(item) = main {
        finding = finding.with_item(&item.id);
    }
    finding
}

/// `static_scene`: something changes within the recommended hold + 2 s.
pub fn static_scene(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let count = view.times.len();
    if count < 2 {
        return Vec::new();
    }
    let mut changed = vec![false; count];
    for item in &view.items {
        let s = &item.samples;
        let is_vid = item.kind == LayerType::Video;
        let mut last = 0usize;
        for idx in 1..count {
            if s.opacity[idx] < 0.05 && s.opacity[last] < 0.05 {
                last = idx;
                continue;
            }
            let differs = (s.opacity[idx] - s.opacity[last]).abs() > 0.01
                || (s.x0[idx] - s.x0[last]).abs() > 0.5
                || (s.y0[idx] - s.y0[last]).abs() > 0.5
                || (s.x1[idx] - s.x1[last]).abs() > 0.5
                || (s.y1[idx] - s.y1[last]).abs() > 0.5
                || s.text_index.as_ref().is_some_and(|ti| ti[idx] != ti[last]);
            if (is_vid && s.opacity[idx] >= 0.05)
                || s.moving.as_ref().is_some_and(|m| m[idx] > 0)
                || crate::programs::moves_at(view, item, idx)
                || differs
            {
                changed[idx] = true;
                last = idx;
            }
        }
    }
    for (idx, c) in changed.iter_mut().enumerate().skip(1) {
        if view.in_rest(view.times[idx]) {
            *c = true;
        }
    }
    let mut findings = Vec::new();
    let mut from = 0usize;
    let primary_empty = view.primary_items().is_empty();
    let texts = view.reading_texts();
    #[allow(clippy::needless_range_loop)]
    for idx in 1..=count {
        if idx < count && !changed[idx] {
            continue;
        }
        let to = idx - 1;
        let len = (to - from) as f64 / view.fps;
        let hold_req = texts
            .iter()
            .filter(|it| it.samples.opacity[from] >= 0.5)
            .map(|it| recommended_hold(it.text.as_deref().unwrap_or("")))
            .fold(2.0_f64, f64::max);
        let limit = hold_req + 2.0;
        if len > limit + 1e-6 && !(to == count - 1 && from == 0 && primary_empty) {
            findings.push(
                Finding::new(
                    "static_scene",
                    Severity::Warn,
                    format!(
                        "Nothing changes in \"{}\" for {}s from {}s; the longest needed hold here is {}s.",
                        view.scene_name,
                        sec(len),
                        sec(view.times[from]),
                        sec(hold_req)
                    ),
                )
                .with_span(sec(view.times[from]), sec(view.times[to]))
                .with_measured(format!("{}s", sec(len)), format!("<={}s", sec(limit)))
                .with_fix(FixSpec::hint("Cut sooner, or add a slow push-in or drift while the text is read.")),
            );
        }
        from = idx;
    }
    findings
}

/// `scene_lengths`: sections not all the same length.
pub fn scene_lengths(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let list = view.sections();
    if list.len() < 3 {
        return Vec::new();
    }
    let lengths: Vec<f64> = list.iter().map(|s| s.end - s.start).collect();
    let mean = lengths.iter().sum::<f64>() / lengths.len() as f64;
    if !lengths.iter().all(|&v| (v - mean).abs() <= 0.15 * mean) {
        return Vec::new();
    }
    vec![Finding::new(
        "scene_lengths",
        Severity::Warn,
        format!(
            "All {} sections of \"{}\" last about {}s; an even beat of equal sections feels mechanical.",
            list.len(),
            view.scene_name,
            sec(mean)
        ),
    )
    .with_measured(
        lengths.iter().map(|&v| format!("{}", sec(v))).collect::<Vec<_>>().join(", "),
        "varied lengths",
    )
    .with_fix(FixSpec::hint(
        "Hold the key message longer and make the build-up sections shorter.",
    ))]
}

/// `no_rhythm`: a rhythm is declared when there is music.
pub fn no_rhythm(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let music = |layer: &Layer| super::audio::plays_music(view, ctx, layer);
    if !view.audio || view.rhythm.is_some() {
        return Vec::new();
    }
    let Some(song) = view.audio_layers.iter().find(|layer| music(layer)) else {
        return Vec::new();
    };
    // The song as an op can name it: by its name when no other layer has it.
    let named = (view.scene.layers.iter())
        .filter(|layer| layer.name == song.name)
        .count();
    let song = if named == 1 && !song.name.trim().is_empty() {
        &song.name
    } else {
        &song.id
    };
    vec![
        Finding::new(
            "no_rhythm",
            Severity::Warn,
            format!(
                "\"{}\" has music but no rhythm, so motion cannot be checked against the beat.",
                view.scene_name
            ),
        )
        .with_measured("none", "a declared beat")
        .with_fix(FixSpec::hint(format!(
            "edit {{ops:[{{op:\"detect_beats\", layer:{}, rhythm:true}}]}} finds the tempo and the first beat and sets them; edit {{ops:[{{op:\"update_project\", properties:{{rhythm:{{bpm:120, offset:0}}}}}}]}} sets numbers you know.",
            Value::from(song.as_str())
        ))),
    ]
}

/// `transitions_dense`: at most 2 large transitions per 6 beats.
pub fn transitions_dense(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let frame_a = view.frame_area();
    let beat = 60.0 / view.rhythm.as_ref().map_or(120.0, |r| r.bpm.max(1.0));
    let win = 6.0 * beat;
    let mut big: Vec<MotionGroup> = view
        .motions()
        .into_iter()
        .filter(|m| {
            let Some(item) = view.item_by_id(&m.item_id) else {
                return false;
            };
            if view.is_perpetual(item) || m.duration <= 0.5 / view.fps {
                return false;
            }
            if m.tween_indices
                .iter()
                .all(|&i| is_hold_drift(view, item, &view.tweens[i]))
            {
                return false;
            }
            let largest = (0..view.times.len())
                .filter(|&i| item.samples.opacity[i] > 0.05 || item.is_mask)
                .map(|i| area(box_at(item, i)) / frame_a)
                .fold(0.0_f64, f64::max);
            largest >= 0.25
        })
        .collect();
    big.sort_by(|a, b| a.start.total_cmp(&b.start));

    let mut seen_moves: HashSet<String> = HashSet::new();
    let mut starts: Vec<(f64, String)> = Vec::new();
    for m in big {
        if m.tween_indices
            .iter()
            .all(|&i| view.tweens[i].move_id.is_some())
        {
            let mid = view.tweens[m.tween_indices[0]].move_id.clone().unwrap();
            if !seen_moves.insert(mid) {
                continue;
            }
        }
        if starts
            .last()
            .is_none_or(|&(prev, _)| m.start - prev > 1.0 / view.fps + 1e-6)
        {
            starts.push((m.start, m.item_id));
        }
    }
    for (i, &(from, _)) in starts.iter().enumerate() {
        let inside: Vec<&(f64, String)> = starts[i..]
            .iter()
            .filter(|&&(t, _)| t >= from - 1e-6 && t < from + win - 1e-6)
            .collect();
        if inside.len() > 2 {
            return vec![
                Finding::new(
                    "transitions_dense",
                    Severity::Warn,
                    format!(
                        "{} large transitions start within 6 beats ({}s from {}s); it feels busy.",
                        inside.len(),
                        sec(win),
                        sec(from)
                    ),
                )
                .with_span(sec(from), sec(from + win))
                .with_measured(
                    format!("{} in 6 beats", inside.len()),
                    "at most 2 in 6 beats",
                )
                .with_fix(FixSpec::hint(
                    "Replace some with simple cuts, or spread them out.",
                )),
            ];
        }
    }
    Vec::new()
}

/// `off_beat`: accents near a beat (1 frame to 70 ms off) land on it.
pub fn off_beat(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let Some(rhythm) = &view.rhythm else {
        return Vec::new();
    };
    if rhythm.bpm <= 0.0 {
        return Vec::new();
    }
    let beat = 60.0 / rhythm.bpm;
    let frame = 1.0 / ctx.output_fps.max(1.0);
    let near_miss = 0.07_f64;

    let delayed_starts: HashSet<i64> = view
        .first_entrances()
        .into_iter()
        .filter(|&(_, _, delay)| view.good_entrance_delay(delay))
        .map(|(_, m, _)| (m.start * 1000.0).round() as i64)
        .collect();
    let primary_ids: HashSet<&str> = view
        .primary_items()
        .into_iter()
        .map(|i| i.id.as_str())
        .collect();

    let mut accents: Vec<(f64, Option<MotionGroup>)> = view
        .cuts()
        .into_iter()
        .filter(|&t| t > 0.0)
        .map(|t| (t, None))
        .collect();
    for m in view.motions() {
        let item_has_move = view
            .item_by_id(&m.item_id)
            .is_some_and(|i| i.move_id.is_some());
        let all_move = m
            .tween_indices
            .iter()
            .all(|&i| view.tweens[i].move_id.is_some());
        if item_has_move
            || all_move
            || delayed_starts.contains(&((m.start * 1000.0).round() as i64))
            || !primary_ids.contains(m.item_id.as_str())
        {
            continue;
        }
        accents.push((m.start, Some(m)));
    }
    accents.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut findings = Vec::new();
    let mut seen: HashSet<i64> = HashSet::new();
    for (time, motion) in accents {
        let key = (sec(time) * 100.0).round() as i64;
        if !seen.insert(key) {
            continue;
        }
        let beats = (time - rhythm.offset) / beat;
        let nearest = rhythm.offset + beats.round() * beat;
        let off = time - nearest;
        if off.abs() <= frame + 1e-6 || off.abs() > near_miss.max(frame) + 1e-6 || nearest < 0.0 {
            continue;
        }
        if let Some(m) = &motion
            && m.duration <= 0.2 + 1e-6
            && ((m.start + m.duration) - nearest).abs() <= frame + 1e-6
        {
            continue;
        }
        let item = motion.as_ref().and_then(|m| view.item_by_id(&m.item_id));
        let fix = if let Some(m) = &motion {
            let can_snap = off.abs() <= 0.070 + 1e-6
                && m.tween_indices
                    .iter()
                    .all(|&i| view.tweens[i].start - off >= -1e-6);
            FixSpec::Tweens {
                changes: m
                    .tween_indices
                    .iter()
                    .map(|&i| {
                        let tw = &view.tweens[i];
                        let mut props = BTreeMap::new();
                        props.insert("start".to_string(), json!(sec((tw.start - off).max(0.0))));
                        TweenChange {
                            tween_id: tw.id.clone(),
                            item_id: m.item_id.clone(),
                            properties: props,
                        }
                    })
                    .collect(),
                auto: can_snap,
            }
        } else {
            FixSpec::hint(format!("Move the cut to {}s.", sec(nearest)))
        };
        let mut f = Finding::new(
            "off_beat",
            Severity::Warn,
            format!(
                "{} at {}s is {}ms {} the beat at {}s: a near miss.",
                item.map_or("The cut".to_string(), |i| ctx
                    .format_item_name(Some(&i.name))),
                sec(time),
                (off.abs() * 1000.0).round() as i32,
                if off > 0.0 { "after" } else { "before" },
                sec(nearest)
            ),
        )
        .with_time(sec(time))
        .with_measured(
            format!("{}ms off", (off * 1000.0).round() as i32),
            "on the beat (within 1 frame), or clearly syncopated",
        )
        .with_fix(fix);
        if let Some(it) = item {
            f = f.with_item(&it.id);
        }
        findings.push(f);
    }
    findings
}

/// `rhythm_arc`: with a rhythm, not 3 equally busy 2-bar phrases in a row.
pub fn rhythm_arc(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let Some(rhythm) = &view.rhythm else {
        return Vec::new();
    };
    if rhythm.bpm <= 0.0 {
        return Vec::new();
    }
    let phrase = (60.0 / rhythm.bpm) * 8.0; // 2 bars of 4 beats
    if view.duration < phrase * 3.0 {
        return Vec::new();
    }
    let cuts = view.cuts();
    let count = (view.duration / phrase).floor() as usize;
    let mut busy_counts = Vec::with_capacity(count);
    for i in 0..count {
        let from = rhythm.offset + i as f64 * phrase;
        let to = from + phrase;
        let c = cuts.iter().filter(|&&t| t >= from && t < to).count();
        busy_counts.push(c);
    }
    for i in 0..busy_counts.len().saturating_sub(2) {
        let (a, b, c) = (busy_counts[i], busy_counts[i + 1], busy_counts[i + 2]);
        if a >= 2 && a == b && b == c {
            let at = rhythm.offset + i as f64 * phrase;
            return vec![Finding::new(
                "rhythm_arc",
                Severity::Warn,
                format!(
                    "Three 2-bar phrases in a row from {}s each have {a} cuts with no hold, stop, or doubling.",
                    sec(at)
                ),
            )
            .with_span(sec(at), sec(at + 3.0 * phrase))
            .with_measured(format!("3 phrases of {a} cuts"), "varied phrase density")
            .with_fix(FixSpec::hint("Hold one phrase longer or double the cut rate into the next turn."))];
        }
    }
    Vec::new()
}

fn fully_shown(view: &CheckView, item: &ViewItem, idx: usize) -> bool {
    at_full_opacity(item, idx) && view.shown_share(item, idx) >= 0.9
}

fn ends_on_black(view: &CheckView) -> bool {
    let last = view.times.len().saturating_sub(1);
    let dark_paint = |cols: &[String]| {
        cols.iter()
            .all(|c| hex_rgba(c).is_some_and(|r| luminance([r[0], r[1], r[2]]) < 0.02))
    };
    let seen: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| {
            !i.is_mask
                && !matches!(i.kind, LayerType::Group | LayerType::Audio)
                && i.samples.opacity[last] >= 0.05
        })
        .collect();
    for item in &seen {
        if item.samples.opacity[last] >= 0.95
            && !item.source.scene_background
            && matches!(item.kind, LayerType::Rectangle | LayerType::Ellipse)
            && view.covers_frame(item)
            && dark_paint(&fill_colors_at(item, last))
            && seen.iter().all(|o| o.id == item.id || o.z <= item.z)
        {
            return true;
        }
    }
    seen.iter()
        .all(|i| i.source.scene_background && dark_paint(&fill_colors_at(i, last)))
        && dark_paint(&paint_colors(view.background.as_ref()))
}

/// `promo_basics`: promo/ad requires logo and headline by 5s, >=30% hero, and CTA in last 20%.
pub fn promo_basics(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if !matches!(view.video_type, Some(VideoType::Promo | VideoType::Ad)) {
        return Vec::new();
    }
    let mut findings = Vec::new();
    let by = view.duration.min(5.0);
    let by_idx = view.frame_at(by);
    let mut add_part = |part: &str, msg: String, fix_text: &str| {
        let mut f = Finding::new("promo_basics", Severity::Info, msg)
            .with_measured("missing", part)
            .with_fix(FixSpec::hint(fix_text));
        f.part = Some(part.to_string());
        findings.push(f);
    };

    // 1. Logo by 5s
    let logos: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| i.role.as_deref() == Some("logo"))
        .collect();
    if logos.is_empty() {
        add_part(
            "logo by 5 s",
            format!(
                "No layer in \"{}\" is marked role logo, so the brand cannot be checked",
                view.scene_name
            ),
            "Set role logo on the logo or brand name layer.",
        );
    } else if !logos
        .iter()
        .any(|l| (0..=by_idx).any(|i| fully_shown(view, l, i)))
    {
        add_part(
            "logo by 5 s",
            format!(
                "The logo ({}) is not fully shown by {}s",
                ctx.format_item_name(Some(&logos[0].name)),
                sec(by)
            ),
            "Show the logo, or a brand name, within the first 5 seconds.",
        );
    }

    // 2. Message by 5s
    let (_, head_min, _) = view.type_limits();
    let marked_heads: Vec<&ViewItem> = view
        .reading_texts()
        .into_iter()
        .filter(|i| i.role.as_deref() == Some("headline"))
        .collect();
    let heads = if !marked_heads.is_empty() {
        marked_heads
    } else {
        view.reading_texts()
            .into_iter()
            .filter(|i| {
                !matches!(i.role.as_deref(), Some("cta" | "logo" | "caption"))
                    && view.drawn_size(i) >= head_min - 0.5
            })
            .collect()
    };
    if !heads
        .iter()
        .any(|h| (0..=by_idx).any(|i| view.readable_at(h, i)))
    {
        add_part(
            "message by 5 s",
            format!(
                "No headline message is readable by {}s in \"{}\"",
                sec(by),
                view.scene_name
            ),
            "Bring the main message in and hold it still within the first 5 seconds; set role headline on it.",
        );
    }

    // 3. Hero >= 30%
    let marked_hero: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| i.role.as_deref() == Some("hero"))
        .collect();
    let heroes = if !marked_hero.is_empty() {
        marked_hero
    } else {
        view.items
            .iter()
            .filter(|i| {
                !matches!(i.role.as_deref(), Some("decor" | "background"))
                    && !i.is_mask
                    && !i.scene_background
                    && !view.covers_frame(i)
                    && i.kind != LayerType::Group
            })
            .collect()
    };
    let mut best_cov = 0.0_f64;
    for h in heroes {
        for idx in 0..view.times.len() {
            if h.samples.opacity[idx] >= 0.5 {
                best_cov = best_cov.max(view.frame_share(box_at(h, idx)));
            }
        }
    }
    if best_cov < 0.3 {
        add_part(
            "hero >=30%",
            format!(
                "No hero layer covers 30% of the frame at any time (largest: {}%)",
                (best_cov * 100.0).round() as i32
            ),
            "Show the product or hero image large, covering at least 30% of the frame once.",
        );
    }

    // 4. CTA in last 20% (or ends on logo mark or black)
    let tail = view.duration * 0.8;
    let ends_mark = (0..view.times.len()).any(|idx| {
        view.times[idx] >= tail - 1e-6 && logos.iter().any(|logo| fully_shown(view, logo, idx))
    });
    if ends_mark || ends_on_black(view) {
        return findings;
    }
    let ctas: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| i.role.as_deref() == Some("cta"))
        .collect();
    let cta_words = [
        "shop",
        "buy",
        "order",
        "get",
        "try",
        "start",
        "sign up",
        "join",
        "download",
        "learn more",
        "book",
        "visit",
        "subscribe",
        "call",
        "apply",
        "discover",
        "explore",
        "install",
        "watch",
    ];
    let candidates = if !ctas.is_empty() {
        ctas
    } else {
        view.reading_texts()
            .into_iter()
            .filter(|i| {
                let low = i.text.as_deref().unwrap_or("").to_ascii_lowercase();
                cta_words.iter().any(|w| low.contains(w)) || crate::check_view::is_link_text(i)
            })
            .collect()
    };
    if candidates.is_empty() {
        add_part(
            "CTA in last 20%",
            format!(
                "\"{}\" has no call to action (role cta or CTA text)",
                view.scene_name
            ),
            "End with a call to action (role cta), a logo mark in the last 20%, or a dip to black.",
        );
    } else if !candidates.iter().any(|c| {
        (0..view.times.len()).any(|idx| view.times[idx] >= tail - 1e-6 && fully_shown(view, c, idx))
    }) {
        add_part(
            "CTA in last 20%",
            format!(
                "The call to action ({}) is not shown in the last 20% (after {}s)",
                ctx.format_item_name(Some(&candidates[0].name)),
                sec(tail)
            ),
            "Keep the call to action on screen through the end.",
        );
    }
    findings
}

/// `assertions`: verifies `scene.assertions` and `ctx.length` promises.
pub fn assertions(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (pos, a) in view.assertions.iter().enumerate() {
        let note = a
            .note
            .as_deref()
            .map(|n| format!(" ({n})"))
            .unwrap_or_default();
        let Some(item) = view.direct_item_of(&a.target, true) else {
            findings.push(
                Finding::new(
                    "assertions",
                    Severity::Error,
                    format!(
                        "Assertion {} names layer {}, which is not in \"{}\"{note}",
                        pos + 1,
                        a.target,
                        view.scene_name
                    ),
                )
                .with_measured("failed", &a.assertion_type)
                .with_fix(FixSpec::hint(
                    "Fix the scene or remove the stale assertion.",
                )),
            );
            continue;
        };
        match a.assertion_type.as_str() {
            "visible_by" => {
                let limit = a.time.unwrap_or(view.duration);
                let lim_idx = view.frame_at(limit);
                if !(0..=lim_idx).any(|i| fully_shown(view, item, i)) {
                    findings.push(
                        Finding::new(
                            "assertions",
                            Severity::Error,
                            format!(
                                "{} should be fully shown by {}s, but is not{note}",
                                ctx.format_item_name(Some(&item.name)),
                                sec(limit)
                            ),
                        )
                        .with_item(&item.id)
                        .with_time(sec(limit))
                        .with_measured("failed", "visible_by")
                        .with_fix(FixSpec::hint("Show the layer by the promised time.")),
                    );
                }
            }
            "before" => {
                let Some(other_id) = &a.other else { continue };
                let Some(other) = view.direct_item_of(other_id, true) else {
                    findings.push(
                        Finding::new(
                            "assertions",
                            Severity::Error,
                            format!(
                                "Assertion {} names layer {other_id}, which is not in \"{}\"{note}",
                                pos + 1,
                                view.scene_name
                            ),
                        )
                        .with_measured("failed", "before"),
                    );
                    continue;
                };
                let mine = item.samples.opacity.iter().position(|&v| v >= 0.5);
                let theirs = other.samples.opacity.iter().position(|&v| v >= 0.5);
                let failed = match (mine, theirs) {
                    (None, _) => true,
                    (Some(m), Some(t)) => m >= t,
                    (Some(_), None) => false,
                };
                if failed {
                    findings.push(
                        Finding::new(
                            "assertions",
                            Severity::Error,
                            format!(
                                "{} should appear before {}{note}",
                                ctx.format_item_name(Some(&item.name)),
                                ctx.format_item_name(Some(&other.name))
                            ),
                        )
                        .with_item(&item.id)
                        .with_other(&other.id)
                        .with_measured("failed", "before")
                        .with_fix(FixSpec::hint("Bring the first layer on before the second.")),
                    );
                }
            }
            "inside_frame" => {
                if let Some(out_idx) = (0..view.times.len()).find(|&i| {
                    item.samples.opacity[i] > 0.05 && view.inside_share(box_at(item, i)) < 0.999
                }) {
                    findings.push(
                        Finding::new(
                            "assertions",
                            Severity::Error,
                            format!(
                                "{} should stay inside the frame, but leaves it at {}s{note}",
                                ctx.format_item_name(Some(&item.name)),
                                sec(view.times[out_idx])
                            ),
                        )
                        .with_item(&item.id)
                        .with_time(sec(view.times[out_idx]))
                        .with_measured("failed", "inside_frame")
                        .with_fix(FixSpec::hint("Keep the layer inside the frame bounds.")),
                    );
                }
            }
            _ => {}
        }
    }

    if let Some(len) = &ctx.length
        && (len.video - len.seconds).abs() > len.tolerance + 1e-6
    {
        findings.push(
            Finding::new(
                "assertions",
                Severity::Error,
                if len.tolerance > len.seconds * 0.101 {
                    format!(
                        "The video is {} s, but the brief asks for {} to {} s.",
                        sec(len.video),
                        sec(len.seconds - len.tolerance),
                        sec(len.seconds + len.tolerance)
                    )
                } else {
                    format!(
                        "The video is {} s, but the brief asks for {} s (within {} s).",
                        sec(len.video),
                        len.seconds,
                        len.tolerance
                    )
                },
            )
            .with_measured(
                format!("{} s", sec(len.video)),
                format!("{} s (within {} s)", len.seconds, len.tolerance),
            )
            .with_fix(FixSpec::hint(format!(
                "Retime the scene to {} s.",
                len.seconds
            ))),
        );
    }
    findings
}

const REPETITIVE_MOTION_FIX: &str = "Repetitive slow zoom/drift across shots (kino already scales from layer center width/2, height/2 so do not shift x/y when zooming). Hold most shots still, and let what is in the shot move. Move the camera only where the story asks for it, in a way that fits that shot.";

fn is_slow_drift_easing(easing: &EasingSpec) -> bool {
    match easing {
        EasingSpec::Named(raw) => {
            let norm: String = raw
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .map(|c| c.to_ascii_lowercase())
                .collect();
            matches!(
                norm.as_str(),
                "smooth"
                    | "linear"
                    | "none"
                    | "easein"
                    | "easeout"
                    | "accelerate"
                    | "slowdown"
                    | "inout"
                    | "easeinout"
            )
        }
        EasingSpec::CubicBezier(_) => false,
    }
}

fn anim_has_oscillating_behavior(anim: &TimedAnimation) -> bool {
    let Some(b) = anim.behavior.as_ref() else {
        return false;
    };
    b.wiggle.is_some()
        || b.oscillate.is_some()
        || b.randomize.is_some()
        || b.audio.is_some()
        || b.loop_mode.is_some()
}

fn finite_num(map: &BTreeMap<String, Value>, key: &str) -> Option<f64> {
    map.get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
}

fn monotonic_values_delta(vals: &[f64]) -> Option<(f64, f64)> {
    if vals.len() < 2 {
        return None;
    }
    let first = vals[0];
    let last = *vals.last()?;
    let total = last - first;
    if total.abs() <= 1e-6 {
        return None;
    }
    let increasing = total > 0.0;
    for w in vals.windows(2) {
        let step = w[1] - w[0];
        if increasing && step < -1e-6 {
            return None;
        }
        if !increasing && step > 1e-6 {
            return None;
        }
    }
    Some((first, last))
}

fn timed_single_key_delta(anim: &TimedAnimation, key: &str, rest_val: f64) -> Option<f64> {
    if anim_has_oscillating_behavior(anim) {
        return None;
    }
    if let Some(kfs) = anim.keys.as_ref()
        && kfs.len() >= 2
    {
        let vals: Vec<f64> = kfs
            .iter()
            .filter_map(|kf| finite_num(&kf.value, key))
            .collect();
        if vals.len() >= 2 {
            let (first, last) = monotonic_values_delta(&vals)?;
            return Some(last - first);
        }
    }
    let from_v = finite_num(&anim.from, key);
    let to_v = finite_num(&anim.to, key);
    if from_v.is_none() && to_v.is_none() {
        return None;
    }
    let start_v = from_v.unwrap_or(rest_val);
    let end_v = to_v.unwrap_or(rest_val);
    let delta = end_v - start_v;
    if delta.abs() <= 1e-6 {
        None
    } else {
        Some(delta)
    }
}

fn timed_scale_delta(anim: &TimedAnimation, layer: &Layer) -> Option<f64> {
    let rest_scale = if layer.scale_x.is_finite() && layer.scale_x > 0.0 {
        layer.scale_x
    } else {
        1.0
    };
    if let Some(d) = timed_single_key_delta(anim, "scale", rest_scale) {
        return Some(d);
    }
    let dx = timed_single_key_delta(anim, "scaleX", rest_scale);
    let rest_y = if layer.scale_y.is_finite() && layer.scale_y > 0.0 {
        layer.scale_y
    } else {
        1.0
    };
    let dy = timed_single_key_delta(anim, "scaleY", rest_y);
    match (dx, dy) {
        (Some(a), Some(b)) if a.signum() == b.signum() => Some((a + b) * 0.5),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        _ => None,
    }
}

fn layer_has_3d_tilt(view: &CheckView, item: &ViewItem, layer: &Layer) -> bool {
    const TILT_KEYS: &[&str] = &["tiltX", "tiltY", "rotateX", "rotateY"];

    let check_layer = |l: &Layer| -> bool {
        if l.rotate_x.unwrap_or(0.0).abs() > 0.5 || l.rotate_y.unwrap_or(0.0).abs() > 0.5 {
            return true;
        }
        for key in ["tiltX", "tiltY"] {
            if l.extra
                .get(key)
                .and_then(Value::as_f64)
                .is_some_and(|v| v.is_finite() && v.abs() > 0.5)
            {
                return true;
            }
        }
        let flat = animation_tree_entries(&l.animations, true, false).unwrap_or_default();
        for entry in flat {
            match &entry.animation {
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                    for key in TILT_KEYS {
                        if finite_num(&t.from, key).is_some_and(|v| v.abs() > 0.5)
                            || finite_num(&t.to, key).is_some_and(|v| v.abs() > 0.5)
                        {
                            return true;
                        }
                        if let Some(kfs) = t.keys.as_ref()
                            && kfs
                                .iter()
                                .any(|kf| finite_num(&kf.value, key).is_some_and(|v| v.abs() > 0.5))
                        {
                            return true;
                        }
                    }
                }
                Animation::Effect(e) if e.effect == "3d-orbit" => return true,
                _ => {}
            }
        }
        false
    };

    if check_layer(layer) {
        return true;
    }
    if view
        .effects
        .iter()
        .any(|e| e.item_id == item.id && e.effect == "3d-orbit")
    {
        return true;
    }
    for ancestor in view.chain_of(item).into_iter().skip(1) {
        if let Some(al) = view.layer_of(&ancestor.id)
            && check_layer(al)
        {
            return true;
        }
    }
    false
}

struct MediaShotMotion<'a> {
    item: &'a ViewItem,
    start: f64,
    end: f64,
    is_slow_zoom_drift: bool,
    zoom_x_drift_sign: Option<i8>,
}

fn spans_overlap_ratio(a_start: f64, a_end: f64, b_start: f64, b_end: f64) -> f64 {
    let overlap = (a_end.min(b_end) - a_start.max(b_start)).max(0.0);
    let shorter = (a_end - a_start).min(b_end - b_start).max(1e-6);
    overlap / shorter
}

fn analyze_media_shot<'a>(
    view: &'a CheckView,
    item: &'a ViewItem,
    start: f64,
    end: f64,
) -> MediaShotMotion<'a> {
    let Some(layer) = view.layer_of(&item.id) else {
        return MediaShotMotion {
            item,
            start,
            end,
            is_slow_zoom_drift: false,
            zoom_x_drift_sign: None,
        };
    };

    let has_tilt = layer_has_3d_tilt(view, item, layer);
    let flat = animation_tree_entries(&layer.animations, true, false).unwrap_or_default();

    let mut is_slow_zoom_drift = false;
    let mut scale_up_spans: Vec<(f64, f64)> = Vec::new();
    let mut x_drift_spans: Vec<(f64, f64, i8)> = Vec::new();

    for entry in &flat {
        let (Animation::Custom(t) | Animation::In(t) | Animation::Out(t)) = &entry.animation else {
            continue;
        };
        if !t.duration.is_finite() || t.duration < 0.45 {
            continue;
        }
        let anim_start = if t.start.is_finite() { t.start } else { 0.0 };
        let anim_end = anim_start + t.duration;

        if let Some(ds) = timed_scale_delta(t, layer) {
            if t.duration >= 0.65
                && !has_tilt
                && (0.025..=0.35).contains(&ds.abs())
                && is_slow_drift_easing(&t.easing)
            {
                is_slow_zoom_drift = true;
            }
            if ds >= 0.03 {
                scale_up_spans.push((anim_start, anim_end));
            }
        }

        if let Some(dx) = timed_single_key_delta(t, "x", layer.x)
            && dx.abs() >= 18.0
        {
            let sign = if dx > 0.0 { 1 } else { -1 };
            x_drift_spans.push((anim_start, anim_end, sign));
        }
    }

    let mut zoom_x_drift_sign = None;
    'outer: for &(ss, se) in &scale_up_spans {
        for &(xs, xe, sign) in &x_drift_spans {
            if spans_overlap_ratio(ss, se, xs, xe) >= 0.5 {
                zoom_x_drift_sign = Some(sign);
                break 'outer;
            }
        }
    }

    MediaShotMotion {
        item,
        start,
        end,
        is_slow_zoom_drift,
        zoom_x_drift_sign,
    }
}

/// `repetitive_motion`: blocks robotic Ken-Burns zoom-drift spam and the center-pivot
/// diagonal x-drift bug across visual media shots.
pub fn repetitive_motion(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let min_w = view.width * 0.40;
    let min_h = view.height * 0.40;

    let mut shots: Vec<MediaShotMotion<'_>> = Vec::new();
    for item in &view.items {
        if !matches!(item.kind, LayerType::Video | LayerType::Image)
            || item.is_mask
            || view.is_helper_layer(item)
            || item.scene_background
            || matches!(item.role.as_deref(), Some("background" | "decor"))
            || item.blend_mode != "normal"
        {
            continue;
        }
        let mut first_vis: Option<usize> = None;
        let mut last_vis: usize = 0;
        let mut max_w = 0.0_f64;
        let mut max_h = 0.0_f64;
        for i in 0..view.times.len() {
            if item.samples.opacity[i] > 0.4 {
                if first_vis.is_none() {
                    first_vis = Some(i);
                }
                last_vis = i;
                let b = box_at(item, i);
                max_w = max_w.max(b.width());
                max_h = max_h.max(b.height());
            }
        }
        let Some(first_idx) = first_vis else {
            continue;
        };
        if max_w < min_w || max_h < min_h {
            continue;
        }
        shots.push(analyze_media_shot(
            view,
            item,
            view.times[first_idx],
            view.times[last_vis],
        ));
    }

    if shots.len() < 3 {
        return Vec::new();
    }
    shots.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.item.z.cmp(&b.item.z)));

    // Pattern A: Ken-Burns slow zoom-drift spam (>= 4 consecutive, or >= 5 total with >= 65% drift).
    let mut best_run_start = 0usize;
    let mut best_run_len = 0usize;
    let mut cur_run_start = 0usize;
    let mut cur_run_len = 0usize;
    let mut total_drifts = 0usize;

    for (idx, shot) in shots.iter().enumerate() {
        if shot.is_slow_zoom_drift {
            total_drifts += 1;
            if cur_run_len == 0 {
                cur_run_start = idx;
            }
            cur_run_len += 1;
            if cur_run_len > best_run_len {
                best_run_start = cur_run_start;
                best_run_len = cur_run_len;
            }
        } else {
            cur_run_len = 0;
        }
    }
    let drift_share = total_drifts as f64 / shots.len() as f64;
    let pattern_a = best_run_len >= 4 || (shots.len() >= 5 && drift_share >= 0.65);

    // Pattern B: Center-pivot diagonal drift bug (>= 3 shots zooming upward while shifting x same sign).
    let neg_x: Vec<&MediaShotMotion<'_>> = shots
        .iter()
        .filter(|s| s.zoom_x_drift_sign == Some(-1))
        .collect();
    let pos_x: Vec<&MediaShotMotion<'_>> = shots
        .iter()
        .filter(|s| s.zoom_x_drift_sign == Some(1))
        .collect();
    let (pattern_b_shots, drift_dir) = if neg_x.len() >= pos_x.len() {
        (neg_x, "left")
    } else {
        (pos_x, "right")
    };
    let pattern_b = pattern_b_shots.len() >= 3;

    if !pattern_a && !pattern_b {
        return Vec::new();
    }

    let mut offenders: Vec<&MediaShotMotion<'_>> = Vec::new();
    if pattern_a {
        if best_run_len >= 4 {
            for s in &shots[best_run_start..best_run_start + best_run_len] {
                offenders.push(s);
            }
        } else {
            for s in shots.iter().filter(|s| s.is_slow_zoom_drift) {
                offenders.push(s);
            }
        }
    }
    if pattern_b {
        for s in &pattern_b_shots {
            if !offenders.iter().any(|o| o.item.id == s.item.id) {
                offenders.push(s);
            }
        }
    }

    let item_ids: Vec<String> = offenders.iter().map(|s| s.item.id.clone()).collect();
    let first_start = offenders
        .iter()
        .map(|s| s.start)
        .fold(f64::INFINITY, f64::min);
    let last_end = offenders.iter().map(|s| s.end).fold(0.0_f64, f64::max);

    let (message, measured, required) = match (pattern_a, pattern_b) {
        (true, true) => (
            format!(
                "Repetitive slow Ken-Burns zoom-drift ({} of {} shots, {} consecutive) with {} shots shifting x {} while scaling up in \"{}\".",
                total_drifts,
                shots.len(),
                best_run_len,
                pattern_b_shots.len(),
                drift_dir,
                view.scene_name
            ),
            format!(
                "{}/{} slow zoom drifts ({} consecutive), {} same-sign x-drifts while zooming",
                total_drifts,
                shots.len(),
                best_run_len,
                pattern_b_shots.len()
            ),
            "< 4 consecutive slow zoom drifts, < 65% overall, and < 3 shots shifting x while zooming",
        ),
        (true, false) => (
            format!(
                "Repetitive slow Ken-Burns zoom-drift across {} of {} shots ({} consecutive, {:.0}%) in \"{}\".",
                total_drifts,
                shots.len(),
                best_run_len,
                drift_share * 100.0,
                view.scene_name
            ),
            format!(
                "{}/{} slow zoom drifts ({} consecutive, {:.0}%)",
                total_drifts,
                shots.len(),
                best_run_len,
                drift_share * 100.0
            ),
            "< 4 consecutive slow zoom drifts and < 65% of 5+ shots",
        ),
        (false, true) => (
            format!(
                "{} shots animate scale upward while shifting x {} in \"{}\" (kino already scales from layer center width/2, height/2).",
                pattern_b_shots.len(),
                drift_dir,
                view.scene_name
            ),
            format!(
                "{} shots shifting x {} while scaling up",
                pattern_b_shots.len(),
                drift_dir
            ),
            "< 3 shots shifting x in the same direction while scaling up",
        ),
        (false, false) => unreachable!(),
    };

    let mut finding = Finding::new("repetitive_motion", Severity::Error, message)
        .with_items(item_ids.clone())
        .with_span(sec(first_start), sec(last_end))
        .with_measured(measured, required)
        .with_fix(FixSpec::hint(REPETITIVE_MOTION_FIX));
    if let Some(first_id) = item_ids.first() {
        finding = finding.with_item(first_id.clone());
    }
    vec![finding]
}
