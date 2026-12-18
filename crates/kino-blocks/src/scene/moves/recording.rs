//! screen-recording: the edit a screen recording kino made gets from its own pointer and click
//! data (layer.recording), all as ordinary layers and animations:
//!   - zooms: the clip pushes in (2x by default) from just before each click (or mark) and
//!     follows the pointer while zoomed, then pulls back; one spring (stiffness 125, damping 12,
//!     mass 1.5, no overshoot) turned into a bezier, so every move is the same feel; timed in
//!     scene seconds, shortened (not dropped) when a sped-up clip leaves less time;
//!   - the pointer: kino's own vector pointer (arrow, hand, I-beam) rides the spring-smoothed
//!     path (a pin), lands on every click on time, grows with the zoom, squishes while pressed
//!     and hides while the person or agent types;
//!   - clicks: a soft ring opens where each click lands;
//!   - typing: runs of typing can play faster (speed), the clip's other moments stay real time.
//!
//! The recording plays without its own pointer (kino-recorder leaves it out), so this pointer is
//! the only one. Nothing here is guessed: every time and place comes from the recorded events.
//! The pointer and rings show only while the clip itself does (its Play and its own Hide/Show).

use super::cursor::{UNITS, cursor_path, shape_named};
use super::fields::Input;
use super::kit::{ARRIVE, Curve, FADE, SETTLE, hide, motion, show, span};
use super::runner::{Behavior, Ctx, Finish, Part, Place, refuse};
use crate::BlocksError;
use crate::scene::values::{Fields, Object, create_layer, round, round_to, whole};
use kino_anim::{
    EvalContext, MAX_PIN_SAMPLES, MediaClock, effective_media_duration, evaluate_layer,
    file_seconds_played, hidden_ranges, media_scene_time,
};
use kino_schema::{Animation, Layer, LayerRecording, LayerType};
use serde_json::{Value, json};
use std::sync::OnceLock;

// ---- the recording's own data (engine/recording.js) --------------------------------------

const STIFFNESS: f64 = 125.0;
const DAMPING: f64 = 12.0;
const MASS: f64 = 1.5;
const MAX_CURSOR_SAMPLES: usize = 3600;
// A thinned path stays this close (points) to every sample it drops.
const THIN_TOLERANCE: f64 = 0.75;

fn point(value: f64) -> f64 {
    round_to(value, 1)
}

/// Whether recording point (x, y) is inside the recorded picture (a window or area recording's
/// pointer can leave it).
fn in_picture(rec: &LayerRecording, x: f64, y: f64) -> bool {
    x >= 0.0 && y >= 0.0 && x <= rec.frame[0] && y <= rec.frame[1]
}

// Distance from p to the straight line between a and b at p's time.
fn off_line(a: [f64; 3], b: [f64; 3], p: [f64; 3]) -> f64 {
    let span = b[0] - a[0];
    let share = if span > 0.0 {
        (p[0] - a[0]) / span
    } else {
        0.0
    };
    (a[1] + (b[1] - a[1]) * share - p[1]).hypot(a[2] + (b[2] - a[2]) * share - p[2])
}

/// Drops samples the straight line between their kept neighbors already passes within the
/// tolerance of.
fn thin_path(samples: &[[f64; 3]]) -> Vec<[f64; 3]> {
    if samples.len() < 3 {
        return samples.to_vec();
    }
    let mut kept = vec![samples[0]];
    let mut anchor = 0;
    let mut end = 2;
    while end < samples.len() {
        let fits = (anchor + 1..end)
            .all(|index| off_line(samples[anchor], samples[end], samples[index]) <= THIN_TOLERANCE);
        // Long straight runs are checked in pieces, so thinning stays fast.
        if fits && end - anchor < 240 {
            end += 1;
            continue;
        }
        anchor = end - 1;
        kept.push(samples[anchor]);
        end = anchor + 2;
    }
    kept.push(samples[samples.len() - 1]);
    kept
}

// At most `most` items, evenly picked (the first and last kept).
fn evenly<T: Clone>(items: Vec<T>, most: usize) -> Vec<T> {
    if items.len() <= most {
        return items;
    }
    let last = (items.len() - 1) as f64;
    (0..most)
        .map(|index| items[whole(index as f64 * last / (most - 1) as f64) as usize].clone())
        .collect()
}

/// The recorded pointer position at `t` (straight between samples, held past the ends).
fn position_at(moves: &[(f64, f64, f64, usize)], frame: [f64; 2], t: f64) -> [f64; 2] {
    let Some(first) = moves.first() else {
        return [frame[0] / 2.0, frame[1] / 2.0];
    };
    if t <= first.0 {
        return [first.1, first.2];
    }
    let last = moves[moves.len() - 1];
    if t >= last.0 {
        return [last.1, last.2];
    }
    let (mut low, mut high) = (0, moves.len() - 1);
    while high - low > 1 {
        let middle = (low + high) >> 1;
        if moves[middle].0 <= t {
            low = middle;
        } else {
            high = middle;
        }
    }
    let (a, b) = (moves[low], moves[high]);
    let share = if b.0 > a.0 {
        (t - a.0) / (b.0 - a.0)
    } else {
        0.0
    };
    [a.1 + (b.1 - a.1) * share, a.2 + (b.2 - a.2) * share]
}

#[derive(Clone, Copy)]
struct Focus {
    t: f64,
    x: f64,
    y: f64,
}

// The points the camera follows inside [start, end]: the pointer (kept when 10 points from the
// last kept one) and every click; from the first caret on, the caret's center instead.
fn focus_points(rec: &LayerRecording, start: f64, end: f64) -> Vec<Focus> {
    let inside = |t: f64| t >= start && t <= end;
    let caret_from = rec
        .carets
        .iter()
        .find(|caret| inside(caret[0]))
        .map_or(f64::INFINITY, |caret| caret[0]);
    let mut points = Vec::new();
    // At a click, its own place (the pointer sample may come a frame later).
    let before = match rec.clicks.iter().find(|click| click.0 == start) {
        Some(click) => [click.1, click.2],
        None => position_at(&rec.moves, rec.frame, start),
    };
    points.push(Focus {
        t: start,
        x: before[0],
        y: before[1],
    });
    let mut kept = before;
    for &(t, x, y, _) in &rec.moves {
        if !inside(t) || t >= caret_from {
            continue;
        }
        if (x - kept[0]).hypot(y - kept[1]) < 10.0 {
            continue;
        }
        kept = [x, y];
        points.push(Focus { t, x, y });
    }
    for &(t, x, y, ..) in &rec.clicks {
        if inside(t) && t < caret_from {
            points.push(Focus { t, x, y });
        }
    }
    for &[t, x, y, width, height] in &rec.carets {
        if inside(t) {
            points.push(Focus {
                t,
                x: x + width / 2.0,
                y: y + height / 2.0,
            });
        }
    }
    points.sort_by(|a, b| a.t.total_cmp(&b.t));
    points
}

