//! Fair moment pairing for `look {mode:"versus"}`: compares like next to like. Each
//! row is a moment of the edit beside a reference moment at the matching place in the video
//! ([`pick_rows`], [`place_moment`]): the opening beside their opening, the loudest change (the
//! heaviest song cue, else the song shape's) beside theirs (`heard.change`), the ending beside
//! their ending, the rest by the same point of the story; a board shot whose move pins a moment
//! (`move.ref "phone-film@3.13"`) gets that moment on its own row only. Gap numbers are said only
//! for pairs of the same kind and for pinned pairs.
//!
//! Kinds: app, type (type on a plain frame), footage, device (a phone in hand) and end (the end
//! card). A board shot's kind comes from what it holds; a frame without a board, and every
//! reference moment, is classified from its pixels. A
//! reference moment here is the moment frame of one of its strips (the 4th of 6).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use kino_schema::{Board, BoardMove, BoardShot, BoardSound, BoardSubject, BoardText, Cue};
use regex_lite::Regex;

/// What each kind is called in a row (KIND_WORDS).
pub(crate) fn kind_words(kind: &str) -> &'static str {
    match kind {
        "app" => "app or flat graphics",
        "type" => "type on a plain frame",
        "device" => "phone in hand",
        "end" => "end card",
        _ => "footage",
    }
}

// A cell is flat under this spread; a frame with at most PLAIN_ROWS rows of busy cells, or this
// share of flat cells, is a plain frame (type or a logo on a background).
const FLAT: f32 = 0.02;
const PLAIN_ROWS: usize = 3;
const PLAIN_SHARE: f64 = 0.85;
// Skin-colored pixels past this share: people on screen. Flat cells past APP_FLAT, or edges this
// sharp (small interface text), with no people: an app or UI recording.
const SKIN: f64 = 0.2;
const APP_FLAT: f64 = 0.3;
const APP_SHARP: f64 = 700.0;
/// A plain frame in the last share of the edit is its end card.
const END_SHARE: f64 = 0.85;
/// Gaps worth saying: the hero's share of the frame apart by this much; contrast apart by this
/// ratio and amount.
const FILL_GAP: f64 = 0.2;
const CONTRAST_GAP: f64 = 0.05;
const CONTRAST_RATIO: f64 = 1.5;

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn percent(value: f64) -> String {
    format!("{}%", (value * 100.0).round())
}

// ---- softness and accent --------------------------------------------------------------------
// Read from one copy of the frame with a fixed pixel count (640 x 360 at 16:9, the frame's own
// shape kept, each copy pixel the box average of the source pixels it covers); a smaller source
// is read at its own size. edge: the share of edge contrast within 1 px (luma, edges only);
// accent: the share of bright saturated pixels; peak: the brightest saturated 16 x 9 region.
const SOFT_AREA: f64 = 640.0 * 360.0;
const EDGE_GATE: f64 = 0.03;
const ACCENT_LEVEL: f64 = 0.8;
const ACCENT_SATURATION: f64 = 0.5;
const ACCENT_CELL: f64 = 0.25;
/// The long edge an edit frame is drawn at for the softness and accent lines.
pub(crate) const SOFT_EDGE: u32 = 640;
const EDGE_GAP: f64 = 0.02;
const ACCENT_GAP: f64 = 0.005;
const PEAK_GAP: f64 = 16.0;
const SOFTEN_CALL: &str = "blur the main picture a little (footage or its group, not the words), edit {ops:[{op:\"update_layer\", layer:\"<picture layer>\", properties:{blur:3}}]} (scene px at 1080p), then look versus again.";
const DIM_GLOW_CALL: &str = "lower the glow's strength (about half), edit {ops:[{op:\"update_animation\", animation:\"<layer>.effect\", properties:{to:{strength:0.6}}}]}.";
const DIM_COLOR_CALL: &str = "a darker accent color (about 60% of its brightness), edit {ops:[{op:\"update_layer\", layer:\"<accent layer>\", properties:{fill:\"<darker color>\"}}]} (stroke for a line).";

/// A frame's softness and accent (softAccent).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct SoftAccent {
    /// None for a frame with no edges at all (a flat card).
    pub edge: Option<f64>,
    pub accent: f64,
    pub peak: f64,
}

/// A separable box average of radius `r` (edges average the pixels inside the frame).
fn box_average(source: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let mut across = vec![0f32; w * h];
    let mut out = vec![0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let (lo, hi) = (x.saturating_sub(r), (x + r).min(w - 1));
            let sum: f64 = (lo..=hi).map(|k| f64::from(source[y * w + k])).sum();
            across[y * w + x] = (sum / (hi - lo + 1) as f64) as f32;
        }
    }
    for y in 0..h {
        for x in 0..w {
            let (lo, hi) = (y.saturating_sub(r), (y + r).min(h - 1));
            let sum: f64 = (lo..=hi).map(|k| f64::from(across[k * w + x])).sum();
            out[y * w + x] = (sum / (hi - lo + 1) as f64) as f32;
        }
    }
    out
}

