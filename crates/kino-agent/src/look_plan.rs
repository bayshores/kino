//! Which moments a `look` draws and how they fill its pages. Numbers only, no drawing.

use std::fmt;

use kino_render_gpu::look::{
    CHANGED_PROBES, PAGE_PIXELS, PAGE_WIDTH, PAGES_MOST, TILE_GAP, TILE_LONG_EDGE, even_times,
};
use serde_json::{Value, json};

/// The columns and rows of `zoom`'s grid: 8 on the layer's long side, cells close to square.
pub(crate) fn grid_cells(width: f64, height: f64) -> (usize, usize) {
    let (long, short) = (width.max(height), width.min(height));
    let count = ((8.0 * short / long.max(1e-6)).round() as usize).clamp(1, 8);
    if width >= height {
        (8, count)
    } else {
        (count, 8)
    }
}

/// Seconds to the hundredth, as answers and labels say them.
pub(crate) fn sec(time: f64) -> f64 {
    (time * 100.0).round() / 100.0
}

fn round3(time: f64) -> f64 {
    (time * 1000.0).round() / 1000.0
}

/// Tiles shared out among a scene's shots by length.
pub(crate) const SHOT_EVEN_TILES: usize = 12;
/// Most tiles one cut-aware sheet shows.
pub(crate) const SHOT_MOST_TILES: usize = 24;

/// One tile of a cut-aware `look sheet`: its 1-based shot number in the whole scene, its clipped
/// `[start, end]` span, and the sample time in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ShotTile {
    pub n: usize,
    pub start: f64,
    pub end: f64,
    pub time: f64,
}

/// The tiles a cut-aware `look sheet` draws for `shots` over `[from, to]`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ShotPlan {
    pub tiles: Vec<ShotTile>,
    /// How many shots overlap `[from, to]`.
    pub total: usize,
    /// How many of those shots fit within `limit` tiles.
    pub shown: usize,
}

/// Distributes contact-sheet tiles across `shots` overlapping `[from, to]`: every shot gets
/// at least one tile, longer shots get proportional tiles as
/// `SHOT_EVEN_TILES` even frames would give them, capped at `limit` tiles total.
pub(crate) fn shot_tiles(shots: &[(f64, f64)], from: f64, to: f64, limit: usize) -> ShotPlan {
    let mut parts: Vec<(usize, f64, f64)> = Vec::new();
    for (index, &(start, end)) in shots.iter().enumerate() {
        if !(end > from && start < to) {
            continue;
        }
        parts.push((index + 1, start.max(from), end.min(to)));
    }
    let total = parts.len();
    let shown_parts = &parts[..total.min(limit)];
    let shown = shown_parts.len();
    let length: f64 = shown_parts.iter().map(|(_, s, e)| e - s).sum();
    if shown == 0 || length <= 0.0 {
        return ShotPlan {
            tiles: Vec::new(),
            total,
            shown: 0,
        };
    }
    let mut counts: Vec<usize> = shown_parts
        .iter()
        .map(|(_, s, e)| {
            (((e - s) / length * SHOT_EVEN_TILES as f64 + 0.5).floor() as usize).max(1)
        })
        .collect();
    let total_tiles: usize = counts.iter().sum();
    if total_tiles > limit {
        for _ in 0..(total_tiles - limit) {
            let Some((most, &val)) = counts.iter().enumerate().max_by_key(|&(_, c)| c) else {
                break;
            };
            if val <= 1 {
                break;
            }
            counts[most] -= 1;
        }
    }
    let mut tiles = Vec::with_capacity(counts.iter().sum());
    for (&(n, start, end), &count) in shown_parts.iter().zip(&counts) {
        let s = round3(start);
        let e = round3(end);
        for at in 0..count {
            let time = sec(start + ((at as f64 + 0.5) * (end - start)) / count as f64);
            tiles.push(ShotTile {
                n,
                start: s,
                end: e,
                time,
            });
        }
    }
    ShotPlan {
        tiles,
        total,
        shown,
    }
}

