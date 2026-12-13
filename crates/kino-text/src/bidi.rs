//! UAX #9 BiDi paragraph & line reordering, mirrored characters, script itemization,
//! and unified style + font + BiDi run itemization.
//!
//! Ported 1:1 from `engine/textBidi.js` and `engine/textItemization.js` using
//! `unicode-bidi` and `unicode-script`.

use serde::{Deserialize, Serialize};
use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};
use unicode_script::{Script, UnicodeScript};

use crate::registry::{FontRegistry, FontSpec, ResolvedFace};
use crate::utf16::{grapheme_spans, utf16_len, utf16_to_utf8_offset_lossy};
use crate::{TextError, TextStyleOverrides};

/// Resolved text direction (left-to-right or right-to-left).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextDirection {
    #[default]
    Ltr,
    Rtl,
}

impl TextDirection {
    pub fn from_level(level: u8) -> Self {
        if level & 1 == 1 {
            Self::Rtl
        } else {
            Self::Ltr
        }
    }
}

/// Paragraph-level BiDi analysis prepared once before wrapping or style splitting.
#[derive(Debug, Clone)]
pub struct BidiContext {
    pub text: String,
    /// Per-byte resolved BiDi embedding levels for `text`.
    pub levels: Vec<Level>,
    /// Per-paragraph `(byte_start, byte_end, base_level)` tuples.
    pub paragraphs: Vec<(usize, usize, Level)>,
}

impl BidiContext {
    /// Resolves paragraph and character embedding levels using UAX #9 auto base direction.
    pub fn prepare(text: &str) -> Self {
        let info = BidiInfo::new(text, None);
        let paragraphs = info
            .paragraphs
            .iter()
            .map(|p| (p.range.start, p.range.end, p.level))
            .collect();
        Self {
            text: text.to_string(),
            levels: info.levels,
            paragraphs,
        }
    }

    /// Returns the base embedding level for the paragraph containing `byte_offset`.
    pub fn base_level_at(&self, byte_offset: usize) -> Level {
        self.paragraphs
            .iter()
            .find(|&&(s, e, _)| byte_offset >= s && byte_offset < e)
            .map(|&(_, _, l)| l)
            .unwrap_or_else(Level::ltr)
    }
}

/// One grapheme inside a BiDi line with resolved level, direction, script, mirroring, and visual rank.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BidiPart {
    pub text: String,
    pub display: String,
    pub byte_start: usize,
    pub byte_end: usize,
    pub utf16_start: usize,
    pub utf16_end: usize,
    pub level: u8,
    pub direction: TextDirection,
    pub script: Script,
    pub mirrored: bool,
    pub visual_order: usize,
}

/// A contiguous run of graphemes sharing one BiDi level, script, and mirroring flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BidiRun {
    pub byte_start: usize,
    pub byte_end: usize,
    pub utf16_start: usize,
    pub utf16_end: usize,
    pub level: u8,
    pub direction: TextDirection,
    pub script: Script,
    pub mirrored: bool,
}

/// Reordered and script-itemized BiDi data for one wrapped line.
#[derive(Debug, Clone)]
pub struct BidiLine {
    pub text: String,
    pub display: String,
    pub parts: Vec<BidiPart>,
    pub runs: Vec<BidiRun>,
    pub direction: TextDirection,
    pub base_level: u8,
}

impl BidiLine {
    /// Returns the visual sort order of a UTF-16 span `[from, to)` within this line.
    pub fn visual_order(&self, utf16_from: usize, utf16_to: usize) -> usize {
        if self.parts.is_empty() {
            return 0;
        }
        let find = |off: usize| -> usize {
            let mut low = 0usize;
            let mut high = self.parts.len();
            while low < high {
                let mid = (low + high) / 2;
                if self.parts[mid].utf16_end <= off {
                    low = mid + 1;
                } else {
                    high = mid;
                }
            }
            self.parts
                .get(low.min(self.parts.len() - 1))
                .map_or(0, |p| p.visual_order)
        };
        let left = find(utf16_from);
        let right = find(utf16_from.max(utf16_to.saturating_sub(1)));
        left.min(right)
    }
}

fn is_l1_trailing_class(class: BidiClass) -> bool {
    matches!(
        class,
        BidiClass::S
            | BidiClass::WS
            | BidiClass::B
            | BidiClass::LRI
            | BidiClass::RLI
            | BidiClass::FSI
            | BidiClass::PDI
            | BidiClass::BN
            | BidiClass::RLE
            | BidiClass::LRE
            | BidiClass::RLO
            | BidiClass::LRO
            | BidiClass::PDF
    )
}

fn is_neutral_script(script: Script) -> bool {
    matches!(script, Script::Common | Script::Inherited | Script::Unknown)
}

