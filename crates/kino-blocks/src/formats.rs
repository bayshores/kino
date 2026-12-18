//! Frame formats, aspect ratios, safe zones, 6x6 safe-area slot grid, and still/clip image facts.
//! Ported from `engine/blocks/formats.js`, `engine/quality/rules/layout.js` (`SAFE_ZONES`),
//! `engine/quality/analysis.js` (`recommendedHold`), and `engine/imageFacts.js`.

use serde::{Deserialize, Serialize};

use crate::BlocksError;

/// Named frame format preset (`1920x1080`, `1080x1920`, `1080x1080`, `1080x1350`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FormatPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub width: u32,
    pub height: u32,
    pub aspect: &'static str,
    pub orientation: &'static str,
}

/// All 4 built-in frame format presets.
pub const FORMATS: [FormatPreset; 4] = [
    FormatPreset {
        id: "1920x1080",
        label: "Landscape (16:9)",
        width: 1920,
        height: 1080,
        aspect: "16:9",
        orientation: "landscape",
    },
    FormatPreset {
        id: "1080x1920",
        label: "Vertical (9:16)",
        width: 1080,
        height: 1920,
        aspect: "9:16",
        orientation: "portrait",
    },
    FormatPreset {
        id: "1080x1080",
        label: "Square (1:1)",
        width: 1080,
        height: 1080,
        aspect: "1:1",
        orientation: "square",
    },
    FormatPreset {
        id: "1080x1350",
        label: "Portrait (4:5)",
        width: 1080,
        height: 1350,
        aspect: "4:5",
        orientation: "portrait",
    },
];

/// Supported aspect ratios (`16:9`, `9:16`, `1:1`, `4:5`, `4:3`, `21:9`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AspectSpec {
    pub id: &'static str,
    pub w: u32,
    pub h: u32,
}

pub const VIDEO_ASPECTS: [AspectSpec; 6] = [
    AspectSpec {
        id: "16:9",
        w: 16,
        h: 9,
    },
    AspectSpec {
        id: "9:16",
        w: 9,
        h: 16,
    },
    AspectSpec {
        id: "1:1",
        w: 1,
        h: 1,
    },
    AspectSpec {
        id: "4:5",
        w: 4,
        h: 5,
    },
    AspectSpec {
        id: "4:3",
        w: 4,
        h: 3,
    },
    AspectSpec {
        id: "21:9",
        w: 21,
        h: 9,
    },
];

/// Supported output resolution tiers (`720p`, `1080p`, `4k`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolutionSpec {
    pub id: &'static str,
    pub short_side: u32,
}

pub const VIDEO_RESOLUTIONS: [ResolutionSpec; 3] = [
    ResolutionSpec {
        id: "720p",
        short_side: 720,
    },
    ResolutionSpec {
        id: "1080p",
        short_side: 1080,
    },
    ResolutionSpec {
        id: "4k",
        short_side: 2160,
    },
];

/// Safe zone insets as shares of frame width/height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SafeZone {
    pub top: f64,
    pub bottom: f64,
    pub left: f64,
    pub right: f64,
    pub source: &'static str,
}

/// Landscape EBU R95 graphics-safe area (5% on each side).
pub const SAFE_ZONE_LANDSCAPE: SafeZone = SafeZone {
    top: 0.05,
    bottom: 0.05,
    left: 0.05,
    right: 0.05,
    source: "EBU R95 graphics-safe area, 5% each side",
};

/// Portrait safe area avoiding Reels/TikTok chrome overlays.
pub const SAFE_ZONE_PORTRAIT: SafeZone = SafeZone {
    top: 270.0 / 1920.0,
    bottom: 707.0 / 1920.0,
    left: 120.0 / 1080.0,
    right: 120.0 / 1080.0,
    source: "Reels and TikTok interface areas from third-party measurements, unverified, 2026-10",
};