/// A part of a scene, in scene units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Crop {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Crop {
    /// The part of a scene an agent asks for: `[x, y, width, height]` in the scene's pixels, as a
    /// list, as text or as `{x, y, width, height}`. Whole pixels, kept inside the scene.
    pub fn asked(value: &Value, scene: (f64, f64)) -> Option<Self> {
        let numbers: Vec<f64> = match value {
            Value::Array(list) => list.iter().map(Value::as_f64).collect::<Option<_>>()?,
            Value::String(text) => text
                .trim_matches(['[', ']', ' '])
                .split([',', ' '])
                .filter(|part| !part.is_empty())
                .map(|part| part.parse().ok())
                .collect::<Option<_>>()?,
            Value::Object(_) => ["x", "y", "width", "height"]
                .iter()
                .map(|key| value[key].as_f64())
                .collect::<Option<_>>()?,
            _ => return None,
        };
        let [x, y, width, height] = numbers[..] else {
            return None;
        };
        let (left, top) = (x.max(0.0).floor(), y.max(0.0).floor());
        let right = (x + width).min(scene.0).ceil();
        let bottom = (y + height).min(scene.1).ceil();
        (right > left && bottom > top).then_some(Self {
            x: left,
            y: top,
            width: right - left,
            height: bottom - top,
        })
    }

    pub fn json(&self) -> Value {
        json!({ "x": self.x, "y": self.y, "width": self.width, "height": self.height })
    }
}

impl fmt::Display for Crop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{},{} {}x{}", self.x, self.y, self.width, self.height)
    }
}

/// The part of a polygon inside the square from 0,0 to 1,1 (empty when none of it is).
pub(crate) fn clip_to_unit(corners: &[(f64, f64)]) -> Vec<(f64, f64)> {
    // How far inside each of the four sides a point is.
    let sides: [fn((f64, f64)) -> f64; 4] = [|p| p.0, |p| 1.0 - p.0, |p| p.1, |p| 1.0 - p.1];
    let mut shape = corners.to_vec();
    for inside in sides {
        let mut kept = Vec::with_capacity(shape.len() + 2);
        for (index, &to) in shape.iter().enumerate() {
            let from = shape[(index + shape.len() - 1) % shape.len()];
            let (a, b) = (inside(from), inside(to));
            if (a < 0.0) != (b < 0.0) {
                let share = a / (a - b);
                kept.push((
                    from.0 + (to.0 - from.0) * share,
                    from.1 + (to.1 - from.1) * share,
                ));
            }
            if b >= 0.0 {
                kept.push(to);
            }
        }
        shape = kept;
    }
    shape
}

/// How often `every` draws: each n-th output frame, or once every so many seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Every {
    Frames(usize),
    Seconds(f64),
}

impl Every {
    pub const HELP: &'static str = "every is a whole number of frames (every:4 draws every 4th frame) or a time in seconds (every:\"2s\", every:0.5), from from to to.";

    /// A whole number counts frames; one with a fraction, or text with a unit, is a time.
    pub fn of(value: &Value) -> Option<Self> {
        let text = value.as_str().map(|s| s.trim().to_ascii_lowercase());
        if value == &Value::Bool(true) || text.as_deref() == Some("true") {
            return Some(Self::Frames(1));
        }
        let with_unit = text.is_some_and(|text| text.ends_with(|c: char| c.is_ascii_alphabetic()));
        let number =
            crate::translate::time_from_text(value).filter(|n| n.is_finite() && *n > 0.0)?;
        Some(if with_unit || number.fract() != 0.0 {
            Self::Seconds(number)
        } else {
            Self::Frames(number as usize)
        })
    }

    /// The moments drawn from `start` to `end`, each on an output frame, and the time of the
    /// first one past `most`.
    pub fn times(self, start: f64, end: f64, most: usize, rate: f64) -> (Vec<f64>, Option<f64>) {
        let step = match self {
            Self::Frames(every) => return every_nth(start, end, every, most, rate),
            Self::Seconds(step) => step.max(1.0 / rate),
        };
        let at = |i: usize| ((start + i as f64 * step) * rate).round() / rate;
        let count = ((end - start).max(0.0) / step + 1e-6).floor() as usize + 1;
        let times = (0..count.min(most)).map(at).collect();
        (times, (count > most).then(|| sec(at(most))))
    }
}