/// The softness and accent of RGBA pixels.
pub(crate) fn soft_accent(rgba: &[u8], width: usize, height: usize) -> SoftAccent {
    let scale = (SOFT_AREA / (width * height).max(1) as f64).sqrt().min(1.0);
    let w = ((width as f64 * scale).round() as usize).max(8);
    let h = ((height as f64 * scale).round() as usize).max(8);
    let mut luma = vec![0f32; w * h];
    let mut bright = 0usize;
    let (cell_cols, cell_rows) = if w >= h { (16, 9) } else { (9, 16) };
    let (cell_w, cell_h) = (w as f64 / cell_cols as f64, h as f64 / cell_rows as f64);
    let mut saturated = vec![0u32; cell_cols * cell_rows];
    let mut levels = vec![0f32; cell_cols * cell_rows];
    for y in 0..h {
        let y0 = y * height / h;
        let y1 = (y0 + 1).max((y + 1) * height / h);
        for x in 0..w {
            let x0 = x * width / w;
            let x1 = (x0 + 1).max((x + 1) * width / w);
            let (mut r, mut g, mut b, mut n) = (0f64, 0f64, 0f64, 0f64);
            for sy in y0..y1.min(height) {
                for sx in x0..x1.min(width) {
                    let at = (sy * width + sx) * 4;
                    r += f64::from(rgba[at]);
                    g += f64::from(rgba[at + 1]);
                    b += f64::from(rgba[at + 2]);
                    n += 1.0;
                }
            }
            if n == 0.0 {
                continue;
            }
            let (r, g, b) = (r / (n * 255.0), g / (n * 255.0), b / (n * 255.0));
            luma[y * w + x] = (0.2126 * r + 0.7152 * g + 0.0722 * b) as f32;
            let high = r.max(g).max(b);
            let spread = high - r.min(g).min(b);
            if high > 0.2 && spread / high >= ACCENT_SATURATION {
                let row = ((y as f64 / cell_h).floor() as usize).min(cell_rows - 1);
                let col = ((x as f64 / cell_w).floor() as usize).min(cell_cols - 1);
                saturated[row * cell_cols + col] += 1;
                levels[row * cell_cols + col] += high as f32;
                if high >= ACCENT_LEVEL {
                    bright += 1;
                }
            }
        }
    }
    let fine = box_average(&luma, w, h, 1);
    let coarse = box_average(&luma, w, h, 3);
    let (mut fine_sum, mut coarse_sum) = (0f64, 0f64);
    // 4 px in from the border, so the copy's own edge is not an edge.
    for y in 4..h - 4 {
        for x in 4..w - 4 {
            let at = y * w + x;
            let wide = (f64::from(luma[at]) - f64::from(coarse[at])).abs();
            if wide < EDGE_GATE {
                continue;
            }
            fine_sum += (f64::from(luma[at]) - f64::from(fine[at])).abs();
            coarse_sum += wide;
        }
    }
    let mut peak = 0f64;
    for (count, level) in saturated.iter().zip(&levels) {
        if f64::from(*count) >= ACCENT_CELL * cell_w * cell_h && *count > 0 {
            peak = peak.max(f64::from(*level) / f64::from(*count));
        }
    }
    SoftAccent {
        edge: (coarse_sum > 0.0).then(|| (fine_sum / coarse_sum * 1000.0).round() / 1000.0),
        accent: (bright as f64 / (w * h) as f64 * 10000.0).round() / 10000.0,
        peak: (peak * 255.0).round(),
    }
}

/// The upper middle of the finite values.
fn middle(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut list: Vec<f64> = values.filter(|v| v.is_finite()).collect();
    list.sort_by(f64::total_cmp);
    list.get(list.len() / 2).copied()
}

fn span_text(low: f64, high: f64, show: impl Fn(f64) -> String) -> String {
    if low == high {
        show(low)
    } else {
        format!("{} to {}", show(low), show(high))
    }
}

/// The softness and accent lines of look versus (softAccentLines): the edit's frames against
/// each reference's (one list per reference; its median counts). A measure, never a gate. Empty
/// when either side has no frames. `glows`: whether the edit has a glow to lower.
pub(crate) fn soft_accent_lines(
    mine: &[SoftAccent],
    refs: &[Vec<SoftAccent>],
    glows: bool,
) -> Vec<String> {
    let theirs: Vec<&Vec<SoftAccent>> = refs.iter().filter(|list| !list.is_empty()).collect();
    if mine.is_empty() || theirs.is_empty() {
        return Vec::new();
    }
    let edge_of = |s: &SoftAccent| s.edge.unwrap_or(f64::NAN);
    let ours_edge = middle(mine.iter().map(edge_of));
    let ours_accent = middle(mine.iter().map(|s| s.accent)).unwrap_or(0.0);
    let ours_peak = middle(mine.iter().map(|s| s.peak)).unwrap_or(0.0);
    let range = |key: &dyn Fn(&SoftAccent) -> f64| {
        let values: Vec<f64> = theirs
            .iter()
            .filter_map(|list| middle(list.iter().map(key)))
            .collect();
        (!values.is_empty()).then(|| {
            let low = values.iter().copied().fold(f64::INFINITY, f64::min);
            let high = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            (low, high)
        })
    };
    let edge = range(&edge_of);
    let accent = range(&|s| s.accent).unwrap_or((0.0, 0.0));
    let peak = range(&|s| s.peak).unwrap_or((0.0, 0.0));
    let n = theirs.len();
    let whose = format!("{n} saved reference{}", if n == 1 { "" } else { "s" });
    let mut lines = Vec::new();
    match (edge, ours_edge) {
        (Some((low, high)), Some(ours)) => {
            let tail = if ours > high + EDGE_GAP {
                format!(": sharper than theirs. One call: {SOFTEN_CALL}")
            } else if ours < low - EDGE_GAP {
                ": softer than theirs.".to_string()
            } else {
                ": inside their range.".to_string()
            };
            lines.push(format!(
                "softness: edge sharpness {ours:.2} (share of edge contrast within 1 px, 640x360 luma copy), your {whose} {}{tail}",
                span_text(low, high, |v| format!("{v:.2}"))
            ));
        }
        _ => lines.push(format!(
            "softness: not compared, {} no edges (flat frames).",
            if ours_edge.is_none() {
                "your frames have".to_string()
            } else {
                format!("your {whose} have")
            }
        )),
    }
    let wider = ours_accent > accent.1 + ACCENT_GAP;
    let brighter = wider || ours_peak > peak.1 + PEAK_GAP;
    let dimmer = ours_accent < accent.0 - ACCENT_GAP && ours_peak < peak.0 - PEAK_GAP;
    let pct = |v: f64| format!("{}%", (v * 1000.0).round() / 10.0);
    let tail = if brighter {
        format!(
            ": brighter than theirs. One call: {}",
            if wider && glows {
                DIM_GLOW_CALL
            } else {
                DIM_COLOR_CALL
            }
        )
    } else if dimmer {
        ": quieter than theirs.".to_string()
    } else {
        ": inside their range.".to_string()
    };
    lines.push(format!(
        "accent: {} of the frame bright and saturated, brightest saturated region {ours_peak} of 255; your {whose} {}, region {}{tail}",
        pct(ours_accent),
        span_text(accent.0, accent.1, pct),
        span_text(peak.0, peak.1, |v| format!("{v}"))
    ));
    lines
}

// ---- frame stats and kinds ------------------------------------------------------------------

const SHARP_W: usize = 160;
const SHARP_H: usize = 90;
const CELL_COLS: usize = 16;
const CELL_ROWS: usize = 9;

/// Plain numbers from an image's RGBA pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct FrameStats {
    pub plain: bool,
    pub skin: f64,
    pub flat: f64,
    pub sharp: f64,
    pub fill: f64,
    pub contrast: f64,
    pub soft: SoftAccent,
}

