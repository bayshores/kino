//! UTF-16 <-> UTF-8 offset bridge, grapheme segmentation, NFC normalization,
//! source mapping, and text style ranges.
//!
//! Saved kino documents store `textStyleRanges` `start`/`end` as UTF-16 code-unit
//! indices aligned to extended grapheme cluster boundaries (matching JS strings).
//! Ported 1:1 from `engine/textSource.js` and `engine/textStyleRanges.js`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

use crate::metrics::LETTER_SPACING_LIMIT;
use crate::{TextCase, TextError, TextStyleOverrides, TextStyleRange};

/// Maximum number of saved style ranges on a text layer.
pub const MAX_TEXT_STYLE_RANGES: usize = 2_048;

/// Maximum number of batch style patches in one edit.
pub const MAX_TEXT_STYLE_PATCHES: usize = 4_097;

/// A grapheme cluster span with both UTF-8 byte offsets and UTF-16 code-unit offsets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphemeSpan {
    pub text: String,
    /// UTF-8 byte start offset in the source string.
    pub byte_start: usize,
    /// UTF-8 byte end offset in the source string.
    pub byte_end: usize,
    /// UTF-16 code-unit start offset (matching JS `String` indices).
    pub utf16_start: usize,
    /// UTF-16 code-unit end offset (matching JS `String` indices).
    pub utf16_end: usize,
}

/// Returns the UTF-16 code-unit length of `text` (matching JS `text.length`).
#[inline]
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Returns the NFC-normalized copy of `text`.
#[inline]
pub fn nfc_normalize(text: &str) -> String {
    text.nfc().collect()
}

/// Converts a UTF-8 byte offset (clamped to a valid char boundary) into its
/// UTF-16 code-unit offset. Never panics.
pub fn utf8_to_utf16_offset(text: &str, byte_offset: usize) -> usize {
    let clamped = byte_offset.min(text.len());
    let mut boundary = clamped;
    while boundary > 0 && !text.is_char_boundary(boundary) {
        boundary -= 1;
    }
    text[..boundary].encode_utf16().count()
}

/// Converts a UTF-16 code-unit offset to the exact UTF-8 byte offset.
///
/// Returns `None` if `utf16_offset` exceeds `utf16_len(text)` or falls inside a
/// surrogate pair (the second code unit of a 4-byte UTF-8 scalar). Never panics.
pub fn utf16_to_utf8_offset(text: &str, utf16_offset: usize) -> Option<usize> {
    if utf16_offset == 0 {
        return Some(0);
    }
    let mut u16_pos = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if u16_pos == utf16_offset {
            return Some(byte_idx);
        }
        let width = ch.len_utf16();
        if u16_pos + width > utf16_offset {
            // Offset lands in the middle of a surrogate pair.
            return None;
        }
        u16_pos += width;
    }
    if u16_pos == utf16_offset {
        Some(text.len())
    } else {
        None
    }
}

/// Converts a UTF-16 code-unit offset to a UTF-8 byte offset, clamping out-of-range
/// offsets to `text.len()` and snapping mid-surrogate offsets back to the start of
/// the scalar. Never panics.
pub fn utf16_to_utf8_offset_lossy(text: &str, utf16_offset: usize) -> usize {
    if utf16_offset == 0 {
        return 0;
    }
    let mut u16_pos = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if u16_pos == utf16_offset || u16_pos + width > utf16_offset {
            return byte_idx;
        }
        u16_pos += width;
    }
    text.len()
}

/// Converts a UTF-16 `[start, end)` range to a UTF-8 byte range `start_byte..end_byte`.
///
/// Returns an error if `start > end`, out of bounds, or either offset splits a surrogate pair.
/// Never panics.
pub fn utf16_to_utf8_range(
    text: &str,
    utf16_start: usize,
    utf16_end: usize,
) -> Result<std::ops::Range<usize>, TextError> {
    if utf16_end < utf16_start {
        return Err(TextError::InvalidRange(format!(
            "end ({utf16_end}) must be greater than or equal to start ({utf16_start})"
        )));
    }
    let start_byte = utf16_to_utf8_offset(text, utf16_start).ok_or_else(|| {
        TextError::InvalidRange(format!(
            "UTF-16 start offset {utf16_start} is out of bounds or splits a surrogate pair"
        ))
    })?;
    let end_byte = utf16_to_utf8_offset(text, utf16_end).ok_or_else(|| {
        TextError::InvalidRange(format!(
            "UTF-16 end offset {utf16_end} is out of bounds or splits a surrogate pair"
        ))
    })?;
    Ok(start_byte..end_byte)
}