/// Every `every`-th output frame from `start` to `end`, at most `most`, and the time of the first
/// one left out.
pub(crate) fn every_nth(
    start: f64,
    end: f64,
    every: usize,
    most: usize,
    rate: f64,
) -> (Vec<f64>, Option<f64>) {
    let frame = |time: f64| (time * rate + 1e-6).floor() as usize;
    let (first, last) = (frame(start), frame(end));
    let count = last.saturating_sub(first) / every + 1;
    let times = (0..count.min(most))
        .map(|i| (first + i * every) as f64 / rate)
        .collect();
    let rest = (count > most).then(|| sec((first + most * every) as f64 / rate));
    (times, rest)
}

/// How many tiles go in a row: at most 4 wide ones or 6 tall ones, the rows evenly filled.
pub(crate) fn columns_for(count: usize, width: u32, height: u32) -> usize {
    let most = if height > width { 6 } else { 4 };
    count.div_ceil(count.div_ceil(most).max(1)).max(1)
}

#[derive(Debug, PartialEq)]
pub(crate) struct TimesPlan {
    pub columns: usize,
    pub per_page: usize,
    pub pages: usize,
    /// How many of the asked times fit in one call.
    pub shown: usize,
}

/// How `count` tiles lay out as pages. Pages are balanced: 40 tiles that fit 36 a page come as
/// two of 20, not 36 and 4.
pub(crate) fn times_plan(count: usize, (width, height): (u32, u32)) -> TimesPlan {
    let fit = ((PAGE_WIDTH + TILE_GAP) / (width + TILE_GAP)).max(1) as usize;
    let page_width = fit as u64 * u64::from(width + TILE_GAP) - u64::from(TILE_GAP);
    let room = PAGE_PIXELS / page_width + u64::from(TILE_GAP);
    let rows = (room / u64::from(height + TILE_GAP)).max(1) as usize;
    let shown = count.min(fit * rows * PAGES_MOST);
    let pages = shown.div_ceil(fit * rows).max(1);
    let per_page = shown.div_ceil(pages).max(1);
    TimesPlan {
        columns: per_page.div_ceil(per_page.div_ceil(fit)),
        per_page,
        pages,
        shown,
    }
}

/// The tile of a scene (or its `crop`) and the scale it is drawn at. `asked` is the tile's long
/// edge, or its width as `Err`. A whole frame is drawn at most at the scene's size, a crop at 2x.
pub(crate) fn times_tile(
    scene: (f64, f64),
    crop: Option<Crop>,
    asked: Result<u32, u32>,
) -> ((u32, u32), f64) {
    let (width, height) = crop.map_or(scene, |crop| (crop.width, crop.height));
    let wanted = match asked {
        Ok(long_edge) => f64::from(long_edge) / width.max(height),
        Err(tile_width) => f64::from(tile_width) / width,
    };
    let scale = wanted
        .min(if crop.is_some() { 2.0 } else { 1.0 })
        .min(4096.0 / scene.0.max(scene.1));
    let px = |length: f64| (length * scale).round().max(2.0) as u32;
    ((px(width), px(height)), scale)
}

/// The largest tile, 480 down to 240 px, that still puts all `count` times on one page: a few
/// times get tiles big enough to read small text in.
pub(crate) fn times_edge(count: usize, scene: (f64, f64), crop: Option<Crop>) -> u32 {
    (TILE_LONG_EDGE + 40..=480)
        .rev()
        .step_by(40)
        .find(|&edge| {
            let plan = times_plan(count, times_tile(scene, crop, Ok(edge)).0);
            plan.pages == 1 && plan.shown >= count
        })
        .unwrap_or(TILE_LONG_EDGE)
}