/// Pixel rectangle on a frame.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RectBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl RectBox {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(self) -> f64 {
        self.y + self.height
    }

    pub fn cx(self) -> f64 {
        self.x + self.width * 0.5
    }

    pub fn cy(self) -> f64 {
        self.y + self.height * 0.5
    }

    pub fn area(self) -> f64 {
        self.width.max(0.0) * self.height.max(0.0)
    }
}

/// Resolved frame dimensions and orientation metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameFormat {
    pub id: String,
    pub width: u32,
    pub height: u32,
    pub aspect: String,
    pub orientation: String,
    pub portrait: bool,
}

impl FrameFormat {
    pub fn from_preset(p: FormatPreset) -> Self {
        Self {
            id: p.id.to_string(),
            width: p.width,
            height: p.height,
            aspect: p.aspect.to_string(),
            orientation: p.orientation.to_string(),
            portrait: p.height > p.width,
        }
    }

    pub fn custom(width: u32, height: u32) -> Self {
        let g = gcd(width, height).max(1);
        let aw = width / g;
        let ah = height / g;
        let orientation = if height > width {
            "portrait"
        } else if width > height {
            "landscape"
        } else {
            "square"
        };
        Self {
            id: format!("{width}x{height}"),
            width,
            height,
            aspect: format!("{aw}:{ah}"),
            orientation: orientation.to_string(),
            portrait: height > width,
        }
    }
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// Round to the nearest even integer (video encoder requirement).
fn even(v: f64) -> u32 {
    ((v / 2.0).round().max(1.0) as u32) * 2
}

/// Parse a format preset, alias (`16:9`, `9:16`, `1:1`, `4:5`, `landscape`, `vertical`,
/// `portrait`, `square`, `story`, `wide`, `720p`, `1080p`, `4k`), or custom `WxH` string.
pub fn parse_format(raw: Option<&str>) -> Result<FrameFormat, BlocksError> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(FrameFormat::from_preset(FORMATS[0]));
    };
    let lower = text.to_ascii_lowercase();
    if let Some(p) = FORMATS.iter().find(|f| f.id == lower) {
        return Ok(FrameFormat::from_preset(*p));
    }
    match lower.as_str() {
        "16:9" | "landscape" | "wide" | "youtube" | "1080p" => {
            return Ok(FrameFormat::from_preset(FORMATS[0]));
        }
        "9:16" | "vertical" | "portrait" | "story" | "reels" | "tiktok" | "shorts" => {
            return Ok(FrameFormat::from_preset(FORMATS[1]));
        }
        "1:1" | "square" => {
            return Ok(FrameFormat::from_preset(FORMATS[2]));
        }
        "4:5" | "feed" => {
            return Ok(FrameFormat::from_preset(FORMATS[3]));
        }
        "720p" => return Ok(FrameFormat::custom(1280, 720)),
        "4k" | "2160p" => return Ok(FrameFormat::custom(3840, 2160)),
        "4:3" => return Ok(FrameFormat::custom(1440, 1080)),
        "21:9" => return Ok(FrameFormat::custom(2520, 1080)),
        _ => {}
    }

    // Parse "WxH" or "W×H"
    let normalized = lower.replace('\u{00d7}', "x");
    if let Some((ws, hs)) = normalized.split_once('x')
        && let (Ok(w), Ok(h)) = (ws.trim().parse::<u32>(), hs.trim().parse::<u32>())
    {
        if (64..=4096).contains(&w) && (64..=4096).contains(&h) {
            if let Some(p) = FORMATS.iter().find(|f| f.width == w && f.height == h) {
                return Ok(FrameFormat::from_preset(*p));
            }
            return Ok(FrameFormat::custom(w, h));
        }
        return Err(BlocksError::InvalidInput(format!(
            "format dimensions {w}x{h} must be between 64 and 4096"
        )));
    }

    Err(BlocksError::InvalidInput(format!(
        "unknown format \"{text}\": expected 1920x1080, 1080x1920, 1080x1080, 1080x1350, aspect ratio, or WxH"
    )))
}