struct Group {
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
    points: Vec<Focus>,
}

// Greedy groups whose box fits `limit` (half the zoomed view); each gets its dwell-weighted center.
fn group_centers(points: &[Focus], limit: [f64; 2], end: f64) -> Vec<Focus> {
    let mut groups: Vec<Group> = Vec::new();
    for &entry in points {
        if let Some(group) = groups.last_mut() {
            let (left, right) = (group.left.min(entry.x), group.right.max(entry.x));
            let (top, bottom) = (group.top.min(entry.y), group.bottom.max(entry.y));
            if right - left <= limit[0] && bottom - top <= limit[1] {
                (group.left, group.right, group.top, group.bottom) = (left, right, top, bottom);
                group.points.push(entry);
                continue;
            }
        }
        groups.push(Group {
            left: entry.x,
            right: entry.x,
            top: entry.y,
            bottom: entry.y,
            points: vec![entry],
        });
    }
    groups
        .iter()
        .enumerate()
        .map(|(index, found)| {
            let until = groups.get(index + 1).map_or(end, |next| next.points[0].t);
            let (mut weight, mut x, mut y) = (0.0, 0.0, 0.0);
            for (at, entry) in found.points.iter().enumerate() {
                let next = found.points.get(at + 1).map_or(until, |next| next.t);
                let dwell = (next - entry.t).max(0.001);
                weight += dwell;
                x += entry.x * dwell;
                y += entry.y * dwell;
            }
            Focus {
                t: found.points[0].t,
                x: x / weight,
                y: y / weight,
            }
        })
        .collect()
}

/// `center` moved so a view of `view` points around it stays inside the frame.
fn clamp_focus(center: Focus, view: [f64; 2], frame: [f64; 2]) -> [f64; 2] {
    let keep = |value: f64, half: f64, side: f64| {
        if half * 2.0 >= side {
            side / 2.0
        } else {
            (side - half).min(half.max(value))
        }
    };
    [
        keep(center.x, view[0] / 2.0, frame[0]),
        keep(center.y, view[1] / 2.0, frame[1]),
    ]
}

struct Zoom {
    end: f64,
    anchor: f64,
    focus: Vec<Focus>,
    held: bool,
}

/// Zoom ranges made from the clicks (and from marks with no click within 1 s), as
/// engine/recording.js autoZooms makes them, for the file seconds [from, to] a clip shows.
fn auto_zooms(rec: &LayerRecording, level: f64, hold: f64, from: f64, to: f64) -> Vec<Zoom> {
    let (lead, merge_gap, edge, end_gap) = (0.3, 2.5, 1.0, 0.8);
    // Clicks outside a window or area recording are not in the picture: no zoom.
    let mut anchors: Vec<f64> = rec
        .clicks
        .iter()
        .filter(|click| in_picture(rec, click.1, click.2))
        .map(|click| click.0)
        .collect();
    for &(t, _) in &rec.marks {
        if !rec.clicks.iter().any(|click| (click.0 - t).abs() <= 1.0) {
            anchors.push(t);
        }
    }
    let first = from.max(0.0);
    let last = rec.duration.min(to);
    // A clip cut short of the recording's end shows its last moments zoomed: a zoom that reaches
    // the cut stays in ("held", no zoom-out).
    let cut = to < rec.duration - 1e-6;
    let mut ranges: Vec<[f64; 3]> = anchors
        .into_iter()
        .filter(|t| *t >= first && *t < last - edge)
        .map(|t| {
            let end = (t + hold).min(if cut { last } else { last - end_gap });
            [first.max(t - lead), t, end]
        })
        .filter(|range| range[2] > range[0])
        .collect();
    ranges.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut merged: Vec<[f64; 3]> = Vec::new();
    for range in ranges {
        match merged.last_mut() {
            Some(previous) if previous[2] + merge_gap >= range[0] => {
                previous[2] = previous[2].max(range[2]);
            }
            _ => merged.push(range),
        }
    }
    let view = [rec.frame[0] / level, rec.frame[1] / level];
    let limit = [view[0] / 2.0, view[1] / 2.0];
    merged
        .into_iter()
        .map(|[start, anchor, end]| {
            // The zoom aims at the first click, not where the pointer was `lead` before it.
            let centers = group_centers(&focus_points(rec, anchor, end), limit, end);
            let mut focus: Vec<Focus> = Vec::new();
            for (index, center) in centers.into_iter().enumerate() {
                let at = clamp_focus(center, view, rec.frame);
                let t = round(if index == 0 { start } else { center.t });
                let entry = Focus {
                    t,
                    x: point(at[0]),
                    y: point(at[1]),
                };
                if focus.last().is_some_and(|previous| {
                    (previous.x - entry.x).hypot(previous.y - entry.y) < 1.0
                }) {
                    continue;
                }
                focus.push(entry);
            }
            Zoom {
                end: round(end),
                anchor: round(anchor),
                focus,
                held: cut && end >= last - 1e-6,
            }
        })
        .collect()
}

// One 1 ms step of a spring pulling x toward target. Clamped: when it would overshoot, the
// damping rises to critical, so it never passes the target.
fn spring_step(state: &mut [f64; 2], target: f64, dt: f64) {
    let dx = state[0] - target;
    let mut c = DAMPING;
    if state[1] * dx < 0.0 && state[1].abs() > dx.abs() * (STIFFNESS / MASS).sqrt() {
        c = DAMPING.max(2.0 * (STIFFNESS * MASS).sqrt());
    }
    state[1] += ((-dx * STIFFNESS - state[1] * c) / MASS) * dt;
    state[0] += state[1] * dt;
}

// The clamped spring's step response from 0 to 1 at 1 ms steps, until it is within SETTLED of
// the target and nearly still.
fn step_response() -> Vec<f64> {
    const SETTLED: f64 = 0.005;
    let mut state = [0.0, 0.0];
    let mut values = vec![0.0];
    for _ in 0..20_000 {
        spring_step(&mut state, 1.0, 0.001);
        values.push(state[0]);
        if (1.0 - state[0]).abs() < SETTLED && state[1].abs() < SETTLED * 10.0 {
            break;
        }
    }
    values
}

/// Seconds the clamped spring takes to settle on its target.
fn spring_seconds() -> f64 {
    static SECONDS: OnceLock<f64> = OnceLock::new();
    *SECONDS.get_or_init(|| (step_response().len() - 1) as f64 / 1000.0)
}

// y of the cubic bezier (0,0) p1 p2 (1,1) at x.
fn bezier_at(curve: [f64; 4], x: f64) -> f64 {
    let along = |a: f64, b: f64, s: f64| {
        3.0 * a * s * (1.0 - s).powi(2) + 3.0 * b * s.powi(2) * (1.0 - s) + s.powi(3)
    };
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..40 {
        let middle = (low + high) / 2.0;
        if along(curve[0], curve[2], middle) < x {
            low = middle;
        } else {
            high = middle;
        }
    }
    along(curve[1], curve[3], (low + high) / 2.0)
}