/// Segments `text` into extended grapheme clusters with both UTF-8 and UTF-16 spans.
pub fn grapheme_spans(text: &str) -> Vec<GraphemeSpan> {
    let mut out = Vec::new();
    let mut u16_cursor = 0usize;
    for (byte_start, grapheme) in text.grapheme_indices(true) {
        let byte_end = byte_start + grapheme.len();
        let u16_width = utf16_len(grapheme);
        let utf16_start = u16_cursor;
        u16_cursor += u16_width;
        out.push(GraphemeSpan {
            text: grapheme.to_string(),
            byte_start,
            byte_end,
            utf16_start,
            utf16_end: u16_cursor,
        });
    }
    out
}

/// Returns all valid UTF-16 grapheme cluster boundary offsets, including `0` and `utf16_len(text)`.
pub fn grapheme_boundaries_utf16(text: &str) -> Vec<usize> {
    let mut boundaries = Vec::new();
    boundaries.push(0);
    let mut u16_cursor = 0usize;
    for grapheme in text.graphemes(true) {
        u16_cursor += utf16_len(grapheme);
        boundaries.push(u16_cursor);
    }
    boundaries
}

/// Snaps a UTF-16 offset to the nearest extended grapheme boundary.
///
/// If `snap_forward` is false, snaps to the boundary at or before `utf16_offset`.
/// If `snap_forward` is true, snaps to the boundary at or after `utf16_offset`.
/// Never panics.
pub fn snap_to_grapheme_boundary_utf16(
    text: &str,
    utf16_offset: usize,
    snap_forward: bool,
) -> usize {
    let boundaries = grapheme_boundaries_utf16(text);
    let max_len = *boundaries.last().unwrap_or(&0);
    if utf16_offset >= max_len {
        return max_len;
    }
    match boundaries.binary_search(&utf16_offset) {
        Ok(idx) => boundaries[idx],
        Err(insert_idx) => {
            if snap_forward {
                boundaries[insert_idx]
            } else {
                boundaries[insert_idx.saturating_sub(1)]
            }
        }
    }
}

/// Verifies that every UTF-16 offset in `offsets` lands on a grapheme cluster boundary of `text`.
pub fn assert_grapheme_boundaries_utf16(text: &str, offsets: &[usize]) -> Result<(), TextError> {
    if offsets.is_empty() {
        return Ok(());
    }
    let targets: Vec<usize> = offsets
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut target_idx = 0usize;

    while target_idx < targets.len() && targets[target_idx] == 0 {
        target_idx += 1;
    }

    let mut u16_cursor = 0usize;
    for grapheme in text.graphemes(true) {
        let end = u16_cursor + utf16_len(grapheme);
        if target_idx < targets.len() && targets[target_idx] < end {
            return Err(TextError::InvalidRange(format!(
                "range offset {} falls inside a grapheme",
                targets[target_idx]
            )));
        }
        while target_idx < targets.len() && targets[target_idx] == end {
            target_idx += 1;
        }
        u16_cursor = end;
    }

    if target_idx < targets.len() {
        return Err(TextError::InvalidRange(format!(
            "range offset {} is outside text bounds (len {})",
            targets[target_idx], u16_cursor
        )));
    }
    Ok(())
}

/// Normalizes line endings (`\r\n`, `\r`, `\u{0085}`, `\u{2028}`, `\u{2029}` -> `\n`)
/// and applies `text_case`, matching `textSource.js` `displayText()`.
pub fn display_text(raw: &str, text_case: TextCase) -> String {
    let mut normalized = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                normalized.push('\n');
            }
            '\u{0085}' | '\u{2028}' | '\u{2029}' => normalized.push('\n'),
            _ => normalized.push(ch),
        }
    }
    match text_case {
        TextCase::None => normalized,
        TextCase::Upper => normalized.to_uppercase(),
        TextCase::Lower => normalized.to_lowercase(),
        TextCase::Capitalize => capitalize_words(&normalized),
    }
}