/// Returns the Unicode Bidi_Mirrored counterpart for common mirrored brackets/delimiters,
/// matching UAX #9 L4 for RTL odd embedding levels.
pub fn bidi_mirrored_char(ch: char) -> Option<char> {
    match ch {
        '(' => Some(')'),
        ')' => Some('('),
        '<' => Some('>'),
        '>' => Some('<'),
        '[' => Some(']'),
        ']' => Some('['),
        '{' => Some('}'),
        '}' => Some('{'),
        '«' => Some('»'),
        '»' => Some('«'),
        '‹' => Some('›'),
        '›' => Some('‹'),
        '⁅' => Some('⁆'),
        '⁆' => Some('⁅'),
        '⁽' => Some('⁾'),
        '⁾' => Some('⁽'),
        '₍' => Some('₎'),
        '₎' => Some('₍'),
        '⟨' => Some('⟩'),
        '⟩' => Some('⟨'),
        '⟪' => Some('⟫'),
        '⟫' => Some('⟪'),
        '⦃' => Some('⦄'),
        '⦄' => Some('⦃'),
        '〈' => Some('〉'),
        '〉' => Some('〈'),
        '《' => Some('》'),
        '》' => Some('《'),
        '「' => Some('」'),
        '」' => Some('「'),
        '『' => Some('』'),
        '』' => Some('『'),
        '【' => Some('】'),
        '】' => Some('【'),
        '〔' => Some('〕'),
        '〕' => Some('〔'),
        '（' => Some('）'),
        '）' => Some('（'),
        '［' => Some('］'),
        '］' => Some('［'),
        '｛' => Some('｝'),
        '｝' => Some('｛'),
        '＜' => Some('＞'),
        '＞' => Some('＜'),
        _ => None,
    }
}

