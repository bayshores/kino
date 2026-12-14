//! Letter spacing, line height, and fixed per-letter jitter metrics.
//!
//! Ported 1:1 from `engine/letterSpacing.js`, `engine/lineHeight.js`,
//! `engine/letterJitter.js`, and `engine/textLoop.js` (`noise`).

use serde::{Deserialize, Serialize};

/// The largest letter spacing in either direction, in percent of the font size.
///
/// Document version 1 allowed +/-10,000 px on text as small as 0.1 px, which is
/// +/-10,000,000 %, so older files remain valid.
pub const LETTER_SPACING_LIMIT: f64 = 10_000_000.0;

/// Smallest allowed line height multiple.
pub const LINE_HEIGHT_MIN: f64 = 0.01;

/// Largest allowed line height multiple.
pub const LINE_HEIGHT_MAX: f64 = 100.0;

/// Default line height multiple for a text layer.
pub const DEFAULT_LINE_HEIGHT: f64 = 1.2;

/// Preset increment when adding a Line height animation.
pub const LINE_HEIGHT_PRESET_STEP: f64 = 0.4;

/// Default font size used when input is non-finite or zero.
pub const DEFAULT_FONT_SIZE: f64 = 24.0;

/// Minimum allowed layout font size in pixels.
pub const MIN_FONT_SIZE: f64 = 0.1;

/// Fixed per-letter jitter settings (degrees, percent of font size, seed).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LetterJitter {
    /// Maximum degrees a letter turns either way (0..=45, default 6).
    pub rotation: f64,
    /// Maximum percent of font size a letter lifts or drops (0..=50, default 5).
    pub baseline: f64,
    /// Pattern seed (0..=u32::MAX, default 1).
    pub seed: u32,
}

impl Default for LetterJitter {
    fn default() -> Self {
        Self {
            rotation: 6.0,
            baseline: 5.0,
            seed: 1,
        }
    }
}

/// Validates a `LetterJitter` configuration, mirroring `normalizeLetterJitter`.
pub fn validate_letter_jitter(jitter: LetterJitter) -> Result<LetterJitter, String> {
    if !jitter.rotation.is_finite() || !(0.0..=45.0).contains(&jitter.rotation) {
        return Err(".rotation must be a number from 0 to 45".to_string());
    }
    if !jitter.baseline.is_finite() || !(0.0..=50.0).contains(&jitter.baseline) {
        return Err(".baseline must be a number from 0 to 50".to_string());
    }
    Ok(jitter)
}

/// The font size text is laid out with: at least 0.1 px, 24 px when not finite or 0.
#[inline]
pub fn layout_font_size(font_size: f64) -> f64 {
    if font_size.is_finite() && font_size != 0.0 {
        font_size.max(MIN_FONT_SIZE)
    } else {
        DEFAULT_FONT_SIZE
    }
}

/// Pixels added after each letter by `letter_spacing` percent of `font_size`.
#[inline]
pub fn letter_spacing_pixels(letter_spacing: f64, font_size: f64) -> f64 {
    let spacing = if letter_spacing.is_finite() {
        letter_spacing
    } else {
        0.0
    };
    (layout_font_size(font_size) * spacing) / 100.0
}

/// Letter spacing, in percent of `font_size`, that adds `pixels` after each letter.
#[inline]
pub fn letter_spacing_percent(pixels: f64, font_size: f64) -> f64 {
    let px = if pixels.is_finite() { pixels } else { 0.0 };
    (px / layout_font_size(font_size)) * 100.0
}

/// The line height multiple text is laid out with: at least 0.01, default 1.2 if non-finite.
#[inline]
pub fn layout_line_height(line_height: Option<f64>) -> f64 {
    match line_height {
        Some(v) if v.is_finite() => v.max(LINE_HEIGHT_MIN),
        _ => DEFAULT_LINE_HEIGHT,
    }
}

/// Distance in pixels from one line to the next: `layout_line_height(line_height) * font_size`.
#[inline]
pub fn line_height_pixels(line_height: Option<f64>, font_size: f64) -> f64 {
    layout_line_height(line_height) * font_size
}

/// Target value for a new Line height animation: `current + 0.4`, capped at `LINE_HEIGHT_MAX`.
pub fn line_height_preset_to(current: Option<f64>) -> f64 {
    let base = match current {
        Some(v) if v.is_finite() => v,
        _ => DEFAULT_LINE_HEIGHT,
    };
    let next = ((base + LINE_HEIGHT_PRESET_STEP) * 1e6).round() / 1e6;
    next.min(LINE_HEIGHT_MAX)
}

/// Deterministic integer hash noise in `[-1.0, 1.0]`, matching `textLoop.js` `noise()`.
pub fn text_loop_noise(seed: u32, index: u32, step: u32, channel: u32) -> f64 {
    let mut hash: u32 = 0x9e37_79b9;
    for value in [seed, index, step, channel] {
        hash = (hash ^ value).wrapping_mul(0x7feb_352d);
        hash ^= hash >> 15;
        hash = hash.wrapping_mul(0x846c_a68b);
        hash ^= hash >> 16;
    }
    (f64::from(hash) / f64::from(0xffff_ffffu32)) * 2.0 - 1.0
}

/// Per-letter jitter result: `(rotation_degrees, shift_percent_of_font_size)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LetterJitterOffset {
    pub rotation: f64,
    pub shift_percent: f64,
}

/// Computes fixed per-letter jitter at UTF-16 `offset` in the display text.
pub fn letter_jitter_at(jitter: LetterJitter, offset: u32) -> LetterJitterOffset {
    LetterJitterOffset {
        rotation: jitter.rotation * text_loop_noise(jitter.seed, offset, 0, 7),
        shift_percent: jitter.baseline * text_loop_noise(jitter.seed, offset, 0, 8),
    }
}
