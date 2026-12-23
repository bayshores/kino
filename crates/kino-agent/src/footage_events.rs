//! Frame-rate clip event detection (impacts, light flashes, sustained motion): the
//! footage measure decodes short windows around the moments its 4 frames a second pass found.
//! Plain numbers in, events out:
//!   impact  something hits: a moving picture stops dead (how "contact"), or 1 to 4 frames that are
//!           a different picture (a white, inverted or silhouette frame) and then the shot comes back
//!           (how "frame").
//!   light   the same picture gets brighter over 1 to 15 frames (a glow, a muzzle flash, a lamp).
//!   motion  the picture moves one way for at least a quarter second; dir is where the content
//!           goes on screen.
//! Each event has t (file seconds, at a frame), a confidence from 0 to 1, and its own facts.
//! Motion comes from phase correlation of a 128x64 gray copy of each frame.

use std::collections::HashSet;
use std::f64::consts::PI;

use serde_json::{Map, Value, json};

pub(crate) const GRID_W: usize = 128;
pub(crate) const GRID_H: usize = 64;
const LOG_W: u32 = 7;
const LOG_H: u32 = 6;

/// Rounds to the nearest integer with halves rounded toward +infinity.
pub(crate) fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}
pub(crate) fn r2(value: f64) -> f64 {
    js_round(value * 100.0) / 100.0 + 0.0
}
pub(crate) fn r3(value: f64) -> f64 {
    js_round(value * 1000.0) / 1000.0 + 0.0
}
fn clamp01(value: f64) -> f64 {
    value.clamp(0.0, 1.0)
}

/// A GRID_W x GRID_H copy (0 to 1) of a width x height 8-bit gray frame, by area averages.
pub(crate) fn reduce_gray(gray: &[u8], width: usize, height: usize) -> Vec<f32> {
    let mut out = vec![0f32; GRID_W * GRID_H];
    for gy in 0..GRID_H {
        let y0 = gy * height / GRID_H;
        let y1 = (y0 + 1).max((gy + 1) * height / GRID_H);
        for gx in 0..GRID_W {
            let x0 = gx * width / GRID_W;
            let x1 = (x0 + 1).max((gx + 1) * width / GRID_W);
            let mut sum = 0f64;
            for y in y0..y1 {
                for x in x0..x1 {
                    sum += f64::from(gray.get(y * width + x).copied().unwrap_or(0));
                }
            }
            out[gy * GRID_W + gx] = (sum / (((y1 - y0) * (x1 - x0)) as f64 * 255.0)) as f32;
        }
    }
    out
}

/// An in-place radix-2 FFT of n = 2^bits complex numbers at re[offset + k * stride].
fn fft(re: &mut [f64], im: &mut [f64], offset: usize, stride: usize, bits: u32, inverse: bool) {
    let n = 1usize << bits;
    let mut j = 0usize;
    for i in 0..n {
        if i < j {
            let (a, b) = (offset + i * stride, offset + j * stride);
            re.swap(a, b);
            im.swap(a, b);
        }
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
    }
    let mut size = 2;
    while size <= n {
        let angle = (if inverse { 2.0 } else { -2.0 }) * PI / size as f64;
        let mut start = 0;
        while start < n {
            for k in 0..size / 2 {
                let (wr, wi) = ((angle * k as f64).cos(), (angle * k as f64).sin());
                let a = offset + (start + k) * stride;
                let b = offset + (start + k + size / 2) * stride;
                let tr = re[b] * wr - im[b] * wi;
                let ti = re[b] * wi + im[b] * wr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
            start += size;
        }
        size <<= 1;
    }
}

fn fft2(re: &mut [f64], im: &mut [f64], inverse: bool) {
    for y in 0..GRID_H {
        fft(re, im, y * GRID_W, 1, LOG_W, inverse);
    }
    for x in 0..GRID_W {
        fft(re, im, x, GRID_W, LOG_H, inverse);
    }
}

fn hann() -> &'static [f64] {
    static HANN: std::sync::OnceLock<Vec<f64>> = std::sync::OnceLock::new();
    HANN.get_or_init(|| {
        let mut window = vec![0f64; GRID_W * GRID_H];
        for y in 0..GRID_H {
            for x in 0..GRID_W {
                let wx = 0.5 - 0.5 * ((2.0 * PI * (x as f64 + 0.5)) / GRID_W as f64).cos();
                let wy = 0.5 - 0.5 * ((2.0 * PI * (y as f64 + 0.5)) / GRID_H as f64).cos();
                // The original keeps the window as 32-bit numbers.
                window[y * GRID_W + x] = f64::from((wx * wy) as f32);
            }
        }
        window
    })
}