/// Applies UAX #9 L1/L2/L4 + script itemization to a slice `[byte_start, byte_end)` of `context`.
///
/// Mirrors `bidiTextLine` in `engine/textBidi.js`.
pub fn bidi_text_line(context: &BidiContext, byte_start: usize, byte_end: usize) -> BidiLine {
    let start = byte_start.min(context.text.len());
    let end = byte_end.min(context.text.len()).max(start);
    let line_text = &context.text[start..end];
    let base_level = context.base_level_at(start);
    let base_num = base_level.number();
    let direction = TextDirection::from_level(base_num);

    if line_text.is_empty() {
        return BidiLine {
            text: String::new(),
            display: String::new(),
            parts: Vec::new(),
            runs: Vec::new(),
            direction,
            base_level: base_num,
        };
    }

    // Collect characters on this line with their paragraph-resolved embedding levels.
    let mut char_entries: Vec<(usize, usize, char, u8)> = Vec::new();
    for (rel_byte, ch) in line_text.char_indices() {
        let abs_byte = start + rel_byte;
        let lvl = context
            .levels
            .get(abs_byte)
            .map_or(base_num, |l| l.number());
        char_entries.push((rel_byte, rel_byte + ch.len_utf8(), ch, lvl));
    }

    // UAX #9 L1: reset trailing whitespace/separators/isolates to base level.
    for entry in char_entries.iter_mut().rev() {
        if is_l1_trailing_class(bidi_class(entry.2)) {
            entry.3 = base_num;
        } else {
            break;
        }
    }

    // UAX #9 L2: compute visual reorder ranks by reversing contiguous sequences >= level.
    let n = char_entries.len();
    let mut visual_to_logical: Vec<usize> = (0..n).collect();
    let max_level = char_entries.iter().map(|e| e.3).max().unwrap_or(0);
    let min_odd_level = char_entries
        .iter()
        .map(|e| e.3)
        .filter(|&l| l & 1 == 1)
        .min()
        .unwrap_or(max_level + 1);

    if min_odd_level <= max_level {
        for lvl in (min_odd_level..=max_level).rev() {
            let mut i = 0usize;
            while i < n {
                if char_entries[visual_to_logical[i]].3 >= lvl {
                    let run_start = i;
                    while i < n && char_entries[visual_to_logical[i]].3 >= lvl {
                        i += 1;
                    }
                    visual_to_logical[run_start..i].reverse();
                } else {
                    i += 1;
                }
            }
        }
    }

    let mut logical_to_visual = vec![0usize; n];
    for (vis_idx, &log_idx) in visual_to_logical.iter().enumerate() {
        logical_to_visual[log_idx] = vis_idx;
    }

    // Group into extended grapheme clusters and apply L4 mirroring + script detection.
    let graphemes = grapheme_spans(line_text);
    let mut parts: Vec<BidiPart> = Vec::with_capacity(graphemes.len());
    let mut char_cursor = 0usize;

    for g in graphemes {
        while char_cursor < n && char_entries[char_cursor].0 < g.byte_start {
            char_cursor += 1;
        }
        let from = char_cursor;
        let mut to = from;
        while to < n && char_entries[to].0 < g.byte_end {
            to += 1;
        }
        let level = char_entries.get(from).map_or(base_num, |e| e.3);
        let dir = TextDirection::from_level(level);
        let mut display = String::with_capacity(g.text.len());
        let mut detected_script: Option<Script> = None;
        let mut visual_order = usize::MAX;

        for idx in from..to {
            let ch = char_entries[idx].2;
            let mapped = if level & 1 == 1 {
                bidi_mirrored_char(ch).unwrap_or(ch)
            } else {
                ch
            };
            display.push(mapped);
            if detected_script.is_none() {
                let s = ch.script();
                if !is_neutral_script(s) {
                    detected_script = Some(s);
                }
            }
            visual_order = visual_order.min(logical_to_visual[idx]);
        }

        if visual_order == usize::MAX {
            visual_order = 0;
        }

        let mirrored = display != g.text;
        parts.push(BidiPart {
            text: g.text,
            display,
            byte_start: g.byte_start,
            byte_end: g.byte_end,
            utf16_start: g.utf16_start,
            utf16_end: g.utf16_end,
            level,
            direction: dir,
            script: detected_script.unwrap_or(Script::Common),
            mirrored,
            visual_order,
        });
    }

    // Inherit surrounding script for neutral/Common graphemes within each level run.
    let mut first_part = 0usize;
    while first_part < parts.len() {
        let lvl = parts[first_part].level;
        let mut last_part = first_part + 1;
        while last_part < parts.len() && parts[last_part].level == lvl {
            last_part += 1;
        }
        let mut active_script = parts[first_part..last_part]
            .iter()
            .find(|p| !is_neutral_script(p.script))
            .map_or(Script::Common, |p| p.script);
        for part in &mut parts[first_part..last_part] {
            if !is_neutral_script(part.script) {
                active_script = part.script;
            } else {
                part.script = active_script;
            }
        }
        first_part = last_part;
    }

    // Coalesce adjacent graphemes with equal (level, script, mirrored).
    let mut runs: Vec<BidiRun> = Vec::new();
    for part in &parts {
        if let Some(prev) = runs.last_mut() {
            if prev.level == part.level
                && prev.script == part.script
                && prev.mirrored == part.mirrored
            {
                prev.byte_end = part.byte_end;
                prev.utf16_end = part.utf16_end;
                continue;
            }
        }
        runs.push(BidiRun {
            byte_start: part.byte_start,
            byte_end: part.byte_end,
            utf16_start: part.utf16_start,
            utf16_end: part.utf16_end,
            level: part.level,
            direction: part.direction,
            script: part.script,
            mirrored: part.mirrored,
        });
    }

    let display: String = parts.iter().map(|p| p.display.as_str()).collect();
    BidiLine {
        text: line_text.to_string(),
        display,
        parts,
        runs,
        direction,
        base_level: base_num,
    }
}

/// Effective style for a display span before itemization.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveSpanStyle {
    pub font: FontSpec,
    pub font_size: f64,
    pub letter_spacing: f64,
    pub kerning: bool,
    pub ligatures: bool,
    pub tabular_numbers: bool,
    pub fill: Option<String>,
    pub rotation: f64,
    pub baseline_shift: f64,
    pub scale_x: f64,
    pub scale_y: f64,
}

impl EffectiveSpanStyle {
    pub fn apply_overrides(&mut self, overrides: &TextStyleOverrides) {
        let mut changed_face = false;
        if let Some(ref family) = overrides.font_family {
            self.font.family = family.clone();
            changed_face = true;
        }
        if let Some(weight) = overrides.font_weight {
            self.font.weight = weight;
            if self.font.axes.contains_key("wght") {
                self.font.axes.insert("wght".to_string(), weight);
            }
            changed_face = true;
        }
        if let Some(style) = overrides.font_style {
            self.font.style = style;
            changed_face = true;
        }
        if let Some(ref source) = overrides.font_source {
            self.font.source = Some(source.clone());
        } else if changed_face {
            self.font.source = None;
        }
        if let Some(size) = overrides.font_size {
            self.font_size = size;
        }
        if let Some(spacing) = overrides.letter_spacing {
            self.letter_spacing = spacing;
        }
        if let Some(ref fill) = overrides.fill {
            self.fill = Some(fill.clone());
        }
        if let Some(rot) = overrides.rotation {
            self.rotation = rot;
        }
        if let Some(shift) = overrides.baseline_shift {
            self.baseline_shift = shift;
        }
        if let Some(sx) = overrides.scale_x {
            self.scale_x = sx;
        }
        if let Some(sy) = overrides.scale_y {
            self.scale_y = sy;
        }
    }
}