/// Computes RGBA frame stats (16 x 9 luma cells and sharpness) on
/// a 160 x 90 gray copy, then the plain, skin, flat, hero fill and contrast numbers.
pub(crate) fn frame_stats(rgba: &[u8], width: usize, height: usize) -> FrameStats {
    let mut gray = vec![0f32; SHARP_W * SHARP_H];
    let mut count = vec![0u32; SHARP_W * SHARP_H];
    let step = (width.min(height) / 180).max(1);
    for y in (0..height).step_by(step) {
        let sy = (y * SHARP_H / height).min(SHARP_H - 1);
        for x in (0..width).step_by(step) {
            let at = (y * width + x) * 4;
            let luma = (0.2126 * f64::from(rgba[at])
                + 0.7152 * f64::from(rgba[at + 1])
                + 0.0722 * f64::from(rgba[at + 2]))
                / 255.0;
            let sc = sy * SHARP_W + (x * SHARP_W / width).min(SHARP_W - 1);
            gray[sc] = (f64::from(gray[sc]) + luma) as f32;
            count[sc] += 1;
        }
    }
    for (value, n) in gray.iter_mut().zip(&count) {
        *value = (f64::from(*value) / f64::from((*n).max(1))) as f32;
    }
    // Laplacian variance: high for crisp edges, low for a blurred or flat picture.
    let (mut sum, mut squares, mut n) = (0f64, 0f64, 0f64);
    for y in 1..SHARP_H - 1 {
        for x in 1..SHARP_W - 1 {
            let at = y * SHARP_W + x;
            let g = |i: usize| f64::from(gray[i]);
            let lap = g(at - 1) + g(at + 1) + g(at - SHARP_W) + g(at + SHARP_W) - 4.0 * g(at);
            sum += lap;
            squares += lap * lap;
            n += 1.0;
        }
    }
    let lap_mean = sum / n;
    let sharp = (squares / n - lap_mean * lap_mean) * 1e4;
    let (cell_w, cell_h) = (SHARP_W / CELL_COLS, SHARP_H / CELL_ROWS);
    let mut means = Vec::with_capacity(CELL_COLS * CELL_ROWS);
    let mut spreads = Vec::with_capacity(CELL_COLS * CELL_ROWS);
    for row in 0..CELL_ROWS {
        for col in 0..CELL_COLS {
            let (mut sum, mut squares) = (0f64, 0f64);
            for y in row * cell_h..(row + 1) * cell_h {
                for x in col * cell_w..(col + 1) * cell_w {
                    let value = f64::from(gray[y * SHARP_W + x]);
                    sum += value;
                    squares += value * value;
                }
            }
            let n = (cell_w * cell_h) as f64;
            let average = sum / n;
            means.push(average as f32);
            spreads.push((squares / n - average * average).max(0.0).sqrt() as f32);
        }
    }
    let cells = CELL_COLS * CELL_ROWS;
    let mut border: Vec<f32> = (0..cells)
        .filter(|cell| {
            let (row, col) = (cell / CELL_COLS, cell % CELL_COLS);
            row == 0 || col == 0 || row == CELL_ROWS - 1 || col == CELL_COLS - 1
        })
        .map(|cell| means[cell])
        .collect();
    border.sort_by(f32::total_cmp);
    let background = f64::from(border[border.len() / 2]);
    let (mut flat, mut hero) = (0usize, 0usize);
    let mut busy_rows = [false; CELL_ROWS];
    for cell in 0..cells {
        if spreads[cell] < FLAT {
            flat += 1;
        } else {
            busy_rows[cell / CELL_COLS] = true;
        }
        if spreads[cell] >= FLAT || (f64::from(means[cell]) - background).abs() >= 0.1 {
            hero += 1;
        }
    }
    let (mut skin, mut sampled) = (0usize, 0usize);
    for at in (0..rgba.len().saturating_sub(3)).step_by(4 * 37) {
        let (r, g, b) = (
            i32::from(rgba[at]),
            i32::from(rgba[at + 1]),
            i32::from(rgba[at + 2]),
        );
        sampled += 1;
        if r > 95 && g > 40 && b > 20 && r > g && r > b && r - g > 15 && r - g.min(b) > 15 {
            skin += 1;
        }
    }
    let busy = busy_rows.iter().filter(|busy| **busy).count();
    FrameStats {
        plain: busy <= PLAIN_ROWS || flat as f64 / cells as f64 >= PLAIN_SHARE,
        skin: round2(skin as f64 / sampled.max(1) as f64),
        flat: round2(flat as f64 / cells as f64),
        sharp: sharp.round(),
        fill: round2(hero as f64 / cells as f64),
        contrast: cell_contrast(&means),
        soft: soft_accent(rgba, width, height),
    }
}

/// Contrast from the mean luma of each cell: 2 x their standard deviation, 2 decimals.
fn cell_contrast(means: &[f32]) -> f64 {
    if means.is_empty() {
        return 0.0;
    }
    let (sum, squares) = means.iter().fold((0f64, 0f64), |(s, q), v| {
        let v = f64::from(*v);
        (s + v, q + v * v)
    });
    let count = means.len() as f64;
    let average = sum / count;
    round2(2.0 * (squares / count - average * average).max(0.0).sqrt())
}

/// A frame's kind from its stats: type (plain), footage (people) or app (pixelKind).
pub(crate) fn pixel_kind(stats: &FrameStats) -> &'static str {
    if stats.plain {
        "type"
    } else if stats.skin >= SKIN {
        "footage"
    } else if stats.flat >= APP_FLAT || stats.sharp >= APP_SHARP {
        "app"
    } else {
        "footage"
    }
}

/// The kind of the edit's frame from its pixels: a plain frame near the end is the end card.
pub(crate) fn edit_pixel_kind(stats: &FrameStats, share: f64) -> &'static str {
    if stats.plain && share >= END_SHARE {
        "end"
    } else {
        pixel_kind(stats)
    }
}

/// Stats of reference moment frames, by file, size and modified time (4000 at most, then all
/// cleared), so repeated versus calls do not reread unchanged frames.
type StillStats = HashMap<PathBuf, (u64, u128, FrameStats)>;
static STILL_STATS: LazyLock<Mutex<StillStats>> = LazyLock::new(|| Mutex::new(HashMap::new()));
const STILL_STATS_KEPT: usize = 4000;

