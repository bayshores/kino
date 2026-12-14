//! Captions, subtitles, looks, paging, placeholders, and lyrics.
//!
//! Ported 1:1 from `engine/subtitles.js`, `engine/captionPaging.js`,
//! `engine/captionLooks.js`, `engine/captionLayers.js`,
//! `engine/placeholderText.js`, and `engine/lyrics.js`.

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_anim::{
    file_seconds_played, is_reversed, media_playback_range, media_scene_time, media_sound_time,
    preset_animation, visible_by_operations,
};
use kino_geom::paint::contrast_ratio;
use kino_schema::limits::MAX_CUES;
use kino_schema::{
    create_layer, Animation, Cue, CueKind, Document, EasingSpec, Layer, LayerRole, LayerType,
    Paint, Scene, Shadow, TextAlign, TextCase, TextResize, TextUnit, TextUnitOrder,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::common::{
    cue_slug, layer_enabled, make_cue, make_timed_animation, make_visibility_anim, new_id, round1,
    round3, safe_rect, set_anim_start, type_limits_headline, with_cues, RemoveCuesFilter,
};
use crate::speech::{
    caption_words_from_speech, check_speech_layer, check_transcript, speech_words, CaptionWord,
    Transcript, TranscriptWord,
};
use crate::AudioPlanError;

// ---------------------------------------------------------------- Text measurement interface

/// Text layout measurement result needed by caption wrapping, phrase layout, and lyric fitting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextMetrics {
    pub width: f64,
    pub height: f64,
    pub natural_height: f64,
    pub line_count: usize,
}

/// Optional text layout hook so callers (`kino-ops`) can supply real `kino-text` metrics
/// while `kino-audio-plan` works standalone via `DefaultTextMeasurer`.
pub trait TextMeasurer {
    fn measure(&self, layer: &Layer) -> TextMetrics;
}

/// Built-in font metric estimator used when no external `TextMeasurer` is supplied.
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultTextMeasurer;

impl DefaultTextMeasurer {
    fn estimate_line_width(text: &str, font_size: f64, upper: bool, letter_spacing: f64) -> f64 {
        let mut width = 0.0_f64;
        let mut count = 0usize;
        for ch in text.chars() {
            let c = if upper {
                ch.to_ascii_uppercase()
            } else {
                ch
            };
            let factor = if c.is_whitespace() {
                0.28
            } else if matches!(c, 'i' | 'l' | 'I' | '1' | '.' | ',' | ':' | ';' | '!' | '\'' | '|')
            {
                0.30
            } else if matches!(c, 'f' | 'j' | 'r' | 't' | '(' | ')' | '[' | ']' | '-') {
                0.38
            } else if matches!(c, 'm' | 'w' | 'M' | 'W') {
                0.85
            } else if c.is_ascii_uppercase() {
                0.68
            } else if !c.is_ascii() && (c as u32) >= 0x2E80 {
                1.0
            } else {
                0.56
            };
            width += font_size * factor;
            count += 1;
        }
        if count > 1 && letter_spacing.is_finite() {
            width += letter_spacing * (count - 1) as f64;
        }
        width.max(0.0)
    }
}

impl TextMeasurer for DefaultTextMeasurer {
    fn measure(&self, layer: &Layer) -> TextMetrics {
        let font_size = if layer.font_size > 0.0 {
            layer.font_size
        } else {
            24.0
        };
        let line_height = if layer.line_height > 0.0 {
            layer.line_height
        } else {
            1.2
        };
        let upper = layer.text_case == TextCase::Upper;
        let spacing = layer.letter_spacing;
        let line_px = font_size * line_height;

        if layer.text_resize == TextResize::WidthHeight {
            let raw_lines: Vec<&str> = layer.text.split('\n').collect();
            let mut max_w = 0.0_f64;
            for l in &raw_lines {
                max_w = max_w.max(Self::estimate_line_width(l, font_size, upper, spacing));
            }
            let count = raw_lines.len().max(1);
            let h = count as f64 * line_px;
            return TextMetrics {
                width: max_w.ceil(),
                height: h.ceil(),
                natural_height: h,
                line_count: count,
            };
        }

        let box_w = if layer.width > 0.0 {
            layer.width
        } else {
            f64::INFINITY
        };
        let mut total_lines = 0usize;
        let mut max_w = 0.0_f64;
        for para in layer.text.split('\n') {
            let words: Vec<&str> = para.split_whitespace().collect();
            if words.is_empty() {
                total_lines += 1;
                continue;
            }
            let mut cur = String::new();
            for w in words {
                let candidate = if cur.is_empty() {
                    w.to_string()
                } else {
                    format!("{cur} {w}")
                };
                let cw = Self::estimate_line_width(&candidate, font_size, upper, spacing);
                if !cur.is_empty() && cw > box_w {
                    let prev_w = Self::estimate_line_width(&cur, font_size, upper, spacing);
                    max_w = max_w.max(prev_w);
                    total_lines += 1;
                    cur = w.to_string();
                } else {
                    cur = candidate;
                }
            }
            if !cur.is_empty() {
                let cw = Self::estimate_line_width(&cur, font_size, upper, spacing);
                max_w = max_w.max(cw);
                total_lines += 1;
            }
        }
        let count = total_lines.max(1);
        let natural = count as f64 * line_px;
        TextMetrics {
            width: if box_w.is_finite() { box_w } else { max_w.ceil() },
            height: natural.ceil(),
            natural_height: natural,
            line_count: count,
        }
    }
}

// ---------------------------------------------------------------- subtitles.js

pub const MAX_SUBTITLE_EVENTS: usize = 2000;
pub const MAX_SUBTITLE_CHARACTERS: usize = 1_000_000;

/// One parsed or formatted subtitle event (`subtitles.js`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleEvent {
    pub start: f64,
    pub end: f64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<Vec<CaptionWord>>,
}

/// Subtitle input format (`srt`, `vtt`, or plain `text`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubtitleFormat {
    Srt,
    Vtt,
    Text,
}

impl SubtitleFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Srt => "srt",
            Self::Vtt => "vtt",
            Self::Text => "text",
        }
    }
}

/// Parse `"01:02:03,450"`, `"01:02:03.450"`, or `"02:03.450"` into seconds (`parseTimestamp`).
pub fn parse_timestamp(value: &str) -> Option<f64> {
    let trimmed = value.trim();
    let sep_idx = trimmed.rfind([',', '.'])?;
    let (hms, frac) = (&trimmed[..sep_idx], &trimmed[sep_idx + 1..]);
    if frac.is_empty() || frac.len() > 3 || !frac.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let parts: Vec<&str> = hms.split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [m, s] => ("0", *m, *s),
        [h, m, s] => (*h, *m, *s),
        _ => return None,
    };
    if hours.is_empty()
        || hours.len() > 3
        || !hours.chars().all(|c| c.is_ascii_digit())
        || minutes.is_empty()
        || minutes.len() > 2
        || !minutes.chars().all(|c| c.is_ascii_digit())
        || seconds.len() != 2
        || !seconds.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let h: u64 = hours.parse().ok()?;
    let m: u64 = minutes.parse().ok()?;
    let s: u64 = seconds.parse().ok()?;
    if m > 59 || s > 59 {
        return None;
    }
    let mut padded = frac.to_string();
    while padded.len() < 3 {
        padded.push('0');
    }
    let ms: u64 = padded.parse().ok()?;
    Some((h * 3600 + m * 60 + s) as f64 + ms as f64 / 1000.0)
}

fn parse_timing_line(line: &str) -> Option<(f64, f64)> {
    let arrow = line.find("-->")?;
    let left = line[..arrow].trim();
    let right_rest = line[arrow + 3..].trim();
    let right = right_rest.split_whitespace().next()?;
    let start = parse_timestamp(left)?;
    let end = parse_timestamp(right)?;
    Some((start, end))
}

fn strip_braces_and_tags(input: &str) -> String {
    let mut no_ass = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '{' && i + 1 < chars.len() && chars[i + 1] == '\\' {
            i += 2;
            while i < chars.len() && chars[i] != '}' {
                i += 1;
            }
            if i < chars.len() && chars[i] == '}' {
                i += 1;
            }
        } else {
            no_ass.push(chars[i]);
            i += 1;
        }
    }
    let mut no_tags = String::with_capacity(no_ass.len());
    let mut in_tag = false;
    for ch in no_ass.chars() {
        if ch == '<' {
            in_tag = true;
        } else if ch == '>' && in_tag {
            in_tag = false;
        } else if !in_tag {
            no_tags.push(ch);
        }
    }
    no_tags
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&lrm;", "")
        .replace("&rlm;", "")
}