/// Style span over `[utf16_start, utf16_end)` in the display text.
#[derive(Debug, Clone)]
pub struct DisplayStyleRun {
    pub utf16_start: usize,
    pub utf16_end: usize,
    pub style: EffectiveSpanStyle,
}

/// An itemized run ready for `rustybuzz` shaping: single face, single BiDi level, single script, single style.
#[derive(Clone)]
pub struct ItemizedRun {
    pub text: String,
    pub utf16_start: usize,
    pub utf16_end: usize,
    pub direction: TextDirection,
    pub base_direction: TextDirection,
    pub level: u8,
    pub script: Script,
    pub mirrored: bool,
    pub visual_order: usize,
    pub face: ResolvedFace,
    pub style: EffectiveSpanStyle,
}

/// Splits `line_text` (starting at `line_utf16_start` / `line_byte_start` in `bidi`) into
/// single-face, single-script, single-direction, single-style runs (`textItemization.js`).
pub fn itemize_text(
    line_text: &str,
    line_byte_start: usize,
    line_utf16_start: usize,
    base_style: &EffectiveSpanStyle,
    style_runs: &[DisplayStyleRun],
    fonts: &FontRegistry,
    bidi: &BidiContext,
) -> Result<Vec<ItemizedRun>, TextError> {
    let line = bidi_text_line(bidi, line_byte_start, line_byte_start + line_text.len());
    let line_u16_len = utf16_len(line_text);
    let line_u16_end = line_utf16_start + line_u16_len;

    let fallback_style_runs;
    let spans: &[DisplayStyleRun] = if style_runs.is_empty() {
        fallback_style_runs = [DisplayStyleRun {
            utf16_start: line_utf16_start,
            utf16_end: line_u16_end,
            style: base_style.clone(),
        }];
        &fallback_style_runs
    } else {
        style_runs
    };

    let mut result: Vec<ItemizedRun> = Vec::new();
    for span in spans {
        let from = span.utf16_start.max(line_utf16_start);
        let to = span.utf16_end.min(line_u16_end);
        if to <= from {
            continue;
        }
        let rel_u16_from = from - line_utf16_start;
        let rel_u16_to = to - line_utf16_start;
        let rel_b_from = utf16_to_utf8_offset_lossy(&line.display, rel_u16_from);
        let rel_b_to = utf16_to_utf8_offset_lossy(&line.display, rel_u16_to);
        let slice = &line.display[rel_b_from..rel_b_to];

        let face_runs = fonts.text_runs(slice, &span.style.font)?;
        for face_run in face_runs {
            let face_u16_start = rel_u16_from + face_run.utf16_start;
            let face_u16_end = face_u16_start + utf16_len(&face_run.text);

            // Binary search first BiDi run overlapping face_u16_start.
            let mut low = 0usize;
            let mut high = line.runs.len();
            while low < high {
                let mid = (low + high) / 2;
                if line.runs[mid].utf16_end <= face_u16_start {
                    low = mid + 1;
                } else {
                    high = mid;
                }
            }

            let mut idx = low;
            while idx < line.runs.len() && line.runs[idx].utf16_start < face_u16_end {
                let dir_run = &line.runs[idx];
                let begin = face_u16_start.max(dir_run.utf16_start);
                let end = face_u16_end.min(dir_run.utf16_end);
                if end > begin {
                    let b_start = utf16_to_utf8_offset_lossy(&line.display, begin);
                    let b_end = utf16_to_utf8_offset_lossy(&line.display, end);
                    result.push(ItemizedRun {
                        text: line.display[b_start..b_end].to_string(),
                        utf16_start: begin,
                        utf16_end: end,
                        direction: dir_run.direction,
                        base_direction: line.direction,
                        level: dir_run.level,
                        script: dir_run.script,
                        mirrored: dir_run.mirrored,
                        visual_order: line.visual_order(begin, end),
                        face: face_run.face.clone(),
                        style: span.style.clone(),
                    });
                }
                idx += 1;
            }
        }
    }

    if result.is_empty() {
        let face = fonts.rendering_face(&base_style.font)?;
        result.push(ItemizedRun {
            text: line_text.to_string(),
            utf16_start: 0,
            utf16_end: line_u16_len,
            direction: line.direction,
            base_direction: line.direction,
            level: line.base_level,
            script: Script::Common,
            mirrored: false,
            visual_order: 0,
            face,
            style: base_style.clone(),
        });
    }

    Ok(result)
}