fn spectrum(grid: &[f32]) -> (Vec<f64>, Vec<f64>) {
    let mean = grid.iter().map(|v| f64::from(*v)).sum::<f64>() / grid.len() as f64;
    let window = hann();
    let mut re: Vec<f64> = grid
        .iter()
        .zip(window)
        .map(|(v, w)| (f64::from(*v) - mean) * w)
        .collect();
    let mut im = vec![0f64; grid.len()];
    fft2(&mut re, &mut im, false);
    (re, im)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Shift {
    pub dx: f64,
    pub dy: f64,
    pub peak: f64,
}

/// How far the picture moved from grid a to grid b, in fractions of the frame, and how clearly one
/// movement explains it (0 to 1).
pub(crate) fn phase_shift(a: &[f32], b: &[f32]) -> Shift {
    let (are, aim) = spectrum(a);
    let (bre, bim) = spectrum(b);
    let mut re = vec![0f64; a.len()];
    let mut im = vec![0f64; a.len()];
    for i in 0..a.len() {
        let r = are[i] * bre[i] + aim[i] * bim[i];
        let m = are[i] * bim[i] - aim[i] * bre[i];
        let size = r.hypot(m);
        if size > 1e-9 {
            re[i] = r / size;
            im[i] = m / size;
        }
    }
    fft2(&mut re, &mut im, true);
    let (mut best, mut best_value) = (0usize, f64::NEG_INFINITY);
    for (i, value) in re.iter().enumerate() {
        if *value > best_value {
            best_value = *value;
            best = i;
        }
    }
    let (px, py) = ((best % GRID_W) as i64, (best / GRID_W) as i64);
    let at = |x: i64, y: i64| {
        let yy = (y + GRID_H as i64).rem_euclid(GRID_H as i64) as usize;
        let xx = (x + GRID_W as i64).rem_euclid(GRID_W as i64) as usize;
        re[yy * GRID_W + xx]
    };
    let vertex = |minus: f64, middle: f64, plus: f64| {
        let curve = minus - 2.0 * middle + plus;
        if curve < 0.0 {
            ((minus - plus) / (2.0 * curve)).clamp(-0.5, 0.5)
        } else {
            0.0
        }
    };
    let mut dx = px as f64 + vertex(at(px - 1, py), at(px, py), at(px + 1, py));
    let mut dy = py as f64 + vertex(at(px, py - 1), at(px, py), at(px, py + 1));
    if dx > GRID_W as f64 / 2.0 {
        dx -= GRID_W as f64;
    }
    if dy > GRID_H as f64 / 2.0 {
        dy -= GRID_H as f64;
    }
    Shift {
        dx: dx / GRID_W as f64,
        dy: dy / GRID_H as f64,
        peak: clamp01(best_value / re.len() as f64),
    }
}

/// How alike two grids are as pictures, ignoring brightness (-1 inverted, 0 unrelated, 1 same).
pub(crate) fn similarity(a: &[f32], b: &[f32]) -> f64 {
    let n = a.len() as f64;
    let ma = a.iter().map(|v| f64::from(*v)).sum::<f64>() / n;
    let mb = b.iter().map(|v| f64::from(*v)).sum::<f64>() / b.len() as f64;
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (f64::from(*x) - ma, f64::from(*y) - mb);
        ab += x * y;
        aa += x * x;
        bb += y * y;
    }
    let flat = 1e-4 * n;
    if aa < flat || bb < flat {
        if aa < flat && bb < flat { 1.0 } else { 0.0 }
    } else {
        ab / (aa * bb).sqrt()
    }
}