/// The stats of a strip's moment frame (the 4th of `frames` side by side), kept by its file's
/// size and modified time. None when it cannot be read.
pub(crate) fn strip_moment_stats(file: &Path, frames: u32) -> Option<FrameStats> {
    let meta = std::fs::metadata(file).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |time| time.as_nanos());
    if let Ok(kept) = STILL_STATS.lock()
        && let Some((len, at, stats)) = kept.get(file)
        && (*len, *at) == (meta.len(), modified)
    {
        return Some(*stats);
    }
    let sheet = image::open(file).ok()?.to_rgba8();
    let width = sheet.width() / frames.max(1);
    if width == 0 || sheet.height() == 0 {
        return None;
    }
    let x0 = width * (frames.min(4) - 1);
    let mut pixels = Vec::with_capacity((width * sheet.height() * 4) as usize);
    for y in 0..sheet.height() {
        let at = ((y * sheet.width() + x0) * 4) as usize;
        pixels.extend_from_slice(&sheet.as_raw()[at..at + (width * 4) as usize]);
    }
    let stats = frame_stats(&pixels, width as usize, sheet.height() as usize);
    if let Ok(mut kept) = STILL_STATS.lock() {
        if kept.len() >= STILL_STATS_KEPT {
            kept.clear();
        }
        kept.insert(file.to_path_buf(), (meta.len(), modified, stats));
    }
    Some(stats)
}

// ---- board shots ----------------------------------------------------------------------------

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a fixed pattern")
}
static SCREEN_NAME: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)screen|recording|\brec\b|capture|screencast"));
static IMAGE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\.(png|jpe?g|webp|gif|heic|avif|bmp|tiff?)$"));
static APP_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\b(app|apps|screen|screens|ui|dashboard|interface|website|web page|inbox|editor|settings|desktop|browser|screenshot)\b",
    )
});
static DEVICE_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)\b(phone|iphone|device|laptop|tablet|holding|holds|hands?|scroll(?:s|ing)?|taps?)\b")
});
static NAME_WORDS: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\b(logo|wordmark|title|brand|product name|name card)\b"));
/// A board move's pin: `phone-film@3.13` or `yt:<id>@12`.
static MOVE_REF: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^(?:yt:)?([a-z0-9][a-z0-9_-]{0,47})@(\d{1,4}(?:\.\d{1,2})?)$"));

/// "none", "screen", "still" or "footage" for a shot's media and its file name (mediaKind).
fn media_kind(src: &str, name: Option<&str>) -> &'static str {
    if src == "none" {
        return "none";
    }
    if SCREEN_NAME.is_match(name.unwrap_or(src)) {
        return "screen";
    }
    if IMAGE.is_match(name.unwrap_or_default()) || IMAGE.is_match(src) {
        "still"
    } else {
        "footage"
    }
}

/// The words a shot holds: its on-screen text, its subject, its why and its sound.
fn words_of(shot: &BoardShot) -> String {
    let text = match &shot.text {
        BoardText::Spec(spec) => spec.text.as_str(),
        BoardText::None(_) => "",
    };
    let subject = match &shot.subject {
        BoardSubject::Detail(detail) => detail.what.as_str(),
        BoardSubject::None(_) => "",
    };
    let sound = match &shot.sound {
        BoardSound::Spec(spec) => spec.what.as_deref().unwrap_or(""),
        BoardSound::None(_) => "",
    };
    [text, subject, shot.why.as_str(), sound].join(" · ")
}

fn shows_app(shot: &BoardShot, name: Option<&str>) -> bool {
    media_kind(&shot.media, name) == "screen"
        || (shot.media != "none" && APP_WORDS.is_match(&words_of(shot)))
}

/// Classifies a board shot's kind from its contents; `name` resolves a media src to its file name.
pub(crate) fn board_shot_kind(
    board: &Board,
    index: usize,
    name: &dyn Fn(&str) -> Option<String>,
) -> &'static str {
    let shot = &board.shots[index];
    let last = index + 1 == board.shots.len();
    let own = name(&shot.media);
    let media = media_kind(&shot.media, own.as_deref());
    if media == "none" {
        return if last { "end" } else { "type" };
    }
    let words = words_of(shot);
    let screen = shows_app(shot, own.as_deref());
    if screen {
        return "app";
    }
    if media == "still" {
        return if last {
            "end"
        } else if NAME_WORDS.is_match(&words) {
            "type"
        } else {
            "footage"
        };
    }
    let near_app = |other: Option<&BoardShot>| {
        other.is_some_and(|other| shows_app(other, name(&other.media).as_deref()))
    };
    let device = media == "footage"
        && DEVICE_WORDS.is_match(&words)
        && (near_app(index.checked_sub(1).and_then(|i| board.shots.get(i)))
            || near_app(board.shots.get(index + 1)));
    if device { "device" } else { "footage" }
}

// ---- pins -------------------------------------------------------------------------------------

/// A saved reference as the pins and pairs read it.
#[derive(Debug, Clone, Default)]
pub(crate) struct VersusRef {
    pub id: String,
    pub keys: Vec<String>,
    pub title: String,
    pub channel: String,
    /// Its length in seconds (refLength: 1 when unknown).
    pub length: f64,
    /// Its loudest change in seconds (heard.change.at), when measured.
    pub loudest: Option<f64>,
    /// Its moments in time order (strips), with their kinds and stats; empty without strips.
    pub moments: Vec<RefMoment>,
}

#[derive(Debug, Clone)]
pub(crate) struct RefMoment {
    pub at: f64,
    pub file: String,
    pub kind: &'static str,
    pub stats: Option<FrameStats>,
}

/// Each moment's kind from its pixels; the plain moments that run to the end of the reference
/// are its end card (referenceMoments).
pub(crate) fn mark_end_card(moments: &mut [RefMoment]) {
    for moment in moments.iter_mut().rev() {
        if moment.kind != "type" {
            break;
        }
        moment.kind = "end";
    }
}