fn plain_subtitle_text(text: &str) -> String {
    let stripped = strip_braces_and_tags(text);
    stripped
        .split('\n')
        .map(|line| {
            line.split([' ', '\t'])
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn inline_vtt_words(raw: &str, start: f64, end: f64) -> Option<Vec<CaptionWord>> {
    let flat = raw.replace('\n', " ");
    let mut words: Vec<CaptionWord> = Vec::new();
    let mut time = start;
    let mut found_inline = false;
    let mut cursor = 0usize;
    while let Some(open_rel) = flat[cursor..].find('<') {
        let open = cursor + open_rel;
        if let Some(close_rel) = flat[open + 1..].find('>') {
            let close = open + 1 + close_rel;
            let inside = &flat[open + 1..close];
            if let Some(ts) = parse_timestamp(inside) {
                found_inline = true;
                let before = &flat[cursor..open];
                for w in plain_subtitle_text(before).split_whitespace() {
                    words.push(CaptionWord {
                        text: w.to_string(),
                        start: time,
                        end,
                    });
                }
                time = ts;
                cursor = close + 1;
                continue;
            }
        }
        cursor = open + 1;
    }
    if !found_inline {
        return None;
    }
    // Re-walk cleanly from start splitting only on valid timestamp tags
    words.clear();
    let mut time = start;
    let mut segment_start = 0usize;
    let mut scan = 0usize;
    while let Some(open_rel) = flat[scan..].find('<') {
        let open = scan + open_rel;
        if let Some(close_rel) = flat[open + 1..].find('>') {
            let close = open + 1 + close_rel;
            let inside = &flat[open + 1..close];
            if let Some(ts) = parse_timestamp(inside) {
                let before = &flat[segment_start..open];
                for w in plain_subtitle_text(before).split_whitespace() {
                    words.push(CaptionWord {
                        text: w.to_string(),
                        start: time,
                        end,
                    });
                }
                time = ts;
                segment_start = close + 1;
                scan = close + 1;
                continue;
            }
        }
        scan = open + 1;
    }
    let tail = &flat[segment_start..];
    for w in plain_subtitle_text(tail).split_whitespace() {
        words.push(CaptionWord {
            text: w.to_string(),
            start: time,
            end,
        });
    }
    for i in 0..words.len() {
        words[i].end = if i + 1 < words.len() {
            words[i].start.max(words[i + 1].start)
        } else {
            end
        };
    }
    if words.is_empty() {
        None
    } else {
        Some(words)
    }
}

fn subtitle_lines(text: &str) -> Result<Vec<String>, AudioPlanError> {
    if text.len() > MAX_SUBTITLE_CHARACTERS {
        return Err(AudioPlanError::Plan(format!(
            "Subtitle text is limited to {MAX_SUBTITLE_CHARACTERS} characters."
        )));
    }
    let stripped = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let normalized = stripped.replace("\r\n", "\n").replace('\r', "\n");
    Ok(normalized.split('\n').map(String::from).collect())
}

fn finish_subtitles(
    mut events: Vec<SubtitleEvent>,
    format: &str,
) -> Result<Vec<SubtitleEvent>, AudioPlanError> {
    if events.len() > MAX_SUBTITLE_EVENTS {
        return Err(AudioPlanError::Plan(format!(
            "The {format} file has {} events; at most {MAX_SUBTITLE_EVENTS} are read.",
            events.len()
        )));
    }
    if events.is_empty() {
        return Err(AudioPlanError::Plan(format!(
            "No timed lines found in the {format} file."
        )));
    }
    events.sort_by(|a, b| a.start.total_cmp(&b.start).then_with(|| a.end.total_cmp(&b.end)));
    Ok(events)
}

/// Parse a SubRip (`.srt`) string into sorted `SubtitleEvent`s (`parseSrt`).
pub fn parse_srt(text: &str) -> Result<Vec<SubtitleEvent>, AudioPlanError> {
    let all = subtitle_lines(text)?;
    let mut events = Vec::new();
    let mut block: Vec<String> = Vec::new();
    let mut flush = |blk: &mut Vec<String>| {
        if let Some(idx) = blk.iter().position(|l| parse_timing_line(l).is_some())
            && let Some((start, end)) = parse_timing_line(&blk[idx]) {
                let body = plain_subtitle_text(&blk[idx + 1..].join("\n"));
                if !body.is_empty() && end > start {
                    events.push(SubtitleEvent {
                        start,
                        end,
                        text: body,
                        words: None,
                    });
                }
            }
        blk.clear();
    };
    for line in all {
        if line.trim().is_empty() {
            flush(&mut block);
        } else {
            block.push(line);
        }
    }
    flush(&mut block);
    finish_subtitles(events, "SRT")
}

/// Parse a WebVTT (`.vtt`) string into sorted `SubtitleEvent`s (`parseVtt`).
pub fn parse_vtt(text: &str) -> Result<Vec<SubtitleEvent>, AudioPlanError> {
    let all = subtitle_lines(text)?;
    let first = all.first().map(String::as_str).unwrap_or("");
    if !(first == "WEBVTT" || first.starts_with("WEBVTT ") || first.starts_with("WEBVTT\t")) {
        return Err(AudioPlanError::Plan(
            "A WebVTT file starts with WEBVTT.".to_string(),
        ));
    }
    let mut events = Vec::new();
    let mut block: Vec<String> = Vec::new();
    let mut flush = |blk: &mut Vec<String>| {
        if !blk.is_empty() {
            let head = blk[0].as_str();
            let ignored = ["NOTE", "STYLE", "REGION"].iter().any(|kw| {
                head == *kw
                    || head.starts_with(&format!("{kw} "))
                    || head.starts_with(&format!("{kw}\t"))
            });
            if !ignored
                && let Some(idx) = blk.iter().position(|l| l.contains("-->"))
                    && let Some((start, end)) = parse_timing_line(&blk[idx])
                        && end > start {
                            let raw = blk[idx + 1..].join("\n");
                            let body = plain_subtitle_text(&raw);
                            let words = inline_vtt_words(&raw, start, end);
                            if !body.is_empty() {
                                events.push(SubtitleEvent {
                                    start,
                                    end,
                                    text: body,
                                    words,
                                });
                            }
                        }
        }
        blk.clear();
    };
    for line in all.into_iter().skip(1) {
        if line.trim().is_empty() {
            flush(&mut block);
        } else {
            block.push(line);
        }
    }
    flush(&mut block);
    finish_subtitles(events, "WebVTT")
}

/// Detect whether `text` is VTT, SRT, or plain text (`subtitleFormat`).
pub fn subtitle_format(text: &str) -> SubtitleFormat {
    let start = text.strip_prefix('\u{FEFF}').unwrap_or(text).trim_start();
    if start == "WEBVTT"
        || start.starts_with("WEBVTT ")
        || start.starts_with("WEBVTT\t")
        || start.starts_with("WEBVTT\r")
        || start.starts_with("WEBVTT\n")
    {
        return SubtitleFormat::Vtt;
    }
    let mut lines_iter = start.lines();
    if let Some(first) = lines_iter.next() {
        let f = first.trim();
        if parse_timing_line(f).is_some() {
            return SubtitleFormat::Srt;
        }
        if !f.is_empty() && f.chars().all(|c| c.is_ascii_digit())
            && let Some(second) = lines_iter.next()
                && parse_timing_line(second).is_some() {
                    return SubtitleFormat::Srt;
                }
    }
    SubtitleFormat::Text
}

/// Parse an SRT or VTT subtitle document (`parseSubtitles`).
pub fn parse_subtitles(
    text: &str,
    format: Option<SubtitleFormat>,
) -> Result<Vec<SubtitleEvent>, AudioPlanError> {
    match format.unwrap_or_else(|| subtitle_format(text)) {
        SubtitleFormat::Srt => parse_srt(text),
        SubtitleFormat::Vtt => parse_vtt(text),
        SubtitleFormat::Text => Err(AudioPlanError::Plan(
            "This is not an SRT or WebVTT file (an SRT block has a number, then a line like 00:00:01,000 --> 00:00:03,000).".to_string(),
        )),
    }
}

fn format_stamp(seconds: f64, sep: char) -> String {
    let total = (seconds * 1000.0).round().max(0.0) as u64;
    let ms = total % 1000;
    let s = (total / 1000) % 60;
    let m = (total / 60_000) % 60;
    let h = total / 3_600_000;
    format!("{h:02}:{m:02}:{s:02}{sep}{ms:03}")
}

fn cue_lines_only(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn sanitize_srt_arrows(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '-' {
            let start = i;
            while i < chars.len() && chars[i] == '-' {
                i += 1;
            }
            if i < chars.len() && chars[i] == '>' && i - start >= 2 {
                out.push_str("->");
                i += 1;
            } else {
                for _ in start..i {
                    out.push('-');
                }
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Format events as a SubRip (`.srt`) string (`formatSrt`).
pub fn format_srt(events: &[SubtitleEvent]) -> String {
    events
        .iter()
        .enumerate()
        .map(|(idx, ev)| {
            let body = sanitize_srt_arrows(&cue_lines_only(&ev.text));
            format!(
                "{}\n{} --> {}\n{}\n",
                idx + 1,
                format_stamp(ev.start, ','),
                format_stamp(ev.end, ','),
                body
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Format events as a WebVTT (`.vtt`) string (`formatVtt`).
pub fn format_vtt(events: &[SubtitleEvent]) -> String {
    let body = events
        .iter()
        .map(|ev| {
            let escaped = cue_lines_only(&ev.text)
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            format!(
                "{} --> {}\n{}\n",
                format_stamp(ev.start, '.'),
                format_stamp(ev.end, '.'),
                escaped
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("WEBVTT\n\n{body}")
}

// ---------------------------------------------------------------- captionPaging.js

/// Timed-text subtitle limits (`SUBTITLE_LIMITS`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SubtitleLimits {
    pub characters_per_line: usize,
    pub lines: usize,
    pub characters_per_second: f64,
    pub min_seconds: f64,
    pub max_seconds: f64,
    pub gap_frames: f64,
    pub close_gaps_under_seconds: f64,
}

pub const SUBTITLE_LIMITS: SubtitleLimits = SubtitleLimits {
    characters_per_line: 42,
    lines: 2,
    characters_per_second: 20.0,
    min_seconds: 5.0 / 6.0,
    max_seconds: 7.0,
    gap_frames: 2.0,
    close_gaps_under_seconds: 0.5,
};

const WEAK_ENDINGS: &[&str] = &[
    "a", "an", "the", "to", "of", "and", "or", "but", "in", "on", "at", "for", "with", "my",
    "your", "our", "their", "his", "her", "its", "i",
];

fn ends_break_after(word: &str) -> bool {
    word.chars().last().is_some_and(|c| {
        matches!(
            c,
            ',' | '.' | ';' | ':' | '!' | '?' | '\u{2026}' | ')' | ']' | '"' | '\u{201D}'
        )
    })
}

fn ends_sentence_punct(word: &str) -> bool {
    let trimmed = word.trim_end_matches(['"', '\u{201D}', ')', '\'']);
    trimmed
        .chars()
        .last()
        .is_some_and(|c| matches!(c, '.' | '!' | '?' | '\u{2026}'))
}

/// Count characters for caption reading speed (`captionCharacters`).
pub fn caption_characters(text: &str) -> usize {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .count()
}

/// Minimum reading duration for `text` (`readingSeconds`).
pub fn reading_seconds(text: &str, limits: SubtitleLimits) -> f64 {
    limits
        .min_seconds
        .max(caption_characters(text) as f64 / limits.characters_per_second)
}

/// Wrap `words` into at most `limits.lines` balanced lines, or `None` if they do not fit (`wrapCaption`).
pub fn wrap_caption<F>(words: &[&str], limits: SubtitleLimits, mut fits: F) -> Option<Vec<String>>
where
    F: FnMut(&str) -> bool,
{
    if words.is_empty() {
        return Some(Vec::new());
    }
    let whole = words.join(" ");
    if caption_characters(&whole) <= limits.characters_per_line && fits(&whole) {
        return Some(vec![whole]);
    }
    if limits.lines < 2 {
        return None;
    }
    let mut best: Option<(i64, Vec<String>)> = None;
    for split in 1..words.len() {
        let top = words[..split].join(" ");
        let bottom = words[split..].join(" ");
        let top_len = caption_characters(&top);
        let bot_len = caption_characters(&bottom);
        if top_len > limits.characters_per_line
            || bot_len > limits.characters_per_line
            || !fits(&top)
            || !fits(&bottom)
        {
            continue;
        }
        let mut cost = (top_len as i64 - bot_len as i64).abs();
        if ends_break_after(words[split - 1]) {
            cost -= 12;
        }
        if WEAK_ENDINGS.contains(&words[split - 1].to_lowercase().as_str()) {
            cost += 15;
        }
        if top_len > bot_len {
            cost += 1;
        }
        if best.as_ref().is_none_or(|(bc, _)| cost < *bc) {
            best = Some((cost, vec![top, bottom]));
        }
    }
    best.map(|(_, lines)| lines)
}

/// Split `text` into pages of at most `limits.lines` lines (`splitIntoPages`).
pub fn split_into_pages<F>(
    text: &str,
    limits: SubtitleLimits,
    mut fits: F,
) -> Result<Vec<String>, AudioPlanError>
where
    F: FnMut(&str) -> bool,
{
    let source_lines: Vec<String> = text
        .split('\n')
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect();
    if source_lines.is_empty() {
        return Ok(Vec::new());
    }
    if source_lines.len() <= limits.lines
        && source_lines
            .iter()
            .all(|l| caption_characters(l) <= limits.characters_per_line && fits(l))
    {
        return Ok(vec![source_lines.join("\n")]);
    }
    let joined = source_lines.join(" ");
    let words: Vec<&str> = joined.split(' ').filter(|w| !w.is_empty()).collect();
    for &word in &words {
        if caption_characters(word) > limits.characters_per_line || !fits(word) {
            let preview: String = word.chars().take(40).collect();
            return Err(AudioPlanError::Plan(format!(
                "\"{preview}\" is too wide for one caption line; use a smaller fontSize or a shorter word."
            )));
        }
    }
    let mut pages = Vec::new();
    let mut from = 0usize;
    while from < words.len() {
        let mut to = from + 1;
        while to < words.len() && wrap_caption(&words[from..=to], limits, &mut fits).is_some() {
            to += 1;
        }
        if to < words.len() && !ends_break_after(words[to - 1]) {
            let half = from + (to - from) / 2;
            let mut cut = to - 1;
            while cut > half {
                if ends_break_after(words[cut - 1]) {
                    to = cut;
                    break;
                }
                cut -= 1;
            }
        }
        let lines = wrap_caption(&words[from..to], limits, &mut fits).unwrap_or_else(|| {
            vec![words[from..to].join(" ")]
        });
        pages.push(lines.join("\n"));
        from = to;
    }
    Ok(pages)
}

/// One timed caption page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptionPage {
    pub start: f64,
    pub end: f64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<Vec<CaptionWord>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<usize>,
}

/// Counts of timing adjustments performed by paging.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagingChanges {
    pub lengthened: usize,
    pub trimmed: usize,
    pub closed: usize,
}

/// Result of `page_events`, `page_words`, or `page_script`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagedCaptions {
    pub pages: Vec<CaptionPage>,
    pub changes: PagingChanges,
    pub split: usize,
}

fn time_pages(
    pages: &mut [CaptionPage],
    fps: f64,
    fit: bool,
    limits: SubtitleLimits,
    span_end: f64,
) -> PagingChanges {
    let gap = limits.gap_frames / fps;
    let mut changes = PagingChanges::default();
    let len = pages.len();
    for i in 0..len {
        let next_start = pages.get(i + 1).map(|p| p.start);
        let latest = next_start.map_or(span_end, |ns| ns - gap);
        let page = &mut pages[i];
        if fit {
            let wanted = (page.start + reading_seconds(&page.text, limits))
                .min(page.start + limits.max_seconds)
                .min(latest);
            if wanted > page.end + 1e-9 {
                page.end = wanted;
                changes.lengthened += 1;
            }
            if let Some(ns) = next_start
                && ns - page.end > gap + 1e-9 && ns - page.end < limits.close_gaps_under_seconds {
                    page.end = latest;
                    changes.closed += 1;
                }
            if page.end - page.start > limits.max_seconds {
                page.end = page.start + limits.max_seconds;
            }
        }
        if page.end > latest + 1e-9 && latest > page.start {
            page.end = latest;
            changes.trimmed += 1;
        }
        page.start = round3(page.start);
        page.end = round3(page.end);
    }
    changes
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageProblemItem {
    pub page: usize,
    pub at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageProblems {
    pub fast: Vec<PageProblemItem>,
    pub short: Vec<PageProblemItem>,
    pub long: Vec<PageProblemItem>,
    pub gap: Vec<PageProblemItem>,
}

/// Detect timing violations after paging (`pageProblems`).
pub fn page_problems(pages: &[CaptionPage], fps: f64, limits: SubtitleLimits) -> PageProblems {
    let gap = limits.gap_frames / fps;
    let mut found = PageProblems::default();
    for (idx, page) in pages.iter().enumerate() {
        let length = page.end - page.start;
        let cps = caption_characters(&page.text) as f64 / length.max(1e-6);
        if cps > limits.characters_per_second + 0.05 {
            found.fast.push(PageProblemItem {
                page: idx + 1,
                at: page.start,
                cps: Some(round1(cps)),
                seconds: None,
            });
        }
        if length < limits.min_seconds - 0.5 / fps {
            found.short.push(PageProblemItem {
                page: idx + 1,
                at: page.start,
                cps: None,
                seconds: Some(round3(length)),
            });
        }
        if length > limits.max_seconds + 1e-6 {
            found.long.push(PageProblemItem {
                page: idx + 1,
                at: page.start,
                cps: None,
                seconds: Some(round3(length)),
            });
        }
        if let Some(next) = pages.get(idx + 1)
            && next.start - page.end < gap - 0.001 {
                found.gap.push(PageProblemItem {
                    page: idx + 1,
                    at: page.end,
                    cps: None,
                    seconds: None,
                });
            }
    }
    found
}

/// Page subtitle events (`pageEvents`). `timing` is `"source"` or `"fit"`.
pub fn page_events<F>(
    events: &[SubtitleEvent],
    fps: f64,
    timing: &str,
    limits: SubtitleLimits,
    mut fits: F,
) -> Result<PagedCaptions, AudioPlanError>
where
    F: FnMut(&str) -> bool,
{
    let mut pages = Vec::new();
    let mut split = 0usize;
    let gap = limits.gap_frames / fps;
    for (ev_idx, event) in events.iter().enumerate() {
        let texts = split_into_pages(&event.text, limits, &mut fits)?;
        if texts.len() > 1 {
            split += 1;
        }
        if texts.len() == 1 {
            pages.push(CaptionPage {
                start: event.start,
                end: event.end,
                text: texts[0].clone(),
                words: event.words.clone(),
                event: Some(ev_idx),
            });
            continue;
        }
        let counts: Vec<usize> = texts
            .iter()
            .map(|t| t.split_whitespace().count())
            .collect();
        let total: usize = texts.iter().map(|t| caption_characters(t)).sum();
        let mut cursor = event.start;
        let mut word_idx = 0usize;
        for (i, text) in texts.iter().enumerate() {
            let sub_words = event.words.as_ref().map(|ws| {
                let end_w = (word_idx + counts[i]).min(ws.len());
                let start_w = word_idx.min(end_w);
                ws[start_w..end_w].to_vec()
            });
            word_idx += counts[i];
            let last = i + 1 == texts.len();
            let share = if total > 0 {
                (event.end - event.start) * (caption_characters(text) as f64 / total as f64)
            } else {
                (event.end - event.start) / texts.len() as f64
            };
            let start = if i == 0 {
                event.start
            } else {
                sub_words
                    .as_ref()
                    .and_then(|ws| ws.first().map(|w| w.start))
                    .unwrap_or(cursor)
            };
            let next_word_start = event
                .words
                .as_ref()
                .and_then(|ws| ws.get(word_idx).map(|w| w.start));
            let end = if last {
                event.end
            } else {
                (start + 1.0 / fps).max(next_word_start.unwrap_or(start + share) - gap)
            };
            pages.push(CaptionPage {
                start,
                end,
                text: text.clone(),
                words: sub_words.filter(|ws| !ws.is_empty()),
                event: Some(ev_idx),
            });
            cursor = end + gap;
        }
    }
    let changes = time_pages(&mut pages, fps, timing == "fit", limits, f64::INFINITY);
    Ok(PagedCaptions {
        pages,
        changes,
        split,
    })
}

/// Page timed words into subtitle pages (`pageWords`).
pub fn page_words<F>(
    words: &[CaptionWord],
    fps: f64,
    limits: SubtitleLimits,
    span: Option<(f64, f64)>,
    mut fits: F,
) -> Result<PagedCaptions, AudioPlanError>
where
    F: FnMut(&str) -> bool,
{
    let mut clean = Vec::with_capacity(words.len());
    for (idx, w) in words.iter().enumerate() {
        let text = w.text.trim();
        if text.is_empty() || text.chars().any(char::is_whitespace) {
            return Err(AudioPlanError::Plan(format!(
                "words[{idx}].text must be one word."
            )));
        }
        if !w.start.is_finite() || w.start < 0.0 || !w.end.is_finite() || w.end < w.start {
            return Err(AudioPlanError::Plan(format!(
                "words[{idx}] needs start and end in seconds (end not before start)."
            )));
        }
        clean.push(CaptionWord {
            text: text.to_string(),
            start: w.start,
            end: w.end,
        });
    }
    clean.sort_by(|a, b| a.start.total_cmp(&b.start));
    for w in &clean {
        if caption_characters(&w.text) > limits.characters_per_line || !fits(&w.text) {
            let preview: String = w.text.chars().take(40).collect();
            return Err(AudioPlanError::Plan(format!(
                "\"{preview}\" is too wide for one caption line."
            )));
        }
    }

    let mut pages = Vec::new();
    let mut current: Vec<CaptionWord> = Vec::new();
    let flush = |cur: &mut Vec<CaptionWord>, out: &mut Vec<CaptionPage>, fits: &mut F| {
        if cur.is_empty() {
            return;
        }
        let refs: Vec<&str> = cur.iter().map(|w| w.text.as_str()).collect();
        let text = wrap_caption(&refs, limits, fits)
            .map(|ls| ls.join("\n"))
            .unwrap_or_else(|| refs.join(" "));
        out.push(CaptionPage {
            start: cur[0].start,
            end: cur.last().unwrap().end,
            text,
            words: Some(std::mem::take(cur)),
            event: None,
        });
    };

    for word in clean {
        if !current.is_empty() {
            let last = current.last().unwrap();
            let pause = word.start - last.end;
            let too_long = word.end - current[0].start > limits.max_seconds;
            let mut next_refs: Vec<&str> = current.iter().map(|w| w.text.as_str()).collect();
            next_refs.push(word.text.as_str());
            let full = wrap_caption(&next_refs, limits, &mut fits).is_none();
            let cur_joined = current
                .iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            if full
                || too_long
                || pause >= limits.close_gaps_under_seconds
                || (ends_sentence_punct(&last.text) && caption_characters(&cur_joined) >= 12)
            {
                flush(&mut current, &mut pages, &mut fits);
            }
        }
        current.push(word);
    }
    flush(&mut current, &mut pages, &mut fits);

    let span_end = span.map_or(f64::INFINITY, |(_, e)| e);
    let changes = time_pages(&mut pages, fps, true, limits, span_end);
    if let Some((span_start, _)) = span {
        let gap = limits.gap_frames / fps;
        for i in 0..pages.len() {
            let prev_end = if i > 0 {
                pages[i - 1].end + gap
            } else {
                f64::NEG_INFINITY
            };
            let earliest = span_start.max(prev_end);
            let wanted = pages[i].end - reading_seconds(&pages[i].text, limits);
            if wanted < pages[i].start - 1e-9 {
                pages[i].start = round3(earliest.max(pages[i].start.min(wanted)));
            }
        }
    }
    Ok(PagedCaptions {
        pages,
        changes,
        split: 0,
    })
}

/// Page plain script text across `[start, end]` by reading speed (`pageScript`).
pub fn page_script<F>(
    text: &str,
    start: f64,
    end: f64,
    fps: f64,
    limits: SubtitleLimits,
    mut fits: F,
) -> Result<PagedCaptions, AudioPlanError>
where
    F: FnMut(&str) -> bool,
{
    if end.partial_cmp(&start) != Some(std::cmp::Ordering::Greater) {
        return Err(AudioPlanError::Plan(
            "Plain caption text needs a time span: end after start.".to_string(),
        ));
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut paragraphs = Vec::new();
    let mut buf = Vec::new();
    for line in normalized.split('\n') {
        if line.trim().is_empty() {
            if !buf.is_empty() {
                paragraphs.push(buf.join(" "));
                buf.clear();
            }
        } else {
            buf.push(line.trim().to_string());
        }
    }
    if !buf.is_empty() {
        paragraphs.push(buf.join(" "));
    }

    let mut texts = Vec::new();
    for para in paragraphs {
        let p = split_into_pages(&para, limits, &mut fits)?;
        texts.extend(p);
    }
    if texts.is_empty() {
        return Err(AudioPlanError::Plan(
            "The caption text is empty.".to_string(),
        ));
    }
    let gap = limits.gap_frames / fps;
    let needed: Vec<f64> = texts.iter().map(|p| reading_seconds(p, limits)).collect();
    let available = end - start - gap * (texts.len() - 1) as f64;
    let total: f64 = needed.iter().sum();
    if total > available + 1e-6 {
        return Err(AudioPlanError::Plan(format!(
            "{} caption pages need {}s at 20 characters a second, but the span is {}s. Shorten the text or lengthen the span.",
            texts.len(),
            round3(total + gap * (texts.len() - 1) as f64),
            round3(end - start)
        )));
    }
    let factor = available / total;
    let mut pages = Vec::with_capacity(texts.len());
    let mut cursor = start;
    for (i, page_text) in texts.into_iter().enumerate() {
        let length = limits.max_seconds.min(needed[i] * factor);
        pages.push(CaptionPage {
            start: round3(cursor),
            end: round3(cursor + length),
            text: page_text,
            words: None,
            event: None,
        });
        cursor += length + gap;
    }
    Ok(PagedCaptions {
        pages,
        changes: PagingChanges::default(),
        split: 0,
    })
}

// ---------------------------------------------------------------- captionLooks.js

pub const DEFAULT_ACCENT: &str = "#FFD84D";
pub const DARK_FILL: &str = "#111111";
pub const DEEP_ACCENT: &str = "#C2410C";
pub const CAPTION_LOOK_NAMES: &[&str] = &[
    "subtitle",
    "editorial",
    "clean",
    "pop",
    "word",
    "highlight",
    "bold",
];

const PHRASE_PAUSE: f64 = 0.35;
const SILENCE: f64 = 0.6;
const HOLD: f64 = 0.3;
const HOOK_WORDS: usize = 7;
const HOOK_SECONDS: f64 = 2.5;
const READ_RATE: f64 = 20.0;
const MIN_READ: f64 = 20.0 / 30.0;
const MOST_JOINED: usize = 2;
const MOST_BEHIND: f64 = 0.3;
const OUT_BEZIER: [f64; 4] = [0.22, 1.0, 0.36, 1.0];
const OVERSHOOT_BEZIER: [f64; 4] = [0.34, 1.45, 0.64, 1.0];

const SMALL_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "for", "from", "had", "has", "have",
    "he", "her", "his", "i", "in", "is", "it", "its", "me", "my", "of", "on", "or", "our", "she",
    "so", "that", "the", "their", "them", "they", "this", "to", "was", "we", "were", "what",
    "when", "which", "who", "will", "with", "you", "your", "i'm", "it's", "that's", "don't",
    "we're", "you're",
];

/// Static specification of one named caption look (`CAPTION_LOOKS`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaptionLookSpec {
    pub name: &'static str,
    pub about: &'static str,
    pub is_phrase: bool,
    pub words: usize,
    pub font_family: &'static str,
    pub font_weight: f64,
    pub size: f64,
    pub fill: Option<&'static str>,
    pub box_color: Option<&'static str>,
    pub shadow: bool,
    pub position: &'static str,
    pub appear: Option<&'static str>,
    pub enter: &'static str,
    pub reveal_word: bool,
    pub keyword: bool,
    pub highlight: bool,
    pub upper: bool,
    pub hook: bool,
}

pub fn caption_look_spec(name: &str) -> Option<CaptionLookSpec> {
    Some(match name {
        "subtitle" => CaptionLookSpec {
            name: "subtitle",
            about: "classic subtitle pages on a dark box",
            is_phrase: false,
            words: 0,
            font_family: "Inter",
            font_weight: 600.0,
            size: 0.044,
            fill: None,
            box_color: Some("#000000B8"),
            shadow: false,
            position: "bottom",
            appear: Some("cut"),
            enter: "fade",
            reveal_word: false,
            keyword: false,
            highlight: false,
            upper: false,
            hook: false,
        },
        "editorial" => CaptionLookSpec {
            name: "editorial",
            about: "documentary serif pages, no box, soft shadow, fade",
            is_phrase: false,
            words: 0,
            font_family: "Noto Serif",
            font_weight: 400.0,
            size: 0.046,
            fill: None,
            box_color: None,
            shadow: true,
            position: "bottom",
            appear: Some("fade"),
            enter: "fade",
            reveal_word: false,
            keyword: false,
            highlight: false,
            upper: false,
            hook: false,
        },
        "clean" => CaptionLookSpec {
            name: "clean",
            about: "3-word phrases in white with a soft shadow, rising in, hidden in silences",
            is_phrase: true,
            words: 3,
            font_family: "Inter",
            font_weight: 600.0,
            size: 0.05,
            fill: None,
            box_color: None,
            shadow: false,
            position: "lower",
            appear: None,
            enter: "rise",
            reveal_word: false,
            keyword: false,
            highlight: false,
            upper: false,
            hook: false,
        },
        "pop" => CaptionLookSpec {
            name: "pop",
            about: "3-word phrases revealed word by word; the key word bigger in the accent color",
            is_phrase: true,
            words: 3,
            font_family: "Montserrat",
            font_weight: 700.0,
            size: 0.062,
            fill: None,
            box_color: None,
            shadow: false,
            position: "lower",
            appear: None,
            enter: "pop",
            reveal_word: true,
            keyword: true,
            highlight: false,
            upper: true,
            hook: false,
        },
        "word" => CaptionLookSpec {
            name: "word",
            about: "one word at a time, big and centered, popping in",
            is_phrase: true,
            words: 1,
            font_family: "Montserrat",
            font_weight: 700.0,
            size: 0.075,
            fill: None,
            box_color: None,
            shadow: false,
            position: "middle",
            appear: None,
            enter: "pop",
            reveal_word: false,
            keyword: false,
            highlight: false,
            upper: true,
            hook: false,
        },
        "highlight" => CaptionLookSpec {
            name: "highlight",
            about: "3-word phrases; the word being said takes the accent color",
            is_phrase: true,
            words: 3,
            font_family: "Inter",
            font_weight: 700.0,
            size: 0.055,
            fill: None,
            box_color: None,
            shadow: false,
            position: "lower",
            appear: None,
            enter: "fade",
            reveal_word: false,
            keyword: false,
            highlight: true,
            upper: false,
            hook: false,
        },
        "bold" => CaptionLookSpec {
            name: "bold",
            about: "2-word phrases in dark type on a light card, sliding up, with a hook title",
            is_phrase: true,
            words: 2,
            font_family: "Inter",
            font_weight: 700.0,
            size: 0.056,
            fill: Some("#111111"),
            box_color: Some("#F4F1EA"),
            shadow: false,
            position: "lower",
            appear: None,
            enter: "slide",
            reveal_word: false,
            keyword: false,
            highlight: false,
            upper: true,
            hook: true,
        },
        _ => return None,
    })
}

fn scene_bg_hex(scene: &Scene) -> Option<&str> {
    match &scene.background {
        Paint::Solid(hex) => Some(hex.as_str()),
        Paint::Gradient(g) => g.stops.first().map(|s| s.color.as_str()),
    }
}

/// True when `fill` is light enough to require a dark shadow (`isLightFill`).
pub fn is_light_fill(fill: &str) -> bool {
    contrast_ratio(fill, "#FFFFFF").unwrap_or(21.0) < 3.0
}

/// True when captions sit on a light solid frame with no visible video/image (`onLightFrame`).
pub fn on_light_frame(scene: &Scene) -> bool {
    if scene
        .layers
        .iter()
        .any(|l| matches!(l.layer_type, LayerType::Video | LayerType::Image) && l.visible)
    {
        return false;
    }
    scene_bg_hex(scene)
        .and_then(|bg| contrast_ratio(bg, "#FFFFFF"))
        .unwrap_or(21.0)
        < 3.0
}

/// True when nothing but a light background is behind captions over `[start, end]` (`lightBehind`).
pub fn light_behind(scene: &Scene, start: f64, end: f64) -> bool {
    if scene_bg_hex(scene)
        .and_then(|bg| contrast_ratio(bg, "#FFFFFF"))
        .unwrap_or(21.0)
        >= 3.0
    {
        return false;
    }
    let frame = scene.width * scene.height;
    let pictures: Vec<&Layer> = scene
        .layers
        .iter()
        .filter(|l| {
            matches!(l.layer_type, LayerType::Video | LayerType::Image)
                && l.visible
                && l.width * l.height >= frame * 0.5
        })
        .collect();
    let shown_at = |layer: &Layer, time: f64| -> bool {
        if !visible_by_operations(&layer.animations, time) {
            return false;
        }
        if layer.layer_type != LayerType::Video
            || layer.media_duration.is_nan()
            || layer.media_duration <= 0.0
        {
            return true;
        }
        let begins = layer.media_start;
        time >= begins && time <= begins + layer.media_duration
    };
    let steps = (((end - start) / 0.1).ceil() as usize).max(1);
    for step in 0..=steps {
        let time = start + (end - start) * (step as f64 / steps as f64);
        if pictures.iter().any(|l| shown_at(l, time)) {
            return false;
        }
    }
    true
}

/// Font size for a look on `scene` (`lookFontSize`).
pub fn look_font_size(scene: &Scene, look: &CaptionLookSpec) -> f64 {
    ((scene.height * look.size).min(scene.width * look.size * 1.55))
        .round()
        .max(12.0)
}

fn plain_ascii_word(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '\'')
        .collect()
}

/// Group spoken words into short phrases of at most `size` words (`phrasesOf`).
pub fn phrases_of(words: &[CaptionWord], size: usize) -> Vec<Vec<CaptionWord>> {
    let mut phrases = Vec::new();
    let mut current: Vec<CaptionWord> = Vec::new();
    let size = size.max(1);
    for word in words {
        if let Some(last) = current.last() {
            let clause_end = last
                .text
                .trim_end_matches(['"', '\'', ')'])
                .chars()
                .last()
                .is_some_and(|c| matches!(c, '.' | '!' | '?' | ',' | ';' | ':'));
            if current.len() >= size || word.start - last.end >= PHRASE_PAUSE || clause_end {
                phrases.push(std::mem::take(&mut current));
            }
        }
        current.push(word.clone());
    }
    if !current.is_empty() {
        phrases.push(current);
    }
    phrases
}

fn phrase_sentence_end(word: &CaptionWord) -> bool {
    word.text
        .trim_end_matches(['"', '\'', ')'])
        .chars()
        .last()
        .is_some_and(|c| matches!(c, '.' | '!' | '?'))
}

/// Minimum reading seconds for phrase text (`readSeconds`).
pub fn read_seconds(text: &str) -> f64 {
    (caption_characters(text) as f64 / READ_RATE).max(MIN_READ)
}

fn phrase_text(phrase: &[CaptionWord]) -> String {
    phrase
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Merge consecutive phrases that are spoken too fast to read (`readablePhrases`).
pub fn readable_phrases<F>(
    phrases: &[Vec<CaptionWord>],
    size: usize,
    enter: F,
    from: f64,
    gap: f64,
) -> Vec<Vec<CaptionWord>>
where
    F: Fn(bool) -> f64,
{
    let mut joined = Vec::new();
    let mut free = from;
    let mut fresh = true;
    let max_words = 3usize.max(size * MOST_JOINED);
    let mut i = 0;
    while i < phrases.len() {
        let mut phrase = phrases[i].clone();
        let start = phrase[0].start.max(free);
        let enter_dur = enter(fresh);
        while i + 1 < phrases.len()
            && !phrase_sentence_end(phrase.last().unwrap())
            && phrase.len() + phrases[i + 1].len() <= max_words
            && phrases[i + 1][0].start - gap + MOST_BEHIND
                < start + enter_dur + read_seconds(&phrase_text(&phrase))
        {
            i += 1;
            phrase.extend(phrases[i].iter().cloned());
        }
        let next = phrases.get(i + 1).map_or(f64::INFINITY, |p| p[0].start);
        let last_end = phrase.last().unwrap().end;
        fresh = next - last_end >= SILENCE;
        let natural_end = if fresh {
            (last_end + HOLD).min(next - gap)
        } else {
            next - gap
        };
        let needs = start + enter_dur + read_seconds(&phrase_text(&phrase));
        free = natural_end.max(needs) + gap;
        joined.push(phrase);
        i += 1;
    }
    joined
}

/// Words with estimated per-word times for a page that lacks word timestamps (`wordsOfPage`).
pub fn words_of_page(page: &CaptionPage) -> Vec<CaptionWord> {
    if let Some(ws) = &page.words
        && !ws.is_empty() {
            return ws.clone();
        }
    let texts: Vec<&str> = page.text.split_whitespace().collect();
    let total: usize = texts.iter().map(|t| t.chars().count() + 1).sum();
    if total == 0 {
        return Vec::new();
    }
    let mut at = page.start;
    let span = page.end - page.start;
    texts
        .into_iter()
        .map(|t| {
            let length = ((t.chars().count() + 1) as f64 / total as f64) * span;
            let w = CaptionWord {
                text: t.to_string(),
                start: round3(at),
                end: round3(at + length),
            };
            at += length;
            w
        })
        .collect()
}

fn keyword_index(phrase: &[CaptionWord], keywords: Option<&HashSet<String>>) -> Option<usize> {
    if let Some(kws) = keywords {
        return phrase
            .iter()
            .position(|w| kws.contains(&plain_ascii_word(&w.text)));
    }
    let mut best: Option<(usize, usize)> = None;
    for (idx, w) in phrase.iter().enumerate() {
        let bare = plain_ascii_word(&w.text);
        if bare.len() >= 4
            && !SMALL_WORDS.contains(&bare.as_str())
            && best.is_none_or(|(_, bl)| bare.len() > bl)
        {
            best = Some((idx, bare.len()));
        }
    }
    best.map(|(i, _)| i)
}

fn make_shadow(color: &str, x: f64, y: f64, blur: f64) -> Shadow {
    Shadow {
        color: color.to_string(),
        x,
        y,
        blur,
        extra: BTreeMap::new(),
    }
}

fn make_fade_in(start: f64, duration: f64, y_from_to: Option<(f64, f64)>) -> Animation {
    let mut from = BTreeMap::new();
    from.insert("opacity".to_string(), json!(0.0));
    let mut to = BTreeMap::new();
    to.insert("opacity".to_string(), json!(1.0));
    if let Some((yf, yt)) = y_from_to {
        from.insert("y".to_string(), json!(yf));
        to.insert("y".to_string(), json!(yt));
    }
    let mut t = make_timed_animation(
        "Fade in",
        start,
        duration,
        EasingSpec::CubicBezier(OUT_BEZIER),
        from,
        to,
    );
    t.unit = Some(TextUnit::Layer);
    t.stagger = Some(0.0);
    t.order = Some(TextUnitOrder::Forward);
    Animation::In(t)
}

fn make_color_to(start: f64, from_color: &str, to_color: &str) -> Animation {
    let mut from = BTreeMap::new();
    from.insert("fill".to_string(), json!(from_color));
    let mut to = BTreeMap::new();
    to.insert("fill".to_string(), json!(to_color));
    let mut t = make_timed_animation(
        "Highlight",
        start,
        0.06,
        EasingSpec::CubicBezier(OUT_BEZIER),
        from,
        to,
    );
    t.unit = Some(TextUnit::Layer);
    t.stagger = Some(0.0);
    t.order = Some(TextUnitOrder::Forward);
    Animation::Custom(t)
}

fn make_pop_in(start: f64, from_scale: f64, duration: f64) -> Animation {
    let mut from = BTreeMap::new();
    from.insert("scaleX".to_string(), json!(from_scale));
    from.insert("scaleY".to_string(), json!(from_scale));
    let mut to = BTreeMap::new();
    to.insert("scaleX".to_string(), json!(1.0));
    to.insert("scaleY".to_string(), json!(1.0));
    let mut t = make_timed_animation(
        "Pop",
        start,
        duration,
        EasingSpec::CubicBezier(OVERSHOOT_BEZIER),
        from,
        to,
    );
    t.unit = Some(TextUnit::Layer);
    t.stagger = Some(0.0);
    t.order = Some(TextUnitOrder::Forward);
    Animation::Custom(t)
}

fn group_entrance(
    enter: &str,
    start: f64,
    y: f64,
    font_size: f64,
    reduced: bool,
    fresh: bool,
) -> Vec<Animation> {
    let slow = if fresh { 1.4 } else { 1.0 };
    if reduced || enter == "fade" {
        return vec![make_fade_in(start, round3(0.15 * slow), None)];
    }
    if enter == "rise" {
        return vec![make_fade_in(
            start,
            round3(0.2 * slow),
            Some((y + (font_size * 0.25).round(), y)),
        )];
    }
    if enter == "slide" {
        return vec![make_fade_in(
            start,
            round3(0.22 * slow),
            Some((y + (font_size * 0.45).round(), y)),
        )];
    }
    vec![
        make_fade_in(start, 0.1, None),
        make_pop_in(start, 0.86, round3(0.24 * slow)),
    ]
}

fn block_top(scene: &Scene, position: &str, height: f64) -> f64 {
    let safe = safe_rect(scene);
    match position {
        "top" => safe.y0 + scene.height * 0.01,
        "middle" => (scene.height - height) / 2.0,
        "lower" => (safe.y1 - height).min(scene.height * 0.72 - height / 2.0),
        _ => safe.y1 - scene.height * 0.01 - height,
    }
}

// ---------------------------------------------------------------- captionLayers.js

pub const CAPTION_POSITIONS: &[&str] = &["bottom", "middle", "top"];
pub const CAPTION_APPEARS: &[&str] = &["cut", "fade"];
pub const CAPTION_TIMINGS: &[&str] = &["source", "fit"];
pub const DEFAULT_CAPTION_BOX: &str = "#000000B8";
const FADE_IN_SECONDS: f64 = 0.3;
const FADE_OUT_SHARE: f64 = 2.0 / 3.0;

fn fail_captions(message: impl Into<String>) -> AudioPlanError {
    AudioPlanError::Plan(format!("add_captions: {}", message.into()))
}

fn is_hex_color(value: &str, allow_alpha: bool) -> bool {
    let Some(rest) = value.strip_prefix('#') else {
        return false;
    };
    let ok_len = rest.len() == 6 || (allow_alpha && rest.len() == 8);
    ok_len && rest.chars().all(|c| c.is_ascii_hexdigit())
}

/// True when `cue` was generated by `add_captions` for caption group `slug` (`isCaptionCue`).
pub fn is_caption_cue(cue: &Cue, slug: &str) -> bool {
    if !matches!(cue.kind, CueKind::Line | CueKind::Word) {
        return false;
    }
    let prefix = format!("{slug}-");
    let Some(rest) = cue.name.strip_prefix(&prefix) else {
        return false;
    };
    if cue.kind == CueKind::Line {
        !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
    } else {
        let Some(after_w) = rest.strip_prefix('w') else {
            return false;
        };
        let digits = after_w.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 {
            return false;
        }
        let tail = &after_w[digits..];
        tail.is_empty()
            || (tail.starts_with('-')
                && tail.len() > 1
                && tail[1..]
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
    }
}

/// Resolved caption visual style (`captionStyle`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptionStyle {
    pub font_size: f64,
    pub font_family: String,
    pub font_weight: f64,
    pub fill: String,
    pub box_color: Option<String>,
    pub position: String,
    pub appear: String,
    pub shadow: bool,
    pub pad_x: f64,
    pub pad_y: f64,
}

/// Box option in `AddCaptionsOp`: either disabled (`false`) or a hex color string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CaptionBoxOption {
    Disabled(bool),
    Color(String),
}

/// Hook option in `AddCaptionsOp`: boolean or custom line (up to 80 chars).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CaptionHookOption {
    Flag(bool),
    Text(String),
}

/// Synced LRC lyrics payload for `replace: "placeholders"`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncedLyricsInput {
    pub source: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub artist: Option<String>,
    pub lines: Vec<SyncedLyricLine>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncedLyricLine {
    pub text: String,
    pub start: f64,
}

/// Full parameters for `add_captions`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddCaptionsOp {
    pub scene_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub words: Option<Vec<CaptionWord>>,
    #[serde(default)]
    pub format: Option<SubtitleFormat>,
    #[serde(default)]
    pub timing: Option<String>,
    #[serde(default)]
    pub start: Option<f64>,
    #[serde(default)]
    pub end: Option<f64>,
    #[serde(default)]
    pub offset: Option<f64>,
    #[serde(default)]
    pub layer_id: Option<String>,
    #[serde(default)]
    pub speech_id: Option<String>,
    #[serde(default)]
    pub transcript: Option<Transcript>,
    #[serde(default)]
    pub fix: BTreeMap<String, String>,
    #[serde(default)]
    pub from: Option<f64>,
    #[serde(default)]
    pub to: Option<f64>,
    #[serde(default)]
    pub look: Option<String>,
    #[serde(default)]
    pub font_size: Option<f64>,
    #[serde(default)]
    pub font_family: Option<String>,
    #[serde(default)]
    pub font_weight: Option<f64>,
    #[serde(default)]
    pub fill: Option<String>,
    #[serde(default, rename = "box")]
    pub box_opt: Option<CaptionBoxOption>,
    #[serde(default)]
    pub position: Option<String>,
    #[serde(default)]
    pub appear: Option<String>,
    #[serde(default)]
    pub accent: Option<String>,
    #[serde(default)]
    pub keywords: Option<Vec<String>>,
    #[serde(default)]
    pub hook: Option<CaptionHookOption>,
    #[serde(default)]
    pub reduced: Option<bool>,
    #[serde(default)]
    pub replace: Option<String>,
    #[serde(default)]
    pub lyrics: Option<SyncedLyricsInput>,
}

/// Compute `CaptionStyle` for a scene and `AddCaptionsOp` (`captionStyle`).
pub fn caption_style(scene: &Scene, op: &AddCaptionsOp) -> Result<CaptionStyle, AudioPlanError> {
    let look = match &op.look {
        Some(name) => Some(caption_look_spec(name).ok_or_else(|| {
            fail_captions(format!(
                "look must be one of {}.",
                CAPTION_LOOK_NAMES.join(", ")
            ))
        })?),
        None => None,
    };
    let scale = scene.width.min(scene.height) / 1080.0;
    let font_size = match op.font_size {
        Some(v) if v.is_finite() && (8.0..=400.0).contains(&v) => v,
        Some(_) => return Err(fail_captions("fontSize must be a number from 8 to 400.")),
        None => look
            .map(|l| look_font_size(scene, &l))
            .unwrap_or_else(|| (48.0 * scale).round().max(12.0)),
    };
    let box_color = match &op.box_opt {
        Some(CaptionBoxOption::Disabled(false)) => None,
        Some(CaptionBoxOption::Disabled(true)) => {
            return Err(fail_captions(
                "box must be a hex color such as #000000B8, or false for no box.",
            ));
        }
        Some(CaptionBoxOption::Color(c)) => {
            if !is_hex_color(c, true) {
                return Err(fail_captions(
                    "box must be a hex color such as #000000B8, or false for no box.",
                ));
            }
            Some(c.clone())
        }
        None => match look {
            Some(l) => l.box_color.map(String::from),
            None => Some(DEFAULT_CAPTION_BOX.to_string()),
        },
    };
    let fill = match &op.fill {
        Some(f) => {
            if !is_hex_color(f, true) {
                return Err(fail_captions("fill must be a hex color such as #FFFFFF."));
            }
            f.clone()
        }
        None => match look {
            Some(l) => {
                if let Some(f) = l.fill {
                    f.to_string()
                } else if l.box_color.is_none() && on_light_frame(scene) {
                    DARK_FILL.to_string()
                } else {
                    "#FFFFFF".to_string()
                }
            }
            None => "#FFFFFF".to_string(),
        },
    };
    let font_family = match &op.font_family {
        Some(f) if !f.trim().is_empty() && f.len() <= 100 => f.clone(),
        Some(_) => return Err(fail_captions("fontFamily must be a font name.")),
        None => look
            .map(|l| l.font_family.to_string())
            .unwrap_or_else(|| "Inter".to_string()),
    };
    let font_weight = match op.font_weight {
        Some(v) if v.is_finite() && (100.0..=900.0).contains(&v) => v,
        Some(_) => return Err(fail_captions("fontWeight must be a number from 100 to 900.")),
        None => look.map_or(600.0, |l| l.font_weight),
    };
    let raw_pos = op.position.as_deref().or_else(|| {
        look.map(|l| if l.position == "lower" { "bottom" } else { l.position })
    });
    let position = match raw_pos {
        None => "bottom".to_string(),
        Some("center") => "middle".to_string(),
        Some(p) if CAPTION_POSITIONS.contains(&p) => p.to_string(),
        Some(_) => {
            return Err(fail_captions(format!(
                "position must be one of {}.",
                CAPTION_POSITIONS.join(", ")
            )));
        }
    };
    let raw_appear = op
        .appear
        .as_deref()
        .or_else(|| look.and_then(|l| l.appear));
    let appear = match raw_appear {
        None => "cut".to_string(),
        Some(a) if CAPTION_APPEARS.contains(&a) => a.to_string(),
        Some(_) => {
            return Err(fail_captions(format!(
                "appear must be one of {}.",
                CAPTION_APPEARS.join(", ")
            )));
        }
    };
    let shadow = look.is_some_and(|l| l.shadow) && is_light_fill(&fill);
    Ok(CaptionStyle {
        font_size,
        font_family,
        font_weight,
        fill,
        box_color,
        position,
        appear,
        shadow,
        pad_x: (font_size * 0.5).round(),
        pad_y: (font_size * 0.3).round(),
    })
}

fn make_caption_text_layer(text: &str, style: &CaptionStyle, measurer: &dyn TextMeasurer) -> Layer {
    let mut layer = create_layer(LayerType::Text);
    layer.text = text.to_string();
    layer.font_family = style.font_family.clone();
    layer.font_size = style.font_size;
    layer.font_weight = style.font_weight;
    layer.fill = Paint::Solid(style.fill.clone());
    layer.line_height = 1.2;
    layer.text_align = TextAlign::Center;
    layer.text_resize = TextResize::WidthHeight;
    layer.role = Some(LayerRole::Caption);
    if style.shadow {
        layer.shadow = Some(make_shadow(
            "#000000A6",
            0.0,
            (style.font_size * 0.05).round(),
            (style.font_size * 0.3).round(),
        ));
    }
    let metrics = measurer.measure(&layer);
    layer.width = metrics.width;
    layer.height = metrics.height;
    layer
}

fn make_word_layer(
    text: &str,
    font_size: f64,
    style: &CaptionStyle,
    upper: bool,
    fill: &str,
    accented: bool,
    measurer: &dyn TextMeasurer,
) -> Layer {
    let mut layer = create_layer(LayerType::Text);
    layer.text = text.to_string();
    layer.font_family = style.font_family.clone();
    layer.font_size = font_size;
    layer.font_weight = style.font_weight;
    layer.fill = Paint::Solid(fill.to_string());
    layer.line_height = 1.15;
    layer.text_align = TextAlign::Center;
    layer.text_resize = TextResize::WidthHeight;
    layer.role = Some(LayerRole::Caption);
    layer.text_case = if upper {
        TextCase::Upper
    } else {
        TextCase::Normal
    };
    if style.box_color.is_none() && is_light_fill(fill) {
        let shadow = if accented {
            make_shadow(
                "#000000F2",
                0.0,
                (font_size * 0.04).round(),
                (font_size * 0.12).round(),
            )
        } else {
            make_shadow(
                "#00000099",
                0.0,
                (font_size * 0.04).round(),
                (font_size * 0.14).round(),
            )
        };
        layer.shadow = Some(shadow);
    }
    let metrics = measurer.measure(&layer);
    layer.width = metrics.width;
    layer.height = metrics.height;
    layer
}

struct PlacedWordLayer {
    layer: Layer,
    x: f64,
    y: f64,
}

#[allow(clippy::too_many_arguments)]
fn layout_phrase(
    phrase: &[CaptionWord],
    key: Option<usize>,
    style: &CaptionStyle,
    upper: bool,
    highlight: bool,
    room: f64,
    accent: &str,
    most: usize,
    measurer: &dyn TextMeasurer,
) -> (Vec<PlacedWordLayer>, f64, f64, f64) {
    let mut scale = 1.0_f64;
    loop {
        let font_size = (style.font_size * scale).round().max(8.0);
        let space = font_size * 0.3;
        let words: Vec<Layer> = phrase
            .iter()
            .enumerate()
            .map(|(idx, w)| {
                let is_key = key == Some(idx);
                let w_size = if is_key {
                    (font_size * 1.18).round()
                } else {
                    font_size
                };
                let w_fill = if is_key { accent } else { style.fill.as_str() };
                make_word_layer(
                    &w.text,
                    w_size,
                    style,
                    upper,
                    w_fill,
                    is_key || highlight,
                    measurer,
                )
            })
            .collect();

        struct LineRow {
            items: Vec<usize>,
            width: f64,
        }
        let mut lines: Vec<LineRow> = Vec::new();
        for (idx, layer) in words.iter().enumerate() {
            if let Some(last) = lines.last_mut()
                && last.width + space + layer.width <= room {
                    last.items.push(idx);
                    last.width += space + layer.width;
                    continue;
                }
            lines.push(LineRow {
                items: vec![idx],
                width: layer.width,
            });
        }
        let widest = lines.iter().map(|l| l.width).fold(0.0_f64, f64::max);
        if (lines.len() <= most && widest <= room) || scale < 0.5 {
            let width = widest.ceil();
            let mut y = 0.0_f64;
            let mut placed: Vec<Option<PlacedWordLayer>> = (0..words.len()).map(|_| None).collect();
            for row in &lines {
                let tall = row
                    .items
                    .iter()
                    .map(|&i| words[i].height)
                    .fold(0.0_f64, f64::max);
                let mut x = (width - row.width) / 2.0;
                for &idx in &row.items {
                    let w_h = words[idx].height;
                    let w_w = words[idx].width;
                    placed[idx] = Some(PlacedWordLayer {
                        layer: words[idx].clone(),
                        x: x.round(),
                        y: (y + tall - w_h).round(),
                    });
                    x += w_w + space;
                }
                y += tall * 0.92;
            }
            let out = placed.into_iter().flatten().collect();
            return (out, width, (y / 0.92).ceil(), font_size);
        }
        scale *= 0.9;
    }
}

#[allow(clippy::too_many_arguments)]
fn build_hook_layer(
    text: &str,
    scene: &Scene,
    style: &CaptionStyle,
    upper: bool,
    name: &str,
    parent_id: &str,
    start: f64,
    end: f64,
    reduced: bool,
    measurer: &dyn TextMeasurer,
) -> Option<Layer> {
    let safe = safe_rect(scene);
    let room = ((safe.x1 - safe.x0) * 0.92).round();
    let floor = type_limits_headline(scene).ceil();
    let mut font_size = (scene.height * 0.085).min(scene.width * 0.12).round();
    let light_frame = on_light_frame(scene);
    let mut layer;
    loop {
        if font_size < floor {
            return None;
        }
        layer = create_layer(LayerType::Text);
        layer.name = format!("{name}-hook");
        layer.parent_id = Some(parent_id.to_string());
        layer.text = text.to_string();
        layer.font_family = style.font_family.clone();
        layer.font_size = font_size;
        layer.font_weight = style.font_weight;
        layer.fill = Paint::Solid(if light_frame {
            DARK_FILL.to_string()
        } else {
            "#FFFFFF".to_string()
        });
        layer.line_height = 1.05;
        layer.text_align = TextAlign::Center;
        layer.text_resize = TextResize::Height;
        layer.width = room;
        layer.role = Some(LayerRole::Headline);
        layer.text_case = if upper {
            TextCase::Upper
        } else {
            TextCase::Normal
        };
        layer.letter_spacing = -1.0;
        if !light_frame {
            layer.shadow = Some(make_shadow(
                "#00000099",
                0.0,
                4.0,
                (font_size * 0.16).round(),
            ));
        }
        let metrics = measurer.measure(&layer);
        layer.height = metrics.height.ceil();
        if metrics.line_count <= 3 {
            break;
        }
        font_size = (font_size * 0.9).round();
    }
    layer.x = ((scene.width - layer.width) / 2.0).round();
    layer.y = safe.y0.max(scene.height * 0.3 - layer.height / 2.0).round();
    let mut anims = Vec::new();
    if start > 0.0 {
        anims.push(make_visibility_anim(true, start));
    }
    if reduced {
        anims.push(make_fade_in(start, 0.2, None));
    } else {
        anims.push(make_fade_in(
            start,
            0.5,
            Some((layer.y + (font_size * 0.3).round(), layer.y)),
        ));
    }
    if end < scene.duration {
        anims.push(make_visibility_anim(false, end));
    }
    layer.animations = anims;
    Some(layer)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookReport {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechCaptionMeta {
    pub layer: String,
    pub words: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_out: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_found: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProblemSummary {
    pub count: usize,
    pub first: PageProblemItem,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptionsReport {
    pub name: String,
    pub format: String,
    pub events: usize,
    pub pages: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lengthened: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trimmed: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed: Option<usize>,
    pub cues: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech: Option<SpeechCaptionMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phrases: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_in_silences: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook: Option<HookReport>,
    pub font_size: f64,
    pub first: f64,
    pub last: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<ProblemSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short: Option<ProblemSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long: Option<ProblemSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<ProblemSummary>,
    #[serde(default)]
    pub replaced: bool,
}

/// Complete planned caption output (`planCaptions`).
#[derive(Debug, Clone, PartialEq)]
pub struct CaptionPlan {
    pub layers: Vec<Layer>,
    pub pages: Vec<CaptionPage>,
    pub cues: Vec<Cue>,
    pub report: CaptionsReport,
}

type PhraseCaptionsOutput = (Vec<Layer>, Vec<CaptionPage>, Option<usize>, Option<HookReport>);

#[allow(clippy::too_many_arguments)]
fn build_phrase_captions(
    words: &[CaptionWord],
    scene: &Scene,
    style: &CaptionStyle,
    look: &CaptionLookSpec,
    fps: f64,
    name: &str,
    parent_id: &str,
    bounds: (f64, f64),
    op: &AddCaptionsOp,
    measurer: &dyn TextMeasurer,
) -> Result<PhraseCaptionsOutput, AudioPlanError> {
    let default_accent = if style.box_color.is_none() && !is_light_fill(&style.fill) {
        DEEP_ACCENT
    } else {
        DEFAULT_ACCENT
    };
    let accent = op.accent.as_deref().unwrap_or(default_accent);
    if !is_hex_color(accent, false) {
        return Err(fail_captions(
            "accent must be a hex color such as #FFD84D.",
        ));
    }
    let keywords: Option<HashSet<String>> = op
        .keywords
        .as_ref()
        .map(|list| list.iter().map(|w| plain_ascii_word(w)).collect());

    let reduced = op.reduced == Some(true)
        || scene
            .composition
            .as_ref()
            .and_then(|c| c.get("reduced"))
            .and_then(|v| v.as_bool())
            == Some(true);
    let gap = 2.0 / fps;
    let mut layers = Vec::new();
    let mut rest: Vec<CaptionWord> = words.to_vec();
    let mut hook_report: Option<HookReport> = None;

    let hook_opt = op
        .hook
        .clone()
        .unwrap_or(CaptionHookOption::Flag(look.hook));
    match hook_opt {
        CaptionHookOption::Flag(false) => {}
        CaptionHookOption::Flag(true) => {
            let mut first: Vec<CaptionWord> = Vec::new();
            for w in words {
                first.push(w.clone());
                if first.len() >= HOOK_WORDS || phrase_sentence_end(w) {
                    break;
                }
            }
            let mut placed_hook: Option<(Layer, String, f64, f64)> = None;
            while !first.is_empty() {
                let text = phrase_text(&first)
                    .trim_end_matches(['.', ',', ';', ':'])
                    .to_string();
                let start = first[0].start;
                let end = bounds.1.min(
                    (first.last().unwrap().end + HOLD)
                        .max(start + 1.2)
                        .max(start + read_seconds(&text)),
                );
                if let Some(layer) = build_hook_layer(
                    &text,
                    scene,
                    style,
                    look.upper,
                    name,
                    parent_id,
                    start,
                    end,
                    reduced,
                    measurer,
                ) {
                    rest = words[first.len()..].to_vec();
                    placed_hook = Some((layer, text, start, end));
                    break;
                }
                first.pop();
            }
            let Some((layer, text, start, end)) = placed_hook else {
                return Err(fail_captions(
                    "hook is too long to show in 3 lines at a readable size; shorten it.",
                ));
            };
            layers.push(layer);
            hook_report = Some(HookReport {
                text,
                start: round3(start),
                end: round3(end),
            });
            rest.retain(|w| w.start >= end);
        }
        CaptionHookOption::Text(ref text) => {
            if text.trim().is_empty() || text.chars().count() > 80 {
                return Err(fail_captions(
                    "hook must be true, false or a line of up to 80 characters.",
                ));
            }
            let start = bounds.0;
            let end = bounds.1.min(start + HOOK_SECONDS);
            let layer = build_hook_layer(
                text,
                scene,
                style,
                look.upper,
                name,
                parent_id,
                start,
                end,
                reduced,
                measurer,
            )
            .ok_or_else(|| {
                fail_captions("hook is too long to show in 3 lines at a readable size; shorten it.")
            })?;
            layers.push(layer);
            hook_report = Some(HookReport {
                text: text.clone(),
                start: round3(start),
                end: round3(end),
            });
            rest.retain(|w| w.start >= end);
        }
    }

    let safe = safe_rect(scene);
    let room = (safe.x1 - safe.x0) * 0.88
        - if style.box_color.is_some() {
            2.0 * style.pad_x
        } else {
            0.0
        };
    let most = if scene.height > scene.width { 3 } else { 2 };
    let enter_dur = |fresh: bool| -> f64 {
        let anims = group_entrance(look.enter, 0.0, 0.0, 0.0, reduced, fresh);
        let fade_dur = anims
            .iter()
            .find_map(|a| match a {
                Animation::In(t) | Animation::Custom(t)
                    if t.from.get("opacity").and_then(|v| v.as_f64()) == Some(0.0) =>
                {
                    Some(t.duration)
                }
                _ => None,
            })
            .unwrap_or(0.15);
        fade_dur + 1.0 / fps
    };

    let from_time = hook_report.as_ref().map_or(bounds.0, |h| h.end + gap);
    let grouped = phrases_of(&rest, look.words);
    let phrases = readable_phrases(&grouped, look.words, enter_dur, from_time, gap);

    let mut shown = Vec::with_capacity(phrases.len());
    let mut silences = 0usize;
    let mut free = from_time;
    let mut fresh = true;

    for (idx, phrase) in phrases.iter().enumerate() {
        let start = phrase[0].start.max(free);
        let next = phrases
            .get(idx + 1)
            .map_or(bounds.1 + gap, |p| p[0].start);
        let spoken = phrase.last().unwrap().end;
        let silent = next - spoken >= SILENCE;
        let mut end = if silent {
            (spoken + HOLD).min(next - gap)
        } else {
            next - gap
        };
        if silent && idx + 1 < phrases.len() {
            silences += 1;
        }
        let key = if look.keyword {
            keyword_index(phrase, keywords.as_ref())
        } else {
            None
        };

        let own = style.box_color.is_none() && look.fill.is_none() && op.fill.is_none();
        let light = own && light_behind(scene, start, end);
        let mut look_style = style.clone();
        if own {
            look_style.fill = if light {
                DARK_FILL.to_string()
            } else {
                "#FFFFFF".to_string()
            };
        }
        let phrase_accent = if own && op.accent.is_none() {
            if light { DEEP_ACCENT } else { DEFAULT_ACCENT }
        } else {
            accent
        };

        let (placed_words, laid_w, laid_h, laid_font_size) = layout_phrase(
            phrase,
            key,
            &look_style,
            look.upper,
            look.highlight,
            room,
            phrase_accent,
            most,
            measurer,
        );
        let (pad_x, pad_y) = if style.box_color.is_some() {
            (style.pad_x, style.pad_y)
        } else {
            (0.0, 0.0)
        };
        let width = laid_w + 2.0 * pad_x;
        let height = laid_h + 2.0 * pad_y;
        let y = block_top(scene, look.position, height).round();

        let mut group = create_layer(LayerType::Group);
        group.name = format!("{name}-{}", idx + 1);
        group.parent_id = Some(parent_id.to_string());
        group.x = ((scene.width - width) / 2.0).round();
        group.y = y;
        group.width = width;
        group.height = height;
        group.fill = Paint::Solid(
            style
                .box_color
                .clone()
                .unwrap_or_else(|| "#000000".to_string()),
        );
        group.fill_enabled = style.box_color.is_some();
        group.radius = (style.font_size * 0.22).round();

        let entrance = group_entrance(look.enter, start, y, laid_font_size, reduced, fresh);
        let p_text = phrase_text(phrase);
        end = bounds
            .1
            .min(end.max(start + enter_dur(fresh) + read_seconds(&p_text)));
        free = end + gap;

        let mut group_anims = Vec::new();
        if start > 0.0 {
            group_anims.push(make_visibility_anim(true, start));
        }
        group_anims.extend(entrance);
        if end < scene.duration {
            group_anims.push(make_visibility_anim(false, end));
        }
        group.animations = group_anims;
        let group_id = group.id.clone();
        layers.push(group);
        fresh = silent;

        let word_in = |at: usize| -> f64 {
            (if reduced {
                0.0
            } else if key == Some(at) {
                0.28
            } else {
                0.08
            }) + 1.0 / fps
        };
        let mut reveals: Vec<f64> = phrase
            .iter()
            .enumerate()
            .map(|(at, w)| start.max(w.start.min(end - word_in(at) - read_seconds(&w.text))))
            .collect();
        for at in (0..reveals.len().saturating_sub(1)).rev() {
            reveals[at] = reveals[at].min(reveals[at + 1]);
        }

        for (at, pw) in placed_words.into_iter().enumerate() {
            let word = &phrase[at];
            let reveal = reveals[at];
            let mut child = pw.layer;
            child.id = new_id();
            child.name = format!("{name}-{}-{}", idx + 1, at + 1);
            child.parent_id = Some(group_id.clone());
            child.x = pw.x + pad_x;
            child.y = pw.y + pad_y;
            child.animations.clear();
            if look.reveal_word && reveal > start {
                child.animations.push(make_visibility_anim(true, round3(reveal)));
                if !reduced {
                    child.animations.push(make_fade_in(
                        reveal,
                        0.08,
                        Some((child.y + (laid_font_size * 0.12).round(), child.y)),
                    ));
                }
            }
            if key == Some(at) && !reduced {
                child
                    .animations
                    .push(make_pop_in(start.max(reveal), 0.6, 0.28));
            }
            if look.highlight && word.start < end {
                let on = start.max(word.start);
                let off = end.min(phrase.get(at + 1).map_or(end, |nw| nw.start));
                child
                    .animations
                    .push(make_color_to(on, &look_style.fill, phrase_accent));
                if off < end {
                    child
                        .animations
                        .push(make_color_to(off, phrase_accent, &look_style.fill));
                }
            }
            layers.push(child);
        }

        shown.push(CaptionPage {
            start: round3(start),
            end: round3(end),
            text: p_text,
            words: Some(phrase.clone()),
            event: None,
        });
    }

    Ok((
        layers,
        shown,
        if silences > 0 { Some(silences) } else { None },
        hook_report,
    ))
}

fn build_page_layers(
    page: &CaptionPage,
    idx: usize,
    scene: &Scene,
    style: &CaptionStyle,
    name: &str,
    parent_id: &str,
    measurer: &dyn TextMeasurer,
) -> Vec<Layer> {
    let mut text = make_caption_text_layer(&page.text, style, measurer);
    let width = text.width + 2.0 * style.pad_x;
    let height = text.height + 2.0 * style.pad_y;
    let safe = safe_rect(scene);
    let y = match style.position.as_str() {
        "top" => safe.y0 + scene.height * 0.01,
        "middle" => (scene.height - height) / 2.0,
        _ => safe.y1 - scene.height * 0.01 - height,
    };
    let mut group = create_layer(LayerType::Group);
    group.name = format!("{name}-{}", idx + 1);
    group.parent_id = Some(parent_id.to_string());
    group.x = ((scene.width - width) / 2.0).round();
    group.y = y.round();
    group.width = width;
    group.height = height;
    group.fill = Paint::Solid(
        style
            .box_color
            .clone()
            .unwrap_or_else(|| "#000000".to_string()),
    );
    group.fill_enabled = style.box_color.is_some();
    group.radius = (style.font_size * 0.25).round();

    let mut anims = Vec::new();
    if page.start > 0.0 {
        anims.push(make_visibility_anim(true, page.start));
    }
    if style.appear == "fade" {
        let spare = page.end
            - page.start
            - (caption_characters(&page.text) as f64 / 20.0).max(20.0 / 30.0);
        let fade_in = round3(FADE_IN_SECONDS.min(spare / (1.0 + FADE_OUT_SHARE)));
        if fade_in >= 0.1 {
            let fade_out = round3(fade_in * FADE_OUT_SHARE);
            if let Ok(mut fi) = preset_animation("fade-in", &group, page.start, new_id()) {
                if let Animation::In(ref mut t) = fi {
                    t.duration = fade_in;
                }
                anims.push(fi);
            }
            if page.end < scene.duration
                && let Ok(mut fo) =
                    preset_animation("fade-out", &group, round3(page.end - fade_out), new_id())
                {
                    if let Animation::Out(ref mut t) = fo {
                        t.duration = fade_out;
                    }
                    anims.push(fo);
                }
        }
    }
    if page.end < scene.duration {
        anims.push(make_visibility_anim(false, page.end));
    }
    group.animations = anims;

    text.id = new_id();
    text.name = format!("{name}-{}-text", idx + 1);
    text.parent_id = Some(group.id.clone());
    text.x = style.pad_x;
    text.y = style.pad_y;
    vec![group, text]
}

/// Plan `add_captions` without modifying `document` (`planCaptions`).
pub fn plan_captions(
    document: &Document,
    scene: &Scene,
    given: &AddCaptionsOp,
    fps: f64,
    span: Option<(f64, f64)>,
    measurer: &dyn TextMeasurer,
) -> Result<CaptionPlan, AudioPlanError> {
    let fps = if fps > 0.0 { fps } else { 30.0 };
    let mut op = given.clone();
    let mut speech_meta: Option<SpeechCaptionMeta> = None;

    if let Some(speech_id) = op.speech_id.clone() {
        if op.text.is_some() || op.words.is_some() || op.layer_id.is_some() {
            return Err(fail_captions(
                "speech takes its words from the voice's transcript; leave out text, words and layerId.",
            ));
        }
        let voice = scene.layers.iter().find(|l| l.id == speech_id);
        let pieces = check_speech_layer(scene, voice, "add_captions")?;
        let transcript = check_transcript(op.transcript.as_ref(), "add_captions")?;
        let sw = speech_words(scene, &pieces, transcript);
        let found = caption_words_from_speech(&sw, &op.fix)?;
        if found.words.is_empty() {
            return Err(fail_captions(format!(
                "no words of \"{}\" play in this scene.",
                pieces[0].name
            )));
        }
        for (label, val) in [("from", op.from), ("to", op.to)] {
            if let Some(v) = val
                && (!v.is_finite() || v < 0.0) {
                    return Err(fail_captions(format!(
                        "{label} must be a number of seconds, 0 or more."
                    )));
                }
        }
        let words: Vec<CaptionWord> = found
            .words
            .into_iter()
            .filter(|w| {
                op.from.is_none_or(|f| w.start >= f - 1e-6)
                    && op.to.is_none_or(|t| w.start < t - 1e-6)
            })
            .collect();
        if words.is_empty() {
            return Err(fail_captions(format!(
                "\"{}\" has no sung or spoken words between {} s and {} s of this scene.",
                pieces[0].name,
                round3(op.from.unwrap_or(0.0)),
                round3(op.to.unwrap_or(scene.duration))
            )));
        }
        speech_meta = Some(SpeechCaptionMeta {
            layer: pieces[0].name.clone(),
            words: words.len(),
            fixed: (found.fixed > 0).then_some(found.fixed),
            left_out: (found.left > 0).then(|| format!("{} filler or unclear", found.left)),
            not_found: found.unused,
        });
        op.words = Some(words);
    } else if !op.fix.is_empty() {
        return Err(fail_captions(
            "fix goes with speech: it corrects the words of a voice layer's transcript.",
        ));
    }

    let look_spec = match &op.look {
        Some(name) => Some(caption_look_spec(name).ok_or_else(|| {
            fail_captions(format!(
                "look must be one of {}.",
                CAPTION_LOOK_NAMES.join(", ")
            ))
        })?),
        None => None,
    };
    let phrased = look_spec.is_some_and(|l| l.is_phrase);
    let style = caption_style(scene, &op)?;
    let name = op.name.clone().unwrap_or_else(|| "captions".to_string());
    let slug = cue_slug(&name, 80);
    if slug.is_empty() {
        return Err(fail_captions("name must contain letters or digits."));
    }
    let offset = match op.offset {
        Some(v) if v.is_finite() && (-36_000.0..=36_000.0).contains(&v) => v,
        Some(_) => {
            return Err(fail_captions(
                "offset must be a number from -36000 to 36000.",
            ));
        }
        None => 0.0,
    };

    // Resolve optional clip mapping (`layerId`)
    struct ClipMap<'a> {
        layer: &'a Layer,
        bounds: (f64, f64),
        from: f64,
        to: f64,
    }
    let clip: Option<ClipMap<'_>> = if let Some(ref lid) = op.layer_id {
        if op.offset.is_some() {
            return Err(fail_captions(
                "give offset or layerId, not both: with layerId the times are seconds into that layer's file.",
            ));
        }
        if let Some(ref t) = op.text
            && op.format.unwrap_or_else(|| subtitle_format(t)) == SubtitleFormat::Text {
                return Err(fail_captions(
                    "layerId places the times of a caption file or a transcript (words); plain text uses start and end on the scene's clock.",
                ));
            }
        let layer = scene
            .layers
            .iter()
            .find(|l| l.id == *lid)
            .ok_or_else(|| fail_captions(format!("layer {lid} was not found in this scene.")))?;
        if !matches!(layer.layer_type, LayerType::Video | LayerType::Audio) || layer.src.is_empty() {
            return Err(fail_captions(format!(
                "\"{}\" is a {} layer; layerId must be a video or audio layer that plays a file.",
                layer.name,
                layer.layer_type.as_str()
            )));
        }
        if is_reversed(layer) {
            return Err(fail_captions(format!(
                "\"{}\" plays its file backwards (mediaReverse), so its captions would run backwards; give times on the scene's clock instead.",
                layer.name
            )));
        }
        let range = media_playback_range(layer, scene.duration).ok_or_else(|| {
            fail_captions(format!("\"{}\" does not play inside this scene.", layer.name))
        })?;
        let from = media_sound_time(layer, range.start);
        let to = layer.media_offset.max(0.0) + file_seconds_played(layer, range.end - layer.media_start);
        Some(ClipMap {
            layer,
            bounds: (range.start, range.end),
            from,
            to,
        })
    } else {
        None
    };

    let bounds = clip.as_ref().map_or((0.0, scene.duration), |c| c.bounds);
    let place = |time: f64| -> f64 {
        if let Some(ref c) = clip {
            if time < c.from {
                c.bounds.0 - (c.from - time)
            } else if time > c.to {
                c.bounds.1 + (time - c.to)
            } else {
                round3(media_scene_time(c.layer, time).unwrap_or(c.bounds.0))
            }
        } else {
            round3(time + offset)
        }
    };

    // Fit predicate
    let safe = safe_rect(scene);
    let widest = safe.x1 - safe.x0 - 2.0 * style.pad_x;
    let mut fit_cache: HashMap<String, bool> = HashMap::new();
    let mut fits = |line: &str| -> bool {
        if phrased {
            return true;
        }
        if let Some(&cached) = fit_cache.get(line) {
            return cached;
        }
        let ok = make_caption_text_layer(line, &style, measurer).width <= widest;
        fit_cache.insert(line.to_string(), ok);
        ok
    };

    if op.file.is_some() && op.text.is_none() {
        return Err(fail_captions(
            "file is read by the kino command line and the MCP tools; over HTTP, send the file's text as text.",
        ));
    }
    let has_text = op.text.is_some();
    let has_words = op.words.is_some();
    if has_text == has_words {
        return Err(fail_captions(
            "give either text (an SRT or WebVTT file's text, or plain text) or words [{text, start, end}].",
        ));
    }
    let timing = op.timing.as_deref().unwrap_or("source");
    if !CAPTION_TIMINGS.contains(&timing) {
        return Err(fail_captions(format!(
            "timing must be one of {}.",
            CAPTION_TIMINGS.join(", ")
        )));
    }

    let (paged, event_count, format_label) = if let Some(ref ws) = op.words {
        if ws.is_empty() || ws.len() > 20_000 {
            return Err(fail_captions(
                "words must be a list of 1 to 20000 {text, start, end}.",
            ));
        }
        (
            page_words(ws, fps, SUBTITLE_LIMITS, span, &mut fits)?,
            ws.len(),
            "words".to_string(),
        )
    } else {
        let text = op.text.as_deref().unwrap();
        let fmt = op.format.unwrap_or_else(|| subtitle_format(text));
        if fmt == SubtitleFormat::Text {
            let start = op.start.unwrap_or(0.0);
            let end = op.end.unwrap_or(scene.duration);
            if !start.is_finite() || start < 0.0 || start > scene.duration {
                return Err(fail_captions(format!(
                    "start must be a number from 0 to {}.",
                    scene.duration
                )));
            }
            if !end.is_finite() || end < 0.0 || end > scene.duration {
                return Err(fail_captions(format!(
                    "end must be a number from 0 to {}.",
                    scene.duration
                )));
            }
            (
                page_script(text, start, end, fps, SUBTITLE_LIMITS, &mut fits)?,
                1,
                "text".to_string(),
            )
        } else {
            let events = parse_subtitles(text, Some(fmt))?;
            let count = events.len();
            (
                page_events(&events, fps, timing, SUBTITLE_LIMITS, &mut fits)?,
                count,
                fmt.as_str().to_string(),
            )
        }
    };

    let minimum = 1.0 / fps;
    let mut dropped = 0usize;
    let mut cut = 0usize;
    let mut pages = Vec::new();
    for p in &paged.pages {
        let start = place(p.start);
        let end = place(p.end);
        let shown_start = bounds.0.max(start);
        let shown_end = bounds.1.min(end);
        if shown_end - shown_start < minimum - 1e-9 {
            dropped += 1;
            continue;
        }
        if (shown_start - start).abs() > 1e-12 || (shown_end - end).abs() > 1e-12 {
            cut += 1;
        }
        let words = p.words.as_ref().map(|ws| {
            ws.iter()
                .map(|w| CaptionWord {
                    text: w.text.clone(),
                    start: place(w.start),
                    end: place(w.end),
                })
                .filter(|w| w.start >= bounds.0 && w.start <= bounds.1)
                .collect::<Vec<_>>()
        });
        pages.push(CaptionPage {
            start: shown_start,
            end: shown_end,
            text: p.text.clone(),
            words: words.filter(|ws| !ws.is_empty()),
            event: p.event,
        });
    }

    if pages.is_empty() {
        if let Some(ref c) = clip {
            return Err(fail_captions(format!(
                "no caption falls inside the part of \"{}\"'s file it plays ({}s to {}s).",
                c.layer.name,
                round3(c.from),
                round3(c.to)
            )));
        }
        let hint = paged.pages.first().map_or(String::new(), |first| {
            format!(
                "; the first starts at {}s, so set offset",
                round3(first.start + offset)
            )
        });
        return Err(fail_captions(format!(
            "no caption falls inside the scene (0 to {}s){hint}.",
            scene.duration
        )));
    }

    let mut container = create_layer(LayerType::Group);
    container.name = name.clone();
    container.x = 0.0;
    container.y = 0.0;
    container.width = scene.width;
    container.height = scene.height;
    let container_id = container.id.clone();

    let mut layers = vec![container];
    let mut phrases_count: Option<usize> = None;
    let mut hidden_in_silences: Option<usize> = None;
    let mut hook_report: Option<HookReport> = None;

    if let Some(ref look) = look_spec.filter(|l| l.is_phrase) {
        let all_words: Vec<CaptionWord> = pages.iter().flat_map(words_of_page).collect();
        let (phrase_layers, phrase_pages, sil, hr) = build_phrase_captions(
            &all_words,
            scene,
            &style,
            look,
            fps,
            &name,
            &container_id,
            bounds,
            &op,
            measurer,
        )?;
        layers.extend(phrase_layers);
        phrases_count = Some(phrase_pages.len());
        hidden_in_silences = sil;
        hook_report = hr;
        pages = phrase_pages;
    } else {
        for (idx, p) in pages.iter().enumerate() {
            layers.extend(build_page_layers(
                p,
                idx,
                scene,
                &style,
                &name,
                &container_id,
                measurer,
            ));
        }
    }

    let line_cues: Vec<Cue> = pages
        .iter()
        .enumerate()
        .map(|(idx, p)| make_cue(format!("{slug}-{}", idx + 1), p.start, CueKind::Line))
        .collect();
    let mut word_cues = Vec::new();
    let mut word_count = 0usize;
    for p in &pages {
        if let Some(ws) = &p.words {
            for w in ws {
                word_count += 1;
                let part = cue_slug(&w.text, 16);
                let cname = if part.is_empty() {
                    format!("{slug}-w{word_count}")
                } else {
                    format!("{slug}-w{word_count}-{part}")
                };
                word_cues.push(make_cue(cname, w.start, CueKind::Word));
            }
        }
    }
    let others = document
        .cues
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|c| !is_caption_cue(c, &slug))
        .count();
    let keep_words = others + line_cues.len() + word_cues.len() <= MAX_CUES;
    let mut cues = line_cues.clone();
    if keep_words {
        cues.extend(word_cues.clone());
    }

    let problems = if phrased {
        PageProblems::default()
    } else {
        page_problems(&pages, fps, SUBTITLE_LIMITS)
    };
    let to_summary = |list: Vec<PageProblemItem>| -> Option<ProblemSummary> {
        if list.is_empty() {
            None
        } else {
            Some(ProblemSummary {
                count: list.len(),
                first: list[0].clone(),
            })
        }
    };

    let first_t = pages.first().map_or(0.0, |p| round3(p.start));
    let last_t = pages.last().map_or(0.0, |p| round3(p.end));
    let report = CaptionsReport {
        name,
        format: format_label,
        events: event_count,
        pages: pages.len(),
        split: (paged.split > 0).then_some(paged.split),
        dropped: (dropped > 0).then_some(dropped),
        cut: (cut > 0).then_some(cut),
        lengthened: (paged.changes.lengthened > 0).then_some(paged.changes.lengthened),
        trimmed: (paged.changes.trimmed > 0).then_some(paged.changes.trimmed),
        closed: (paged.changes.closed > 0).then_some(paged.changes.closed),
        cues: cues.len(),
        note: (!word_cues.is_empty() && !keep_words).then(|| {
            format!("Word cues left out: the document can hold {MAX_CUES} cues.")
        }),
        speech: speech_meta,
        look: op.look.clone(),
        phrases: phrases_count,
        hidden_in_silences,
        hook: hook_report,
        font_size: style.font_size,
        first: first_t,
        last: last_t,
        fast: to_summary(problems.fast),
        short: to_summary(problems.short),
        long: to_summary(problems.long),
        gap: to_summary(problems.gap),
        replaced: false,
    };

    Ok(CaptionPlan {
        layers,
        pages,
        cues,
        report,
    })
}

fn remove_caption_group(scene: &mut Scene, name: &str) -> bool {
    let Some(group_id) = scene
        .layers
        .iter()
        .find(|l| l.layer_type == LayerType::Group && l.parent_id.is_none() && l.name == name)
        .map(|l| l.id.clone())
    else {
        return false;
    };
    let mut removed: HashSet<String> = HashSet::new();
    removed.insert(group_id);
    let mut grew = true;
    while grew {
        grew = false;
        for layer in &scene.layers {
            if let Some(ref pid) = layer.parent_id
                && removed.contains(pid) && !removed.contains(&layer.id) {
                    removed.insert(layer.id.clone());
                    grew = true;
                }
        }
    }
    scene.layers.retain(|l| !removed.contains(&l.id));
    true
}

/// Apply `add_captions` to `document` in place (`applyAddCaptions`).
/// For `replace: Some("placeholders")`, delegates to `apply_placeholder_lyrics`.
pub fn apply_add_captions(
    document: &mut Document,
    op: &AddCaptionsOp,
    fps: f64,
    span: Option<(f64, f64)>,
    measurer: &dyn TextMeasurer,
) -> Result<CaptionsReport, AudioPlanError> {
    let scene_idx = document
        .scenes
        .iter()
        .position(|s| s.id == op.scene_id)
        .ok_or_else(|| AudioPlanError::Plan(format!("Scene {} was not found.", op.scene_id)))?;

    let plan = plan_captions(
        document,
        &document.scenes[scene_idx],
        op,
        fps,
        span,
        measurer,
    )?;
    let replaced = remove_caption_group(&mut document.scenes[scene_idx], &plan.report.name);
    document.scenes[scene_idx].layers.extend(plan.layers);

    let slug = cue_slug(&plan.report.name, 80);
    let old: Vec<String> = document
        .cues
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|c| is_caption_cue(c, &slug))
        .map(|c| c.name.clone())
        .collect();
    let next = with_cues(
        document.cues.as_deref(),
        plan.cues,
        &RemoveCuesFilter {
            kinds: Vec::new(),
            prefix: None,
            names: old,
        },
    );
    document.cues = if next.is_empty() { None } else { Some(next) };

    let mut report = plan.report;
    report.replaced = replaced;
    Ok(report)
}

// ---------------------------------------------------------------- placeholderText.js

const STAND_IN_WORDS: &[&str] = &[
    "lyric", "lyrics", "caption", "title", "text", "headline", "heading", "subtitle", "subhead",
    "line", "label",
];
const REPEATED_WORDS: &[&str] = &[
    "item", "sample", "example", "demo", "test", "dummy", "foo", "slide", "point", "bullet",
    "feature", "name", "word", "quote",
];
const BARE_PHRASES: &[&str] = &[
    "headline",
    "heading",
    "subheadline",
    "subhead",
    "subtitle",
    "placeholder",
    "tbd",
    "tba",
    "todo",
];
const EXTRA_HERE_WORDS: &[&str] = &["copy", "tagline", "message", "name"];

fn normalize_placeholder_text(text: &str) -> String {
    text.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_number_token(tok: &str) -> bool {
    let digits = tok.strip_prefix('#').unwrap_or(tok);
    !digits.is_empty() && digits.len() <= 3 && digits.chars().all(|c| c.is_ascii_digit())
}

fn is_stand_in_word(w: &str) -> bool {
    STAND_IN_WORDS.contains(&w)
}

fn is_stand_in_or_repeated(w: &str) -> bool {
    STAND_IN_WORDS.contains(&w) || REPEATED_WORDS.contains(&w)
}

fn is_here_noun(w: &str) -> bool {
    STAND_IN_WORDS.contains(&w) || EXTRA_HERE_WORDS.contains(&w)
}

fn contains_word_phrase(haystack: &str, phrase: &str) -> bool {
    let bytes = haystack.as_bytes();
    let plen = phrase.len();
    let mut off = 0;
    while let Some(pos) = haystack[off..].find(phrase) {
        let start = off + pos;
        let end = start + plen;
        let left_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        off = start + 1;
    }
    false
}

/// Explain why `text` is a stand-in placeholder, or `None` (`placeholderText`).
pub fn placeholder_text(text: &str) -> Option<&'static str> {
    let value = normalize_placeholder_text(text);
    if value.is_empty() {
        return None;
    }
    if contains_word_phrase(&value, "lorem ipsum") || contains_word_phrase(&value, "dolor sit amet")
    {
        return Some("lorem ipsum");
    }
    let parts: Vec<&str> = value.split(' ').collect();
    // NUMBERED: 1..=2 STAND_IN_WORDS + #?\d{1,3}
    if (parts.len() == 2 || parts.len() == 3)
        && is_number_token(parts[parts.len() - 1])
        && parts[..parts.len() - 1].iter().all(|w| is_stand_in_word(w))
    {
        return Some("a numbered stand-in");
    }
    // BARE: word (+ optional "text"), or xxx+
    let is_xxx = |w: &str| w.len() >= 3 && w.chars().all(|c| c == 'x');
    if (parts.len() == 1 && (BARE_PHRASES.contains(&parts[0]) || is_xxx(parts[0])))
        || (parts.len() == 2
            && parts[1] == "text"
            && (BARE_PHRASES.contains(&parts[0]) || is_xxx(parts[0])))
    {
        return Some("a stand-in phrase");
    }
    // SAYS_HERE: "<noun> here" or "(your|insert|add|enter|type) [your] <noun> [here]"
    if parts.len() == 2 && is_here_noun(parts[0]) && parts[1] == "here" {
        return Some("a stand-in phrase");
    }
    if parts.len() >= 2 && matches!(parts[0], "your" | "insert" | "add" | "enter" | "type") {
        let mut idx = 1;
        if idx < parts.len() && parts[idx] == "your" {
            idx += 1;
        }
        if idx < parts.len() && is_here_noun(parts[idx]) {
            idx += 1;
            if idx == parts.len() || (idx + 1 == parts.len() && parts[idx] == "here") {
                return Some("a stand-in phrase");
            }
        }
    }
    // BRACKETED: "[...]" or ANGLED: "<...>"
    if value.starts_with('[') && value.ends_with(']') && value.len() >= 3 {
        let inner = &value[1..value.len() - 1];
        let iparts: Vec<&str> = inner.split(' ').collect();
        let last_num = iparts
            .last()
            .is_some_and(|t| !t.is_empty() && t.len() <= 3 && t.chars().all(|c| c.is_ascii_digit()));
        let core = if last_num && iparts.len() >= 2 {
            &iparts[..iparts.len() - 1]
        } else {
            &iparts[..]
        };
        if core.len() == 1 && (is_stand_in_word(core[0]) || matches!(core[0], "name" | "placeholder"))
        {
            return Some("a bracketed stand-in");
        }
        if core.len() >= 2 && core[0] == "your" {
            let rest = core[1..].join(" ");
            if (2..=20).contains(&rest.len())
                && rest.chars().all(|c| c.is_ascii_lowercase() || c == ' ')
            {
                return Some("a bracketed stand-in");
            }
        }
    }
    if value.starts_with('<') && value.ends_with('>') && value.len() >= 3 && value.len() <= 42 {
        let inner = &value[1..value.len() - 1];
        if !inner.contains('<') && !inner.contains('>') {
            return Some("a bracketed stand-in");
        }
    }
    None
}

/// Stem of a numbered placeholder (`"item 1"` -> `Some("item")`) (`numberedStem`).
pub fn numbered_stem(text: &str) -> Option<String> {
    let value = normalize_placeholder_text(text);
    let parts: Vec<&str> = value.split(' ').collect();
    if (parts.len() == 2 || parts.len() == 3)
        && is_number_token(parts[parts.len() - 1])
        && parts[..parts.len() - 1]
            .iter()
            .all(|w| is_stand_in_or_repeated(w))
    {
        return Some(parts[..parts.len() - 1].join(" "));
    }
    None
}

/// One detected placeholder layer entry (`placeholdersIn`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaceholderMatch {
    pub id: String,
    pub text: String,
    pub why: String,
}

/// Find all stand-in text layers (`placeholdersIn`).
pub fn placeholders_in(texts: &[(String, String)]) -> Vec<PlaceholderMatch> {
    let mut found: Vec<PlaceholderMatch> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (id, text) in texts {
        if let Some(why) = placeholder_text(text) {
            seen.insert(id.clone());
            found.push(PlaceholderMatch {
                id: id.clone(),
                text: text.clone(),
                why: why.to_string(),
            });
        }
    }
    let mut stems: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (id, text) in texts {
        if let Some(st) = numbered_stem(text) {
            stems.entry(st).or_default().push((id.clone(), text.clone()));
        }
    }
    for (st, entries) in stems {
        let distinct: HashSet<String> = entries
            .iter()
            .map(|(_, t)| normalize_placeholder_text(t))
            .collect();
        if distinct.len() >= 2 {
            for (id, text) in entries {
                if seen.insert(id.clone()) {
                    found.push(PlaceholderMatch {
                        id,
                        text,
                        why: format!("\"{st} N\" repeated with only the number changing"),
                    });
                }
            }
        }
    }
    found
}

// ---------------------------------------------------------------- lyrics.js

const MAX_LINE_WORDS: usize = 8;
const MAX_LINE_CHARACTERS: usize = 44;
const MAX_LAYER_LINES: usize = 2;
const LYRIC_PAUSE: f64 = 0.7;
const SMALLEST_FONT_SHARE: f64 = 0.45;
const MAX_SYNCED_LINES: usize = 400;
const MAX_SYNCED_CHARACTERS: usize = 200;
const COLLAPSE_RUN: usize = 7;
const COLLAPSE_MEDIAN: f64 = 0.1;
const LOOP_WORDS: usize = 6;
const TIMED_MIN: f64 = 0.2;
const SPREAD_STEP: f64 = 0.35;

/// One grouped sung line (`sungLines`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SungLine {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

fn tidy_lyric(text: &str) -> String {
    // Re-insert space if whisper glued two sentences like "late.'Cause"
    let chars: Vec<char> = text.chars().collect();
    let mut unglued = String::with_capacity(text.len() + 4);
    for i in 0..chars.len() {
        unglued.push(chars[i]);
        if i >= 1
            && chars[i - 1].is_ascii_lowercase()
            && matches!(chars[i], '.' | '?' | '!')
            && let Some(&next) = chars.get(i + 1) {
                let next_is_upper = next.is_ascii_uppercase()
                    || (matches!(next, '\'' | '"' | '\u{201C}' | '\u{2018}')
                        && chars.get(i + 2).is_some_and(|c| c.is_ascii_uppercase()));
                if next_is_upper {
                    unglued.push(' ');
                }
            }
    }
    let collapsed = unglued.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .trim_end_matches(['.', ',', ';', ':'])
        .to_string()
}

fn lyric_ends_sentence(text: &str) -> bool {
    let trimmed = text.trim_end_matches(['"', '\'', ')', ']']);
    trimmed.ends_with('.') || trimmed.ends_with('?') || trimmed.ends_with('!')
}

/// Group sung words into lines (`sungLines`).
pub fn sung_lines(words: &[CaptionWord]) -> Vec<SungLine> {
    let mut lines = Vec::new();
    let mut cur_words: Vec<&str> = Vec::new();
    let mut cur_start = 0.0_f64;
    let mut cur_end = 0.0_f64;
    let close = |cw: &mut Vec<&str>, cs: f64, ce: f64, out: &mut Vec<SungLine>| {
        if !cw.is_empty() {
            let t = tidy_lyric(&cw.join(" "));
            if !t.is_empty() {
                out.push(SungLine {
                    text: t,
                    start: cs,
                    end: ce,
                });
            }
            cw.clear();
        }
    };
    for word in words {
        let joined_len = if cur_words.is_empty() {
            word.text.chars().count()
        } else {
            cur_words.iter().map(|w| w.chars().count() + 1).sum::<usize>()
                + word.text.chars().count()
        };
        if !cur_words.is_empty()
            && (word.start - cur_end > LYRIC_PAUSE
                || cur_words.len() >= MAX_LINE_WORDS
                || joined_len > MAX_LINE_CHARACTERS)
        {
            close(&mut cur_words, cur_start, cur_end, &mut lines);
        }
        if cur_words.is_empty() {
            cur_start = word.start;
            cur_end = word.end;
        } else {
            cur_end = cur_end.max(word.end);
        }
        cur_words.push(&word.text);
        if lyric_ends_sentence(&word.text) {
            close(&mut cur_words, cur_start, cur_end, &mut lines);
        }
    }
    close(&mut cur_words, cur_start, cur_end, &mut lines);
    lines
}

fn parse_lrc_stamp(inside: &str) -> Option<f64> {
    let colon = inside.find(':')?;
    let mins_str = &inside[..colon];
    if mins_str.is_empty() || mins_str.len() > 3 || !mins_str.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let rest = &inside[colon + 1..];
    let (secs_str, frac_str) = match rest.find(['.', ':']) {
        Some(pos) => (&rest[..pos], Some(&rest[pos + 1..])),
        None => (rest, None),
    };
    if secs_str.len() != 2 || !secs_str.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let m: f64 = mins_str.parse().ok()?;
    let s: f64 = secs_str.parse().ok()?;
    let frac = match frac_str {
        Some(f) if !f.is_empty() && f.len() <= 3 && f.chars().all(|c| c.is_ascii_digit()) => {
            format!("0.{f}").parse::<f64>().ok()?
        }
        Some(_) => return None,
        None => 0.0,
    };
    Some(round3(m * 60.0 + s + frac))
}

/// Parse LRC synced lyrics (`parseSyncedLyrics`).
pub fn parse_synced_lyrics(lrc: &str) -> Vec<SyncedLyricLine> {
    let mut lines = Vec::new();
    for row in lrc.lines() {
        let mut stamps = Vec::new();
        let mut clean = String::with_capacity(row.len());
        let chars: Vec<char> = row.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '[' {
                if let Some(close_rel) = chars[i + 1..].iter().position(|&c| c == ']') {
                    let close = i + 1 + close_rel;
                    let inside: String = chars[i + 1..close].iter().collect();
                    if let Some(t) = parse_lrc_stamp(&inside) {
                        stamps.push(t);
                    }
                    i = close + 1;
                    continue;
                }
            } else if chars[i] == '<'
                && let Some(close_rel) = chars[i + 1..].iter().position(|&c| c == '>') {
                    let close = i + 1 + close_rel;
                    let inside: String = chars[i + 1..close].iter().collect();
                    if parse_lrc_stamp(&inside).is_some() {
                        i = close + 1;
                        continue;
                    }
                }
            clean.push(chars[i]);
            i += 1;
        }
        if stamps.is_empty() {
            continue;
        }
        let text: String = clean
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .trim_end_matches(['.', ',', ';', ':'])
            .chars()
            .take(MAX_SYNCED_CHARACTERS)
            .collect();
        if !text.chars().any(char::is_alphabetic) {
            continue;
        }
        for start in stamps {
            lines.push(SyncedLyricLine {
                text: text.clone(),
                start,
            });
        }
    }
    lines.sort_by(|a, b| a.start.total_cmp(&b.start));
    lines.truncate(MAX_SYNCED_LINES);
    lines
}

/// Result of `repair_sung_words`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RepairedSungWords {
    pub words: Vec<TranscriptWord>,
    pub looped: usize,
    pub spread: usize,
}

/// Repair collapsed timestamps and repeated whisper loops in sung audio (`repairSungWords`).
pub fn repair_sung_words(words: &[TranscriptWord]) -> RepairedSungWords {
    let mut flagged = vec![false; words.len()];
    if words.len() >= COLLAPSE_RUN {
        for at in 0..=(words.len() - COLLAPSE_RUN) {
            let mut lasts: Vec<f64> = words[at..at + COLLAPSE_RUN]
                .iter()
                .map(|w| w.end - w.start)
                .collect();
            lasts.sort_by(|a, b| a.total_cmp(b));
            if lasts[COLLAPSE_RUN / 2] < COLLAPSE_MEDIAN {
                for flag in flagged.iter_mut().take(at + COLLAPSE_RUN).skip(at) {
                    *flag = true;
                }
            }
        }
    }
    let tokens: Vec<String> = words.iter().map(|w| plain_ascii_word(&w.text)).collect();
    let earlier = |at: usize| -> bool {
        if at + LOOP_WORDS > tokens.len() {
            return false;
        }
        let wanted = &tokens[at..at + LOOP_WORDS];
        for from in 0..=at.saturating_sub(LOOP_WORDS) {
            if from + LOOP_WORDS <= at && &tokens[from..from + LOOP_WORDS] == wanted {
                return true;
            }
        }
        false
    };

    let mut repaired = Vec::with_capacity(words.len());
    let mut looped = 0usize;
    let mut spread = 0usize;
    let mut at = 0usize;
    while at < words.len() {
        if !flagged[at] {
            repaired.push(words[at].clone());
            at += 1;
            continue;
        }
        let mut end = at;
        while end < words.len() && flagged[end] {
            end += 1;
        }
        let mut after: Vec<TranscriptWord> = Vec::new();
        while end - at > 1 && words[end - 1].end - words[end - 1].start >= TIMED_MIN {
            end -= 1;
            after.push(words[end].clone());
        }
        after.reverse();
        while end - at > 1 && words[at].end - words[at].start >= TIMED_MIN {
            repaired.push(words[at].clone());
            at += 1;
        }
        let run_len = end - at;
        let mut is_loop = vec![false; run_len];
        if run_len >= LOOP_WORDS {
            for k in at..=(end - LOOP_WORDS) {
                if earlier(k) {
                    for j in k..k + LOOP_WORDS {
                        is_loop[j - at] = true;
                    }
                }
            }
        }
        let kept: Vec<&TranscriptWord> = words[at..end]
            .iter()
            .enumerate()
            .filter(|(i, _)| !is_loop[*i])
            .map(|(_, w)| w)
            .collect();
        looped += run_len - kept.len();
        let start = words[at].start;
        let finish = words[end - 1].end;
        let step = SPREAD_STEP.min((finish - start) / kept.len().max(1) as f64);
        for (idx, w) in kept.iter().enumerate() {
            let first = finish - (kept.len() - idx) as f64 * step;
            let mut copy = (*w).clone();
            copy.start = first;
            copy.end = first + step;
            copy.cut = Some(first);
            repaired.push(copy);
        }
        spread += kept.len();
        repaired.extend(after.iter().cloned());
        at = end + after.len();
    }
    RepairedSungWords {
        words: repaired,
        looped,
        spread,
    }
}

/// Receipt for `apply_placeholder_lyrics`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplacedLyricLayer {
    pub layer: String,
    pub was: String,
    pub text: String,
    pub shown: String,
    pub sung: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceholderLyricsReceipt {
    pub replaced: usize,
    pub layers: Vec<ReplacedLyricLayer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unfilled: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub more: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub more_lines: Vec<SungLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tight: Option<String>,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub song: Option<String>,
    pub sound: String,
    pub from: f64,
    pub to: f64,
    pub lines: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repaired: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_shown: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_out: Option<String>,
}

fn layer_window(layer: &Layer, scene: &Scene) -> (f64, f64) {
    let start = layer
        .animations
        .iter()
        .filter_map(|a| matches!(a, Animation::Show(_)).then_some(a.start()))
        .fold(f64::INFINITY, f64::min);
    let end = layer
        .animations
        .iter()
        .filter_map(|a| matches!(a, Animation::Hide(_)).then_some(a.start()))
        .fold(f64::NEG_INFINITY, f64::max);
    (
        if start.is_finite() { start } else { 0.0 },
        if end.is_finite() { end } else { scene.duration },
    )
}

fn fit_font_size(layer: &Layer, text: &str, measurer: &dyn TextMeasurer) -> (f64, bool) {
    let mut size = layer.font_size;
    let floor = layer.font_size * SMALLEST_FONT_SHARE;
    loop {
        let mut probe = layer.clone();
        probe.text = text.to_string();
        probe.font_size = size;
        let m = measurer.measure(&probe);
        let fits = m.natural_height <= layer.height + 1.0;
        if fits || size <= floor + 0.01 {
            return (size, fits);
        }
        size = floor.max((size * 0.92).floor());
    }
}

fn retime_layer(layer: &mut Layer, was: (f64, f64), start: f64, end: f64, scene_duration: f64) {
    let had_hide = layer
        .animations
        .iter()
        .any(|a| matches!(a, Animation::Hide(_)));
    let mut show: Option<Animation> = None;
    let mut hide: Option<Animation> = None;
    let mut rest: Vec<Animation> = Vec::new();
    for mut item in std::mem::take(&mut layer.animations) {
        match item {
            Animation::Show(_) => {
                if show.is_none() {
                    set_anim_start(&mut item, start);
                    show = Some(item);
                }
            }
            Animation::Hide(_) => {
                if hide.is_none() {
                    set_anim_start(&mut item, end);
                    hide = Some(item);
                }
            }
            _ => {
                let move_by = if had_hide && item.start() >= was.1 - 1e-6 {
                    end - was.1
                } else {
                    start - was.0
                };
                let next_t = round3((item.start() + move_by).clamp(0.0, scene_duration));
                set_anim_start(&mut item, next_t);
                rest.push(item);
            }
        }
    }
    let mut next = vec![show.unwrap_or_else(|| make_visibility_anim(true, start))];
    if end < scene_duration - 1e-6 {
        next.push(hide.unwrap_or_else(|| make_visibility_anim(false, end)));
    }
    next.extend(rest);
    layer.animations = next;
}

/// Replace placeholder text layers with synced lyrics or repaired whisper lines (`applyPlaceholderLyrics`).
pub fn apply_placeholder_lyrics(
    document: &mut Document,
    op: &AddCaptionsOp,
    measurer: &dyn TextMeasurer,
) -> Result<PlaceholderLyricsReceipt, AudioPlanError> {
    let scene_idx = document
        .scenes
        .iter()
        .position(|s| s.id == op.scene_id)
        .ok_or_else(|| AudioPlanError::Plan(format!("Scene {} was not found.", op.scene_id)))?;
    if op.replace.as_deref() != Some("placeholders") {
        return Err(fail_captions("replace must be \"placeholders\"."));
    }
    let speech_id = op.speech_id.as_deref().ok_or_else(|| {
        fail_captions(
            "replace needs the sound that has the words: song (its layer) or speech.",
        )
    })?;
    if op.text.is_some() || op.words.is_some() || op.layer_id.is_some() || op.file.is_some() {
        return Err(fail_captions(
            "replace takes the words from the sound's transcript; leave out text, words, layerId and file.",
        ));
    }

    let (stand_in_windows, sound_name, scene_duration, scene_id) = {
        let scene = &document.scenes[scene_idx];
        let text_pairs: Vec<(String, String)> = scene
            .layers
            .iter()
            .filter(|l| l.layer_type == LayerType::Text && layer_enabled(l))
            .map(|l| (l.id.clone(), l.text.clone()))
            .collect();
        let stand_ins = placeholders_in(&text_pairs);
        if stand_ins.is_empty() {
            return Err(fail_captions(
                "no text layer in this scene holds a stand-in (lyric line 1, caption 2, lorem ipsum, your title); drop replace to add the words as new caption layers.",
            ));
        }
        let mut windows: Vec<(String, f64, f64)> = stand_ins
            .iter()
            .filter_map(|m| {
                let l = scene.layers.iter().find(|x| x.id == m.id)?;
                let (s, e) = layer_window(l, scene);
                Some((l.id.clone(), s, e))
            })
            .collect();
        windows.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.2.total_cmp(&b.2)));
        let pieces = check_speech_layer(
            scene,
            scene.layers.iter().find(|l| l.id == speech_id),
            "add_captions",
        )?;
        (windows, pieces[0].name.clone(), scene.duration, scene.id.clone())
    };

    if let Some(ref synced) = op.lyrics {
        let from = op.from.unwrap_or_else(|| {
            stand_in_windows
                .iter()
                .map(|w| w.1)
                .fold(f64::INFINITY, f64::min)
        });
        let to = op.to.unwrap_or(scene_duration);
        for (k, v) in [("from", from), ("to", to)] {
            if !v.is_finite() || v < 0.0 {
                return Err(fail_captions(format!(
                    "{k} must be a number of seconds, 0 or more."
                )));
            }
        }
        let lines: Vec<SungLine> = {
            let scene = &document.scenes[scene_idx];
            let pieces = check_speech_layer(
                scene,
                scene.layers.iter().find(|l| l.id == speech_id),
                "add_captions",
            )?;
            let synthetic = Transcript {
                words: synced
                    .lines
                    .iter()
                    .map(|l| TranscriptWord {
                        text: l.text.clone(),
                        start: l.start,
                        end: l.start,
                        p: 1.0,
                        cut: None,
                        unclear: false,
                    })
                    .collect(),
                ..Transcript::default()
            };
            let played = speech_words(scene, &pieces, &synthetic);
            played
                .iter()
                .enumerate()
                .map(|(i, w)| SungLine {
                    text: w.text.clone(),
                    start: w.start,
                    end: played
                        .get(i + 1)
                        .map_or(scene_duration, |n| n.start.min(scene_duration)),
                })
                .filter(|l| l.start >= from - 1e-6 && l.start < to - 1e-6)
                .collect()
        };
        if lines.is_empty() {
            return Err(fail_captions(format!(
                "the song's lyrics have no line sung between {} s and {} s of this scene.",
                round3(from),
                round3(to)
            )));
        }

        let mut replaced = Vec::new();
        let mut tight = Vec::new();
        let take_count = stand_in_windows.len().min(lines.len());
        let scene = &mut document.scenes[scene_idx];
        for i in 0..take_count {
            let (ref lid, was_s, was_e) = stand_in_windows[i];
            let line = &lines[i];
            let layer = scene.layers.iter_mut().find(|l| l.id == *lid).unwrap();
            let (size, fits) = fit_font_size(layer, &line.text, measurer);
            let before = layer.text.clone();
            layer.text = line.text.clone();
            if (size - layer.font_size).abs() > 1e-9 {
                layer.font_size = size;
            }
            if !fits {
                tight.push(layer.id.clone());
            }
            retime_layer(layer, (was_s, was_e), line.start, line.end, scene_duration);
            replaced.push(ReplacedLyricLayer {
                layer: layer.id.clone(),
                was: before,
                text: line.text.clone(),
                shown: format!("{}-{} s", round3(was_s), round3(was_e)),
                sung: format!("{}-{} s", round3(line.start), round3(line.end)),
            });
        }
        let unfilled_ids: Vec<String> = stand_in_windows[take_count..]
            .iter()
            .map(|(id, _, _)| id.clone())
            .collect();
        let more_slice = &lines[take_count..];
        let song = synced.title.as_ref().map(|title| match &synced.artist {
            Some(artist) if !artist.is_empty() => format!("{artist} - {title}"),
            _ => title.clone(),
        });
        return Ok(PlaceholderLyricsReceipt {
            replaced: replaced.len(),
            layers: replaced,
            unfilled: (!unfilled_ids.is_empty()).then(|| {
                format!(
                    "{} stand-in{} no sung line left ({}): delete_layer, or write the words with update_layer",
                    unfilled_ids.len(),
                    if unfilled_ids.len() == 1 { " has" } else { "s have" },
                    unfilled_ids.join(", ")
                )
            }),
            more: (!more_slice.is_empty()).then(|| {
                format!(
                    "{} sung line{} no stand-in: add_captions {{\"sceneId\":\"{scene_id}\",\"text\":\"<line>\",\"start\":<s>,\"end\":<s>}} for each",
                    more_slice.len(),
                    if more_slice.len() == 1 { " has" } else { "s have" }
                )
            }),
            more_lines: more_slice
                .iter()
                .take(8)
                .map(|l| SungLine {
                    text: l.text.clone(),
                    start: round3(l.start),
                    end: round3(l.end),
                })
                .collect(),
            tight: (!tight.is_empty()).then(|| {
                format!(
                    "{} line{} too long for the box at {}% size ({}): make the box taller or wider with update_layer",
                    tight.len(),
                    if tight.len() == 1 { "" } else { "s" },
                    (SMALLEST_FONT_SHARE * 100.0).round() as usize,
                    tight.join(", ")
                )
            }),
            source: synced.source.clone(),
            song,
            sound: sound_name,
            from: round3(from),
            to: round3(to),
            lines: lines.len(),
            repaired: None,
            not_shown: None,
            left_out: None,
        });
    }

    // Whisper transcript branch
    let transcript = check_transcript(op.transcript.as_ref(), "add_captions")?;
    let repair = repair_sung_words(&transcript.words);
    let mut repaired_tx = transcript.clone();
    repaired_tx.words = repair.words;
    let heard = {
        let scene = &document.scenes[scene_idx];
        let pieces = check_speech_layer(
            scene,
            scene.layers.iter().find(|l| l.id == speech_id),
            "add_captions",
        )?;
        caption_words_from_speech(&speech_words(scene, &pieces, &repaired_tx), &BTreeMap::new())?
    };
    let from = op.from.unwrap_or_else(|| {
        stand_in_windows
            .iter()
            .map(|w| w.1)
            .fold(f64::INFINITY, f64::min)
    });
    let to = op.to.unwrap_or_else(|| {
        stand_in_windows
            .iter()
            .map(|w| w.2)
            .fold(f64::NEG_INFINITY, f64::max)
    });
    for (k, v) in [("from", from), ("to", to)] {
        if !v.is_finite() || v < 0.0 {
            return Err(fail_captions(format!(
                "{k} must be a number of seconds, 0 or more."
            )));
        }
    }
    let inside: Vec<CaptionWord> = heard
        .words
        .into_iter()
        .filter(|w| w.start >= from - 1e-6 && w.start < to - 1e-6)
        .collect();
    let lines = sung_lines(&inside);
    if lines.is_empty() {
        return Err(fail_captions(format!(
            "\"{sound_name}\" has no sung or spoken words between {} s and {} s of this scene.",
            round3(from),
            round3(to)
        )));
    }
    let overlap = |s: f64, e: f64, l: &SungLine| -> f64 { (e.min(l.end) - s.max(l.start)).max(0.0) };

    let mut replaced = Vec::new();
    let mut unfilled = Vec::new();
    let mut used: HashSet<usize> = HashSet::new();
    let mut trimmed = 0usize;
    let scene = &mut document.scenes[scene_idx];

    for (lid, ws, we) in &stand_in_windows {
        let mut mine: Vec<usize> = inside
            .iter()
            .enumerate()
            .filter(|(i, w)| !used.contains(i) && w.start >= *ws - 1e-6 && w.start < *we - 1e-6)
            .map(|(i, _)| i)
            .collect();
        if mine.is_empty() {
            let best = lines
                .iter()
                .filter(|line| {
                    !inside.iter().enumerate().any(|(i, w)| {
                        used.contains(&i) && w.start >= line.start - 1e-6 && w.start <= line.end
                    })
                })
                .max_by(|a, b| overlap(*ws, *we, a).total_cmp(&overlap(*ws, *we, b)));
            if let Some(b) = best.filter(|b| overlap(*ws, *we, b) > 0.0) {
                mine = inside
                    .iter()
                    .enumerate()
                    .filter(|(i, w)| {
                        !used.contains(i) && w.start >= b.start - 1e-6 && w.start <= b.end + 1e-6
                    })
                    .map(|(i, _)| i)
                    .collect();
            }
        }
        let mine_words: Vec<CaptionWord> = mine.iter().map(|&i| inside[i].clone()).collect();
        let mine_lines = sung_lines(&mine_words);
        let last_line_end = mine_lines
            .iter()
            .take(MAX_LAYER_LINES)
            .next_back()
            .map(|l| l.end);
        let mut take: Vec<usize> = match last_line_end {
            Some(le) => mine
                .iter()
                .copied()
                .filter(|&i| inside[i].start <= le + 1e-6)
                .collect(),
            None => Vec::new(),
        };
        trimmed += mine.len() - take.len();
        let layer = scene.layers.iter_mut().find(|l| l.id == *lid).unwrap();
        let lines_of = |idxs: &[usize]| -> String {
            let ws_sub: Vec<CaptionWord> = idxs.iter().map(|&i| inside[i].clone()).collect();
            sung_lines(&ws_sub)
                .into_iter()
                .take(MAX_LAYER_LINES)
                .map(|l| l.text)
                .collect::<Vec<_>>()
                .join("\n")
        };
        while take.len() > 1 && !fit_font_size(layer, &lines_of(&take), measurer).1 {
            take.pop();
            trimmed += 1;
        }
        if take.is_empty() {
            unfilled.push(layer.id.clone());
            continue;
        }
        for &i in &take {
            used.insert(i);
        }
        let text = lines_of(&take);
        let before = layer.text.clone();
        let (size, _) = fit_font_size(layer, &text, measurer);
        layer.text = text.clone();
        if (size - layer.font_size).abs() > 1e-9 {
            layer.font_size = size;
        }
        let take_words: Vec<CaptionWord> = take.iter().map(|&i| inside[i].clone()).collect();
        let made = sung_lines(&take_words);
        let first_s = made.first().map_or(0.0, |l| l.start);
        let last_e = made
            .iter()
            .take(MAX_LAYER_LINES)
            .next_back()
            .map_or(first_s, |l| l.end);
        replaced.push(ReplacedLyricLayer {
            layer: layer.id.clone(),
            was: before,
            text,
            shown: format!("{}-{} s", round3(*ws), round3(*we)),
            sung: format!("{}-{} s", round3(first_s), round3(last_e)),
        });
    }

    let outside = inside.len().saturating_sub(used.len() + trimmed);
    Ok(PlaceholderLyricsReceipt {
        replaced: replaced.len(),
        layers: replaced,
        unfilled: (!unfilled.is_empty()).then(|| {
            format!(
                "{} stand-in{} no sung word while shown ({}): delete_layer, or write the words with update_layer",
                unfilled.len(),
                if unfilled.len() == 1 { " has" } else { "s have" },
                unfilled.join(", ")
            )
        }),
        more: None,
        more_lines: Vec::new(),
        tight: None,
        source: "whisper".to_string(),
        song: None,
        sound: sound_name,
        from: round3(from),
        to: round3(to),
        lines: lines.len(),
        repaired: (repair.looped > 0 || repair.spread > 0).then(|| {
            format!(
                "whisper piled words into a few hundredths of a second: {} looped words dropped (a chorus heard twice), {} spread at {SPREAD_STEP} s a word",
                repair.looped, repair.spread
            )
        }),
        not_shown: (outside > 0 || trimmed > 0).then(|| {
            format!(
                "{} sung words fall where no stand-in shows or do not fit its 2 lines",
                outside + trimmed
            )
        }),
        left_out: (heard.left > 0).then(|| format!("{} filler or unclear", heard.left)),
    })
}