/// A stretch of a scene (by its place in the list compared) that looks different.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Span {
    pub scene: usize,
    pub from: f64,
    pub to: f64,
}

impl Span {
    pub fn new(scene: usize, from: f64, to: f64) -> Self {
        Self {
            scene,
            from: sec(from),
            to: sec(to),
        }
    }
}

/// The times that find what changed across a scene, the step between them and the last one.
pub(crate) fn probe_times(duration: f64) -> (Vec<f64>, f64, f64) {
    let last = (duration - (duration / 100.0).min(0.05)).max(0.0);
    let step = (last / CHANGED_PROBES as f64).max(0.1);
    let count = ((last / step).ceil() as usize + 1).max(2);
    (even_times(0.0, last, count), step, last)
}

/// Runs of flagged times, each reaching to one step after its last.
pub(crate) fn spans_of_flags(
    scene: usize,
    times: &[f64],
    flags: &[bool],
    step: f64,
    last: f64,
) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut run: Option<(f64, f64)> = None;
    for (&time, &flag) in times.iter().zip(flags) {
        if flag {
            run = Some((run.map_or(time, |(from, _)| from), time));
        } else if let Some((from, to)) = run.take() {
            spans.push(Span::new(scene, from, (to + step).min(last)));
        }
    }
    if let Some((from, to)) = run {
        spans.push(Span::new(scene, from, (to + step).min(last)));
    }
    spans
}