/// The cubic bezier that best fits the clamped spring's step response over its settle time, so
/// a kino animation of that length eases like the spring.
fn spring_ease() -> [f64; 4] {
    static EASE: OnceLock<[f64; 4]> = OnceLock::new();
    *EASE.get_or_init(|| {
        let values = step_response();
        let last = values.len() - 1;
        let samples: Vec<[f64; 2]> = (0..=40)
            .map(|index| {
                let x = index as f64 / 40.0;
                [
                    x,
                    (values[whole(x * last as f64) as usize] / values[last]).min(1.0),
                ]
            })
            .collect();
        let error = |curve: [f64; 4]| {
            samples
                .iter()
                .fold(0.0, |sum, [x, y]| sum + (bezier_at(curve, *x) - y).powi(2))
        };
        let mut best = [0.2, 0.6, 0.3, 1.0];
        let mut score = error(best);
        let mut size = 0.2;
        while size > 0.0005 {
            let mut improved = true;
            while improved {
                improved = false;
                for index in 0..4 {
                    for sign in [-1.0, 1.0] {
                        let mut curve = best;
                        curve[index] = (curve[index] + sign * size).clamp(0.0, 1.0);
                        let next = error(curve);
                        if next < score - 1e-12 {
                            best = curve;
                            score = next;
                            improved = true;
                        }
                    }
                }
            }
            size /= 2.0;
        }
        best.map(round)
    })
}

// The raw path with shakes taken out: a wobble that goes under 6 points away and comes back
// within 1 point in 0.5 s, with no click inside, stays where it started.
fn steady_path(rec: &LayerRecording) -> Vec<(f64, f64, f64, usize)> {
    let mut path = rec.moves.clone();
    let mut index = 0;
    while index < path.len() {
        let from = path[index];
        let mut back: Option<usize> = None;
        let mut wobbled = false;
        let mut next = index + 1;
        while next < path.len() && path[next].0 - from.0 <= 0.5 {
            let away = (path[next].1 - from.1).hypot(path[next].2 - from.2);
            if away > 6.0 {
                break;
            }
            if away > 1.0 {
                wobbled = true;
            } else if wobbled {
                back = Some(next);
            }
            next += 1;
        }
        let Some(back) = back else {
            index += 1;
            continue;
        };
        if rec
            .clicks
            .iter()
            .any(|click| click.0 > from.0 && click.0 < path[back].0)
        {
            index += 1;
            continue;
        }
        for entry in &mut path[index + 1..back] {
            entry.1 = from.1;
            entry.2 = from.2;
        }
        index = back;
    }
    path
}

fn simulate_cursor(
    rec: &LayerRecording,
    path: &[(f64, f64, f64, usize)],
    step: f64,
) -> Vec<[f64; 3]> {
    let mut clicks: Vec<[f64; 3]> = rec
        .clicks
        .iter()
        .map(|click| [click.0, click.1, click.2])
        .collect();
    clicks.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let end = rec.duration.max(path.last().map_or(0.0, |last| last.0));
    let [start_x, start_y] = position_at(path, rec.frame, 0.0);
    let (mut sx, mut sy) = ([start_x, 0.0], [start_y, 0.0]);
    let mut out = vec![[0.0, start_x, start_y]];
    let dt = 0.001;
    let mut next_out = step;
    let mut click_index = 0;
    let mut reset_at: f64 = 0.0;
    let total = whole(end / dt) as i64;
    for index in 1..=total {
        let t = index as f64 * dt;
        let [tx, ty] = position_at(path, rec.frame, t);
        spring_step(&mut sx, tx, dt);
        spring_step(&mut sy, ty, dt);
        // At a click the drawn cursor must be on the click: a smooth offset grows over the 0.3 s
        // before, and the spring goes on from the click.
        while click_index < clicks.len() && clicks[click_index][0] <= t + 1e-9 {
            let [ct, cx, cy] = clicks[click_index];
            click_index += 1;
            let error = [cx - sx[0], cy - sy[0]];
            if error[0].hypot(error[1]) > 2.0 {
                let from = reset_at.max(ct - 0.3);
                for sample in out.iter_mut().rev() {
                    if sample[0] < from {
                        break;
                    }
                    let share = (sample[0] - from) / (ct - from).max(1e-6);
                    let weight = share * share * (3.0 - 2.0 * share);
                    sample[1] += error[0] * weight;
                    sample[2] += error[1] * weight;
                }
            }
            sx[0] = cx;
            sy[0] = cy;
            reset_at = ct;
            out.push([ct, cx, cy]);
        }
        if t + 1e-9 >= next_out {
            if t > out[out.len() - 1][0] + 1e-9 {
                out.push([t, sx[0], sy[0]]);
            }
            next_out += step;
        }
    }
    out
}

/// The cursor kino draws: the recorded path without shakes, followed by a clamped spring, on
/// every click at the click's time, thinned, at most 3600 samples.
fn smooth_cursor(rec: &LayerRecording) -> Vec<[f64; 3]> {
    if rec.moves.is_empty() {
        return Vec::new();
    }
    let path = steady_path(rec);
    let tidy = |samples: Vec<[f64; 3]>| -> Vec<[f64; 3]> {
        samples
            .into_iter()
            .map(|[t, x, y]| [round(t), point(x), point(y)])
            .collect()
    };
    let mut size = 1.0 / 60.0;
    for _ in 0..8 {
        let thin = thin_path(&simulate_cursor(rec, &path, size));
        if thin.len() <= MAX_CURSOR_SAMPLES {
            return tidy(thin);
        }
        size *= 2.0;
    }
    tidy(evenly(
        thin_path(&simulate_cursor(rec, &path, size)),
        MAX_CURSOR_SAMPLES,
    ))
}

/// Runs of typing (keys that are not shortcuts, at most 0.6 s apart) lasting 1.5 s or more at
/// two keys a second or faster: [start, end].
fn typing_runs(rec: &LayerRecording) -> Vec<[f64; 2]> {
    let mut times: Vec<f64> = rec
        .keys
        .iter()
        .filter(|key| key.2 == 0)
        .map(|key| key.0)
        .collect();
    times.sort_by(f64::total_cmp);
    let mut runs: Vec<(f64, f64, usize)> = Vec::new();
    for t in times {
        if let Some(run) = runs.last_mut()
            && t - run.1 <= 0.6
        {
            run.1 = t;
            run.2 += 1;
            continue;
        }
        runs.push((t, t, 1));
    }
    runs.into_iter()
        .filter(|(start, end, keys)| end - start >= 1.5 && *keys as f64 / (end - start) >= 2.0)
        .map(|(start, end, _)| [round(start), round(end)])
        .collect()
}