/// How alike grid b is to grid a once a's picture is moved by the shift, over the part both cover
/// (0 when that is under a quarter of the frame).
fn shifted_similarity(a: &[f32], b: &[f32], shift: Shift) -> f64 {
    let sx = js_round(shift.dx * GRID_W as f64) as i64;
    let sy = js_round(shift.dy * GRID_H as f64) as i64;
    let (w, h) = (GRID_W as i64, GRID_H as i64);
    let (xs, xe, ys, ye) = (sx.max(0), w.min(w + sx), sy.max(0), h.min(h + sy));
    if (xe - xs) * (ye - ys) < (w * h) / 4 {
        return 0.0;
    }
    let mut left = Vec::new();
    let mut right = Vec::new();
    for y in ys..ye {
        for x in xs..xe {
            left.push(a[((y - sy) * w + (x - sx)) as usize]);
            right.push(b[(y * w + x) as usize]);
        }
    }
    similarity(&left, &right)
}

fn mean(grid: &[f32]) -> f64 {
    grid.iter().map(|v| f64::from(*v)).sum::<f64>() / grid.len() as f64
}
fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[sorted.len() / 2]
}
fn difference(a: &[f32], b: &[f32]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(x, y)| (f64::from(*x) - f64::from(*y)).abs())
        .sum::<f64>()
        / a.len() as f64
}
const DIRECTIONS: [&str; 8] = [
    "right",
    "down-right",
    "down",
    "down-left",
    "left",
    "up-left",
    "up",
    "up-right",
];
fn direction_of(dx: f64, dy: f64) -> &'static str {
    let step = js_round(dy.atan2(dx) / (PI / 4.0)) as i64;
    DIRECTIONS[((step + 8) % 8) as usize]
}

/// One decoded window: the file seconds of its frame 0, its frame rate and its grids.
pub(crate) struct Window {
    pub start: f64,
    pub fps: f64,
    pub frames: Vec<Vec<f32>>,
}

#[derive(Clone, Copy)]
struct Move {
    vx: f64,
    vy: f64,
    peak: f64,
    sure: bool,
    weak: bool,
}

struct Fact<'a> {
    index: usize,
    t: f64,
    grid: &'a [f32],
    luma: f64,
    diff: f64,
    sim: f64,
    fresh: bool,
    cut: bool,
    mv: Option<Move>,
}

fn read_window(window: &Window) -> Vec<Fact<'_>> {
    let mut facts: Vec<Fact> = window
        .frames
        .iter()
        .enumerate()
        .map(|(index, grid)| Fact {
            index,
            t: window.start + index as f64 / window.fps,
            grid,
            luma: mean(grid),
            diff: 0.0,
            sim: 1.0,
            fresh: index == 0,
            cut: false,
            mv: None,
        })
        .collect();
    for i in 1..facts.len() {
        facts[i].diff = difference(facts[i].grid, facts[i - 1].grid);
        facts[i].sim = similarity(facts[i].grid, facts[i - 1].grid);
    }
    let mut sorted: Vec<f64> = facts.iter().skip(1).map(|f| f.diff).collect();
    sorted.sort_by(f64::total_cmp);
    let busy = if sorted.is_empty() {
        0.0
    } else {
        sorted[(sorted.len() as f64 * 0.75).floor() as usize]
    };
    let threshold = (busy * 0.3).max(0.003);
    let mut last = 0;
    for i in 1..facts.len() {
        if facts[i].diff <= threshold {
            continue;
        }
        facts[i].fresh = true;
        let shift = phase_shift(facts[last].grid, facts[i].grid);
        let seconds = (i - last) as f64 / window.fps;
        if facts[i].sim < 0.6 && shifted_similarity(facts[last].grid, facts[i].grid, shift) < 0.6 {
            facts[i].cut = true;
        } else {
            facts[i].mv = Some(Move {
                vx: shift.dx / seconds,
                vy: shift.dy / seconds,
                peak: shift.peak,
                sure: shift.peak >= 0.08,
                weak: false,
            });
        }
        last = i;
    }
    let peaks: Vec<f64> = facts
        .iter()
        .filter_map(|f| f.mv.filter(|m| m.sure).map(|m| m.peak))
        .collect();
    let usual = if peaks.len() >= 3 {
        median(&peaks)
    } else {
        0.0
    };
    for fact in &mut facts {
        if let Some(m) = fact.mv.as_mut()
            && m.sure
            && m.peak < usual / 2.0
        {
            m.sure = false;
            m.weak = true;
        }
    }
    facts
}

