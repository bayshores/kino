//! Font loading, Unicode segmentation/BiDi, GSUB/GPOS shaping, text layout,
//! glyph outlines, OpenType color font tables, counters, and text-change scheduling for kino.

pub mod bidi;
mod bundled;
pub mod color_font;
pub mod counter;
pub mod easing;
pub mod layout;
mod layout_cache;
pub mod metrics;
pub mod outline;
pub mod registry;
pub mod text_change;
pub mod text_path;
pub mod utf16;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use bundled::bundled_font_files;

pub use bidi::{BidiContext, BidiLine, BidiPart, BidiRun, TextDirection};
pub use color_font::{
    ColorFontFormat, ColorFontTables, ColorGlyphData, ColorGlyphMetrics, ColrLayer,
    SanitizedColorGlyphSvg, decompress_svg_if_gzip, sanitize_color_glyph_svg,
};
pub use counter::{
    CounterFormat, CounterSpec, CounterState, CounterSteps, MAX_COUNTER_DECIMALS,
    MAX_COUNTER_STEPS, MAX_COUNTER_VALUE, MIN_COUNTER_STEP, STEP_TOLERANCE, counter_format_of,
    counter_index_at, counter_state_at, counter_steps, counter_text_at, counter_text_problem,
    counter_value_at, counter_value_problem, decimal_places, easing_pieces, format_counter_value,
    parse_counter_text, plain_counter_format,
};
pub use easing::{
    Easing, NamedEasing, RangeMode, RangeShape, SweepValue, TextRangeSelector, TextUnitOrder,
    easing_at, easing_breakpoints, text_range_progress, total_unit_delay, unit_delay,
};
pub use layout::{layout_text, layout_text_with_path, resize_text_box, text_units, unit_glyphs};
pub use metrics::{
    DEFAULT_FONT_SIZE, DEFAULT_LINE_HEIGHT, LETTER_SPACING_LIMIT, LINE_HEIGHT_MAX, LINE_HEIGHT_MIN,
    LINE_HEIGHT_PRESET_STEP, LetterJitter, LetterJitterOffset, MIN_FONT_SIZE, layout_font_size,
    layout_line_height, letter_jitter_at, letter_spacing_percent, letter_spacing_pixels,
    line_height_pixels, line_height_preset_to, validate_letter_jitter,
};
pub use outline::{
    CubicSegment, GlyphOutline, OutlineContour, OutlinedShape, contours_tight_bounds,
    extract_glyph_outline_unscaled, missing_glyph_outline, outline_glyphs, place_glyph_outline,
    serialize_contours,
};
pub use registry::{
    AxisRange, FaceRun, FontAxes, FontEntry, FontRegistrationMetadata, FontRegistry, FontSpec,
    RegisteredFace, ResolvedFace, STANDARD_AXIS_TAGS, VariationInstance, axes_problem,
    interpolate_axes, is_word_space, merge_axes, normalize_axes, variation_settings, word_count,
};
pub use text_change::{
    ActiveTextDrawing, ActiveTextUnitDrawing, CounterOp, DEFAULT_SLIDE_DISTANCE,
    DEFAULT_TEXT_EFFECT_SECONDS, MAX_SLIDE_DISTANCE, MAX_TEXT_EFFECT_STAGGER, ScheduledEffect,
    ScheduledTextString, TextChangeOp, TextChangeSpan, TextEffect, TextEffectPreset,
    TextTimelineOp, TextUnitVisualState, VISIBILITY_TIME_TOLERANCE, apply_text_effect,
    fitted_effect, is_string_drawn, shown_text_at, slide_distance, text_change_effect_seconds,
    text_change_schedule, text_change_spans, text_change_time_problem, text_drawings_at,
    text_effect_length, text_schedule_at, text_unit_count, units_without_fonts,
};
pub use text_path::{TextPathSample, apply_text_path, apply_text_path_to_line, sample_text_path};
pub use utf16::{
    GraphemeSpan, MAX_TEXT_STYLE_PATCHES, MAX_TEXT_STYLE_RANGES, TextSourceMap, TextStyleSegment,
    apply_text_style_range, assert_grapheme_boundaries_utf16, display_text,
    grapheme_boundaries_utf16, grapheme_spans, merge_adjacent_ranges, nfc_normalize,
    normalize_text_style_ranges, remap_ranges_for_edited_text, slice_text_style_ranges,
    snap_to_grapheme_boundary_utf16, utf8_to_utf16_offset, utf16_len, utf16_to_utf8_offset,
    utf16_to_utf8_offset_lossy, utf16_to_utf8_range, validate_style_overrides,
};

/// Errors produced by `kino-text`.
#[derive(Debug, Error)]
pub enum TextError {
    #[error("font error: {0}")]
    Font(String),

    #[error("font unavailable: {0}")]
    FontUnavailable(String),

    #[error("invalid text range: {0}")]
    InvalidRange(String),

    #[error("color font error: {0}")]
    ColorFont(String),

    #[error("geometry error: {0}")]
    Geom(#[from] kino_geom::GeomError),

    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),
}

/// 2D axis-aligned rectangle used for glyph bounds, ink boxes, and text unit geometry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct TextBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Font slant style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FontStyle {
    #[default]
    Normal,
    Italic,
}

/// Horizontal text alignment within the text box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

/// Vertical text alignment within the text box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VerticalAlign {
    #[default]
    Top,
    Middle,
    Bottom,
}

/// Text box auto-sizing mode (`textResize`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TextResize {
    #[default]
    Fixed,
    Height,
    WidthHeight,
}

/// Case transformation applied before shaping (`textCase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextCase {
    #[default]
    None,
    #[serde(alias = "uppercase")]
    Upper,
    #[serde(alias = "lowercase")]
    Lower,
    Capitalize,
}

/// Granularity for text animation units and geometry queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextUnitMode {
    #[default]
    Layer,
    Letters,
    Words,
    Lines,
}

/// Per-range text style overrides stored inside `TextStyleRange`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TextStyleOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_weight: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_style: Option<FontStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub letter_spacing: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_shift: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale_x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale_y: Option<f64>,
}

impl TextStyleOverrides {
    pub fn is_empty(&self) -> bool {
        self.font_family.is_none()
            && self.font_source.is_none()
            && self.font_weight.is_none()
            && self.font_style.is_none()
            && self.font_size.is_none()
            && self.fill.is_none()
            && self.letter_spacing.is_none()
            && self.rotation.is_none()
            && self.baseline_shift.is_none()
            && self.scale_x.is_none()
            && self.scale_y.is_none()
    }

    pub fn merge_from(&mut self, patch: &Self) {
        if patch.font_family.is_some() {
            self.font_family = patch.font_family.clone();
        }
        if patch.font_source.is_some() {
            self.font_source = patch.font_source.clone();
        }
        if patch.font_weight.is_some() {
            self.font_weight = patch.font_weight;
        }
        if patch.font_style.is_some() {
            self.font_style = patch.font_style;
        }
        if patch.font_size.is_some() {
            self.font_size = patch.font_size;
        }
        if patch.fill.is_some() {
            self.fill = patch.fill.clone();
        }
        if patch.letter_spacing.is_some() {
            self.letter_spacing = patch.letter_spacing;
        }
        if patch.rotation.is_some() {
            self.rotation = patch.rotation;
        }
        if patch.baseline_shift.is_some() {
            self.baseline_shift = patch.baseline_shift;
        }
        if patch.scale_x.is_some() {
            self.scale_x = patch.scale_x;
        }
        if patch.scale_y.is_some() {
            self.scale_y = patch.scale_y;
        }
    }
}

/// A UTF-16 grapheme-aligned style override range (`textStyleRanges`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextStyleRange {
    /// Start offset in UTF-16 code units.
    pub start: usize,
    /// End offset in UTF-16 code units.
    pub end: usize,
    pub style: TextStyleOverrides,
}