struct Hidden {
    start: f64,
    end: f64,
    outside: bool,
}

/// When the cursor hides for typing (from the first of 3 keys typed within 1.8 s until the
/// pointer next moves over 4 points, or clicks) and while it is outside the picture.
fn cursor_hidden(rec: &LayerRecording) -> Vec<Hidden> {
    let mut keys: Vec<f64> = rec
        .keys
        .iter()
        .filter(|key| key.2 == 0)
        .map(|key| key.0)
        .collect();
    keys.sort_by(f64::total_cmp);
    let mut ranges = Vec::new();
    let mut index = 0;
    while index + 2 < keys.len() {
        if keys[index + 2] - keys[index] > 1.8 {
            index += 1;
            continue;
        }
        let start = keys[index];
        let third = keys[index + 2];
        let [hx, hy] = position_at(&rec.moves, rec.frame, third);
        let moved = rec
            .moves
            .iter()
            .find(|(t, x, y, _)| *t > third && (x - hx).hypot(y - hy) > 4.0)
            .map_or(f64::INFINITY, |found| found.0);
        let clicked = rec
            .clicks
            .iter()
            .find(|click| click.0 > third)
            .map_or(f64::INFINITY, |found| found.0);
        let end = moved.min(clicked).min(rec.duration);
        ranges.push(Hidden {
            start: round(start),
            end: round(end),
            outside: false,
        });
        while index < keys.len() && keys[index] <= end {
            index += 1;
        }
    }
    // A window or area recording: the pointer also hides while it is outside the picture.
    let outside = |entry: &(f64, f64, f64, usize)| !in_picture(rec, entry.1, entry.2);
    for (at, entry) in rec.moves.iter().enumerate() {
        if !outside(entry) || (at > 0 && outside(&rec.moves[at - 1])) {
            continue;
        }
        let back = rec.moves[at + 1..]
            .iter()
            .find(|next| !outside(next))
            .map_or(rec.duration, |next| next.0);
        ranges.push(Hidden {
            start: round(entry.0),
            end: round(back),
            outside: true,
        });
    }
    ranges.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut joined: Vec<Hidden> = Vec::new();
    for range in ranges {
        match joined.last_mut() {
            Some(last) if range.start <= last.end => {
                last.end = last.end.max(range.end);
                last.outside = last.outside || range.outside;
            }
            _ => joined.push(range),
        }
    }
    joined
}

// ---- the move ------------------------------------------------------------------------------

// Scene seconds a full-length camera move starts before its click (the spring is 88% there at
// the click); a shortened spring starts the same share of itself before.
const LEAD: f64 = 0.3;
// The shortest spring a zoom is shortened to when its scene time is short (a sped-up clip).
const MIN_SPRING: f64 = 0.2;
// The standard macOS pointer is about this many points tall.
const POINTER_POINTS: f64 = 23.0;
const PRESSED: f64 = 0.9;
const RING_START: f64 = 0.35;
const RING_SECONDS: f64 = 0.45;
const RING_OPACITY: f64 = 0.55;
const MAX_SWITCHES: usize = 400;

/// Recorded pointer shapes kino draws, and what the others draw as.
fn shape_for(recorded: &str) -> &'static str {
    match recorded {
        "pointer" => "hand",
        "text" => "text",
        "grab" | "grabbing" => "grab",
        _ => "arrow",
    }
}

// The recorded pointer's shape over time: [(t, shape)] with kino's shape names.
fn shape_timeline(rec: &LayerRecording) -> Vec<(f64, &'static str)> {
    let mut entries: Vec<(f64, &'static str)> = Vec::new();
    for &(t, _, _, index) in &rec.moves {
        let shape = rec
            .shapes
            .get(index)
            .map_or("arrow", |name| shape_for(name));
        if entries.last().is_some_and(|last| last.1 == shape) {
            continue;
        }
        entries.push((t, shape));
    }
    if entries.is_empty() {
        vec![(0.0, "arrow")]
    } else {
        entries
    }
}

fn path_at(path: &[[f64; 3]], t: f64) -> [f64; 2] {
    if t <= path[0][0] {
        return [path[0][1], path[0][2]];
    }
    for index in 1..path.len() {
        if path[index][0] >= t {
            let (a, b) = (path[index - 1], path[index]);
            let share = if b[0] > a[0] {
                (t - a[0]) / (b[0] - a[0])
            } else {
                0.0
            };
            return [a[1] + (b[1] - a[1]) * share, a[2] + (b[2] - a[2]) * share];
        }
    }
    let last = path[path.len() - 1];
    [last[1], last[2]]
}

/// The recording second shown at a scene time: a table of the clip's clock every 20 ms, read
/// straight between entries. None outside the clip.
fn recording_clock(
    duration: f64,
    scene_at: &dyn Fn(f64) -> Option<f64>,
) -> impl Fn(f64) -> Option<f64> {
    let mut table: Vec<[f64; 2]> = Vec::new();
    let mut t = 0.0;
    while t <= duration + 1e-9 {
        if let Some(at) = scene_at(t)
            && table.last().is_none_or(|last| at > last[0])
        {
            table.push([at, t]);
        }
        t += 0.02;
    }
    move |time: f64| {
        let (first, last) = (table.first()?, table.last()?);
        if time < first[0] || time > last[0] {
            return None;
        }
        let (mut low, mut high) = (0, table.len() - 1);
        while high - low > 1 {
            let middle = (low + high) >> 1;
            if table[middle][0] <= time {
                low = middle;
            } else {
                high = middle;
            }
        }
        let (a, b) = (table[low], table[high]);
        Some(if b[0] > a[0] {
            a[1] + (time - a[0]) / (b[0] - a[0]) * (b[1] - a[1])
        } else {
            a[1]
        })
    }
}

/// Whether an animation id ends in zoomN-in, zoomN-out (the scale moves) or, with `-x`, one of
/// the x moves: zoomN-in-x, zoomN-out-x, zoomN-followM-x.
fn camera_move(id: &str) -> bool {
    let Some(at) = id.rfind("zoom") else {
        return false;
    };
    let rest = &id[at + 4..];
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || !rest[digits..].starts_with('-') {
        return false;
    }
    let tail = &rest[digits + 1..];
    if tail == "in" || tail == "out" || tail == "in-x" || tail == "out-x" {
        return true;
    }
    tail.strip_prefix("follow")
        .and_then(|follow| follow.strip_suffix("-x"))
        .is_some_and(|number| !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()))
}