/// Compute frame dimensions from an aspect ratio and resolution tier.
pub fn dimensions_for_format(aspect: &str, resolution: &str) -> Result<(u32, u32), BlocksError> {
    let asp = VIDEO_ASPECTS
        .iter()
        .find(|a| a.id.eq_ignore_ascii_case(aspect.trim()))
        .ok_or_else(|| BlocksError::InvalidInput(format!("unknown aspect \"{aspect}\"")))?;
    let res = VIDEO_RESOLUTIONS
        .iter()
        .find(|r| r.id.eq_ignore_ascii_case(resolution.trim()))
        .ok_or_else(|| BlocksError::InvalidInput(format!("unknown resolution \"{resolution}\"")))?;
    let short = res.short_side as f64;
    let (w, h) = if asp.w >= asp.h {
        (even(short * (asp.w as f64) / (asp.h as f64)), even(short))
    } else {
        (even(short), even(short * (asp.h as f64) / (asp.w as f64)))
    };
    Ok((w, h))
}

/// Match pixel dimensions to one of the 4 preset IDs, if exact.
pub fn match_format_preset(width: u32, height: u32) -> Option<&'static FormatPreset> {
    FORMATS
        .iter()
        .find(|f| f.width == width && f.height == height)
}

/// True for a tall frame (9:16 and the like): at least 1.5 times as tall as wide.
pub fn is_portrait_frame(width: f64, height: f64) -> bool {
    height / width >= 1.5
}

/// Scale factor relative to 1080p short side (`min(w, h) / 1080`).
pub fn frame_scale(width: f64, height: f64) -> f64 {
    width.min(height) / 1080.0
}

/// Safe zone descriptor for a frame.
pub fn safe_zone_for(width: f64, height: f64) -> SafeZone {
    if is_portrait_frame(width, height) {
        SAFE_ZONE_PORTRAIT
    } else {
        SAFE_ZONE_LANDSCAPE
    }
}

/// Pixel safe-area rectangle for a frame.
pub fn safe_area(width: f64, height: f64) -> RectBox {
    let z = safe_zone_for(width, height);
    let x = (z.left * width).ceil();
    let y = (z.top * height).ceil();
    let w = (width * (1.0 - z.right)).floor() - x;
    let h = (height * (1.0 - z.bottom)).floor() - y;
    RectBox::new(x, y, w, h)
}

/// Named 6x6 slot grid shorthands (`A1:F6`).
pub const NAMED_SLOTS: [(&str, &str); 11] = [
    ("full", "A1:F6"),
    ("center", "B2:E5"),
    ("top", "A1:F2"),
    ("middle", "A3:F4"),
    ("bottom", "A5:F6"),
    ("left", "A1:C6"),
    ("right", "D1:F6"),
    ("top-left", "A1:C3"),
    ("top-right", "D1:F3"),
    ("bottom-left", "A4:C6"),
    ("bottom-right", "D4:F6"),
];

/// Parsed 0-indexed inclusive range on the 6x6 safe-area grid (`col 0..=5`, `row 0..=5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotRange {
    pub col0: usize,
    pub row0: usize,
    pub col1: usize,
    pub row1: usize,
}

fn parse_cell(cell: &str) -> Result<(usize, usize), BlocksError> {
    let bytes = cell.trim().as_bytes();
    if bytes.len() != 2 {
        return Err(BlocksError::InvalidInput(format!(
            "invalid grid cell \"{cell}\": expected A1..F6"
        )));
    }
    let col_ch = bytes[0].to_ascii_uppercase();
    let row_ch = bytes[1];
    if !(b'A'..=b'F').contains(&col_ch) || !(b'1'..=b'6').contains(&row_ch) {
        return Err(BlocksError::InvalidInput(format!(
            "grid cell \"{cell}\" is outside A1..F6"
        )));
    }
    Ok(((col_ch - b'A') as usize, (row_ch - b'1') as usize))
}