/// The frames to draw for changed spans, at most `limit`: one in the middle of each, the rest one
/// at a time to the span with the most seconds a frame. Spans past the limit come back.
pub(crate) fn span_picks(spans: &[Span], limit: usize) -> (Vec<(Span, f64)>, Vec<Span>) {
    let (shown, left) = spans.split_at(spans.len().min(limit));
    let mut counts = vec![1usize; shown.len()];
    let length = |i: usize| shown[i].to - shown[i].from;
    for _ in shown.len()..limit {
        let roomy = |i: &usize| ((length(*i) / 0.1 + 1e-6) as usize) > counts[*i];
        let share = |i: usize| length(i) / counts[i] as f64;
        let best = (0..shown.len())
            .filter(roomy)
            .reduce(|a, b| if share(b) > share(a) { b } else { a });
        match best {
            Some(best) => counts[best] += 1,
            None => break,
        }
    }
    let picks = shown
        .iter()
        .zip(&counts)
        .flat_map(|(span, &count)| {
            (0..count).map(move |n| {
                let share = (n as f64 + 0.5) / count as f64;
                (*span, sec(span.from + share * (span.to - span.from)))
            })
        })
        .collect();
    (picks, left.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chosen_times_fill_pages_and_the_rest_is_named() {
        let (times, rest) = every_nth(1.0, 3.0, 1, 36, 30.0);
        assert_eq!((times.len(), times[0], rest), (36, 1.0, Some(2.2)));
        let scene = (1920.0, 1080.0);
        // Few times get large tiles, many get small ones on balanced pages.
        assert_eq!(times_edge(4, scene, None), 480);
        assert_eq!(times_edge(60, scene, None), 240);
        let plan = times_plan(60, (240, 135));
        assert_eq!((plan.pages, plan.per_page, plan.shown), (2, 30, 60));
        // A small layer is drawn at 2x at most.
        let small = Crop {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 50.0,
        };
        assert_eq!(times_tile(scene, Some(small), Ok(480)), ((200, 100), 2.0));
    }

    #[test]
    fn every_counts_frames_when_whole_and_seconds_otherwise() {
        assert_eq!(Every::of(&json!(4)), Some(Every::Frames(4)));
        assert_eq!(Every::of(&json!("4")), Some(Every::Frames(4)));
        assert_eq!(Every::of(&json!("2s")), Some(Every::Seconds(2.0)));
        assert_eq!(Every::of(&json!("500ms")), Some(Every::Seconds(0.5)));
        assert_eq!(Every::of(&json!(0)), None);
        // 1.95 s apart, each on an output frame, without drifting.
        let (times, rest) = Every::of(&json!(1.95))
            .expect("a time")
            .times(0.0, 8.0, 4, 30.0);
        let drawn: Vec<f64> = times.iter().map(|&t| sec(t)).collect();
        assert_eq!((drawn, rest), (vec![0.0, 1.97, 3.9, 5.87], Some(7.8)));
    }

    #[test]
    fn an_asked_crop_is_whole_pixels_inside_the_scene() {
        let scene = (1920.0, 1080.0);
        let part = Crop::asked(&json!([1700, 900.4, 400, 100]), scene).expect("a crop");
        assert_eq!(part.to_string(), "1700,900 220x101");
        assert_eq!(
            Crop::asked(&json!("[1700, 900.4, 400, 100]"), scene),
            Some(part)
        );
        assert_eq!(Crop::asked(&json!([2000, 0, 50, 50]), scene), None);
    }

    #[test]
    fn a_crop_outline_stays_on_the_picture() {
        let part = clip_to_unit(&[(0.5, -1.0), (2.0, -1.0), (2.0, 0.5), (0.5, 0.5)]);
        let mut corners = part.clone();
        corners.sort_by(|a, b| a.partial_cmp(b).expect("numbers"));
        assert_eq!(corners, [(0.5, 0.0), (0.5, 0.5), (1.0, 0.0), (1.0, 0.5)]);
        assert!(clip_to_unit(&[(2.0, 0.0), (3.0, 0.0), (3.0, 1.0)]).is_empty());
    }

    #[test]
    fn changed_spans_each_get_a_frame_and_the_longest_get_more() {
        let times = [0.0, 0.5, 1.0, 1.5, 2.0, 2.5];
        let flags = [false, true, true, false, false, true];
        let spans = spans_of_flags(0, &times, &flags, 0.5, 2.6);
        assert_eq!(spans, [Span::new(0, 0.5, 1.5), Span::new(0, 2.5, 2.6)]);
        let (picks, left) = span_picks(&spans, 3);
        let drawn: Vec<f64> = picks.iter().map(|(_, time)| *time).collect();
        assert_eq!((drawn, left.len()), (vec![0.75, 1.25, 2.55], 0));
        assert_eq!(span_picks(&spans, 1).1, [spans[1]]);
    }

    #[test]
    fn shot_tiles_give_every_shot_a_tile_and_share_the_rest_by_length() {
        let shots = vec![(0.0, 0.2), (0.2, 0.5), (0.5, 4.0)];
        let plan = shot_tiles(&shots, 0.0, 4.0, SHOT_MOST_TILES);
        assert_eq!((plan.total, plan.shown), (3, 3));
        // Short shots each get 1 tile at their middle; the 3.5 s shot gets 11 tiles.
        let shot1: Vec<f64> = plan
            .tiles
            .iter()
            .filter(|t| t.n == 1)
            .map(|t| t.time)
            .collect();
        let shot2: Vec<f64> = plan
            .tiles
            .iter()
            .filter(|t| t.n == 2)
            .map(|t| t.time)
            .collect();
        let shot3: Vec<f64> = plan
            .tiles
            .iter()
            .filter(|t| t.n == 3)
            .map(|t| t.time)
            .collect();
        assert_eq!(shot1, [0.1]);
        assert_eq!(shot2, [0.35]);
        assert_eq!(shot3.len(), 11);
        assert_eq!(shot3[0], 0.66);
        assert_eq!(*shot3.last().expect("last"), 3.84);
        // Stretch keeps original 1-based shot numbers and respects limit.
        let many: Vec<(f64, f64)> = (0..30).map(|i| (i as f64, (i + 1) as f64)).collect();
        let capped = shot_tiles(&many, 2.0, 30.0, SHOT_MOST_TILES);
        assert_eq!(
            (capped.total, capped.shown, capped.tiles.len()),
            (28, 24, 24)
        );
        assert_eq!(capped.tiles[0].n, 3);
    }
}