/// Complete self-contained input for `layout_text`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextLayoutInput {
    pub text: String,
    #[serde(default)]
    pub font: FontSpec,
    #[serde(default = "default_font_size")]
    pub font_size: f64,
    #[serde(default)]
    pub width: f64,
    #[serde(default)]
    pub height: f64,
    #[serde(default)]
    pub letter_spacing: f64,
    #[serde(default)]
    pub line_height: Option<f64>,
    #[serde(default)]
    pub text_align: TextAlign,
    #[serde(default)]
    pub vertical_align: VerticalAlign,
    #[serde(default)]
    pub text_resize: TextResize,
    #[serde(default)]
    pub text_case: TextCase,
    #[serde(default = "default_true")]
    pub kerning: bool,
    #[serde(default = "default_true")]
    pub ligatures: bool,
    #[serde(default)]
    pub tabular_numbers: bool,
    #[serde(default)]
    pub fill: Option<String>,
    #[serde(default)]
    pub text_style_ranges: Vec<TextStyleRange>,
    #[serde(default)]
    pub jitter: Option<LetterJitter>,
}

fn default_font_size() -> f64 {
    DEFAULT_FONT_SIZE
}

fn default_true() -> bool {
    true
}

impl Default for TextLayoutInput {
    fn default() -> Self {
        Self {
            text: String::new(),
            font: FontSpec::default(),
            font_size: DEFAULT_FONT_SIZE,
            width: 0.0,
            height: 0.0,
            letter_spacing: 0.0,
            line_height: Some(DEFAULT_LINE_HEIGHT),
            text_align: TextAlign::Left,
            vertical_align: VerticalAlign::Top,
            text_resize: TextResize::WidthHeight,
            text_case: TextCase::None,
            kerning: true,
            ligatures: true,
            tabular_numbers: false,
            fill: None,
            text_style_ranges: Vec::new(),
            jitter: None,
        }
    }
}

/// One shaped glyph with its placement, metrics, outline, and optional color payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShapedGlyph {
    pub glyph_id: u16,
    pub face_id: String,
    pub utf16_start: usize,
    pub utf16_end: usize,
    pub cluster: usize,
    pub direction: TextDirection,
    pub level: u8,
    pub hidden: bool,
    pub missing: bool,
    pub x: f64,
    pub y: f64,
    pub advance: f64,
    pub scale: f64,
    pub rotation: f64,
    pub shift: f64,
    pub stretch_x: f64,
    pub stretch_y: f64,
    pub fill: Option<String>,
    pub bounds: TextBox,
    pub outline: GlyphOutline,
    pub color: Option<ColorGlyphData>,
}

/// One wrapped and positioned line inside `ShapedText`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShapedLine {
    pub text: String,
    pub utf16_start: usize,
    pub utf16_end: usize,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub ascent: f64,
    pub descent: f64,
    pub line_height: f64,
    pub font_size: f64,
    pub direction: TextDirection,
    pub has_fallback: bool,
    pub graphemes: Vec<GraphemeSpan>,
    pub glyphs: Vec<ShapedGlyph>,
}

/// Full output of `layout_text`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShapedText {
    pub text: String,
    pub width: f64,
    pub height: f64,
    pub natural_width: f64,
    pub natural_height: f64,
    pub font_size: f64,
    pub line_height: f64,
    pub lines: Vec<ShapedLine>,
}