fn capitalize_words(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at_word_start = true;
    for ch in text.chars() {
        if ch.is_whitespace() {
            out.push(ch);
            at_word_start = true;
        } else if at_word_start {
            for upper in ch.to_uppercase() {
                out.push(upper);
            }
            at_word_start = false;
        } else {
            out.push(ch);
        }
    }
    out
}

/// Source-to-display offset mapping for a text string, mirroring `textSource.js` `textSourceMap`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSourceMap {
    pub raw_text: String,
    pub display_text: String,
    /// Raw UTF-16 grapheme boundaries (len = clusters + 1).
    pub raw_boundaries_utf16: Vec<usize>,
    /// Display (NFC + cased) UTF-16 offsets corresponding to each raw boundary.
    pub display_offsets_utf16: Vec<usize>,
}

impl TextSourceMap {
    /// Builds the source-to-display UTF-16 boundary map.
    pub fn build(raw: &str, text_case: TextCase) -> Result<Self, TextError> {
        let display = nfc_normalize(&display_text(raw, text_case));
        let raw_graphemes = grapheme_spans(raw);
        let mut raw_boundaries_utf16 = Vec::with_capacity(raw_graphemes.len() + 1);
        let mut display_offsets_utf16 = Vec::with_capacity(raw_graphemes.len() + 1);
        raw_boundaries_utf16.push(0);
        display_offsets_utf16.push(0);

        let mut display_cursor = 0usize;
        for g in &raw_graphemes {
            let piece = nfc_normalize(&display_text(&g.text, text_case));
            display_cursor += utf16_len(&piece);
            raw_boundaries_utf16.push(g.utf16_end);
            display_offsets_utf16.push(display_cursor);
        }

        // For capitalize mode, per-grapheme casing can differ from whole-string casing
        // only in word-initial letters; handle that gracefully while still verifying length.
        let expected_len = utf16_len(&display);
        if display_cursor != expected_len && text_case == TextCase::Capitalize {
            // Recompute lengths directly from cased whole text per raw grapheme when capitalize
            // changes length (e.g. sharp-s at start of word).
            display_offsets_utf16.clear();
            display_offsets_utf16.push(0);
            let mut running = 0usize;
            let mut at_word_start = true;
            for g in &raw_graphemes {
                let norm_raw = display_text(&g.text, TextCase::None);
                let cased = if norm_raw.chars().all(|c| c.is_whitespace()) {
                    at_word_start = true;
                    norm_raw
                } else if at_word_start {
                    at_word_start = false;
                    capitalize_words(&norm_raw)
                } else {
                    norm_raw
                };
                running += utf16_len(&nfc_normalize(&cased));
                display_offsets_utf16.push(running);
            }
            display_cursor = running;
        }

        if display_cursor != expected_len {
            return Err(TextError::InvalidRange(
                "text case conversion could not preserve source ranges".to_string(),
            ));
        }

        Ok(Self {
            raw_text: raw.to_string(),
            display_text: display,
            raw_boundaries_utf16,
            display_offsets_utf16,
        })
    }

    /// Maps a raw UTF-16 boundary offset to its display UTF-16 offset.
    pub fn map_raw_to_display_utf16(&self, raw_utf16: usize) -> Option<usize> {
        self.raw_boundaries_utf16
            .binary_search(&raw_utf16)
            .ok()
            .map(|idx| self.display_offsets_utf16[idx])
    }
}