/// The saved reference a board key names: saved with that key, or with that id, else the only
/// one whose title or channel has every word of the key.
pub(crate) fn ref_for_key<'a>(refs: &'a [VersusRef], key: &str) -> Option<&'a VersusRef> {
    let want = key.trim().to_lowercase();
    let exact = refs.iter().find(|r| {
        r.keys.contains(&want) || {
            let id = r.id.to_lowercase();
            id == want || id == format!("yt:{want}")
        }
    });
    if exact.is_some() || want.is_empty() {
        return exact;
    }
    let words: Vec<&str> = want.split(['-', '_']).filter(|w| !w.is_empty()).collect();
    let named: Vec<&VersusRef> = refs
        .iter()
        .filter(|r| {
            let have = format!("{} {}", r.title, r.channel).to_lowercase();
            let have: Vec<&str> = have
                .split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit())
                .collect();
            words.iter().all(|word| have.contains(word))
        })
        .collect();
    (named.len() == 1).then(|| named[0])
}

/// A shot's pin: the pinned moment of a saved reference.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Pin {
    pub shot: usize,
    pub ref_id: String,
    pub ref_at: f64,
    pub file: String,
    pub pinned: String,
    pub far: Option<String>,
}

/// A pinned still farther than this from the pinned second is said in the row.
const PIN_NEAR: f64 = 0.6;

/// The board's pins: each shot whose move.ref names a saved reference
/// with moments, at the moment nearest the pinned second. Also the pins no saved reference
/// matched (`missing`) and those whose reference has no moments yet (`waiting`).
pub(crate) fn pinned_pairs(
    board: &Board,
    refs: &[VersusRef],
) -> (Vec<Pin>, Vec<String>, Vec<String>) {
    let (mut pins, mut missing, mut waiting) = (Vec::new(), Vec::new(), Vec::new());
    for (index, shot) in board.shots.iter().enumerate() {
        let Some(BoardMove::Designed { reference, .. }) = &shot.move_spec else {
            continue;
        };
        let text = reference.trim();
        let Some(found) = MOVE_REF.captures(text) else {
            continue;
        };
        let whole = found[0].to_string();
        let found_ref = ref_for_key(refs, &found[1]);
        let Some(one) = found_ref.filter(|r| !r.moments.is_empty()) else {
            let list = if found_ref.is_some() {
                &mut waiting
            } else {
                &mut missing
            };
            list.push(format!("shot {} {whole}", index + 1));
            continue;
        };
        let second: f64 = found[2].parse().unwrap_or(0.0);
        let still = one
            .moments
            .iter()
            .reduce(|best, m| {
                if (m.at - second).abs() < (best.at - second).abs() {
                    m
                } else {
                    best
                }
            })
            .expect("moments");
        pins.push(Pin {
            shot: index + 1,
            ref_id: one.id.clone(),
            ref_at: still.at,
            file: still.file.clone(),
            pinned: whole,
            far: ((still.at - second).abs() > PIN_NEAR).then(|| {
                format!(
                    "pinned {second} s, nearest still {} s; save the reference again for 1 s stills",
                    still.at
                )
            }),
        });
    }
    (pins, missing, waiting)
}

// ---- the loudest change -----------------------------------------------------------------------

static SONG_CUE: LazyLock<Regex> = LazyLock::new(|| re(r"^song-(.+)-\d+$"));

/// The edit's loudest change: its heaviest song cue (fit_music's song-<kind>-<n>, not the intro
/// or outro), the earliest of equal weights (editLoudest).
pub(crate) fn edit_loudest(cues: &[Cue]) -> Option<f64> {
    let mut best: Option<(f64, f64)> = None;
    for cue in cues {
        let Some(kind) = SONG_CUE.captures(&cue.name).map(|c| c[1].to_string()) else {
            continue;
        };
        let Some(weight) = cue.weight.filter(|w| w.is_finite()) else {
            continue;
        };
        if kind == "intro" || kind == "outro" || !cue.time.is_finite() {
            continue;
        }
        if best.is_none_or(|(time, most)| weight > most || (weight == most && cue.time < time)) {
            best = Some((cue.time, weight));
        }
    }
    best.map(|(time, _)| time)
}

// ---- rows and pairs ---------------------------------------------------------------------------

/// A moment of the edit that may get a row: a board shot or an even point of the story.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Moment {
    pub start: f64,
    pub end: f64,
    pub at: f64,
    /// Its board shot (1-based), when it is one.
    pub shot: Option<usize>,
}

/// A picked row: the moment, its role and whether it is the further loudest-change row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PickedRow {
    pub moment: Moment,
    pub role: &'static str,
    pub extra: bool,
}

/// A loudest change inside the opening or ending shot is its own row this far (s) from its frame.
const PEAK_APART: f64 = 1.0;

/// The rows to pair, at most `most` of the edit's `moments` (pickRows): the first ("opening"),
/// the one holding the loudest change `peak` ("peak"), the last ("ending"), the `keep` ones
/// (indexes of pinned shots, "place"), then the rest spread over the video. In time order.
pub(crate) fn pick_rows(
    moments: &[Moment],
    most: usize,
    peak: Option<f64>,
    keep: &[usize],
) -> Vec<PickedRow> {
    let mut roles: Vec<Option<&'static str>> = vec![None; moments.len()];
    let mut taken = 0usize;
    let mut limit = most;
    let mut take = |index: Option<usize>, role, roles: &mut Vec<Option<&'static str>>, limit| {
        if let Some(index) = index
            && taken < limit
            && roles[index].is_none()
        {
            roles[index] = Some(role);
            taken += 1;
        }
    };
    take(
        (!moments.is_empty()).then_some(0),
        "opening",
        &mut roles,
        limit,
    );
    if moments.len() > 1 {
        take(Some(moments.len() - 1), "ending", &mut roles, limit);
    }
    let mut extra = None;
    if let Some(peak) = peak.filter(|p| p.is_finite()) {
        let holding = moments
            .iter()
            .position(|m| m.start <= peak && peak < m.end)
            .or_else(|| {
                (0..moments.len()).reduce(|best, i| {
                    if (moments[i].at - peak).abs() < (moments[best].at - peak).abs() {
                        i
                    } else {
                        best
                    }
                })
            });
        if let Some(index) = holding {
            let count = roles.iter().flatten().count();
            if roles[index].is_none() {
                take(Some(index), "peak", &mut roles, limit);
            } else if count < most && (moments[index].at - peak).abs() >= PEAK_APART {
                extra = Some(PickedRow {
                    moment: moments[index].clone(),
                    role: "peak",
                    extra: true,
                });
                limit = most - 1;
            }
        }
    }
    for index in keep {
        take(Some(*index), "place", &mut roles, limit);
    }
    while roles.iter().flatten().count() < limit.min(moments.len()) {
        let mut best = None;
        let mut far = -1.0;
        for (i, moment) in moments.iter().enumerate() {
            if roles[i].is_some() {
                continue;
            }
            let gap = moments
                .iter()
                .zip(&roles)
                .filter(|(_, role)| role.is_some())
                .map(|(other, _)| (other.at - moment.at).abs())
                .fold(f64::INFINITY, f64::min);
            if gap > far {
                best = Some(i);
                far = gap;
            }
        }
        if best.is_none() {
            break;
        }
        take(best, "place", &mut roles, limit);
    }
    let mut rows: Vec<PickedRow> = moments
        .iter()
        .zip(&roles)
        .filter_map(|(moment, role)| {
            role.map(|role| PickedRow {
                moment: moment.clone(),
                role,
                extra: false,
            })
        })
        .collect();
    if let Some(extra) = extra {
        let peak = peak.unwrap_or_default();
        rows.push(extra);
        rows.sort_by(|a, b| {
            let key = |row: &PickedRow| if row.extra { peak } else { row.moment.at };
            key(a).total_cmp(&key(b))
        });
    }
    rows
}