// The stretches of [from, to] (scene seconds) in which a layer's own Hide and Show operations
// leave it shown.
fn shown_spans(animations: &[Animation], from: f64, to: f64, duration: f64) -> Vec<[f64; 2]> {
    let mut spans = Vec::new();
    let mut at = from;
    for (start, end) in hidden_ranges(animations, duration) {
        if start >= to {
            break;
        }
        if end <= at {
            continue;
        }
        if start > at {
            spans.push([at, start]);
        }
        at = at.max(end);
    }
    if to > at {
        spans.push([at, to]);
    }
    spans
}

fn typed_animation(animation: &Object) -> Result<Animation, BlocksError> {
    serde_json::from_value(Value::Object(animation.clone()))
        .map_err(|problem| BlocksError::InvalidInput(format!("screen-recording: {problem}")))
}

fn evaluated(layer: &Layer, time: f64) -> Result<Layer, BlocksError> {
    evaluate_layer(layer, time, &EvalContext::layer_default())
        .map_err(|problem| BlocksError::InvalidInput(format!("screen-recording: {problem}")))
}

fn spring_motion(name: &str, start: f64, duration: f64, from: Value, to: Value) -> Object {
    motion(
        name,
        span(start, duration),
        Curve::Bezier(spring_ease()),
        from,
        to,
    )
}

pub const SCREEN_RECORDING: Behavior = Behavior::new(screen_recording);