/// Validates a single `TextStyleOverrides` struct against kino's exact field limits.
pub fn validate_style_overrides(style: &TextStyleOverrides) -> Result<(), TextError> {
    if let Some(ref family) = style.font_family {
        if family.is_empty() || family.len() > 256 {
            return Err(TextError::InvalidRange(
                "fontFamily must be 1 to 256 bytes".to_string(),
            ));
        }
    }
    if let Some(weight) = style.font_weight {
        if !weight.is_finite() || !(1.0..=1_000.0).contains(&weight) {
            return Err(TextError::InvalidRange(
                "fontWeight must be from 1 to 1000".to_string(),
            ));
        }
    }
    if let Some(size) = style.font_size {
        if !size.is_finite() || !(0.1..=10_000.0).contains(&size) {
            return Err(TextError::InvalidRange(
                "fontSize must be from 0.1 to 10000".to_string(),
            ));
        }
    }
    if let Some(spacing) = style.letter_spacing {
        if !spacing.is_finite() || !(-LETTER_SPACING_LIMIT..=LETTER_SPACING_LIMIT).contains(&spacing)
        {
            return Err(TextError::InvalidRange(format!(
                "letterSpacing must be from -{} to {}",
                LETTER_SPACING_LIMIT, LETTER_SPACING_LIMIT
            )));
        }
    }
    if let Some(rot) = style.rotation {
        if !rot.is_finite() || !(-360.0..=360.0).contains(&rot) {
            return Err(TextError::InvalidRange(
                "rotation must be from -360 to 360".to_string(),
            ));
        }
    }
    if let Some(shift) = style.baseline_shift {
        if !shift.is_finite() || !(-200.0..=200.0).contains(&shift) {
            return Err(TextError::InvalidRange(
                "baselineShift must be from -200 to 200".to_string(),
            ));
        }
    }
    if let Some(sx) = style.scale_x {
        if !sx.is_finite() || !(-10.0..=10.0).contains(&sx) || sx == 0.0 {
            return Err(TextError::InvalidRange(
                "scaleX must be from -10 to 10 and cannot be 0".to_string(),
            ));
        }
    }
    if let Some(sy) = style.scale_y {
        if !sy.is_finite() || !(-10.0..=10.0).contains(&sy) || sy == 0.0 {
            return Err(TextError::InvalidRange(
                "scaleY must be from -10 to 10 and cannot be 0".to_string(),
            ));
        }
    }
    Ok(())
}

/// Merges adjacent ranges with identical styles and drops empty-length or empty-style ranges.
pub fn merge_adjacent_ranges(ranges: Vec<TextStyleRange>) -> Result<Vec<TextStyleRange>, TextError> {
    let mut merged: Vec<TextStyleRange> = Vec::new();
    for range in ranges {
        if range.start == range.end || range.style.is_empty() {
            continue;
        }
        if let Some(prev) = merged.last_mut() {
            if prev.end == range.start && prev.style == range.style {
                prev.end = range.end;
                continue;
            }
        }
        merged.push(range);
    }
    if merged.len() > MAX_TEXT_STYLE_RANGES {
        return Err(TextError::InvalidRange(format!(
            "textStyleRanges cannot contain more than {MAX_TEXT_STYLE_RANGES} ranges"
        )));
    }
    Ok(merged)
}

/// Validates and canonicalizes raw UTF-16 grapheme style ranges, mirroring `normalizeTextStyleRanges`.
pub fn normalize_text_style_ranges(
    text: &str,
    ranges: &[TextStyleRange],
) -> Result<Vec<TextStyleRange>, TextError> {
    if ranges.len() > MAX_TEXT_STYLE_RANGES {
        return Err(TextError::InvalidRange(format!(
            "textStyleRanges cannot contain more than {MAX_TEXT_STYLE_RANGES} ranges"
        )));
    }
    let limit = utf16_len(text);
    let mut prev_start: Option<usize> = None;
    let mut prev_end: Option<usize> = None;
    let mut offsets = Vec::with_capacity(ranges.len() * 2);

    for (idx, r) in ranges.iter().enumerate() {
        if r.start > limit {
            return Err(TextError::InvalidRange(format!(
                "textStyleRanges[{idx}].start ({}) exceeds text UTF-16 length ({limit})",
                r.start
            )));
        }
        if r.end > limit {
            return Err(TextError::InvalidRange(format!(
                "textStyleRanges[{idx}].end ({}) exceeds text UTF-16 length ({limit})",
                r.end
            )));
        }
        if r.end < r.start {
            return Err(TextError::InvalidRange(format!(
                "textStyleRanges[{idx}]: end must be >= start"
            )));
        }
        if let Some(ps) = prev_start {
            if r.start < ps {
                return Err(TextError::InvalidRange(
                    "textStyleRanges must be sorted by start offset".to_string(),
                ));
            }
        }
        if let Some(pe) = prev_end {
            if r.start < pe {
                return Err(TextError::InvalidRange(
                    "textStyleRanges cannot overlap".to_string(),
                ));
            }
        }
        validate_style_overrides(&r.style)?;
        offsets.push(r.start);
        offsets.push(r.end);
        prev_start = Some(r.start);
        prev_end = Some(r.end);
    }

    assert_grapheme_boundaries_utf16(text, &offsets)?;
    merge_adjacent_ranges(ranges.to_vec())
}