/// One event: its time, kind, confidence and its own facts, in the original's key order.
#[derive(Clone, Debug)]
pub(crate) struct Event {
    pub t: f64,
    pub kind: &'static str,
    pub confidence: f64,
    pub facts: Vec<(&'static str, Value)>,
}

impl Event {
    pub(crate) fn json(&self) -> Value {
        let mut map = Map::new();
        map.insert("t".into(), json!(r3(self.t)));
        map.insert("kind".into(), json!(self.kind));
        for (key, value) in &self.facts {
            map.insert((*key).into(), value.clone());
        }
        map.insert("confidence".into(), json!(self.confidence));
        Value::Object(map)
    }
}

fn impact_frames(facts: &[Fact], used: &mut HashSet<usize>) -> Vec<Event> {
    let mut events = Vec::new();
    let mut i = 1;
    while i < facts.len() {
        let before = &facts[i - 1];
        if facts[i].sim >= 0.4 && (facts[i].luma - before.luma).abs() < 0.25 {
            i += 1;
            continue;
        }
        let mut count = 1;
        while count <= 4 && i + count < facts.len() {
            let back = &facts[i + count];
            if similarity(back.grid, before.grid) < 0.7 || (back.luma - before.luma).abs() >= 0.1 {
                count += 1;
                continue;
            }
            let least = (i..i + count)
                .map(|k| similarity(facts[k].grid, before.grid))
                .fold(1.0, f64::min);
            if least >= 0.4 {
                break;
            }
            events.push(Event {
                t: facts[i].t,
                kind: "impact",
                confidence: r2(clamp01(0.3 + (0.7 - least))),
                facts: vec![("how", json!("frame")), ("frames", json!(count))],
            });
            used.extend(i..i + count);
            i += count;
            break;
        }
        i += 1;
    }
    events
}

fn contacts(facts: &[Fact], fps: f64) -> Vec<Event> {
    let drawings: Vec<&Fact> = facts.iter().filter(|f| f.fresh && f.index > 0).collect();
    let gaps: Vec<f64> = drawings
        .windows(2)
        .map(|pair| (pair[1].index - pair[0].index) as f64)
        .collect();
    let usual_gap = if gaps.is_empty() { 1.0 } else { median(&gaps) };
    let span = (3.0f64).max(js_round(fps * 0.125)).max(usual_gap + 1.0) as usize;
    let mut velocity: Vec<Option<(f64, f64)>> = vec![Some((0.0, 0.0)); facts.len()];
    if let Some(first) = velocity.first_mut() {
        *first = None;
    }
    let mut back = 0;
    for fact in &drawings {
        let mv = fact.mv.filter(|m| m.sure).map(|m| (m.vx, m.vy));
        for slot in velocity.iter_mut().take(fact.index + 1).skip(back + 1) {
            *slot = mv;
        }
        back = fact.index;
    }
    let mut events: Vec<Event> = Vec::new();
    let mut k = span;
    while k + span < facts.len() {
        if !facts[k].fresh {
            k += 1;
            continue;
        }
        let before = &velocity[k + 1 - span..k + 1];
        let after = &velocity[k + 1..k + span + 1];
        if before.iter().any(Option::is_none) || after.iter().any(Option::is_none) {
            k += 1;
            continue;
        }
        let pick = |list: &[Option<(f64, f64)>], x: bool| -> f64 {
            let values: Vec<f64> = list
                .iter()
                .flatten()
                .map(|(vx, vy)| if x { *vx } else { *vy })
                .collect();
            median(&values)
        };
        let (bx, by) = (pick(before, true), pick(before, false));
        let speed = bx.hypot(by);
        if speed < 0.4 {
            k += 1;
            continue;
        }
        let along = (pick(after, true) * bx + pick(after, false) * by) / speed;
        if along > 0.25 * speed {
            k += 1;
            continue;
        }
        let confidence = r2(clamp01(
            (speed / 1.5).min(1.0) * (1.0 - along.max(0.0) / speed),
        ));
        if let Some(previous) = events.last()
            && facts[k].t - previous.t < 0.25
        {
            if confidence > previous.confidence {
                events.pop();
            } else {
                k += 1;
                continue;
            }
        }
        events.push(Event {
            t: facts[k].t,
            kind: "impact",
            confidence,
            facts: vec![
                ("how", json!("contact")),
                ("dir", json!(direction_of(bx, by))),
                ("speed", json!(r2(speed))),
            ],
        });
        k += 1;
    }
    events
}

fn lights(facts: &[Fact], fps: f64, used: &HashSet<usize>) -> Vec<Event> {
    let mut events = Vec::new();
    let longest = js_round(fps * 0.6).max(1.0) as usize;
    for p in 1..facts.len() {
        if used.contains(&p)
            || facts[p - 1].luma >= facts[p].luma - 0.002
            || (p + 1 < facts.len() && facts[p + 1].luma > facts[p].luma + 0.002)
        {
            continue;
        }
        let mut s = p;
        while s > 0
            && p - s < longest
            && facts[s].sim >= 0.75
            && !used.contains(&(s - 1))
            && facts[s - 1].luma <= facts[s].luma + 0.002
        {
            s -= 1;
        }
        let rise = facts[p].luma - facts[s].luma;
        if rise < 0.05 {
            continue;
        }
        let mut first = s;
        while first < p && facts[first].luma - facts[s].luma < 0.15 * rise {
            first += 1;
        }
        events.push(Event {
            t: facts[p].t,
            kind: "light",
            confidence: r2(clamp01(rise / 0.15)),
            facts: vec![("from", json!(facts[first].t)), ("rise", json!(r2(rise)))],
        });
    }
    events
}

fn motions(facts: &[Fact]) -> Vec<Event> {
    let mut events = Vec::new();
    let mut run: Vec<(f64, Move)> = Vec::new();
    let flush = |run: &mut Vec<(f64, Move)>, events: &mut Vec<Event>| {
        if run.len() >= 3 && run[run.len() - 1].0 - run[0].0 >= 0.2 {
            let n = run.len() as f64;
            let vx = run.iter().map(|(_, m)| m.vx).sum::<f64>() / n;
            let vy = run.iter().map(|(_, m)| m.vy).sum::<f64>() / n;
            let peak = run.iter().map(|(_, m)| m.peak).sum::<f64>() / n;
            events.push(Event {
                t: run[0].0,
                kind: "motion",
                confidence: r2(clamp01(peak * 2.0)),
                facts: vec![
                    ("to", json!(r3(run[run.len() - 1].0))),
                    ("dir", json!(direction_of(vx, vy))),
                    ("speed", json!(r2(vx.hypot(vy)))),
                ],
            });
        }
        run.clear();
    };
    for fact in facts {
        if !fact.fresh {
            continue;
        }
        if fact.cut {
            flush(&mut run, &mut events);
            continue;
        }
        if fact.mv.is_some_and(|m| m.weak) {
            continue;
        }
        let Some(mv) = fact.mv.filter(|m| m.sure && m.vx.hypot(m.vy) >= 0.15) else {
            flush(&mut run, &mut events);
            continue;
        };
        if !run.is_empty() {
            let vx: f64 = run.iter().map(|(_, m)| m.vx).sum();
            let vy: f64 = run.iter().map(|(_, m)| m.vy).sum();
            let norm = vx.hypot(vy) * mv.vx.hypot(mv.vy);
            let cos = (vx * mv.vx + vy * mv.vy) / if norm == 0.0 { 1.0 } else { norm };
            if cos < std::f64::consts::FRAC_1_SQRT_2 {
                flush(&mut run, &mut events);
            }
        }
        run.push((fact.t, mv));
    }
    flush(&mut run, &mut events);
    events
}

/// The events of a clip from its decoded windows, by time (at most 60), and its drawing rate
/// ({frames, perSecond, sure} or null when nothing moves enough to tell).
pub(crate) fn footage_events(windows: &[Window]) -> (Vec<Event>, Value) {
    let most = 60;
    let mut all = Vec::new();
    let mut gaps: Vec<(usize, f64)> = Vec::new();
    for window in windows {
        if window.frames.len() < 2 || window.fps <= 0.0 {
            continue;
        }
        let facts = read_window(window);
        let mut used = HashSet::new();
        all.extend(impact_frames(&facts, &mut used));
        all.extend(contacts(&facts, window.fps));
        all.extend(lights(&facts, window.fps, &used));
        all.extend(motions(&facts));
        let fresh: Vec<usize> = facts
            .iter()
            .filter(|f| f.fresh && !f.cut && f.index > 0)
            .map(|f| f.index)
            .collect();
        for pair in fresh.windows(2) {
            gaps.push((pair[1] - pair[0], window.fps));
        }
    }
    all.sort_by(|a, b| {
        a.t.total_cmp(&b.t)
            .then(b.confidence.total_cmp(&a.confidence))
    });
    let mut events: Vec<Event> = Vec::new();
    for event in all {
        if events
            .iter()
            .any(|kept| kept.kind == event.kind && (kept.t - event.t).abs() < 0.07)
        {
            continue;
        }
        let mut event = event;
        for (key, value) in &mut event.facts {
            if *key == "from"
                && let Some(from) = value.as_f64()
            {
                *value = json!(r3(from));
            }
        }
        events.push(event);
    }
    if events.len() > most {
        events.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
        events.truncate(most);
        events.sort_by(|a, b| a.t.total_cmp(&b.t));
    }
    let counted: Vec<&(usize, f64)> = gaps.iter().filter(|(gap, _)| *gap <= 4).collect();
    let drawing = if counted.len() >= 6 {
        let mut sorted: Vec<usize> = counted.iter().map(|(gap, _)| *gap).collect();
        sorted.sort_unstable();
        let frames = sorted[sorted.len() / 2];
        let fps = counted[0].1;
        let same = counted.iter().filter(|(gap, _)| *gap == frames).count();
        json!({ "frames": frames, "perSecond": r2(fps / frames as f64),
            "sure": r2(same as f64 / counted.len() as f64) })
    } else {
        Value::Null
    };
    (events, drawing)
}

/// Where to decode at the clip's own rate, from a scan of every frame (tiny gray copies: luma,
/// change to the frame before, and back: the least difference between the frame before and any of
/// the next 4): the biggest changes, brightness jumps and rises, plus 3 spread windows. Windows are
/// [start, end] file seconds, merged, at most 16, together at most a quarter of the clip (and 6 s).
pub(crate) fn event_windows(
    luma: &[f64],
    change: &[f64],
    back: &[Option<f64>],
    fps: f64,
    duration: f64,
) -> Vec<(f64, f64)> {
    let (most, half) = (16usize, 0.5);
    let mut changes: Vec<f64> = change.iter().copied().filter(|v| *v > 0.0).collect();
    changes.sort_by(f64::total_cmp);
    let typical = if changes.is_empty() {
        0.0
    } else {
        changes[changes.len() / 2]
    };
    let big = (typical * 3.0).max(0.02);
    let cut: Vec<bool> = change
        .iter()
        .enumerate()
        .map(|(index, &value)| {
            index > 0
                && value >= big
                && back
                    .get(index)
                    .copied()
                    .flatten()
                    .is_some_and(|b| b > value / 2.0)
                && value
                    > 2.0 * change[index - 1].max(change.get(index + 1).copied().unwrap_or(0.0))
        })
        .collect();
    let rising = js_round(fps / 4.0).max(2.0) as usize;
    let scores: Vec<f64> = luma
        .iter()
        .enumerate()
        .map(|(index, &value)| {
            if index == 0 {
                return 0.0;
            }
            let jump = (change[index] / big).max((value - luma[index - 1]).abs() / 0.05);
            if cut[index] {
                return jump.min(1.0);
            }
            let rise = if index >= rising && !cut[index - rising + 1..index].iter().any(|c| *c) {
                (value - luma[index - rising]) / 0.08
            } else {
                0.0
            };
            jump.max(rise)
        })
        .collect();
    let mut scored: Vec<(f64, f64)> = Vec::new();
    for (index, &score) in scores.iter().enumerate() {
        let before = if index > 0 { scores[index - 1] } else { 0.0 };
        let after = scores.get(index + 1).copied().unwrap_or(0.0);
        if score >= 1.0 && score >= before && score >= after {
            scored.push((index as f64 / fps, score));
        }
    }
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.total_cmp(&b.0)));
    let mut parts = HashSet::new();
    let (mut firsts, mut seconds) = (Vec::new(), Vec::new());
    for moment in scored {
        let part = ((moment.0 / duration.max(1e-6) * most as f64).floor() as usize).min(most - 1);
        if parts.insert(part) {
            firsts.push(moment);
        } else {
            seconds.push(moment);
        }
    }
    let budget = (duration / 4.0).max(6.0);
    let spread = [0.25, 0.5, 0.75].map(|share| (duration * share, 0.0));
    let mut chosen: Vec<(f64, f64)> = Vec::new();
    for moment in spread.iter().chain(&firsts).chain(&seconds) {
        let (start, end) = ((moment.0 - half).max(0.0), (moment.0 + half).min(duration));
        if end - start < 0.2 {
            continue;
        }
        let mut joined = (start, end);
        let mut rest = Vec::new();
        for window in &chosen {
            if window.0 <= joined.1 && window.1 >= joined.0 {
                joined = (joined.0.min(window.0), joined.1.max(window.1));
            } else {
                rest.push(*window);
            }
        }
        rest.push(joined);
        if rest.len() > most || rest.iter().map(|w| w.1 - w.0).sum::<f64>() > budget {
            continue;
        }
        chosen = rest;
    }
    chosen.sort_by(|a, b| a.0.total_cmp(&b.0));
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(shift_x: usize, light: f32) -> Vec<f32> {
        (0..GRID_W * GRID_H)
            .map(|i| {
                let (x, y) = ((i % GRID_W + GRID_W - shift_x) % GRID_W, i / GRID_W);
                let noise = ((x * 7919 + y * 104_729) ^ (x * y * 31)) % 97;
                (0.2 + 0.5 * noise as f32 / 97.0 + light).min(1.0)
            })
            .collect()
    }

    /// A pan reads as motion to the right, and a white frame that the shot comes back from as a
    /// frame impact (the numbers the original's footageEvents gives for the same windows).
    #[test]
    fn events_read_a_pan_and_a_flash_frame() {
        let pan = Window {
            start: 1.0,
            fps: 24.0,
            frames: (0..12).map(|i| grid(i * 2, 0.0)).collect(),
        };
        let shift = phase_shift(&pan.frames[0], &pan.frames[1]);
        assert!((shift.dx - 2.0 / 128.0).abs() < 0.002, "{shift:?}");
        let mut frames: Vec<Vec<f32>> = (0..8).map(|_| grid(0, 0.0)).collect();
        frames[4] = vec![1.0; GRID_W * GRID_H];
        let flash = Window {
            start: 3.0,
            fps: 24.0,
            frames,
        };
        let (events, _) = footage_events(&[pan, flash]);
        let found: Vec<Value> = events.iter().map(Event::json).collect();
        assert_eq!(
            json!(found),
            json!([
                {"t": 1.042, "kind": "motion", "to": 1.458, "dir": "right", "speed": 0.37, "confidence": 1.0},
                {"t": 3.167, "kind": "impact", "how": "frame", "frames": 1, "confidence": 1.0}
            ])
        );
    }
}