/// A reference moment shows on at most this many rows while another can take the row.
pub(crate) const ROWS_PER_STILL: usize = 2;
const KIND_COST: f64 = 0.2;
const ROLE_KIND_SECONDS: f64 = 1.5;
const USED_COST: f64 = 0.1;
const FULL: f64 = 100.0;

/// The reference moment found for a row (placeMoment).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Placed {
    pub r#ref: usize,
    pub moment: usize,
    pub same: bool,
    pub by_place: bool,
    /// Why another kind was used: "none", "full" or "far".
    pub other_why: Option<&'static str>,
}

fn use_key(id: &str, at: f64) -> String {
    format!("{id}@{at}")
}

/// The reference moment for one row of the edit (placeMoment): the moment nearest the same place
/// in a reference (its opening, its loudest change, its ending, else the same share of the
/// story), the same kind first, a moment used on fewer rows first.
pub(crate) fn place_moment(
    refs: &[VersusRef],
    kind: &str,
    role: &str,
    share: f64,
    uses: &HashMap<String, usize>,
) -> Option<Placed> {
    let mut best: Option<(f64, Placed)> = None;
    let (mut kind_stills, mut kind_open) = (0usize, 0usize);
    for (r, one) in refs.iter().enumerate() {
        let length = one.length;
        let loudest = one.loudest;
        let target = match (role, loudest) {
            ("opening", _) => 0.0,
            ("ending", _) => 1.0,
            ("peak", Some(loud)) => loud / length,
            _ => share,
        };
        let kind_cost = if role == "place" {
            KIND_COST
        } else {
            KIND_COST.min(ROLE_KIND_SECONDS / length)
        };
        for (m, moment) in one.moments.iter().enumerate() {
            let count = uses.get(&use_key(&one.id, moment.at)).copied().unwrap_or(0);
            let same = moment.kind == kind;
            if same {
                kind_stills += 1;
                if count < ROWS_PER_STILL {
                    kind_open += 1;
                }
            }
            let off = match loudest {
                Some(loud) if role == "peak" && moment.at < loud => {
                    (loud - moment.at) / length + 0.01
                }
                _ => (moment.at / length - target).abs(),
            };
            let distance = off
                + if same { 0.0 } else { kind_cost }
                + if count >= ROWS_PER_STILL {
                    FULL
                } else {
                    count as f64 * USED_COST
                };
            if best.as_ref().is_none_or(|(d, _)| distance < *d) {
                best = Some((
                    distance,
                    Placed {
                        r#ref: r,
                        moment: m,
                        same,
                        by_place: role == "peak" && loudest.is_none(),
                        other_why: None,
                    },
                ));
            }
        }
    }
    best.map(|(_, mut placed)| {
        placed.other_why = (!placed.same).then_some(if kind_stills == 0 {
            "none"
        } else if kind_open == 0 {
            "full"
        } else {
            "far"
        });
        placed
    })
}

/// One row of the edit to pair: where it is, its kind and its pin.
#[derive(Debug, Clone)]
pub(crate) struct Slot {
    pub row: PickedRow,
    /// Its time in the video (the frame shown).
    pub at: f64,
    pub kind: &'static str,
    pub pin: Option<Pin>,
}

/// A paired row (pairRows).
#[derive(Debug, Clone)]
pub(crate) struct Pair {
    pub n: usize,
    /// The slot it pairs (index into the slots given).
    pub slot: usize,
    pub ref_id: Option<String>,
    pub ref_at: Option<f64>,
    pub still: Option<String>,
    /// "pinned", "kind", "place" or "none".
    pub matched: &'static str,
    pub same: bool,
    pub theirs: Option<FrameStats>,
    pub pinned: Option<String>,
    pub far: Option<String>,
    pub full: Option<String>,
    pub other_why: Option<&'static str>,
    pub by_place: bool,
    pub gaps: Vec<String>,
}