/// A contiguous segment produced by `slice_text_style_ranges`, covering `[start, end)` in UTF-16 units.
#[derive(Debug, Clone, PartialEq)]
pub struct TextStyleSegment {
    pub start: usize,
    pub end: usize,
    pub overrides: TextStyleOverrides,
}

/// Slices `ranges` over `[start, end)` in UTF-16 code units, filling gaps with empty overrides.
///
/// Mirrors `textStyleSegments` in `textStyleRanges.js`.
pub fn slice_text_style_ranges(
    text: &str,
    ranges: &[TextStyleRange],
    start: usize,
    end: usize,
    preserve_boundaries: bool,
) -> Result<Vec<TextStyleSegment>, TextError> {
    let limit = utf16_len(text);
    if start > limit || end > limit || end < start {
        return Err(TextError::InvalidRange(format!(
            "invalid slice [{start}, {end}) for UTF-16 length {limit}"
        )));
    }
    assert_grapheme_boundaries_utf16(text, &[start, end])?;
    if start == end {
        return Ok(Vec::new());
    }

    let mut boundaries = vec![start, end];
    for r in ranges {
        if r.end <= start || r.start >= end {
            continue;
        }
        boundaries.push(r.start.max(start));
        boundaries.push(r.end.min(end));
    }
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut segments: Vec<TextStyleSegment> = Vec::new();
    let mut range_idx = 0usize;
    for pair in boundaries.windows(2) {
        let seg_start = pair[0];
        let seg_end = pair[1];
        if seg_start == seg_end {
            continue;
        }
        while range_idx < ranges.len() && ranges[range_idx].end <= seg_start {
            range_idx += 1;
        }
        let active = ranges
            .get(range_idx)
            .filter(|r| r.start <= seg_start && r.end >= seg_end)
            .map(|r| r.style.clone())
            .unwrap_or_default();

        if !preserve_boundaries {
            if let Some(prev) = segments.last_mut() {
                if prev.end == seg_start && prev.overrides == active {
                    prev.end = seg_end;
                    continue;
                }
            }
        }
        segments.push(TextStyleSegment {
            start: seg_start,
            end: seg_end,
            overrides: active,
        });
    }
    Ok(segments)
}