/// Geometry box, baseline, pivot, and glyphs for one text animation unit (character, word, line, or layer).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextUnitBox {
    pub text: String,
    pub line_index: Option<usize>,
    pub source_utf16_start: usize,
    pub source_utf16_end: usize,
    pub bounds: TextBox,
    pub baseline: f64,
    pub pivot: [f64; 2],
    pub glyph_indices: Vec<usize>,
    pub glyphs: Vec<ShapedGlyph>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    const INTER_400: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/fonts/Inter-400.ttf"
    );
    const INTER_700: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/fonts/Inter-700.ttf"
    );

    fn test_registry() -> FontRegistry {
        let mut reg = FontRegistry::new();
        reg.register_file(
            INTER_400,
            FontRegistrationMetadata {
                family: Some("Inter".to_string()),
                weight: Some(400.0),
                style: Some(FontStyle::Normal),
                ..Default::default()
            },
        )
        .expect("load Inter-400.ttf");
        reg.register_file(
            INTER_700,
            FontRegistrationMetadata {
                family: Some("Inter".to_string()),
                weight: Some(700.0),
                style: Some(FontStyle::Normal),
                ..Default::default()
            },
        )
        .expect("load Inter-700.ttf");
        reg
    }

    // -----------------------------------------------------------------------
    // 1. UTF-16 <-> UTF-8 Bridge, Graphemes, NFC, Style Ranges
    // -----------------------------------------------------------------------

    #[test]
    fn utf16_bridge_ascii_latin_cjk_combining_and_zwj_emoji() {
        // ASCII + accented Latin (NFC) + CJK + combining mark + ZWJ family emoji + flag + skin tone
        let text = "Hi é 中 e\u{0301} 👨\u{200d}👩\u{200d}👧\u{200d}👦 🇺🇸 👋🏽";
        let spans = grapheme_spans(text);

        // Verify every grapheme's UTF-16 span round-trips cleanly to UTF-8 and back.
        for g in &spans {
            let byte_range = utf16_to_utf8_range(text, g.utf16_start, g.utf16_end).unwrap();
            assert_eq!(byte_range, g.byte_start..g.byte_end);
            assert_eq!(&text[byte_range], g.text);
            assert_eq!(utf8_to_utf16_offset(text, g.byte_start), g.utf16_start);
            assert_eq!(utf8_to_utf16_offset(text, g.byte_end), g.utf16_end);
        }

        // ZWJ family emoji is 1 grapheme with 11 UTF-16 code units (4 surrogate pairs + 3 ZWJs).
        let family = spans.iter().find(|g| g.text.contains('👨')).unwrap();
        assert_eq!(family.utf16_end - family.utf16_start, 11);

        // Flag 🇺🇸 is 1 grapheme with 4 UTF-16 code units.
        let flag = spans.iter().find(|g| g.text == "🇺🇸").unwrap();
        assert_eq!(flag.utf16_end - flag.utf16_start, 4);

        // Skin tone 👋🏽 is 1 grapheme with 4 UTF-16 code units.
        let wave = spans.iter().find(|g| g.text == "👋🏽").unwrap();
        assert_eq!(wave.utf16_end - wave.utf16_start, 4);

        // Mid-surrogate offset must return None (never panic) and snap safely to grapheme boundary.
        let mid_surrogate = family.utf16_start + 1;
        assert_eq!(utf16_to_utf8_offset(text, mid_surrogate), None);
        assert!(utf16_to_utf8_range(text, mid_surrogate, family.utf16_end).is_err());
        assert_eq!(
            snap_to_grapheme_boundary_utf16(text, mid_surrogate, false),
            family.utf16_start
        );
        assert_eq!(
            snap_to_grapheme_boundary_utf16(text, mid_surrogate, true),
            family.utf16_end
        );

        // Out-of-bounds offset never panics.
        assert_eq!(utf16_to_utf8_offset(text, 9999), None);
        assert_eq!(utf16_to_utf8_offset_lossy(text, 9999), text.len());
        assert_eq!(utf8_to_utf16_offset(text, 9999), utf16_len(text));

        // NFC normalization collapses e + combining acute into single precomposed é.
        assert_eq!(nfc_normalize("e\u{0301}"), "é");
    }

    #[test]
    fn text_style_ranges_validation_merging_slicing_and_editing() {
        let text = "Hello 🇺🇸 world";
        // "Hello " = 6 UTF-16 units; "🇺🇸" = 4 UTF-16 units (6..10); " world" = 6 units (10..16)
        assert_eq!(utf16_len(text), 16);

        // Splitting inside the flag emoji (offset 8) must fail grapheme boundary validation.
        let bad = vec![TextStyleRange {
            start: 6,
            end: 8,
            style: TextStyleOverrides {
                font_weight: Some(700.0),
                ..Default::default()
            },
        }];
        assert!(normalize_text_style_ranges(text, &bad).is_err());

        // Adjacent ranges with identical style merge into one range.
        let bold = TextStyleOverrides {
            font_weight: Some(700.0),
            ..Default::default()
        };
        let ranges = vec![
            TextStyleRange {
                start: 0,
                end: 5,
                style: bold.clone(),
            },
            TextStyleRange {
                start: 5,
                end: 10,
                style: bold.clone(),
            },
        ];
        let normalized = normalize_text_style_ranges(text, &ranges).unwrap();
        assert_eq!(normalized.len(), 1);
        assert_eq!(normalized[0].start, 0);
        assert_eq!(normalized[0].end, 10);

        // Apply red fill over 6..16 splits cleanly into [0..6 bold], [6..10 bold+red], [10..16 red].
        let red_patch = TextStyleOverrides {
            fill: Some("#ff0000".to_string()),
            ..Default::default()
        };
        let patched = apply_text_style_range(text, &normalized, 6, 16, &red_patch).unwrap();
        assert_eq!(patched.len(), 3);
        assert_eq!((patched[0].start, patched[0].end), (0, 6));
        assert_eq!((patched[1].start, patched[1].end), (6, 10));
        assert_eq!(patched[1].style.font_weight, Some(700.0));
        assert_eq!(patched[1].style.fill.as_deref(), Some("#ff0000"));
        assert_eq!((patched[2].start, patched[2].end), (10, 16));

        // Slicing returns contiguous segments covering the full interval.
        let segs = slice_text_style_ranges(text, &patched, 0, 16, true).unwrap();
        assert_eq!(segs.len(), 3);

        // Remapping ranges when inserting text preserves prefix/suffix formatting.
        let remapped = remap_ranges_for_edited_text(text, "Hello! 🇺🇸 world", &patched).unwrap();
        assert_eq!(remapped[0].start, 0);
        assert_eq!(remapped[0].end, 7); // "Hello! " inherited bold from before caret
        assert_eq!(remapped[1].start, 7);
        assert_eq!(remapped[1].end, 11); // flag shifted by +1
    }

    // -----------------------------------------------------------------------
    // 2. Font Registry, (path, size, mtime) Caching, Variable Axes & Fallback
    // -----------------------------------------------------------------------

    #[test]
    fn font_registry_file_cache_avoids_reloads_after_warmup() {
        let mut reg = test_registry();
        assert_eq!(reg.file_loads(), 2);
        assert_eq!(reg.file_cache_hits(), 0);

        // Re-registering the same files hits the (path, size, mtime) cache with zero disk reads.
        reg.register_file(INTER_400, FontRegistrationMetadata::default())
            .unwrap();
        reg.register_file(INTER_700, FontRegistrationMetadata::default())
            .unwrap();
        assert_eq!(reg.file_loads(), 2);
        assert_eq!(reg.file_cache_hits(), 2);

        // Weight matching picks Inter-700 for weight 700 and Inter-400 for weight 400.
        let r700 = reg
            .resolve(&FontSpec {
                family: "Inter".to_string(),
                weight: 700.0,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r700.face.entry.weight, 700.0);

        let r400 = reg
            .resolve(&FontSpec {
                family: "Inter".to_string(),
                weight: 400.0,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r400.face.entry.weight, 400.0);

        // Unknown family falls back cleanly via rendering_face with missing_reference = true.
        let fb = reg
            .rendering_face(&FontSpec {
                family: "NonExistentFont".to_string(),
                ..Default::default()
            })
            .unwrap();
        assert!(fb.missing_reference);
        assert_eq!(fb.face.entry.family, "Inter");
    }

    #[test]
    fn variable_font_axes_validation_quantization_and_interpolation() {
        let mut face_axes = std::collections::BTreeMap::new();
        face_axes.insert(
            "wght".to_string(),
            AxisRange {
                min: 100.0,
                default: 400.0,
                max: 900.0,
            },
        );
        face_axes.insert(
            "opsz".to_string(),
            AxisRange {
                min: 8.0,
                default: 14.0,
                max: 144.0,
            },
        );

        let mut asked = FontAxes::new();
        asked.insert("wght".to_string(), 623.0);
        asked.insert("opsz".to_string(), 32.0);
        assert!(normalize_axes(&asked, false).is_ok());

        // Static variation keeps exact clamped values.
        let static_s = variation_settings(&face_axes, 400.0, &asked, false);
        assert_eq!(static_s["wght"], 623.0);
        assert_eq!(static_s["opsz"], 32.0);

        // Animated variation quantizes wght to 5-unit steps (623 -> 625).
        let anim_s = variation_settings(&face_axes, 400.0, &asked, true);
        assert_eq!(anim_s["wght"], 625.0);

        // Interpolation at t = 0.5.
        let mut from = FontAxes::new();
        from.insert("wght".to_string(), 300.0);
        let mut to = FontAxes::new();
        to.insert("wght".to_string(), 700.0);
        let mid = interpolate_axes(&from, &to, 0.5, 400.0, &FontAxes::new());
        assert!((mid["wght"] - 500.0).abs() < 1e-9);

        // Out-of-range axis value is rejected.
        let mut bad = FontAxes::new();
        bad.insert("wght".to_string(), 5000.0);
        assert!(normalize_axes(&bad, false).is_err());
    }

    // -----------------------------------------------------------------------
    // 3. Real Font Shaping, Wrapping, Alignment, Unit Boxes & Outlines
    // -----------------------------------------------------------------------

    #[test]
    fn real_inter_shaping_kerning_tabular_numbers_wrapping_and_outlines() {
        let reg = test_registry();

        // 1. Shaping & kerning check on "AVATAR"
        let input_kern = TextLayoutInput {
            text: "AVATAR".to_string(),
            font_size: 48.0,
            kerning: true,
            text_resize: TextResize::WidthHeight,
            ..Default::default()
        };
        let input_nokern = TextLayoutInput {
            kerning: false,
            ..input_kern.clone()
        };
        let shaped_kern = layout_text(&input_kern, &reg).unwrap();
        let shaped_nokern = layout_text(&input_nokern, &reg).unwrap();
        assert_eq!(shaped_kern.lines.len(), 1);
        assert_eq!(shaped_kern.lines[0].glyphs.len(), 6);
        assert!(
            shaped_kern.natural_width < shaped_nokern.natural_width,
            "Inter kerning on AVATAR should tighten advance width ({} vs {})",
            shaped_kern.natural_width,
            shaped_nokern.natural_width
        );

        // 2. Real vector outlines and tight ink box extraction
        for g in &shaped_kern.lines[0].glyphs {
            assert!(
                !g.outline.svg_path.is_empty(),
                "glyph {} should have SVG path",
                g.glyph_id
            );
            let ink = g.outline.ink_box.expect("glyph should have tight ink_box");
            assert!(ink.width > 0.0 && ink.height > 0.0);
        }
        let layer_units = text_units(&shaped_kern, TextUnitMode::Layer);
        let outlined = outline_glyphs(&layer_units[0].glyphs).expect("outline_glyphs");
        assert!(outlined.width > 50.0 && outlined.height > 20.0);
        assert!(outlined.svg_path.starts_with('M'));
        assert_eq!(outlined.ink_box.x, 0.0);
        assert_eq!(outlined.ink_box.y, 0.0);

        // 3. Tabular numbers (tnum): "1111" and "8888" have identical width with tabular_numbers = true
        let tnum_1 = layout_text(
            &TextLayoutInput {
                text: "1111".to_string(),
                font_size: 40.0,
                tabular_numbers: true,
                text_resize: TextResize::WidthHeight,
                ..Default::default()
            },
            &reg,
        )
        .unwrap();
        let tnum_8 = layout_text(
            &TextLayoutInput {
                text: "8888".to_string(),
                font_size: 40.0,
                tabular_numbers: true,
                text_resize: TextResize::WidthHeight,
                ..Default::default()
            },
            &reg,
        )
        .unwrap();
        assert!(
            (tnum_1.natural_width - tnum_8.natural_width).abs() < 0.01,
            "tnum should equalize digit advances: {} vs {}",
            tnum_1.natural_width,
            tnum_8.natural_width
        );

        // 4. Wrapping, center alignment, vertical middle alignment, letterSpacing & lineHeight
        let wrapped = layout_text(
            &TextLayoutInput {
                text: "The quick brown fox jumps over the lazy dog".to_string(),
                font_size: 32.0,
                width: 240.0,
                height: 400.0,
                letter_spacing: 5.0,
                line_height: Some(1.5),
                text_align: TextAlign::Center,
                vertical_align: VerticalAlign::Middle,
                text_resize: TextResize::Fixed,
                ..Default::default()
            },
            &reg,
        )
        .unwrap();
        assert!(wrapped.lines.len() >= 3, "expected multiple wrapped lines");
        assert_eq!(wrapped.width, 240.0);
        assert_eq!(wrapped.height, 400.0);
        for line in &wrapped.lines {
            assert!(line.width <= 240.0 + 1e-3);
            let expected_x = (240.0 - line.width) / 2.0;
            assert!((line.x - expected_x).abs() < 1e-6);
        }
        // Check letter, word, and line unit boxes
        let letter_boxes = text_units(&wrapped, TextUnitMode::Letters);
        let word_boxes = text_units(&wrapped, TextUnitMode::Words);
        let line_boxes = text_units(&wrapped, TextUnitMode::Lines);
        assert_eq!(line_boxes.len(), wrapped.lines.len());
        assert_eq!(word_boxes.len(), 9);
        assert!(letter_boxes.len() > word_boxes.len());
        for ub in &word_boxes {
            assert!(ub.bounds.width > 0.0 && ub.bounds.height > 0.0);
            assert!(!ub.glyph_indices.is_empty());
        }

        // A no-break space keeps its two words on one line and in one word unit.
        let words = |text: &str| {
            let input = TextLayoutInput {
                text: text.to_string(),
                font_size: 32.0,
                width: 170.0,
                text_resize: TextResize::Height,
                ..Default::default()
            };
            let layout = layout_text(&input, &reg).unwrap();
            let lines: Vec<String> = layout.lines.iter().map(|l| l.text.clone()).collect();
            (lines, text_units(&layout, TextUnitMode::Words).len())
        };
        let (lines, units) = words("Meet at 10 AM");
        assert_eq!((lines.len(), units), (2, 4), "{lines:?}");
        assert!(lines[0].trim_end().ends_with("10"), "{lines:?}");
        let (lines, units) = words("Meet at 10\u{a0}AM");
        assert_eq!((lines.len(), units), (2, 3), "{lines:?}");
        assert_eq!(lines[1], "10\u{a0}AM", "{lines:?}");
        assert_eq!(word_count("Meet at 10\u{a0}AM"), 3);

        // A blank character no font has takes room and draws nothing: no box.
        let blank = layout_text(
            &TextLayoutInput {
                text: "A\u{2800}\u{a0}B".to_string(),
                ..Default::default()
            },
            &reg,
        )
        .unwrap();
        let glyphs = &blank.lines[0].glyphs;
        assert_eq!(glyphs.len(), 4);
        for blank in &glyphs[1..3] {
            assert!(!blank.missing && blank.outline.svg_path.is_empty());
            assert!(blank.advance > 0.0);
        }

        // 5. TextCase::Upper and TextCase::Capitalize
        let upper = layout_text(
            &TextLayoutInput {
                text: "hello world".to_string(),
                text_case: TextCase::Upper,
                ..Default::default()
            },
            &reg,
        )
        .unwrap();
        assert_eq!(upper.text, "HELLO WORLD");

        let cap = layout_text(
            &TextLayoutInput {
                text: "hello world".to_string(),
                text_case: TextCase::Capitalize,
                ..Default::default()
            },
            &reg,
        )
        .unwrap();
        assert_eq!(cap.text, "Hello World");
    }

    // -----------------------------------------------------------------------
    // 4. BiDi RTL Arabic / Hebrew & Mixed Reordering + Mirroring
    // -----------------------------------------------------------------------

    #[test]
    fn bidi_rtl_arabic_hebrew_and_mixed_reordering() {
        // Pure Hebrew paragraph
        let hebrew = "שלום (עולם)";
        let ctx = BidiContext::prepare(hebrew);
        let line = bidi::bidi_text_line(&ctx, 0, hebrew.len());
        assert_eq!(line.direction, TextDirection::Rtl);
        assert_eq!(line.base_level, 1);
        // Parentheses in RTL level 1 must be mirrored
        assert!(
            line.parts
                .iter()
                .any(|p| p.text == "(" && p.display == ")" && p.mirrored)
        );
        assert!(
            line.parts
                .iter()
                .any(|p| p.text == ")" && p.display == "(" && p.mirrored)
        );

        // Mixed Arabic + embedded LTR Latin + numbers
        let mixed = "مرحبا Hello 123";
        let mctx = BidiContext::prepare(mixed);
        let mline = bidi::bidi_text_line(&mctx, 0, mixed.len());
        assert_eq!(mline.direction, TextDirection::Rtl);
        // Logical Arabic run should appear visually to the RIGHT of the LTR "Hello" run
        let arabic_part = mline.parts.iter().find(|p| p.text == "م").unwrap();
        let latin_part = mline.parts.iter().find(|p| p.text == "H").unwrap();
        assert_eq!(arabic_part.direction, TextDirection::Rtl);
        assert_eq!(latin_part.direction, TextDirection::Ltr);
        assert!(
            latin_part.visual_order < arabic_part.visual_order,
            "In RTL base paragraph, LTR 'Hello' appears visually left of logical-first Arabic"
        );
    }

    // -----------------------------------------------------------------------
    // 5. OpenType Color Font Tables (SVG gzip + sanitizer, COLR-v0 + CPAL)
    // -----------------------------------------------------------------------

    #[test]
    fn a_blank_glyph_beside_a_khmer_ligature_is_not_missing() {
        // The font draws both letters of "\u{1780}\u{17B6}" as one ligature, then a blank glyph for its width.
        let mut reg = FontRegistry::new();
        reg.register_file(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../assets/test-fixtures/fonts/battambang-khmer-subset.ttf"
            ),
            FontRegistrationMetadata {
                family: Some("Khmer".to_string()),
                ..Default::default()
            },
        )
        .expect("load the Khmer test font");
        let shape = |text: &str| {
            let input = TextLayoutInput {
                text: text.to_string(),
                font: FontSpec {
                    family: "Khmer".to_string(),
                    ..Default::default()
                },
                ..Default::default()
            };
            layout_text(&input, &reg).unwrap().lines[0].glyphs.clone()
        };

        let word = shape("\u{1780}\u{17B6}");
        assert!(word.iter().all(|glyph| !glyph.missing));
        assert_eq!(word.len(), 2);
        assert!(!word[0].outline.is_empty() && word[1].outline.is_empty());
        assert!(
            word[1].advance > 0.0,
            "the blank keeps the ligature's width"
        );

        // A letter the font does not have is still a box.
        assert!(shape("\u{1782}").iter().any(|glyph| glyph.missing));
    }

    #[test]
    fn color_glyph_svg_gzip_and_sanitization() {
        let valid_svg = r##"<svg xmlns="http://www.w3.org/2000/svg">
            <defs>
                <linearGradient id="g1" x1="0" y1="0" x2="1" y2="1">
                    <stop offset="0%" stop-color="#ff0000"/>
                    <stop offset="100%" stop-color="#0000ff"/>
                </linearGradient>
            </defs>
            <g id="glyph42"><path d="M0 0 L100 0 L100 100 Z" fill="url(#g1)"/></g>
            <g id="glyph43"><rect x="0" y="0" width="50" height="50" fill="#00ff00"/></g>
        </svg>"##;

        // Round-trip through gzip compression
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(valid_svg.as_bytes()).unwrap();
        let gz_bytes = encoder.finish().unwrap();
        let decompressed = decompress_svg_if_gzip(&gz_bytes).unwrap();
        assert_eq!(decompressed, valid_svg);

        let metrics = ColorGlyphMetrics {
            units_per_em: 1000.0,
            ascent: 800.0,
            descent: -200.0,
            advance_width: 1000.0,
        };
        let sanitized = sanitize_color_glyph_svg(&decompressed, 42, metrics).unwrap();
        assert!(sanitized.svg.contains("id=\"glyph42\""));
        assert!(sanitized.svg.contains("id=\"g1\""));
        assert!(!sanitized.svg.contains("glyph43"));
        assert_eq!(sanitized.width, 1000.0);
        assert_eq!(sanitized.height, 1000.0);

        // Forbidden <script> and event handlers are strictly rejected
        let evil_svg = r#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script><g id="glyph1"/></svg>"#;
        assert!(sanitize_color_glyph_svg(evil_svg, 1, metrics).is_err());

        let evil_onclick = r#"<svg xmlns="http://www.w3.org/2000/svg"><g id="glyph1" onclick="alert(1)"><rect width="10" height="10"/></g></svg>"#;
        assert!(sanitize_color_glyph_svg(evil_onclick, 1, metrics).is_err());
    }

    #[test]
    fn color_font_tables_synthetic_colr_v0_and_cpal() {
        // Build a minimal valid SFNT containing maxp, CPAL, and COLR v0.
        let mut maxp = Vec::new();
        maxp.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // version 1.0
        maxp.extend_from_slice(&10u16.to_be_bytes()); // numGlyphs = 10

        // CPAL v0: 2 entries, 1 palette, 2 colors (BGRA)
        let mut cpal = Vec::new();
        cpal.extend_from_slice(&0u16.to_be_bytes()); // version 0
        cpal.extend_from_slice(&2u16.to_be_bytes()); // numPaletteEntries
        cpal.extend_from_slice(&1u16.to_be_bytes()); // numPalettes
        cpal.extend_from_slice(&2u16.to_be_bytes()); // numColorRecords
        cpal.extend_from_slice(&14u32.to_be_bytes()); // offsetFirstColorRecord
        cpal.extend_from_slice(&0u16.to_be_bytes()); // colorRecordIndices[0]
        // Color 0: BGRA = (0, 128, 255, 255) -> RGBA (255, 128, 0, 255)
        cpal.extend_from_slice(&[0, 128, 255, 255]);
        // Color 1: BGRA = (255, 0, 0, 200) -> RGBA (0, 0, 255, 200)
        cpal.extend_from_slice(&[255, 0, 0, 200]);

        // COLR v0: 1 base glyph (gid 5, first_layer 0, count 2), 2 layers (gid 6 -> color 0, gid 7 -> fg 0xFFFF)
        let mut colr = Vec::new();
        colr.extend_from_slice(&0u16.to_be_bytes()); // version 0
        colr.extend_from_slice(&1u16.to_be_bytes()); // numBaseGlyphRecords
        colr.extend_from_slice(&14u32.to_be_bytes()); // baseGlyphRecordsOffset
        colr.extend_from_slice(&20u32.to_be_bytes()); // layerRecordsOffset
        colr.extend_from_slice(&2u16.to_be_bytes()); // numLayerRecords
        // Base record: gid=5, first=0, count=2
        colr.extend_from_slice(&5u16.to_be_bytes());
        colr.extend_from_slice(&0u16.to_be_bytes());
        colr.extend_from_slice(&2u16.to_be_bytes());
        // Layer records
        colr.extend_from_slice(&6u16.to_be_bytes());
        colr.extend_from_slice(&0u16.to_be_bytes());
        colr.extend_from_slice(&7u16.to_be_bytes());
        colr.extend_from_slice(&0xffffu16.to_be_bytes());

        // Assemble SFNT directory (tables sorted alphabetically: COLR, CPAL, maxp)
        let tables: [(&[u8; 4], &[u8]); 3] = [(b"COLR", &colr), (b"CPAL", &cpal), (b"maxp", &maxp)];
        let header_len = 12 + tables.len() * 16;
        let mut sfnt = Vec::new();
        sfnt.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        sfnt.extend_from_slice(&(tables.len() as u16).to_be_bytes());
        sfnt.extend_from_slice(&0u16.to_be_bytes());
        sfnt.extend_from_slice(&0u16.to_be_bytes());
        sfnt.extend_from_slice(&0u16.to_be_bytes());

        let mut data_offset = header_len;
        for (tag, data) in &tables {
            sfnt.extend_from_slice(*tag);
            sfnt.extend_from_slice(&0u32.to_be_bytes()); // checksum
            sfnt.extend_from_slice(&(data_offset as u32).to_be_bytes());
            sfnt.extend_from_slice(&(data.len() as u32).to_be_bytes());
            data_offset += (data.len() + 3) & !3;
        }
        for (_, data) in &tables {
            sfnt.extend_from_slice(data);
            while sfnt.len() % 4 != 0 {
                sfnt.push(0);
            }
        }

        let parsed = ColorFontTables::parse(&sfnt).unwrap();
        assert_eq!(parsed.formats(), &[ColorFontFormat::ColrV0]);
        let metrics = ColorGlyphMetrics {
            units_per_em: 1000.0,
            ascent: 800.0,
            descent: -200.0,
            advance_width: 1000.0,
        };
        let glyph = parsed.glyph(5, 128.0, metrics).expect("COLR glyph 5");
        assert_eq!(
            glyph,
            ColorGlyphData::Layers {
                layers: vec![
                    ColrLayer {
                        glyph_id: 6,
                        color: [255, 128, 0, 255],
                    },
                    ColrLayer {
                        glyph_id: 7,
                        color: [0, 0, 0, 255],
                    },
                ]
            }
        );
    }

    // -----------------------------------------------------------------------
    // 6. Counter Format, STEP_TOLERANCE, Bounce Breakpoints & Schedule
    // -----------------------------------------------------------------------

    #[test]
    fn counter_format_roundtrip_and_edge_cases() {
        for sample in [
            "$1,234.50kg",
            "0042",
            "001,234.50",
            "-1,234.5%",
            "-$5",
            "$-5",
            "+42",
            ".5",
            "1.234.567",
            "Day-5",
            "Total: −42.00€",
        ] {
            let fmt =
                parse_counter_text(sample).unwrap_or_else(|| panic!("failed to parse {sample}"));
            let formatted = format_counter_value(&fmt, fmt.value, None);
            assert_eq!(formatted, sample, "round-trip mismatch for {sample}");
        }

        // "$1,234.50kg" counting to negative puts minus before "$": "-$99.50kg"
        let currency = parse_counter_text("$1,234.50kg").unwrap();
        assert_eq!(currency.value, 1234.5);
        assert_eq!(format_counter_value(&currency, -99.5, None), "-$99.50kg");
        assert_eq!(format_counter_value(&currency, 0.0, None), "$0.00kg");

        // "0042" preserves 4-digit zero padding, grows cleanly past 4 digits
        let padded = parse_counter_text("0042").unwrap();
        assert_eq!(padded.min_digits, 4);
        assert_eq!(format_counter_value(&padded, 7.0, None), "0007");
        assert_eq!(format_counter_value(&padded, 12345.0, None), "12345");

        // "Day-5" treats "-" after a letter as literal prefix, not a negative sign
        let day5 = parse_counter_text("Day-5").unwrap();
        assert_eq!(day5.value, 5.0);
        assert_eq!(day5.prefix, "Day-");

        // Dot-grouped text counting by decimals drops dot separator
        let dot_grp = parse_counter_text("1.234").unwrap();
        assert_eq!(dot_grp.separator, ".");
        assert_eq!(format_counter_value(&dot_grp, 1234.5, Some(1)), "1234.5");

        // Exact ECMA-262 toFixed half-ties round away from zero (not banker's rounding)
        let pct = parse_counter_text("+99%").unwrap();
        assert_eq!(format_counter_value(&pct, -0.5, None), "-1%");
        assert_eq!(format_counter_value(&pct, 0.5, None), "+1%");
        assert_eq!(format_counter_value(&pct, 2.5, None), "+3%");
        let plain = plain_counter_format(1);
        assert_eq!(format_counter_value(&plain, 0.25, Some(1)), "0.3");
        assert_eq!(format_counter_value(&plain, -0.25, Some(1)), "-0.3");
        // IEEE-754 1.005 is strictly < 1.005 so JS (1.005).toFixed(2) == "1.00"
        assert_eq!(format_counter_value(&plain, 1.005, Some(2)), "1.00");
    }

    #[test]
    fn counter_step_tolerance_and_bounce_breakpoints() {
        // STEP_TOLERANCE prevents floating-point drift (0 to 3 by 0.1 = exactly 30 steps)
        let steps = counter_steps(0.0, 3.0, 0.1);
        assert_eq!(steps.count, 30);
        assert_eq!(counter_index_at(0.1, steps), 3);
        assert_eq!(counter_value_at(30, steps), 3.0);

        // Non-divisible distance (0 to 10 by 3) counts 0, 3, 6, 9, 10
        let non_div = counter_steps(0.0, 10.0, 3.0);
        assert_eq!(non_div.count, 4);
        assert_eq!(counter_value_at(0, non_div), 0.0);
        assert_eq!(counter_value_at(3, non_div), 9.0);
        assert_eq!(counter_value_at(4, non_div), 10.0);

        // Bounce easing produces exact monotone breakpoints
        let bounce_pts = easing_pieces(&Easing::Named(NamedEasing::Bounce), 50);
        assert!(bounce_pts.len() > 4);
        assert_eq!(bounce_pts[0], 0.0);
        assert_eq!(*bounce_pts.last().unwrap(), 1.0);
        for w in bounce_pts.windows(2) {
            assert!(w[1] > w[0]);
        }

        // Counter schedule state timing with linear easing: 0 -> 10 by 1 over [1.0, 2.0]
        let spec = CounterSpec {
            id: "cnt1".to_string(),
            start: 1.0,
            duration: 1.0,
            easing: Easing::Named(NamedEasing::Linear),
            intensity: 50,
            from: 0.0,
            to: 10.0,
            step: 1.0,
            enabled: true,
        };
        let s = counter_state_at(&spec, 1.55);
        assert_eq!(s.index, 5);
        assert_eq!(s.previous, Some(4));
        assert!((s.since - 1.5).abs() < 1e-6);
        assert!((s.next - 1.6).abs() < 1e-6);

        let end = counter_state_at(&spec, 2.5);
        assert_eq!(end.index, 10);
        assert!(end.next.is_infinite());
    }

    // -----------------------------------------------------------------------
    // 7. Text Change Schedule & Active Outgoing / Incoming States
    // -----------------------------------------------------------------------

    #[test]
    fn text_change_schedule_and_overlap_states() {
        let reg = test_registry();
        let base_input = TextLayoutInput {
            text: "Hello".to_string(),
            font_size: 40.0,
            ..Default::default()
        };

        let mut fade_out = TextEffect::new(TextEffectPreset::FadeOut, 1920.0, 1080.0);
        fade_out.duration = 0.5;
        fade_out.easing = Easing::Named(NamedEasing::Linear);

        let mut slide_up = TextEffect::new(TextEffectPreset::SlideUp, 1920.0, 1080.0);
        slide_up.duration = 0.5;
        slide_up.easing = Easing::Named(NamedEasing::Linear);
        slide_up.distance = Some(100.0);

        let op_overlap = TextChangeOp {
            id: "chg1".to_string(),
            start: 1.0,
            text: "World".to_string(),
            overlap: true,
            out: Some(fade_out.clone()),
            into: Some(slide_up.clone()),
            enabled: true,
        };

        let ops = vec![TextTimelineOp::ChangeText(op_overlap.clone())];

        // Before change (t = 0.5): only "Hello" is active at full opacity.
        let before =
            text_drawings_at(&base_input, &ops, 0.5, TextUnitVisualState::default(), &reg).unwrap();
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].text, "Hello");
        assert!((before[0].units[0].state.opacity - 1.0).abs() < 1e-9);
        assert_eq!(shown_text_at(&base_input, &ops, 0.5, Some(&reg)), "Hello");

        // Mid-overlap (t = 1.25): BOTH "Hello" (outgoing, opacity 0.5) and "World" (incoming, y = +50) are active.
        let mid = text_drawings_at(
            &base_input,
            &ops,
            1.25,
            TextUnitVisualState::default(),
            &reg,
        )
        .unwrap();
        assert_eq!(mid.len(), 2);
        assert_eq!(mid[0].text, "Hello");
        assert!(mid[0].is_outgoing);
        assert!((mid[0].units[0].state.opacity - 0.5).abs() < 1e-6);

        assert_eq!(mid[1].text, "World");
        assert!(mid[1].is_incoming);
        assert!((mid[1].units[0].state.y - 50.0).abs() < 1e-6);
        assert_eq!(shown_text_at(&base_input, &ops, 1.25, Some(&reg)), "World");

        // After transition (t = 2.0): only "World" remains settled at y = 0.
        let after =
            text_drawings_at(&base_input, &ops, 2.0, TextUnitVisualState::default(), &reg).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].text, "World");
        assert!((after[0].units[0].state.y).abs() < 1e-6);

        // Non-overlapping swap delays incoming string until out finishes (t = 1.5).
        let op_seq = TextChangeOp {
            overlap: false,
            ..op_overlap
        };
        let sched = text_change_schedule(&base_input, &[op_seq], Some(&reg));
        assert_eq!(sched.len(), 2);
        assert!((sched[0].disappear - 1.5).abs() < 1e-9);
        assert!((sched[1].appear - 1.5).abs() < 1e-9);
    }

    fn minimal_png(width: u32, height: u32) -> Vec<u8> {
        let mut png = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&width.to_be_bytes());
        png.extend_from_slice(&height.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]); // bit depth, RGBA, compression, filter, interlace
        png.extend_from_slice(&0u32.to_be_bytes()); // CRC placeholder
        png.extend_from_slice(&0u32.to_be_bytes()); // IEND length
        png.extend_from_slice(b"IEND");
        png
    }

    fn build_sfnt(mut tables: Vec<(&[u8; 4], Vec<u8>)>) -> Vec<u8> {
        tables.sort_by_key(|(tag, _)| *tag);
        let header_len = 12 + tables.len() * 16;
        let mut sfnt = Vec::new();
        sfnt.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        sfnt.extend_from_slice(&(tables.len() as u16).to_be_bytes());
        sfnt.extend_from_slice(&0u16.to_be_bytes());
        sfnt.extend_from_slice(&0u16.to_be_bytes());
        sfnt.extend_from_slice(&0u16.to_be_bytes());

        let mut offset = header_len;
        for (tag, data) in &tables {
            sfnt.extend_from_slice(*tag);
            sfnt.extend_from_slice(&0u32.to_be_bytes());
            sfnt.extend_from_slice(&(offset as u32).to_be_bytes());
            sfnt.extend_from_slice(&(data.len() as u32).to_be_bytes());
            offset += (data.len() + 3) & !3;
        }
        for (_, data) in &tables {
            sfnt.extend_from_slice(data);
            while sfnt.len() % 4 != 0 {
                sfnt.push(0);
            }
        }
        sfnt
    }

    #[test]
    fn color_font_tables_cbdt_sbix_and_colr_v1() {
        let mut maxp = Vec::new();
        maxp.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        maxp.extend_from_slice(&4u16.to_be_bytes()); // numGlyphs = 4

        let png = minimal_png(16, 16);

        // 1. CBDT + CBLC (format 17 small metrics + PNG, index format 1)
        let mut cbdt = Vec::new();
        cbdt.extend_from_slice(&3u16.to_be_bytes()); // major 3
        cbdt.extend_from_slice(&0u16.to_be_bytes()); // minor 0
        // Glyph 2 data at offset 4: SmallGlyphMetrics (5 bytes) + u32 png len + png bytes
        cbdt.extend_from_slice(&[16u8, 16u8, 2u8, 14u8, 18u8]); // height, width, bearingX, bearingY, advance
        cbdt.extend_from_slice(&(png.len() as u32).to_be_bytes());
        cbdt.extend_from_slice(&png);
        let glyph2_len = (cbdt.len() - 4) as u32;

        let mut cblc = Vec::new();
        cblc.extend_from_slice(&3u16.to_be_bytes());
        cblc.extend_from_slice(&0u16.to_be_bytes());
        cblc.extend_from_slice(&1u32.to_be_bytes()); // 1 strike
        // BitmapSizeRecord (48 bytes), starts at offset 8
        let array_offset: u32 = 8 + 48;
        let subtable_len: u32 = 8 + 8; // header(8) + 2*u32 offsets(8)
        let index_tables_size: u32 = 8 + subtable_len;
        cblc.extend_from_slice(&array_offset.to_be_bytes());
        cblc.extend_from_slice(&index_tables_size.to_be_bytes());
        cblc.extend_from_slice(&1u32.to_be_bytes()); // subtableCount = 1
        cblc.extend_from_slice(&0u32.to_be_bytes()); // colorRef
        cblc.extend_from_slice(&[0u8; 24]); // hori + vert SbitLineMetrics
        cblc.extend_from_slice(&2u16.to_be_bytes()); // startGlyphIndex = 2
        cblc.extend_from_slice(&2u16.to_be_bytes()); // endGlyphIndex = 2
        cblc.push(32); // ppemX
        cblc.push(32); // ppemY
        cblc.push(32); // bitDepth
        cblc.push(1); // flags
        // IndexSubTableArray (1 entry, 8 bytes)
        cblc.extend_from_slice(&2u16.to_be_bytes()); // first
        cblc.extend_from_slice(&2u16.to_be_bytes()); // last
        cblc.extend_from_slice(&8u32.to_be_bytes()); // additionalOffsetToIndexSubtable
        // IndexSubTableFormat1 (16 bytes)
        cblc.extend_from_slice(&1u16.to_be_bytes()); // indexFormat = 1
        cblc.extend_from_slice(&17u16.to_be_bytes()); // imageFormat = 17
        cblc.extend_from_slice(&4u32.to_be_bytes()); // imageDataOffset = 4
        cblc.extend_from_slice(&0u32.to_be_bytes()); // offset[0]
        cblc.extend_from_slice(&glyph2_len.to_be_bytes()); // offset[1]

        let sfnt_cbdt = build_sfnt(vec![
            (b"maxp", maxp.clone()),
            (b"CBLC", cblc),
            (b"CBDT", cbdt),
        ]);
        let parsed_cbdt = ColorFontTables::parse(&sfnt_cbdt).unwrap();
        assert_eq!(parsed_cbdt.formats(), &[ColorFontFormat::Cbdt]);
        let metrics = ColorGlyphMetrics {
            units_per_em: 1000.0,
            ascent: 800.0,
            descent: -200.0,
            advance_width: 1000.0,
        };
        match parsed_cbdt.glyph(2, 64.0, metrics).expect("CBDT glyph 2") {
            ColorGlyphData::Bitmap {
                pixel_width,
                pixel_height,
                width,
                height,
                ..
            } => {
                assert_eq!((pixel_width, pixel_height), (16, 16));
                assert!((width - 500.0).abs() < 1e-6);
                assert!((height - 500.0).abs() < 1e-6);
            }
            other => panic!("expected Bitmap, got {other:?}"),
        }

        // 2. sbix table with glyph 1 = PNG and glyph 2 = "dupe" pointing to glyph 1
        let mut strike = Vec::new();
        strike.extend_from_slice(&64u16.to_be_bytes()); // ppem = 64
        strike.extend_from_slice(&72u16.to_be_bytes()); // ppi = 72
        let g_data_start = (4 + (4 + 1) * 4) as u32; // 24
        let mut g1_rec = Vec::new();
        g1_rec.extend_from_slice(&4i16.to_be_bytes()); // originOffsetX
        g1_rec.extend_from_slice(&2i16.to_be_bytes()); // originOffsetY
        g1_rec.extend_from_slice(b"png ");
        g1_rec.extend_from_slice(&png);
        let mut g2_rec = Vec::new();
        g2_rec.extend_from_slice(&0i16.to_be_bytes());
        g2_rec.extend_from_slice(&0i16.to_be_bytes());
        g2_rec.extend_from_slice(b"dupe");
        g2_rec.extend_from_slice(&1u16.to_be_bytes()); // target glyph 1

        let off0 = g_data_start;
        let off1 = off0; // glyph 0 empty
        let off2 = off1 + g1_rec.len() as u32;
        let off3 = off2 + g2_rec.len() as u32;
        let off4 = off3; // glyph 3 empty
        for off in [off0, off1, off2, off3, off4] {
            strike.extend_from_slice(&off.to_be_bytes());
        }
        strike.extend_from_slice(&g1_rec);
        strike.extend_from_slice(&g2_rec);

        let mut sbix = Vec::new();
        sbix.extend_from_slice(&1u16.to_be_bytes()); // version 1
        sbix.extend_from_slice(&1u16.to_be_bytes()); // flags
        sbix.extend_from_slice(&1u32.to_be_bytes()); // 1 strike
        sbix.extend_from_slice(&12u32.to_be_bytes()); // strike offset
        sbix.extend_from_slice(&strike);

        let sfnt_sbix = build_sfnt(vec![(b"maxp", maxp.clone()), (b"sbix", sbix)]);
        let parsed_sbix = ColorFontTables::parse(&sfnt_sbix).unwrap();
        assert_eq!(parsed_sbix.formats(), &[ColorFontFormat::Sbix]);
        match parsed_sbix
            .glyph(2, 64.0, metrics)
            .expect("sbix dupe glyph 2")
        {
            ColorGlyphData::Bitmap {
                pixel_width,
                pixel_height,
                ..
            } => assert_eq!((pixel_width, pixel_height), (16, 16)),
            other => panic!("expected sbix Bitmap, got {other:?}"),
        }

        // 3. COLR v1-only glyph flagged as Unsupported
        let mut colr_v1 = Vec::new();
        colr_v1.extend_from_slice(&1u16.to_be_bytes()); // version 1
        colr_v1.extend_from_slice(&0u16.to_be_bytes()); // baseCount v0
        colr_v1.extend_from_slice(&0u32.to_be_bytes()); // baseOffset v0
        colr_v1.extend_from_slice(&0u32.to_be_bytes()); // layerOffset v0
        colr_v1.extend_from_slice(&0u16.to_be_bytes()); // layerCount v0
        colr_v1.extend_from_slice(&34u32.to_be_bytes()); // baseGlyphListOffset = 34
        colr_v1.extend_from_slice(&0u32.to_be_bytes()); // layerListOffset
        colr_v1.extend_from_slice(&0u32.to_be_bytes()); // clipListOffset
        colr_v1.extend_from_slice(&0u32.to_be_bytes()); // varIdxMapOffset
        colr_v1.extend_from_slice(&0u32.to_be_bytes()); // itemVariationStoreOffset
        // BaseGlyphList at offset 34: count=1, record(gid=3, paintOffset=10), + 1 dummy paint byte
        colr_v1.extend_from_slice(&1u32.to_be_bytes());
        colr_v1.extend_from_slice(&3u16.to_be_bytes());
        colr_v1.extend_from_slice(&10u32.to_be_bytes());
        colr_v1.push(1); // dummy paint format byte

        let sfnt_v1 = build_sfnt(vec![(b"maxp", maxp), (b"COLR", colr_v1)]);
        let parsed_v1 = ColorFontTables::parse(&sfnt_v1).unwrap();
        assert_eq!(parsed_v1.formats(), &[ColorFontFormat::ColrV1]);
        assert!(parsed_v1.is_unsupported_colr_v1(3));
        assert!(matches!(
            parsed_v1.glyph(3, 64.0, metrics),
            Some(ColorGlyphData::Unsupported { .. })
        ));
    }

    #[test]
    fn color_glyph_svg_rejects_cycles_external_urls_and_root_viewbox() {
        let metrics = ColorGlyphMetrics {
            units_per_em: 1000.0,
            ascent: 800.0,
            descent: -200.0,
            advance_width: 1000.0,
        };
        let cyclic = r##"<svg xmlns="http://www.w3.org/2000/svg">
            <defs>
                <g id="a"><use href="#b"/></g>
                <g id="b"><use href="#a"/></g>
            </defs>
            <g id="glyph1"><use href="#a"/></g>
        </svg>"##;
        assert!(sanitize_color_glyph_svg(cyclic, 1, metrics).is_err());

        let ext_url = r##"<svg xmlns="http://www.w3.org/2000/svg">
            <g id="glyph1"><path d="M0 0 L10 10" fill="url(https://evil.example/g)"/></g>
        </svg>"##;
        assert!(sanitize_color_glyph_svg(ext_url, 1, metrics).is_err());

        let bad_root = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
            <g id="glyph1"><rect width="10" height="10"/></g>
        </svg>"##;
        assert!(sanitize_color_glyph_svg(bad_root, 1, metrics).is_err());
    }

    #[test]
    fn styled_ranges_in_layout_and_cache_and_fallback_boxes() {
        let reg = test_registry();
        let input = TextLayoutInput {
            text: "Hi 中!".to_string(),
            font_size: 40.0,
            text_resize: TextResize::WidthHeight,
            text_style_ranges: vec![TextStyleRange {
                start: 0,
                end: 2,
                style: TextStyleOverrides {
                    font_weight: Some(700.0),
                    fill: Some("#00ff00".to_string()),
                    rotation: Some(15.0),
                    baseline_shift: Some(10.0),
                    scale_x: Some(1.2),
                    scale_y: Some(0.9),
                    ..Default::default()
                },
            }],
            jitter: Some(LetterJitter::default()),
            ..Default::default()
        };

        let shaped1 = layout_text(&input, &reg).unwrap();
        // A side that the text's own size replaces finds the kept layout; a new font does not.
        let mut same_logical = input.clone();
        same_logical.width = 500.0;
        same_logical.height = 200.0;
        assert_eq!(layout_text(&same_logical, &reg).unwrap(), shaped1);
        assert_eq!(reg.layouts.len(), 1);
        assert_eq!(layout::layout_fresh(&same_logical, &reg).unwrap(), shaped1);
        let mut fewer = reg.clone();
        assert_eq!(fewer.layouts.len(), 1);
        fewer.unregister(&fewer.entries()[0].id);
        assert_eq!((fewer.layouts.len(), reg.layouts.len()), (0, 1));

        // First two glyphs ("H", "i") used Inter-700 and got fill/rotation/shift/scale overrides.
        let glyphs = &shaped1.lines[0].glyphs;
        assert!(glyphs[0].face_id.contains("700"));
        assert_eq!(glyphs[0].fill.as_deref(), Some("#00ff00"));
        assert!(glyphs[0].stretch_x == 1.2 && glyphs[0].stretch_y == 0.9);
        let placed = place_glyph_outline(&glyphs[0]);
        assert!(placed.ink_box.is_some());

        // Unsupported CJK char "中" in Inter gets a visible missing-glyph replacement box.
        assert!(glyphs.iter().any(|g| g.missing && !g.outline.is_empty()));

        // Intrinsic resize preserves center/bottom anchor.
        let resized_box = resize_text_box(
            100.0,
            200.0,
            &TextLayoutInput {
                width: 300.0,
                height: 100.0,
                text_align: TextAlign::Center,
                vertical_align: VerticalAlign::Bottom,
                text_resize: TextResize::WidthHeight,
                ..input
            },
            &shaped1,
        );
        assert!((resized_box.x - (100.0 + (300.0 - shaped1.width) * 0.5)).abs() < 1e-6);
        assert!((resized_box.y - (200.0 + (100.0 - shaped1.height))).abs() < 1e-6);
    }

    #[test]
    fn counter_negative_countdown_and_combined_schedule_with_change_text() {
        let reg = test_registry();
        let base = TextLayoutInput {
            text: "$10.0".to_string(),
            font_size: 40.0,
            ..Default::default()
        };

        // Validate counter limits
        assert!(counter_value_problem(0.0, MAX_COUNTER_VALUE * 2.0, 1.0).is_some());
        assert!(counter_value_problem(0.0, 10.0, 0.0).is_some());
        assert!(counter_value_problem(0.0, 10.0, 1.0).is_none());
        assert!(counter_text_problem("no digits here").is_some());
        assert!(counter_text_problem("$10.0").is_none());

        // Countdown from 10 to -5 by 2.5 over [0.0, 1.0], followed by a Change Text at t = 0.5
        let cnt = CounterSpec {
            id: "c1".to_string(),
            start: 0.0,
            duration: 1.0,
            easing: Easing::Named(NamedEasing::Linear),
            intensity: 50,
            from: 10.0,
            to: -5.0,
            step: 2.5,
            enabled: true,
        };
        let fmt = counter_format_of(&base.text, &cnt);
        let steps = counter_steps(cnt.from, cnt.to, cnt.step);
        assert_eq!(steps.count, 6);
        assert_eq!(counter_text_at(&fmt, 0, steps), "$10.0");
        assert_eq!(counter_text_at(&fmt, 4, steps), "$0.0");
        assert_eq!(counter_text_at(&fmt, 5, steps), "-$2.5");
        assert_eq!(counter_text_at(&fmt, 6, steps), "-$5.0");

        let ops = vec![
            TextTimelineOp::Counter(CounterOp {
                spec: cnt,
                out: None,
                into: None,
            }),
            TextTimelineOp::ChangeText(TextChangeOp {
                id: "done".to_string(),
                start: 0.5,
                text: "SOLD!".to_string(),
                overlap: false,
                out: None,
                into: None,
                enabled: true,
            }),
        ];
        // At t = 0.25 (quarter way: 1.5 steps -> index 1 -> $7.5)
        assert_eq!(shown_text_at(&base, &ops, 0.25, Some(&reg)), "$7.5");
        // At t = 0.5, Change Text takes over immediately
        assert_eq!(shown_text_at(&base, &ops, 0.5, Some(&reg)), "SOLD!");

        // fitted_effect shortens duration and stagger proportionally
        let mut eff = TextEffect::new(TextEffectPreset::FadeIn, 1920.0, 1080.0);
        eff.duration = 0.6;
        eff.stagger = 0.1;
        eff.unit = TextUnitMode::Letters;
        // On 5 letters: length = 0.6 + 4*0.1 = 1.0s. Fitting to 0.5s halves both.
        let fitted = fitted_effect(&eff, 0.5, 5);
        assert!((fitted.duration - 0.3).abs() < 1e-9);
        assert!((fitted.stagger - 0.05).abs() < 1e-9);
    }

    #[test]
    fn metrics_and_range_selector_parity() {
        assert_eq!(layout_font_size(0.0), 24.0);
        assert_eq!(layout_font_size(0.01), 0.1);
        assert!((letter_spacing_pixels(10.0, 48.0) - 4.8).abs() < 1e-9);
        assert!((letter_spacing_percent(4.8, 48.0) - 10.0).abs() < 1e-9);
        assert_eq!(layout_line_height(None), 1.2);
        assert_eq!(layout_line_height(Some(-1.0)), LINE_HEIGHT_MIN);
        assert!((line_height_pixels(Some(1.2), 40.0) - 48.0).abs() < 1e-9);
        assert_eq!(line_height_preset_to(Some(1.2)), 1.6);
        assert_eq!(line_height_preset_to(Some(99.9)), LINE_HEIGHT_MAX);

        // Typewriter range selector sweeps every unit from 0 at p=0 to 1 at p=1
        let typewriter = [TextRangeSelector {
            shape: RangeShape::Square,
            start: Some(SweepValue::Fixed(0.0)),
            end: Some(SweepValue::Sweep([0.0, 1.0])),
            smoothness: Some(1.0),
            ..Default::default()
        }];
        for i in 0..5 {
            assert!((text_range_progress(&typewriter, 0.0, i, 5)).abs() < 1e-9);
            assert!((text_range_progress(&typewriter, 1.0, i, 5) - 1.0).abs() < 1e-9);
        }
        // Reverse unit delay ordering
        let d0 = unit_delay(0.1, TextUnitOrder::Reverse, 1, None, 50, false, 0, 4);
        let d3 = unit_delay(0.1, TextUnitOrder::Reverse, 1, None, 50, false, 3, 4);
        assert!((d0 - 0.3).abs() < 1e-9);
        assert!((d3 - 0.0).abs() < 1e-9);
    }
}