/// Parse a named slot (`full`, `upper`, `center`, ...) or grid span (`A1:F6`, `B2:E4`, `C3`).
pub fn parse_slot(slot: &str) -> Result<SlotRange, BlocksError> {
    let trimmed = slot.trim();
    let lower = trimmed.to_ascii_lowercase();
    let resolved = NAMED_SLOTS
        .iter()
        .find(|(name, _)| *name == lower)
        .map(|(_, span)| *span)
        .unwrap_or(trimmed);

    if let Some((start, end)) = resolved.split_once(':') {
        let (c0, r0) = parse_cell(start)?;
        let (c1, r1) = parse_cell(end)?;
        Ok(SlotRange {
            col0: c0.min(c1),
            row0: r0.min(r1),
            col1: c0.max(c1),
            row1: r0.max(r1),
        })
    } else {
        let (c, r) = parse_cell(resolved)?;
        Ok(SlotRange {
            col0: c,
            row0: r,
            col1: c,
            row1: r,
        })
    }
}

/// Pixel bounding box for a 6x6 slot inside the frame's safe area.
pub fn slot_box(width: f64, height: f64, slot: &str, gap: f64) -> Result<RectBox, BlocksError> {
    let range = parse_slot(slot)?;
    let safe = safe_area(width, height);
    let cols = 6.0;
    let rows = 6.0;
    let cell_w = (safe.width - gap * (cols - 1.0)) / cols;
    let cell_h = (safe.height - gap * (rows - 1.0)) / rows;
    let x = safe.x + (range.col0 as f64) * (cell_w + gap);
    let y = safe.y + (range.row0 as f64) * (cell_h + gap);
    let span_c = (range.col1 - range.col0 + 1) as f64;
    let span_r = (range.row1 - range.row0 + 1) as f64;
    let w = (span_c * cell_w + (span_c - 1.0) * gap).max(1.0);
    let h = (span_r * cell_h + (span_r - 1.0) * gap).max(1.0);
    Ok(RectBox::new(x.round(), y.round(), w.round(), h.round()))
}

/// Split a box into vertical rows according to relative weights with `gap` pixels between rows.
pub fn split_rows(box_rect: RectBox, weights: &[f64], gap: f64) -> Vec<RectBox> {
    if weights.is_empty() {
        return Vec::new();
    }
    let total_weight: f64 = weights.iter().copied().filter(|w| *w > 0.0).sum();
    let total_gap = gap * (weights.len().saturating_sub(1) as f64);
    let avail = (box_rect.height - total_gap).max(0.0);
    let denom = if total_weight > 0.0 {
        total_weight
    } else {
        weights.len() as f64
    };
    let mut y = box_rect.y;
    let mut out = Vec::with_capacity(weights.len());
    for &w in weights {
        let share = if total_weight > 0.0 { w.max(0.0) } else { 1.0 } / denom;
        let h = (avail * share).round();
        out.push(RectBox::new(box_rect.x, y, box_rect.width, h));
        y += h + gap;
    }
    out
}

/// Split a box into horizontal columns according to relative weights with `gap` pixels between columns.
pub fn split_columns(box_rect: RectBox, weights: &[f64], gap: f64) -> Vec<RectBox> {
    if weights.is_empty() {
        return Vec::new();
    }
    let total_weight: f64 = weights.iter().copied().filter(|w| *w > 0.0).sum();
    let total_gap = gap * (weights.len().saturating_sub(1) as f64);
    let avail = (box_rect.width - total_gap).max(0.0);
    let denom = if total_weight > 0.0 {
        total_weight
    } else {
        weights.len() as f64
    };
    let mut x = box_rect.x;
    let mut out = Vec::with_capacity(weights.len());
    for &w in weights {
        let share = if total_weight > 0.0 { w.max(0.0) } else { 1.0 } / denom;
        let col_w = (avail * share).round();
        out.push(RectBox::new(x, box_rect.y, col_w, box_rect.height));
        x += col_w + gap;
    }
    out
}

/// Words of a text string (whitespace-delimited).
pub fn words_of(text: &str) -> Vec<&str> {
    text.split_whitespace().collect()
}