/// Applies a style patch to `[start, end)` (UTF-16) on top of `existing` ranges,
/// splitting overlapping ranges and merging adjacent identical ranges.
///
/// Mirrors `withTextStyleRange` in `textStyleRanges.js`.
pub fn apply_text_style_range(
    text: &str,
    existing: &[TextStyleRange],
    start: usize,
    end: usize,
    patch: &TextStyleOverrides,
) -> Result<Vec<TextStyleRange>, TextError> {
    let limit = utf16_len(text);
    if start > limit || end > limit || end < start {
        return Err(TextError::InvalidRange(format!(
            "invalid patch range [{start}, {end}) for UTF-16 length {limit}"
        )));
    }
    assert_grapheme_boundaries_utf16(text, &[start, end])?;
    validate_style_overrides(patch)?;

    let ranges = normalize_text_style_ranges(text, existing)?;
    if start == end || patch.is_empty() {
        return Ok(ranges);
    }

    let changes_font_face = patch.font_family.is_some()
        || patch.font_weight.is_some()
        || patch.font_style.is_some();
    let supplies_font_source = patch.font_source.is_some();

    let mut output: Vec<TextStyleRange> = Vec::new();
    let mut cuts = vec![start, end];
    for r in &ranges {
        if r.end <= start || r.start >= end {
            output.push(r.clone());
            continue;
        }
        if r.start < start {
            output.push(TextStyleRange {
                start: r.start,
                end: start,
                style: r.style.clone(),
            });
        }
        if r.end > end {
            output.push(TextStyleRange {
                start: end,
                end: r.end,
                style: r.style.clone(),
            });
        }
        cuts.push(r.start.max(start));
        cuts.push(r.end.min(end));
    }
    cuts.sort_unstable();
    cuts.dedup();

    let mut range_idx = 0usize;
    for pair in cuts.windows(2) {
        let seg_start = pair[0];
        let seg_end = pair[1];
        if seg_start == seg_end {
            continue;
        }
        while range_idx < ranges.len() && ranges[range_idx].end <= seg_start {
            range_idx += 1;
        }
        let mut style = ranges
            .get(range_idx)
            .filter(|r| r.start <= seg_start && r.end >= seg_end)
            .map(|r| r.style.clone())
            .unwrap_or_default();
        if changes_font_face && !supplies_font_source {
            style.font_source = None;
        }
        style.merge_from(patch);
        if !style.is_empty() {
            output.push(TextStyleRange {
                start: seg_start,
                end: seg_end,
                style,
            });
        }
    }

    output.sort_by_key(|r| r.start);
    merge_adjacent_ranges(output)
}