fn screen_recording(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let asked = input.string("layer").to_string();
    let clip = ctx.layer(&asked, "layer")?;
    let typed = ctx.typed(clip.string("id")).cloned();
    let (Some(typed), true) = (typed, clip.string("type") == "video") else {
        return refuse(format!(
            "screen-recording: {asked} has no recording data; add the src a record stop gave as a video layer (kino keeps the pointer and clicks with it)."
        ));
    };
    let Some(rec) = typed.recording.clone() else {
        return refuse(format!(
            "screen-recording: {asked} has no recording data; add the src a record stop gave as a video layer (kino keeps the pointer and clicks with it)."
        ));
    };
    let turned = ["rotation", "rotateX", "rotateY", "skewX"]
        .iter()
        .any(|key| clip.get(*key).and_then(Value::as_f64).unwrap_or(0.0).abs() > 0.5);
    if turned {
        return refuse(format!(
            "screen-recording: {asked} is turned; the pointer could not land on the recorded places."
        ));
    }
    let id = clip.string("id").to_string();
    let level = input.amount("zoom").unwrap_or(2.0);
    // Where the recording's picture sits inside the layer's box: drawn at its own shape, centered.
    let (width, height) = (clip.number("width"), clip.number("height"));
    let picture_scale = (width / rec.frame[0]).min(height / rec.frame[1]);
    let picture_x = (width - rec.frame[0] * picture_scale) / 2.0;
    let picture_y = (height - rec.frame[1] * picture_scale) / 2.0;
    let mut notes: Vec<String> = Vec::new();
    let spring_time = spring_seconds();
    // Recording times are seconds of the recording's file. The stretch of the file the clip
    // shows: from mediaOffset to where its Play ends, at the clip's speed, as the renderer plays it.
    let shown_from = clip
        .get("mediaOffset")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .max(0.0);
    let shown_length = effective_media_duration(&typed);
    let shown_to = rec.duration.min(
        shown_from
            + if shown_length.is_finite() {
                file_seconds_played(&typed, shown_length)
            } else {
                f64::INFINITY
            },
    );

    // ---- typing faster: speed ramps on the clip (scene times move, so this comes first) ----
    // The clip's timing without its recording data: every clock read and pose copies the layer.
    let mut timed = typed.clone();
    timed.recording = None;
    let typing = input.amount("typing").unwrap_or(1.0);
    if typing > 1.0 {
        let ramp = 0.2;
        let mut sped = 0;
        for (index, [run_start, run_end]) in typing_runs(&rec).into_iter().enumerate() {
            let Some(begins) = media_scene_time(&timed, run_start) else {
                continue;
            };
            let up = motion(
                "Typing faster",
                span(begins, ramp),
                FADE,
                json!({ "speed": 1 }),
                json!({ "speed": typing }),
            );
            let mut listed = up.clone();
            listed.put("id", format!("typing-up{index}"));
            timed.animations.push(typed_animation(&listed)?);
            let ends = media_scene_time(&timed, run_end);
            let Some(ends) = ends.filter(|ends| ends - ramp > begins + ramp) else {
                timed.animations.pop();
                continue;
            };
            let down = motion(
                "Typing real time",
                span(ends - ramp, ramp),
                FADE,
                json!({ "speed": typing }),
                json!({ "speed": 1 }),
            );
            let mut listed = down.clone();
            listed.put("id", format!("typing-down{index}"));
            timed.animations.push(typed_animation(&listed)?);
            ctx.animate_layer(clip, "clip", &format!("typing-up{}", index + 1), up);
            ctx.animate_layer(clip, "clip", &format!("typing-down{}", index + 1), down);
            sped += 1;
        }
        if sped > 0 {
            // The clip now ends sooner on the scene: its Play is shortened to show the same stretch.
            if let Some(end) = media_scene_time(&timed, shown_to - 0.02) {
                let media_duration = round(end - typed.media_start + 0.02);
                ctx.set(&id, json!({ "mediaDuration": media_duration }));
                timed.media_duration = media_duration;
            }
            notes.push(format!(
                "typing plays {typing}x faster in {sped} run{}",
                if sped == 1 { "" } else { "s" }
            ));
        }
    }
    // The scene time a recording time (file seconds) shows at, or None when the clip does not show it.
    let media_clock = MediaClock::new(&timed);
    let scene_at = |t: f64| media_clock.scene_time(t);

    let clip_start = typed.media_start;
    let playing = media_clock.duration();
    let clip_end = clip_start
        + if playing.is_finite() && playing > 0.0 {
            playing
        } else {
            rec.duration
        };
    // When the clip itself is on screen: its Play without the stretches its own Hide and Show
    // take it off. kino's pointer, rings and cues keep to these spans.
    let scene_duration = ctx.scene_duration;
    let spans = shown_spans(
        &typed.animations,
        clip_start,
        clip_end.min(scene_duration),
        scene_duration,
    );
    let on_screen = |time: f64| {
        spans
            .iter()
            .any(|span| time >= span[0] - 1e-3 && time < span[1])
    };

    // ---- zooms: the clip's scale and place, about its own center ----
    // The shift that puts recording point (x, y) at the box's center at scale s, kept so the
    // zoomed picture still covers the box.
    let shift_for = |x: f64, y: f64, s: f64| -> [f64; 2] {
        let local = [picture_x + x * picture_scale, picture_y + y * picture_scale];
        let limit = [(s - 1.0) * width / 2.0, (s - 1.0) * height / 2.0];
        [
            (-limit[0]).max(limit[0].min(-(local[0] - width / 2.0) * s)),
            (-limit[1]).max(limit[1].min(-(local[1] - height / 2.0) * s)),
        ]
    };
    let zooms = if level > 1.0 {
        auto_zooms(
            &rec,
            level,
            input.amount("hold").unwrap_or(2.5),
            shown_from,
            shown_to,
        )
    } else {
        Vec::new()
    };
    let base_x = clip.number("x");
    let base_y = clip.number("y");
    let base_sx = clip.get("scaleX").and_then(Value::as_f64).unwrap_or(1.0);
    let base_sy = clip.get("scaleY").and_then(Value::as_f64).unwrap_or(1.0);
    // The scene time of the first click in the picture from file second `from` until `to`.
    let click_in = |from: f64, to: f64| {
        let found = rec
            .clicks
            .iter()
            .find(|click| click.0 >= from && click.0 < to && in_picture(&rec, click.1, click.2));
        found.and_then(|click| scene_at(click.0))
    };
    let lead_share = LEAD / spring_time;
    let mut placed = 0;
    let mut last_end = clip_start;
    for (index, zoom) in zooms.iter().enumerate() {
        let Some(click_at) = scene_at(zoom.anchor) else {
            continue;
        };
        // A zoom that reaches the end of the stretch the clip is shown in is held: the camera
        // stays in to the cut, with no zoom-out.
        let span_in = spans
            .iter()
            .find(|entry| click_at >= entry[0] - 1e-3 && click_at < entry[1]);
        let mut end = scene_at(zoom.end);
        let held = span_in
            .is_some_and(|span_in| zoom.held || end.is_some_and(|end| end >= span_in[1] - 0.02));
        if held {
            end = span_in.map(|span_in| span_in[1]);
        }
        let Some(end) = end else {
            continue;
        };
        // Before a later stretch of the same clip, the camera resets while hidden.
        let resets = held
            && span_in.is_some_and(|span_in| {
                spans
                    .iter()
                    .any(|entry| entry[0] >= span_in[1] - 1e-3 && !std::ptr::eq(entry, span_in))
            });
        let n = index + 1;
        let s = level;
        let at: Vec<(f64, Option<f64>, [f64; 2])> = zoom
            .focus
            .iter()
            .enumerate()
            .map(|(step, focus)| {
                let time = scene_at(focus.t).unwrap_or(click_at);
                let ready = if step == 0 {
                    Some(click_at)
                } else {
                    click_in(
                        focus.t,
                        zoom.focus.get(step + 1).map_or(zoom.end, |next| next.t),
                    )
                };
                (time, ready, shift_for(focus.x, focus.y, s))
            })
            .collect();
        // One spring for the zoom's moves: the full one when there is room, shorter when the
        // moves would not fit, never under MIN_SPRING. A zoom that cannot fit even then is left out.
        let moves = if held { 1.0 } else { 2.0 };
        let room = ((end - last_end) / moves).min((end - click_at) / (moves - lead_share));
        if room < MIN_SPRING {
            continue;
        }
        let readies: Vec<f64> = at.iter().filter_map(|entry| entry.1).collect();
        let mut spring = spring_time
            .min(room)
            .min((end - readies[readies.len() - 1]) / (moves - lead_share));
        for step in 1..readies.len() {
            spring = spring.min(readies[step] - readies[step - 1]);
        }
        let spring = spring.max(MIN_SPRING);
        let start = last_end.max(click_at - lead_share * spring);
        last_end = if resets { end + spring } else { end };
        let first = at[0].2;
        let scale_to =
            json!({ "scaleX": round_to(base_sx * s, 4), "scaleY": round_to(base_sy * s, 4) });
        let scale_from = json!({ "scaleX": base_sx, "scaleY": base_sy });
        ctx.animate_layer(
            clip,
            "clip",
            &format!("zoom{n}-in"),
            spring_motion(
                "Zoom in",
                start,
                spring,
                scale_from.clone(),
                scale_to.clone(),
            ),
        );
        ctx.animate_layer(
            clip,
            "clip",
            &format!("zoom{n}-in-x"),
            spring_motion(
                "Zoom in",
                start,
                spring,
                json!({ "x": base_x }),
                json!({ "x": round_to(base_x + first[0], 1) }),
            ),
        );
        ctx.animate_layer(
            clip,
            "clip",
            &format!("zoom{n}-in-y"),
            spring_motion(
                "Zoom in",
                start,
                spring,
                json!({ "y": base_y }),
                json!({ "y": round_to(base_y + first[1], 1) }),
            ),
        );
        // Following the pointer while zoomed: each new center, one spring each, never overlapping.
        let mut from = first;
        let mut free = start + spring;
        let out_at = if held { end } else { end - spring };
        for (step, (time, ready, shift)) in at.iter().skip(1).enumerate() {
            let wanted = match ready {
                None => *time,
                Some(ready) => time.min(ready - lead_share * spring),
            };
            let begins = wanted.max(free);
            let length = spring.min(out_at - begins);
            if length < 0.15
                || ((shift[0] - from[0]).abs() < 2.0 && (shift[1] - from[1]).abs() < 2.0)
            {
                continue;
            }
            ctx.animate_layer(
                clip,
                "clip",
                &format!("zoom{n}-follow{}-x", step + 1),
                spring_motion(
                    "Follow",
                    begins,
                    length,
                    json!({ "x": round_to(base_x + from[0], 1) }),
                    json!({ "x": round_to(base_x + shift[0], 1) }),
                ),
            );
            ctx.animate_layer(
                clip,
                "clip",
                &format!("zoom{n}-follow{}-y", step + 1),
                spring_motion(
                    "Follow",
                    begins,
                    length,
                    json!({ "y": round_to(base_y + from[1], 1) }),
                    json!({ "y": round_to(base_y + shift[1], 1) }),
                ),
            );
            from = *shift;
            free = begins + length;
        }
        if !held || resets {
            ctx.animate_layer(
                clip,
                "clip",
                &format!("zoom{n}-out"),
                spring_motion("Zoom out", out_at, spring, scale_to, scale_from),
            );
            ctx.animate_layer(
                clip,
                "clip",
                &format!("zoom{n}-out-x"),
                spring_motion(
                    "Zoom out",
                    out_at,
                    spring,
                    json!({ "x": round_to(base_x + from[0], 1) }),
                    json!({ "x": base_x }),
                ),
            );
            ctx.animate_layer(
                clip,
                "clip",
                &format!("zoom{n}-out-y"),
                spring_motion(
                    "Zoom out",
                    out_at,
                    spring,
                    json!({ "y": round_to(base_y + from[1], 1) }),
                    json!({ "y": base_y }),
                ),
            );
        }
        placed += 1;
    }
    if placed > 0 {
        notes.push(format!(
            "{placed} zoom{} at {level}x",
            if placed == 1 { "" } else { "s" }
        ));
    }

    // Where recording point (x, y) is drawn on the scene at scene time `time`, with the zooms.
    let own: Vec<Object> = ctx.own_animations(&id).into_iter().cloned().collect();
    let mut zoomed = timed.clone();
    for animation in &own {
        zoomed.animations.push(typed_animation(animation)?);
    }
    let on_scene = |x: f64, y: f64, time: f64| -> Result<[f64; 3], BlocksError> {
        let state = evaluated(&zoomed, time)?;
        let (sx, sy) = (state.scale_x, state.scale_y);
        let (cx, cy) = (state.x + state.width / 2.0, state.y + state.height / 2.0);
        Ok([
            cx + (picture_x + x * picture_scale - state.width / 2.0) * sx,
            cy + (picture_y + y * picture_scale - state.height / 2.0) * sy,
            sx / base_sx,
        ])
    };

    let mut cues: Vec<Value> = Vec::new();
    let with_clip = |ctx: &mut Ctx, layer: Part| {
        if spans.is_empty() {
            ctx.animate(layer, "before-clip", hide(0.0));
            return;
        }
        if spans[0][0] > 0.01 {
            ctx.animate(layer, "before-clip", hide(0.0));
            ctx.animate(layer, "with-clip", show(spans[0][0]));
        }
        for (index, span) in spans.iter().enumerate().skip(1) {
            ctx.animate(
                layer,
                &format!("clip-hidden{index}"),
                hide(spans[index - 1][1]),
            );
            ctx.animate(layer, &format!("clip-shown{index}"), show(span[0]));
        }
        if spans[spans.len() - 1][1] < scene_duration - 0.01 {
            ctx.animate(layer, "after-clip", hide(spans[spans.len() - 1][1]));
        }
    };
    let play_end = clip_end.min(scene_duration);
    if spans.is_empty() {
        notes.push(format!(
            "{id} is hidden all through its Play: the pointer and rings never show"
        ));
    } else if spans[0][0] > clip_start + 0.01
        || spans[spans.len() - 1][1] < play_end - 0.01
        || spans.len() > 1
    {
        let listed: Vec<String> = spans
            .iter()
            .take(4)
            .map(|span| format!("{} to {} s", round(span[0]), round(span[1])))
            .collect();
        notes.push(format!(
            "the pointer and rings show only while {id} does: {}{}",
            listed.join(", "),
            if spans.len() > 4 { ", ..." } else { "" }
        ));
    }

    // ---- the pointer ----
    let size = input.amount("size").unwrap_or(1.5);
    if input.flag("pointer") != Some(false) && !rec.moves.is_empty() {
        let path = smooth_cursor(&rec);
        let mut samples: Vec<[f64; 6]> = Vec::new();
        let sample = |time: f64, at: [f64; 3]| {
            [
                round(time),
                round_to(at[0], 1),
                round_to(at[1], 1),
                round(at[2]),
                round(at[2]),
                1.0,
            ]
        };
        for &[t, x, y] in &path {
            let Some(time) = scene_at(t) else {
                continue;
            };
            samples.push(sample(time, on_scene(x, y, time)?));
        }
        // While the clip zooms or follows, the pointer moves on the scene even when it is still in
        // the recording: 8 samples across each of those moves keep it on its spot.
        let recording_at = recording_clock(rec.duration, &scene_at);
        for animation in &own {
            if !camera_move(animation.string("id")) {
                continue;
            }
            for step in 0..=8 {
                let time =
                    animation.number("start") + animation.number("duration") * step as f64 / 8.0;
                let Some(t) = recording_at(time) else {
                    continue;
                };
                let [x, y] = path_at(&path, t);
                samples.push(sample(time, on_scene(x, y, time)?));
            }
        }
        samples.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut unique: Vec<[f64; 6]> = samples
            .iter()
            .enumerate()
            .filter(|(index, entry)| *index == 0 || entry[0] > samples[index - 1][0])
            .map(|(_, entry)| *entry)
            .collect();
        unique = evenly(unique, MAX_PIN_SAMPLES);
        if !unique.is_empty() {
            let height = POINTER_POINTS * picture_scale * base_sy * size;
            let k = height / UNITS;
            // The group's center is the hotspot, so scaling about the center never moves the tip.
            let side = round_to(2.0 * UNITS * k, 1);
            let group = ctx.add("pointer", create_layer(LayerType::Group, json!({
                "x": round_to(unique[0][1] - side / 2.0, 1), "y": round_to(unique[0][2] - side / 2.0, 1),
                "width": side, "height": side, "role": "ui", "allowOverlap": true,
                "pin": { "track": format!("{id}-pointer"), "offset": [0, 0], "scale": true, "base": [1, 1], "path": unique },
            })));
            // The shapes this recording shows, each switched on while the recorded pointer had it.
            let shape_at = shape_timeline(&rec);
            let mut used: Vec<&str> = Vec::new();
            for (_, shape) in &shape_at {
                if !used.contains(shape) {
                    used.push(shape);
                }
            }
            let mut parts: Vec<(&str, Part)> = Vec::new();
            for name in &used {
                let shape = shape_named(name);
                let unit = round_to(UNITS * k, 1);
                let layer = create_layer(
                    LayerType::Path,
                    json!({
                        "x": round_to(side / 2.0 - shape.hot[0] * k, 1), "y": round_to(side / 2.0 - shape.hot[1] * k, 1),
                        "width": unit, "height": unit,
                        "path": cursor_path(name, height), "pathBounds": { "x": 0, "y": 0, "width": unit, "height": unit },
                        "fill": shape.fill, "stroke": shape.stroke, "strokeWidth": round_to((1.25 * k).max(1.0), 2),
                        "role": "ui", "allowOverlap": true,
                        "shadow": { "color": "#00000059", "x": 0, "y": round_to(height * 0.05, 1), "blur": round_to(height * 0.16, 1) },
                    }),
                );
                parts.push((
                    name,
                    ctx.add_at(&format!("pointer-{name}"), layer, Place::Top, Some(group)),
                ));
            }
            let part_of = |name: &str| {
                parts
                    .iter()
                    .find(|(shape, _)| *shape == name)
                    .map(|(_, part)| *part)
                    .unwrap()
            };
            let mut switches = 0;
            let mut showing = shape_at[0].1;
            for name in &used {
                if *name != showing {
                    ctx.animate(part_of(name), "start-hidden", hide(clip_start));
                }
            }
            for &(t, shape) in shape_at.iter().skip(1) {
                let Some(time) = scene_at(t) else {
                    continue;
                };
                if shape == showing || switches >= MAX_SWITCHES {
                    continue;
                }
                switches += 1;
                ctx.animate(part_of(showing), &format!("off{switches}"), hide(time));
                ctx.animate(part_of(shape), &format!("on{switches}"), show(time));
                showing = shape;
            }
            // Pressed: 0.9 while the button is down. Hidden: while typing.
            for (index, click) in rec.clicks.iter().enumerate() {
                let Some(down) = scene_at(click.0) else {
                    continue;
                };
                if ctx.reduced {
                    continue;
                }
                let up_at = rec
                    .drags
                    .iter()
                    .find(|drag| (drag[0] - click.0).abs() < 0.01)
                    .map_or(click.0 + 0.12, |drag| drag[1]);
                let up = (down + 0.08).max(scene_at(up_at).unwrap_or(down + 0.12));
                ctx.animate(
                    group,
                    &format!("press{}", index + 1),
                    motion(
                        "Press",
                        span(down, 0.07),
                        ARRIVE,
                        json!({ "scaleX": 1, "scaleY": 1 }),
                        json!({ "scaleX": PRESSED, "scaleY": PRESSED }),
                    ),
                );
                ctx.animate(
                    group,
                    &format!("release{}", index + 1),
                    motion(
                        "Release",
                        span(up, 0.14),
                        SETTLE,
                        json!({ "scaleX": PRESSED, "scaleY": PRESSED }),
                        json!({ "scaleX": 1, "scaleY": 1 }),
                    ),
                );
            }
            for (index, range) in cursor_hidden(&rec).iter().enumerate() {
                let (Some(start), Some(end)) = (scene_at(range.start), scene_at(range.end)) else {
                    continue;
                };
                // Typing fades the pointer; leaving the picture (a window recording) hides it at once.
                let fade = if range.outside { 0.04 } else { 0.15 };
                if end - start < if range.outside { 0.1 } else { 0.4 } {
                    continue;
                }
                let (hiding, showing) = if range.outside {
                    ("Hide outside", "Show inside")
                } else {
                    ("Hide for typing", "Show after typing")
                };
                ctx.animate(
                    group,
                    &format!("typing-hide{}", index + 1),
                    motion(
                        hiding,
                        span(start, fade),
                        FADE,
                        json!({ "opacity": 1 }),
                        json!({ "opacity": 0 }),
                    ),
                );
                // Hidden to the clip's end: it does not come back.
                let show_at = (start + fade).max(end - fade);
                if show_at + fade > clip_end.min(scene_duration) - 0.01 {
                    continue;
                }
                ctx.animate(
                    group,
                    &format!("typing-show{}", index + 1),
                    motion(
                        showing,
                        span(show_at, fade),
                        FADE,
                        json!({ "opacity": 0 }),
                        json!({ "opacity": 1 }),
                    ),
                );
            }
            with_clip(ctx, group);
            notes.push(format!(
                "the pointer follows {} smoothed samples",
                unique.len()
            ));
        }
    }

    // ---- click rings ----
    if input.text("clicks") != Some("none") && !rec.clicks.is_empty() && !ctx.reduced {
        let ring_size = round_to(POINTER_POINTS * picture_scale * base_sy * 2.2, 1);
        let mut path: Vec<[f64; 6]> = Vec::new();
        let mut clicks: Vec<(f64, f64)> = Vec::new();
        for click in &rec.clicks {
            let Some(time) = scene_at(click.0) else {
                continue;
            };
            if !in_picture(&rec, click.1, click.2) || !on_screen(time) {
                continue;
            }
            let at = on_scene(click.1, click.2, time)?;
            // The ring waits where the last click was until the next one (no sliding between).
            if let Some(&last) = path.last() {
                path.push([round(time - 0.001), last[1], last[2], 1.0, 1.0, 1.0]);
            }
            path.push([
                round(time),
                round_to(at[0], 1),
                round_to(at[1], 1),
                1.0,
                1.0,
                1.0,
            ]);
            clicks.push((time, at[2]));
        }
        if !clicks.is_empty() {
            path.truncate(MAX_PIN_SAMPLES);
            let ring = ctx.add("click-ring", create_layer(LayerType::Ellipse, json!({
                "x": round_to(path[0][1] - ring_size / 2.0, 1), "y": round_to(path[0][2] - ring_size / 2.0, 1),
                "width": ring_size, "height": ring_size,
                "fill": "#FFFFFF00", "stroke": "#FFFFFF", "strokeWidth": round_to((ring_size * 0.06).max(1.5), 1),
                "opacity": 0, "role": "ui", "allowOverlap": true,
                "shadow": { "color": "#00000040", "x": 0, "y": 0, "blur": round_to(ring_size * 0.12, 1) },
                "pin": { "track": format!("{id}-clicks"), "offset": [0, 0], "scale": false, "path": path },
            })));
            with_clip(ctx, ring);
            let mut last = f64::NEG_INFINITY;
            for (index, (time, s)) in clicks.into_iter().enumerate() {
                if time < last + RING_SECONDS {
                    continue;
                }
                last = time;
                let grow = round(s);
                ctx.animate(
                    ring,
                    &format!("open{}", index + 1),
                    motion(
                        "Click ring",
                        span(time, RING_SECONDS),
                        SETTLE,
                        json!({ "scaleX": RING_START * grow, "scaleY": RING_START * grow }),
                        json!({ "scaleX": grow, "scaleY": grow }),
                    ),
                );
                ctx.animate(
                    ring,
                    &format!("fade{}", index + 1),
                    motion(
                        "Click ring fade",
                        span(time, RING_SECONDS),
                        FADE,
                        json!({ "opacity": RING_OPACITY }),
                        json!({ "opacity": 0 }),
                    ),
                );
                cues.push(json!({ "name": format!("{}.click{}", ctx.id, index + 1), "time": round(time) }));
            }
        }
    }

    // Marks the clip shows become cues (sound, captions and look can use them).
    for (index, (t, label)) in rec.marks.iter().enumerate() {
        let Some(time) = scene_at(*t) else {
            continue;
        };
        if !on_screen(time) {
            continue;
        }
        cues.push(json!({ "name": format!("{}.mark{}", ctx.id, index + 1), "time": round(time) }));
        if index < 12 {
            notes.push(format!("mark \"{label}\" at {} s", round(time)));
        }
    }
    for text in notes {
        ctx.note(text);
    }
    Ok(Finish {
        start: Some(round(spans.first().map_or(clip_start, |span| span[0]))),
        end: Some(round(spans.last().map_or(play_end, |span| span[1]))),
        cues,
        ..Finish::default()
    })
}

#[cfg(test)]
mod tests {
    use super::camera_move;

    #[test]
    fn camera_moves_are_the_zooms_and_their_x_moves() {
        for id in [
            "m.clip-zoom1-in",
            "m.clip-zoom2-out",
            "m.clip-zoom1-in-x",
            "m.clip-zoom3-follow2-x",
        ] {
            assert!(camera_move(id), "{id}");
        }
        for id in [
            "m.clip-zoom1-in-y",
            "m.clip-typing-up1",
            "m.clip-zoom1-follow-x",
            "m.clip-zoomx-in",
        ] {
            assert!(!camera_move(id), "{id}");
        }
    }
}