/// Characters people read (with whitespace runs collapsed to one space).
pub fn characters_of(text: &str) -> usize {
    let mut count = 0usize;
    let mut in_ws = true;
    for ch in text.trim().chars() {
        if ch.is_whitespace() {
            if !in_ws {
                count += 1;
                in_ws = true;
            }
        } else {
            count += 1;
            in_ws = false;
        }
    }
    count
}

/// True if text contains prices, percentages, multipliers, or multi-digit figures.
pub fn has_key_number(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    for i in 0..n {
        let c = chars[i];
        if matches!(c, '$' | '\u{20ac}' | '\u{00a3}' | '\u{00a5}') {
            let next = chars.get(i + 1).copied();
            let next2 = chars.get(i + 2).copied();
            if next.is_some_and(|d| d.is_ascii_digit())
                || (next.is_some_and(|s| s.is_whitespace())
                    && next2.is_some_and(|d| d.is_ascii_digit()))
            {
                return true;
            }
        }
        if c.is_ascii_digit() {
            let next = chars.get(i + 1).copied();
            let next2 = chars.get(i + 2).copied();
            if next.is_some_and(|s| matches!(s, '%' | '$' | '\u{20ac}' | '\u{00a3}' | '\u{00a5}')) {
                return true;
            }
            if next.is_some_and(|s| s.is_whitespace())
                && next2
                    .is_some_and(|s| matches!(s, '%' | '$' | '\u{20ac}' | '\u{00a3}' | '\u{00a5}'))
            {
                return true;
            }
            // Count numeric punctuation/digits run >= 3
            let mut j = i + 1;
            while j < n
                && (chars[j].is_ascii_digit() || matches!(chars[j], '.' | ',' | ':' | '/' | '-'))
            {
                j += 1;
            }
            if j - i >= 3 {
                return true;
            }
            // Multiplier suffix (e.g. 10x, 2k, 5m, 3bn)
            let mut k = i;
            while k < n && chars[k].is_ascii_digit() {
                k += 1;
            }
            if k < n && chars[k].is_whitespace() {
                k += 1;
            }
            if k < n {
                let rem: String = chars[k..].iter().take(3).collect();
                let lower = rem.to_ascii_lowercase();
                let suffix_len = if lower.starts_with("bn") {
                    Some(2)
                } else if lower.starts_with('x')
                    || lower.starts_with('\u{00d7}')
                    || lower.starts_with('k')
                    || lower.starts_with('m')
                {
                    Some(1)
                } else {
                    None
                };
                if let Some(sl) = suffix_len {
                    let after = chars.get(k + sl).copied();
                    if after.is_none_or(|a| !a.is_alphanumeric()) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Clearcast recommended time on screen for reading `text`, in seconds.
pub fn recommended_hold(text: &str) -> f64 {
    let words = words_of(text).len() as f64;
    0.2 * words
        + if words <= 9.0 { 2.0 } else { 3.0 }
        + if has_key_number(text) { 2.0 } else { 0.0 }
}

// ---------------------------------------------------------------------------
// Image & video clip facts (`engine/imageFacts.js`)
// ---------------------------------------------------------------------------

pub const CLIP_FACTS_WIDTH: u32 = 384;
pub const CLIP_READABLE: f64 = 2.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageFacts {
    pub edges: f64,
    pub flat: f64,
    /// Busiest region `[x, y, w, h]` in percent of picture size (0..=100).
    pub busy: [f64; 4],
}

/// Measure sharp edge share, flat fill share, and busiest 40% region from grayscale bytes.
pub fn image_facts(gray: &[u8], width: usize, height: usize, flat_step: Option<u8>) -> ImageFacts {
    if width == 0 || height == 0 || gray.len() < width * height {
        return ImageFacts {
            edges: 0.0,
            flat: 1.0,
            busy: [30.0, 30.0, 40.0, 40.0],
        };
    }
    let edge_thr: u8 = 28;
    let flat_thr: u8 = flat_step.unwrap_or(3);
    let mut energy = vec![0.0f64; width * height];
    let mut edges = 0usize;
    let mut flat = 0usize;
    for y in 0..height {
        for x in 0..width {
            let at = y * width + x;
            let right = if x + 1 < width {
                gray[at].abs_diff(gray[at + 1])
            } else {
                0
            };
            let down = if y + 1 < height {
                gray[at].abs_diff(gray[at + width])
            } else {
                0
            };
            let step = right.max(down);
            energy[at] = step as f64;
            if step >= edge_thr {
                edges += 1;
            }
            if step <= flat_thr {
                flat += 1;
            }
        }
    }
    let stride = width + 1;
    let mut sums = vec![0.0f64; stride * (height + 1)];
    for y in 0..height {
        for x in 0..width {
            sums[(y + 1) * stride + (x + 1)] =
                energy[y * width + x] + sums[y * stride + (x + 1)] + sums[(y + 1) * stride + x]
                    - sums[y * stride + x];
        }
    }
    let total = |x0: usize, y0: usize, x1: usize, y1: usize| -> f64 {
        sums[y1 * stride + x1] - sums[y0 * stride + x1] - sums[y1 * stride + x0]
            + sums[y0 * stride + x0]
    };
    let w = ((width as f64) * 0.4).round().max(1.0) as usize;
    let h = ((height as f64) * 0.4).round().max(1.0) as usize;
    let steps = 7usize;
    let mut best_score = f64::NEG_INFINITY;
    let mut best_x = 0usize;
    let mut best_y = 0usize;
    for i in 0..steps {
        for j in 0..steps {
            let x = (((width - w) * i) as f64 / ((steps - 1) as f64)).round() as usize;
            let y = (((height - h) * j) as f64 / ((steps - 1) as f64)).round() as usize;
            let tie = 1e-6 * ((i as isize - 3).abs() + (j as isize - 3).abs()) as f64;
            let score = total(x, y, x + w, y + h) - tie;
            if score > best_score {
                best_score = score;
                best_x = x;
                best_y = y;
            }
        }
    }
    let pct =
        |val: usize, size: usize| -> f64 { ((1000.0 * val as f64) / size as f64).round() / 10.0 };
    let px_count = (width * height) as f64;
    ImageFacts {
        edges: ((1000.0 * edges as f64) / px_count).round() / 1000.0,
        flat: ((1000.0 * flat as f64) / px_count).round() / 1000.0,
        busy: [
            pct(best_x, width),
            pct(best_y, height),
            pct(w, width),
            pct(h, height),
        ],
    }
}

/// True when a still picture reads as a UI screenshot.
pub fn looks_like_screen(width: f64, height: f64, edges: f64, flat: f64) -> bool {
    if !(width > 0.0 && height > 0.0) {
        return false;
    }
    let shape = width / height;
    edges >= 0.03 && flat >= 0.6 && (shape >= 1.05 || (0.4..=0.6).contains(&shape))
}

/// True when a video frame reads as a screen recording.
pub fn looks_like_screen_clip(width: f64, height: f64, edges: f64, flat: f64) -> bool {
    if !(width > 0.0 && height > 0.0) {
        return false;
    }
    let shape = width / height;
    edges >= 0.08 && flat >= 0.45 && (shape >= 1.05 || (0.4..=0.75).contains(&shape))
}

/// Width of a screen recording in screen points (`points` override, else 3x portrait / 2x landscape).
pub fn clip_points(width: f64, height: f64, points: Option<f64>) -> f64 {
    points.unwrap_or_else(|| {
        if height > width {
            width / 3.0
        } else {
            width / 2.0
        }
    })
}

/// Narrowest drawn width at which a screen recording's UI text remains legible in `frame`.
pub fn readable_clip_width(
    clip_w: f64,
    clip_h: f64,
    points: Option<f64>,
    frame_w: f64,
    frame_h: f64,
) -> f64 {
    (CLIP_READABLE * clip_points(clip_w, clip_h, points) * frame_w.min(frame_h)) / 1080.0
}