/// The pairs of look versus (pairRows): pins first (at most ROWS_PER_STILL rows a moment), then
/// the opening, loudest change and ending, then the rest; numbered in time order.
pub(crate) fn pair_rows(slots: &[Slot], refs: &[VersusRef], total: f64) -> Vec<Pair> {
    let mut uses: HashMap<String, usize> = HashMap::new();
    let order = |slot: &Slot| {
        if slot.pin.is_some() {
            0
        } else if slot.row.role == "place" {
            2
        } else {
            1
        }
    };
    let mut sorted: Vec<usize> = (0..slots.len()).collect();
    sorted.sort_by(|&a, &b| {
        order(&slots[a])
            .cmp(&order(&slots[b]))
            .then(slots[a].at.total_cmp(&slots[b].at))
    });
    let mut pairs = Vec::new();
    for index in sorted {
        let slot = &slots[index];
        let empty = Pair {
            n: 0,
            slot: index,
            ref_id: None,
            ref_at: None,
            still: None,
            matched: "none",
            same: false,
            theirs: None,
            pinned: None,
            far: None,
            full: None,
            other_why: None,
            by_place: false,
            gaps: Vec::new(),
        };
        if let Some(pin) = &slot.pin {
            let key = use_key(&pin.ref_id, pin.ref_at);
            if uses.get(&key).copied().unwrap_or(0) < ROWS_PER_STILL {
                *uses.entry(key).or_default() += 1;
                let moment = refs
                    .iter()
                    .find(|r| r.id == pin.ref_id)
                    .and_then(|r| r.moments.iter().find(|m| m.at == pin.ref_at));
                pairs.push(Pair {
                    ref_id: Some(pin.ref_id.clone()),
                    ref_at: Some(pin.ref_at),
                    still: Some(pin.file.clone()),
                    matched: "pinned",
                    same: moment.is_some_and(|m| m.kind == slot.kind),
                    theirs: moment.and_then(|m| m.stats),
                    pinned: Some(pin.pinned.clone()),
                    far: pin.far.clone(),
                    ..empty
                });
                continue;
            }
        }
        let full = slot.pin.as_ref().map(|pin| {
            format!(
                "{} is on {ROWS_PER_STILL} rows already, placed by position",
                pin.pinned
            )
        });
        let share = slot.at / total;
        let Some(found) = place_moment(refs, slot.kind, slot.row.role, share, &uses) else {
            pairs.push(Pair { full, ..empty });
            continue;
        };
        let one = &refs[found.r#ref];
        let moment = &one.moments[found.moment];
        *uses.entry(use_key(&one.id, moment.at)).or_default() += 1;
        pairs.push(Pair {
            ref_id: Some(one.id.clone()),
            ref_at: Some(moment.at),
            still: Some(moment.file.clone()),
            matched: if found.same { "kind" } else { "place" },
            same: found.same,
            theirs: moment.stats,
            full,
            other_why: found.other_why,
            by_place: found.by_place,
            ..empty
        });
    }
    pairs.sort_by(|a, b| slots[a.slot].at.total_cmp(&slots[b.slot].at));
    for (index, pair) in pairs.iter_mut().enumerate() {
        pair.n = index + 1;
    }
    pairs
}

/// The pair's gap words: only where yours is clearly apart from theirs (gapWords).
pub(crate) fn gap_words(yours: &FrameStats, theirs: &FrameStats) -> Vec<String> {
    let mut words = Vec::new();
    if (yours.fill - theirs.fill).abs() >= FILL_GAP {
        words.push(format!(
            "hero fills {} of the frame, theirs {}",
            percent(yours.fill),
            percent(theirs.fill)
        ));
    }
    let (low, high) = (
        yours.contrast.min(theirs.contrast),
        yours.contrast.max(theirs.contrast),
    );
    if high - low >= CONTRAST_GAP && high >= low * CONTRAST_RATIO {
        words.push(format!(
            "contrast {}, theirs {}",
            yours.contrast, theirs.contrast
        ));
    }
    words
}

/// Why a row has the reference moment it has (the original's `why`).
pub(crate) fn why_words(pair: &Pair, slot: &Slot) -> String {
    if let Some(pinned) = pair.pinned.as_ref().filter(|_| pair.matched == "pinned") {
        return format!("pinned {pinned}");
    }
    if pair.matched == "none" {
        return "no saved reference still".to_string();
    }
    let place = match slot.row.role {
        "opening" => "opening beside theirs",
        "ending" => "ending beside theirs",
        "peak" if pair.by_place => {
            "loudest change beside the same point (theirs not measured: check {} measures it in the background; look {mode:\"versus\"} again after)"
        }
        "peak" => "loudest change beside theirs",
        _ => "same point of the story",
    };
    let words = kind_words(slot.kind);
    let kind = if pair.same {
        format!("same kind ({words})")
    } else {
        let other = match pair.other_why.unwrap_or("far") {
            "none" => format!("no saved reference has {words}"),
            "full" => format!("their {words} stills are on {ROWS_PER_STILL} rows already"),
            _ => format!("no {words} near there"),
        };
        format!("other kind ({other}; no gap numbers)")
    };
    format!("{place}, {kind}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moment(at: f64, kind: &'static str) -> RefMoment {
        RefMoment {
            at,
            file: format!("{at}.jpg"),
            kind,
            stats: None,
        }
    }

    fn points(count: usize, total: f64) -> Vec<Moment> {
        (0..count)
            .map(|i| Moment {
                start: i as f64 / count as f64 * total,
                end: (i + 1) as f64 / count as f64 * total,
                at: (i as f64 + 0.5) / count as f64 * total,
                shot: None,
            })
            .collect()
    }

    #[test]
    fn rows_take_the_opening_loudest_change_ending_and_pins_first() {
        let moments = points(10, 20.0);
        let roles = |rows: &[PickedRow]| -> Vec<(f64, &str)> {
            rows.iter().map(|r| (r.moment.at, r.role)).collect()
        };
        let rows = pick_rows(&moments, 4, Some(9.5), &[3]);
        assert_eq!(
            roles(&rows),
            [
                (1.0, "opening"),
                (7.0, "place"),
                (9.0, "peak"),
                (19.0, "ending")
            ]
        );
        // A loudest change inside the opening shot, 1 s or more from its frame: a further row.
        let rows = pick_rows(&points(3, 9.0), 3, Some(0.2), &[]);
        assert_eq!(
            rows.iter().map(|r| (r.role, r.extra)).collect::<Vec<_>>(),
            [("peak", true), ("opening", false), ("ending", false)]
        );
        // Under a second from the opening's own frame: the opening row shows it.
        assert_eq!(pick_rows(&points(3, 6.0), 3, Some(0.1), &[]).len(), 3);
        assert!(
            pick_rows(&points(3, 6.0), 3, Some(0.1), &[])
                .iter()
                .all(|r| !r.extra)
        );
    }

    #[test]
    fn a_row_takes_the_same_kind_first_and_says_why_another() {
        let r = VersusRef {
            id: "yt:a".into(),
            length: 10.0,
            moments: vec![
                moment(1.0, "app"),
                moment(5.0, "footage"),
                moment(9.0, "end"),
            ],
            ..VersusRef::default()
        };
        let uses = HashMap::new();
        let place =
            |kind, role, share| place_moment(std::slice::from_ref(&r), kind, role, share, &uses);
        // An app frame takes their app moment over footage up to 0.2 of the story nearer.
        let found = place("app", "place", 0.3).expect("placed");
        assert_eq!((found.moment, found.same), (0, true));
        let farther = place("app", "place", 0.45).expect("placed");
        assert_eq!((farther.moment, farther.other_why), (1, Some("far")));
        // The ending leans to place: their end card.
        assert_eq!(place("footage", "ending", 0.95).expect("placed").moment, 2);
        // No device anywhere: another kind, and why.
        let other = place("device", "place", 0.5).expect("placed");
        assert_eq!((other.same, other.other_why), (false, Some("none")));
        // The pairs: same-kind rows only get gap numbers; a pinned still on 2 rows is full.
        let pin = Pin {
            shot: 1,
            ref_id: "yt:a".into(),
            ref_at: 5.0,
            file: "5.jpg".into(),
            pinned: "a@5".into(),
            far: None,
        };
        let slot = |at: f64, kind, pin: Option<Pin>| Slot {
            row: PickedRow {
                moment: Moment {
                    start: at,
                    end: at,
                    at,
                    shot: Some(1),
                },
                role: "place",
                extra: false,
            },
            at,
            kind,
            pin,
        };
        let slots = [
            slot(2.0, "footage", Some(pin.clone())),
            slot(4.0, "footage", Some(pin.clone())),
            slot(6.0, "footage", Some(pin)),
        ];
        let pairs = pair_rows(&slots, std::slice::from_ref(&r), 10.0);
        let matched: Vec<_> = pairs.iter().map(|p| (p.n, p.matched)).collect();
        // Their only footage moment is on 2 rows: the third row takes another kind, and says so.
        assert_eq!(matched, [(1, "pinned"), (2, "pinned"), (3, "place")]);
        assert!(
            why_words(&pairs[2], &slots[2]).ends_with(
                "other kind (their footage stills are on 2 rows already; no gap numbers)"
            )
        );
        assert_eq!(
            pairs[2].full.as_deref(),
            Some("a@5 is on 2 rows already, placed by position")
        );
        assert_eq!(why_words(&pairs[0], &slots[0]), "pinned a@5");
    }

    #[test]
    fn pins_find_their_reference_or_say_why_not_and_shots_have_kinds() {
        let shot = |media: &str, why: &str, pin: Option<&str>| {
            let mut one = serde_json::json!({ "id": "s", "cue": 0, "dur": 2, "pacing": "free",
                "media": media, "in": 0, "crop": "whole", "subject": "none", "follow": "steady",
                "text": "none", "sound": "none", "why": why });
            if let Some(pin) = pin {
                one["move"] = serde_json::json!({ "kind": "camera", "name": "frame", "ref": pin });
            }
            one
        };
        let board: Board = serde_json::from_value(serde_json::json!({ "rev": 1, "music": "none",
            "shots": [shot("/api/media/a.mp4", "the dashboard", Some("phone-film@3.13")),
                shot("/api/media/b.mp4", "a hand holds the phone", Some("other@2")),
                shot("/api/media/c.mp4", "the wait", Some("waiting@1")),
                shot("none", "the logo", None)] }))
        .expect("board");
        let refs = [
            VersusRef {
                id: "yt:abc".into(),
                keys: vec!["phone-film".into()],
                length: 10.0,
                moments: vec![moment(1.0, "app"), moment(3.0, "app")],
                ..VersusRef::default()
            },
            VersusRef {
                id: "yt:w".into(),
                title: "Waiting game".into(),
                ..VersusRef::default()
            },
        ];
        let (pins, missing, waiting) = pinned_pairs(&board, &refs);
        let pinned: Vec<_> = pins
            .iter()
            .map(|p| (p.shot, p.ref_at, p.pinned.as_str()))
            .collect();
        assert_eq!(pinned, [(1, 3.0, "phone-film@3.13")]);
        assert_eq!(pins[0].far, None);
        assert_eq!(
            (missing, waiting),
            (
                vec!["shot 2 other@2".to_string()],
                vec!["shot 3 waiting@1".to_string()]
            )
        );
        let kinds: Vec<_> = (0..4)
            .map(|i| board_shot_kind(&board, i, &|_| None))
            .collect();
        assert_eq!(kinds, ["app", "device", "footage", "end"]);
        // A song cue's weight picks the loudest change, the intro never.
        let cue = |name: &str, time, weight| {
            serde_json::from_value::<Cue>(
                serde_json::json!({ "name": name, "time": time, "weight": weight }),
            )
            .expect("cue")
        };
        let cues = [
            cue("song-intro-1", 1.0, 9.0),
            cue("song-drop-2", 4.0, 3.0),
            cue("song-verse-3", 2.0, 3.0),
        ];
        assert_eq!(edit_loudest(&cues), Some(2.0));
    }

    #[test]
    fn gap_words_and_soft_accent_lines_speak_only_when_apart() {
        let mine = FrameStats {
            fill: 0.9,
            contrast: 0.1,
            ..FrameStats::default()
        };
        let theirs = FrameStats {
            fill: 0.4,
            contrast: 0.3,
            ..FrameStats::default()
        };
        assert_eq!(
            gap_words(&mine, &theirs),
            [
                "hero fills 90% of the frame, theirs 40%",
                "contrast 0.1, theirs 0.3"
            ]
        );
        assert!(gap_words(&mine, &mine).is_empty());
        let soft = |edge, accent, peak| SoftAccent {
            edge: Some(edge),
            accent,
            peak,
        };
        let lines = soft_accent_lines(
            &[soft(0.5, 0.05, 250.0)],
            &[vec![soft(0.3, 0.01, 200.0)], vec![soft(0.35, 0.02, 210.0)]],
            true,
        );
        assert!(lines[0].starts_with("softness: edge sharpness 0.50 (share of edge contrast within 1 px, 640x360 luma copy), your 2 saved references 0.30 to 0.35: sharper than theirs. One call: blur"), "{lines:?}");
        assert!(lines[1].starts_with("accent: 5% of the frame bright and saturated, brightest saturated region 250 of 255; your 2 saved references 1% to 2%, region 200 to 210: brighter than theirs. One call: lower the glow"), "{lines:?}");
        // Nothing glows: only the color itself can be darker.
        let flat = soft_accent_lines(
            &[soft(0.3, 0.05, 250.0)],
            &[vec![soft(0.3, 0.01, 200.0)]],
            false,
        );
        assert!(!flat[1].contains("glow"), "{flat:?}");
        // A flat red frame is a plain type frame; a dark frame with a skin-colored half is footage.
        let red: Vec<u8> = [255, 0, 0, 255].repeat(320 * 180);
        let stats = frame_stats(&red, 320, 180);
        assert_eq!((pixel_kind(&stats), stats.contrast), ("type", 0.0));
        assert_eq!(edit_pixel_kind(&stats, 0.9), "end");
        assert_eq!(stats.soft.edge, None);
    }
}