/// Preserves formatted graphemes around a minimal text edit; inserted text inherits
/// the before-caret style. Mirrors `withEditedText` in `textStyleRanges.js`.
pub fn remap_ranges_for_edited_text(
    old_text: &str,
    next_text: &str,
    existing: &[TextStyleRange],
) -> Result<Vec<TextStyleRange>, TextError> {
    if old_text == next_text {
        return normalize_text_style_ranges(old_text, existing);
    }
    let ranges = normalize_text_style_ranges(old_text, existing)?;
    if ranges.is_empty() {
        return Ok(Vec::new());
    }

    let old_u16: Vec<u16> = old_text.encode_utf16().collect();
    let next_u16: Vec<u16> = next_text.encode_utf16().collect();

    let mut prefix_len = 0usize;
    let min_len = old_u16.len().min(next_u16.len());
    while prefix_len < min_len && old_u16[prefix_len] == next_u16[prefix_len] {
        prefix_len += 1;
    }

    let mut old_suffix_raw = old_u16.len();
    let mut new_suffix_raw = next_u16.len();
    while old_suffix_raw > prefix_len
        && new_suffix_raw > prefix_len
        && old_u16[old_suffix_raw - 1] == next_u16[new_suffix_raw - 1]
    {
        old_suffix_raw -= 1;
        new_suffix_raw -= 1;
    }

    let old_bounds = grapheme_boundaries_utf16(old_text);
    let new_bounds = grapheme_boundaries_utf16(next_text);

    // Greatest common grapheme boundary <= prefix_len.
    let mut prefix = 0usize;
    {
        let (mut li, mut ri) = (0usize, 0usize);
        while li < old_bounds.len()
            && ri < new_bounds.len()
            && old_bounds[li] <= prefix_len
            && new_bounds[ri] <= prefix_len
        {
            if old_bounds[li] == new_bounds[ri] {
                prefix = old_bounds[li];
                li += 1;
                ri += 1;
            } else if old_bounds[li] < new_bounds[ri] {
                li += 1;
            } else {
                ri += 1;
            }
        }
    }

    let delta = next_u16.len() as isize - old_u16.len() as isize;
    let (old_suffix, new_suffix) = {
        let mut oi = 0usize;
        let mut ni = 0usize;
        while oi < old_bounds.len() && old_bounds[oi] < old_suffix_raw {
            oi += 1;
        }
        while ni < new_bounds.len() && new_bounds[ni] < new_suffix_raw {
            ni += 1;
        }
        let mut found = (old_u16.len(), next_u16.len());
        while oi < old_bounds.len() && ni < new_bounds.len() {
            let mapped = old_bounds[oi] as isize + delta;
            let new_off = new_bounds[ni] as isize;
            if mapped == new_off {
                found = (old_bounds[oi], new_bounds[ni]);
                break;
            } else if mapped < new_off {
                oi += 1;
            } else {
                ni += 1;
            }
        }
        found
    };

    let inherited_style = if !old_u16.is_empty() {
        let caret_sample = if prefix_len == 0 { 0 } else { prefix_len - 1 };
        range_style_at(&ranges, caret_sample).cloned().unwrap_or_default()
    } else {
        TextStyleOverrides::default()
    };

    let old_graphemes = grapheme_spans(old_text);
    let new_graphemes = grapheme_spans(next_text);
    let mut output: Vec<TextStyleRange> = Vec::new();

    // 1. Original prefix
    let mut r_idx = 0usize;
    for g in &old_graphemes {
        if g.utf16_end > prefix {
            break;
        }
        while r_idx < ranges.len() && ranges[r_idx].end <= g.utf16_start {
            r_idx += 1;
        }
        if let Some(r) = ranges
            .get(r_idx)
            .filter(|r| r.start <= g.utf16_start && r.end >= g.utf16_end)
        {
            append_styled_span(&mut output, g.utf16_start, g.utf16_end, &r.style);
        }
    }

    // 2. Inherited middle
    if !inherited_style.is_empty() {
        for g in &new_graphemes {
            if g.utf16_start < prefix {
                continue;
            }
            if g.utf16_end > new_suffix {
                break;
            }
            append_styled_span(&mut output, g.utf16_start, g.utf16_end, &inherited_style);
        }
    }

    // 3. Original suffix
    let mut old_g_idx = 0usize;
    while old_g_idx < old_graphemes.len() && old_graphemes[old_g_idx].utf16_start < old_suffix {
        old_g_idx += 1;
    }
    let mut s_r_idx = 0usize;
    while s_r_idx < ranges.len() && ranges[s_r_idx].end <= old_suffix {
        s_r_idx += 1;
    }
    for g in &new_graphemes {
        if g.utf16_start < new_suffix {
            continue;
        }
        let Some(old_g) = old_graphemes.get(old_g_idx) else {
            return Err(TextError::InvalidRange(
                "the edited text could not preserve grapheme mapping".to_string(),
            ));
        };
        if old_g.utf16_start as isize + delta != g.utf16_start as isize
            || old_g.utf16_end as isize + delta != g.utf16_end as isize
        {
            return Err(TextError::InvalidRange(
                "the edited text could not preserve grapheme mapping".to_string(),
            ));
        }
        while s_r_idx < ranges.len() && ranges[s_r_idx].end <= old_g.utf16_start {
            s_r_idx += 1;
        }
        if let Some(r) = ranges
            .get(s_r_idx)
            .filter(|r| r.start <= old_g.utf16_start && r.end >= old_g.utf16_end)
        {
            append_styled_span(&mut output, g.utf16_start, g.utf16_end, &r.style);
        }
        old_g_idx += 1;
    }

    normalize_text_style_ranges(next_text, &output)
}

fn range_style_at(ranges: &[TextStyleRange], offset: usize) -> Option<&TextStyleOverrides> {
    let mut low = 0usize;
    let mut high = ranges.len();
    while low < high {
        let mid = (low + high) / 2;
        if ranges[mid].end <= offset {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    ranges
        .get(low)
        .filter(|r| r.start <= offset && offset < r.end)
        .map(|r| &r.style)
}

fn append_styled_span(
    output: &mut Vec<TextStyleRange>,
    start: usize,
    end: usize,
    style: &TextStyleOverrides,
) {
    if style.is_empty() || start == end {
        return;
    }
    if let Some(prev) = output.last_mut() {
        if prev.end == start && prev.style == *style {
            prev.end = end;
            return;
        }
    }
    output.push(TextStyleRange {
        start,
        end,
        style: style.clone(),
    });
}
