//! `look {mode:"board", page?}`: the storyboard
//! (`document.board`) as pictures, 4 shots a page, so the person sees every shot before anything
//! is built. A row per shot: the source frame at the shot's in-point with the crop, the subject
//! boxes and the eye line, the cropped still with the real font and text (the phone app's covered
//! areas shaded on a 9:16 video), kino's numbers and the agent's one-line reason. The text gives
//! each shot's place and id, kino's numbers and every flag in words, so an agent that cannot see
//! the image gets every measured meaning; the shot's text and sound are quoted as far as the
//! page's token budget allows.
//!
//! Also includes shot measurement and plain/unplanned shot classification helpers.

use std::collections::HashMap;

use kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer;
use kino_render_gpu::look::{
    BOARD_SOURCE_H, BOARD_SOURCE_W, BOARD_STILL_H, BOARD_STILL_W, BoardRowInput, EyeLine,
    SubjectBox, compose_board_image, render_single_frame,
};
use kino_render_gpu::{CompositorFrameRenderer, RenderFrameOptions};
use kino_schema::board::{
    Board, BoardCrop, BoardInPoint, BoardMove, BoardMoveKind, BoardShot, BoardSound,
    BoardSoundKeep, BoardSubject, BoardText,
};
use kino_schema::{Document, Layer, LayerType, Paint, Scene, TextAlign, VerticalAlign};
use kino_store::{AgentState, MediaRecord};
use serde_json::{Value, json};

use crate::AgentService;
use crate::look::cache_picture;
use crate::stage_media::StageMedia;
use crate::types::{AgentError, ToolResponse};

/// Shots on one page.
pub(crate) const BOARD_PAGE: usize = 4;
/// About 100 tokens of text a page, never more than this before the image line.
const PAGE_TOKENS: usize = 200;
/// A quoted text or sound name is cut 4 characters at a time down to this many, then left out.
const SHORTEST: usize = 8;
/// The music layer's name in the page's first line.
const MUSIC_NAME: usize = 24;
/// The still's text box: centered, this share of the video's width.
const TEXT_WIDTH: f64 = 0.86;
/// Quoted texts in the look's text are cut to this many characters.
const QUOTE: usize = 32;
/// Prose is about 2.5 characters a token.
const PROSE_CHARS_PER_TOKEN: f64 = 2.5;

/// Below this share of a box inside the crop, the subject is cut (flag).
const INSIDE_LEAST: i64 = 95;
/// A subject closer than this to the crop's left or right side (% of the crop width) is flagged.
const EDGE_LEAST: i64 = 5;
/// Eyes look natural from 20% to 45% down the picture.
const EYES_RANGE: (i64, i64) = (20, 45);
/// The phone app's covered areas on a 9:16 video (`SAFE_ZONES.portrait`).
const PORTRAIT_RIGHT: f64 = 120.0 / 1080.0;
const PORTRAIT_BOTTOM: f64 = 707.0 / 1920.0;
pub(crate) const TEXT_UNDER_CAPTIONS: &str = "text under the app's captions";
pub(crate) const EYES_UNDER_CAPTIONS: &str = "eyes under the app's captions";

/// Where the phone app's captions start on a 9:16 video, % from the top, to a tenth.
fn captions_top() -> f64 {
    ((1.0 - PORTRAIT_BOTTOM) * 1000.0).round() / 10.0
}

/// `Math.round`: halves go up, also below zero.
fn js_round(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

/// Formats a finite float cleanly (whole numbers without trailing `.0`).
pub(crate) fn num(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    }
}

/// Seconds to the hundredth, as kino prints them.
pub(crate) fn sec(value: f64) -> String {
    num((value * 100.0).round() / 100.0)
}

fn sec_value(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn span(from: f64, to: f64) -> String {
    format!("{}\u{2013}{} s", sec(from), sec(to))
}

pub(crate) fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

/// `text` cut to `most` characters, ending in an ellipsis when cut.
pub(crate) fn clip(text: &str, most: usize) -> String {
    if text.chars().count() <= most {
        return text.to_string();
    }
    let kept: String = text.chars().take(most.saturating_sub(1)).collect();
    format!("{}\u{2026}", kept.trim_end())
}

fn estimate_tokens(text: &str) -> usize {
    (text.chars().count() as f64 / PROSE_CHARS_PER_TOKEN).ceil() as usize
}

/// True when a video of this size is 9:16 (its width per height within 2% of 9/16).
pub(crate) fn is_portrait(width: f64, height: f64) -> bool {
    width > 0.0 && height > 0.0 && (width / height / (9.0 / 16.0) - 1.0).abs() <= 0.02
}

/// One of a shot's texts: its words, face, size, center (% from the top) and color.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ShotText<'a> {
    pub text: &'a str,
    pub family: &'a str,
    pub weight: u32,
    pub size: f64,
    pub y: f64,
    pub fill: &'a str,
}

/// Every text of a shot, in the order they are drawn: its text, then each text in `text.more`.
pub(crate) fn shot_texts(shot: &BoardShot) -> Vec<ShotText<'_>> {
    let BoardText::Spec(first) = &shot.text else {
        return Vec::new();
    };
    let mut texts = vec![ShotText {
        text: &first.text,
        family: &first.family,
        weight: first.weight,
        size: first.size,
        y: first.y,
        fill: &first.fill,
    }];
    for line in first.more.iter().flatten() {
        texts.push(ShotText {
            text: &line.text,
            family: &line.family,
            weight: line.weight,
            size: line.size,
            y: line.y,
            fill: &line.fill,
        });
    }
    texts
}

/// Whether a shot is plain, "footage plus words": no designed move, or none named.
pub(crate) fn is_plain_shot(shot: &BoardShot) -> bool {
    !matches!(
        shot.move_spec,
        Some(BoardMove::Designed { .. } | BoardMove::Own { .. })
    )
}

/// Whether a shot names no move at all: neither a designed move nor a chosen plain cut.
pub(crate) fn is_unplanned_shot(shot: &BoardShot) -> bool {
    shot.move_spec.is_none()
}

fn kind_word(kind: BoardMoveKind) -> &'static str {
    match kind {
        BoardMoveKind::Type => "type",
        BoardMoveKind::Transition => "transition",
        BoardMoveKind::Camera => "camera",
        BoardMoveKind::Ui => "ui",
        BoardMoveKind::Drawn => "drawn",
    }
}

/// A shot's move in few words: "transition zoom-through (app-trailer@3.2)", "none: <reason>"
/// (the reason cut to `most` characters) or "unknown".
pub(crate) fn move_words(shot: &BoardShot, most: usize) -> String {
    match &shot.move_spec {
        None => "unknown".to_string(),
        Some(BoardMove::Plain { none }) => format!("none: {}", clip(none, most)),
        Some(BoardMove::Own { kind, own }) => {
            format!("{} of its own: {}", kind_word(*kind), clip(own, most))
        }
        Some(BoardMove::Designed {
            kind,
            name,
            reference,
            planned,
        }) => format!(
            "{} {name}{} ({reference})",
            kind_word(*kind),
            if *planned == Some(true) {
                ", planned"
            } else {
                ""
            }
        ),
    }
}

/// What kino measures on one shot (`shotMeasures`): the whole % of each subject box inside the
/// crop, the closest gap to the crop's left or right side, the eye line's place in the cropped
/// picture, and the flags in words.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Measures {
    pub inside: Vec<i64>,
    pub edge: Option<i64>,
    pub eyes: Option<i64>,
    pub flags: Vec<String>,
}

fn has_media(shot: &BoardShot) -> bool {
    shot.media != "none"
}

fn crop_of(shot: &BoardShot) -> [f64; 4] {
    match shot.crop {
        BoardCrop::Box(crop) => crop,
        BoardCrop::Keyword(_) => [0.0, 0.0, 100.0, 100.0],
    }
}

/// The share of `box` ([x, y, w, h]) inside `bounds` ([left, top, right, bottom]).
fn inside_share(area: [f64; 4], bounds: [f64; 4]) -> f64 {
    let [x, y, w, h] = area;
    let width = ((x + w).min(bounds[2]) - x.max(bounds[0])).max(0.0);
    let height = ((y + h).min(bounds[3]) - y.max(bounds[1])).max(0.0);
    if w > 0.0 && h > 0.0 {
        width * height / (w * h)
    } else {
        0.0
    }
}

/// The numbers for one shot on a video of `width` x `height`. A shot
/// with no media has no numbers, only the text flag; a shot whose crop is not a box is measured
/// against the whole source frame.
pub(crate) fn shot_measures(shot: &BoardShot, width: f64, height: f64) -> Measures {
    let portrait = is_portrait(width, height);
    let top = captions_top();
    let text_flag = |flags: &mut Vec<String>| {
        if portrait && shot_texts(shot).iter().any(|text| text.y >= top) {
            flags.push(TEXT_UNDER_CAPTIONS.to_string());
        }
    };
    let mut flags = Vec::new();
    if !has_media(shot) {
        text_flag(&mut flags);
        return Measures {
            inside: Vec::new(),
            edge: None,
            eyes: None,
            flags,
        };
    }
    let [cx, cy, cw, ch] = crop_of(shot);
    let bounds = [cx, cy, cx + cw, cy + ch];
    let (boxes, eye_line) = match &shot.subject {
        BoardSubject::Detail(subject) => (subject.boxes.as_slice(), subject.eyes),
        BoardSubject::None(_) => (&[][..], None),
    };
    let inside: Vec<i64> = boxes
        .iter()
        .map(|area| js_round(inside_share(*area, bounds) * 100.0))
        .collect();
    let mut edge: Option<i64> = None;
    for (index, [x, _, w, _]) in boxes.iter().enumerate() {
        let gap = if inside[index] < 100 {
            0.0
        } else {
            (x - cx).min(cx + cw - (x + w)).max(0.0)
        };
        let share = js_round(gap / cw * 100.0);
        edge = Some(edge.map_or(share, |e| e.min(share)));
    }
    let eyes_at = eye_line.map(|line| (line - cy) / ch * 100.0);
    let eyes = eyes_at.map(js_round);

    if boxes.is_empty() {
        flags.push("no subject marked".to_string());
    }
    let least = inside.iter().min().copied();
    if let Some(least) = least.filter(|least| *least < INSIDE_LEAST) {
        flags.push(format!("subject {least}% in the crop"));
    } else if let Some(edge) = edge.filter(|edge| *edge < EDGE_LEAST) {
        flags.push(if edge == 0 {
            "subject touches the crop edge".to_string()
        } else {
            format!("subject {edge}% from the crop edge")
        });
    }
    if let (Some(eyes), Some(at)) = (eyes, eyes_at) {
        if !(0..=100).contains(&eyes) {
            flags.push("eyes outside the crop".to_string());
        } else if eyes < EYES_RANGE.0 || eyes > EYES_RANGE.1 {
            flags.push(format!("eyes {eyes}% from the top"));
        }
        if portrait && at >= top && eyes <= 100 {
            flags.push(EYES_UNDER_CAPTIONS.to_string());
        }
    }
    text_flag(&mut flags);
    Measures {
        inside,
        edge,
        eyes,
        flags,
    }
}

/// A library file as the board reads it: its name, kind, size and length.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FileFacts {
    pub name: Option<String>,
    pub mime: String,
    pub width: f64,
    pub height: f64,
    pub duration: f64,
}

impl FileFacts {
    pub(crate) fn of(record: &MediaRecord) -> Self {
        let number = |key: &str| record.extra.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        Self {
            name: record.name.clone(),
            mime: record.mime.clone().unwrap_or_default(),
            width: number("width"),
            height: number("height"),
            duration: number("duration"),
        }
    }

    fn has_size(&self) -> bool {
        self.width > 0.0 && self.height > 0.0
    }
}

// ---- the page's text --------------------------------------------------------------------------

/// A flag in few words for the page's text, and the numbers it stands for there.
struct ShortFlag {
    words: String,
    numbers: &'static [&'static str],
}

/// The digits of `flag` between `before` and `after`, when that is all it is.
fn number_in<'a>(flag: &'a str, before: &str, after: &str) -> Option<&'a str> {
    let digits = flag.strip_prefix(before)?.strip_suffix(after)?;
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
}

fn short_flags(flags: &[String]) -> Vec<ShortFlag> {
    let mut short: Vec<ShortFlag> = flags
        .iter()
        .map(|flag| {
            let (words, numbers): (String, &'static [&'static str]) = if flag == "no subject marked"
            {
                ("no subject".into(), &["in", "edge"])
            } else if let Some(n) = number_in(flag, "subject ", "% in the crop") {
                (format!("{n}% in"), &["in", "edge"])
            } else if flag == "subject touches the crop edge" {
                ("touching the edge".into(), &["edge"])
            } else if let Some(n) = number_in(flag, "subject ", "% from the crop edge") {
                (format!("{n}% from the edge"), &["edge"])
            } else if flag == "eyes outside the crop" {
                ("eyes outside".into(), &["eyes"])
            } else if let Some(n) = number_in(flag, "eyes ", "% from the top") {
                (format!("eyes {n}%"), &["eyes"])
            } else if flag == EYES_UNDER_CAPTIONS {
                ("eyes under captions".into(), &[])
            } else if flag == TEXT_UNDER_CAPTIONS {
                ("text under captions".into(), &[])
            } else {
                (flag.clone(), &[])
            };
            ShortFlag { words, numbers }
        })
        .collect();
    // Both under the captions: said once.
    let eyes = short.iter().position(|f| f.words == "eyes under captions");
    let text = short.iter().position(|f| f.words == "text under captions");
    if let (Some(eyes), Some(text)) = (eyes, text) {
        short[text].words = "eyes and text under captions".to_string();
        short.remove(eyes);
    }
    short
}

/// A shot's sound in few words: "sound none", "sound <what>", "sound keeps clip 2.1-3.4 s" or both.
fn sound_words(sound: &BoardSound, most: usize) -> String {
    let BoardSound::Spec(sound) = sound else {
        return "sound none".to_string();
    };
    let keep = match &sound.keep {
        Some(BoardSoundKeep::Label(label)) if label == "all" => "keeps clip".to_string(),
        Some(BoardSoundKeep::Range([from, to])) => {
            format!("keeps clip {}-{} s", num(*from), num(*to))
        }
        _ => String::new(),
    };
    let what = sound
        .what
        .as_deref()
        .filter(|what| !what.is_empty())
        .map(|what| clip(what, most))
        .unwrap_or_default();
    let said: Vec<String> = [what, keep].into_iter().filter(|s| !s.is_empty()).collect();
    format!("sound {}", said.join(" + "))
}

/// How far a shot line quotes: characters of its text and sound (0 leaves it out), and whether
/// it names its move (1) or not (0).
#[derive(Debug, Clone, Copy)]
struct Most {
    quote: usize,
    sound: usize,
    mv: usize,
}

struct Entry<'a> {
    shot: &'a BoardShot,
    n: usize,
    measures: Measures,
    missing: bool,
    most: Most,
}

/// "2 (S2) 1.25-3.33 s: 100% in; text none; sound none · look: 4% from the edge".
fn shot_line(entry: &Entry) -> String {
    let Entry {
        shot,
        n,
        measures,
        missing,
        most,
    } = entry;
    let mut flags = short_flags(&measures.flags);
    if is_unplanned_shot(shot) {
        flags.push(ShortFlag {
            words: "plain".to_string(),
            numbers: &[],
        });
    }
    let flagged = |key: &str| flags.iter().any(|f| f.numbers.contains(&key));
    let mut picture: Vec<String> = Vec::new();
    if !has_media(shot) {
        // A shot with a move of its own is told by its move, below.
        if !matches!(shot.move_spec, Some(BoardMove::Own { .. })) {
            picture.push("no footage".to_string());
        }
    } else if *missing {
        picture.push("media missing".to_string());
    } else if let Some(least) = measures.inside.iter().min() {
        if !flagged("in") {
            picture.push(format!("{least}% in"));
        }
        if let Some(edge) = measures.edge.filter(|e| !flagged("edge") && *e < 5) {
            picture.push(format!("{edge}% from the edge"));
        }
        if let Some(eyes) = measures.eyes.filter(|_| !flagged("eyes")) {
            picture.push(format!("eyes {eyes}%"));
        }
    }
    let mut parts = vec![picture.join(", ")];
    parts.retain(|part| !part.is_empty() || has_media(shot));
    if let Some(BoardMove::Designed { name, .. }) = &shot.move_spec
        && most.mv > 0
    {
        parts.push(format!("move {name}"));
    } else if let Some(BoardMove::Own { own, .. }) = &shot.move_spec
        && most.mv > 0
    {
        parts.push(format!("move of its own: {}", clip(own, 60)));
    }
    if most.quote > 0 {
        parts.push(match &shot.text {
            BoardText::Spec(text) => {
                let more = text
                    .more
                    .as_ref()
                    .filter(|more| !more.is_empty())
                    .map(|more| format!(" + {} more", more.len()))
                    .unwrap_or_default();
                format!("text \"{}\"{more}", clip(&text.text, most.quote))
            }
            BoardText::None(_) => "text none".to_string(),
        });
    }
    if most.sound > 0 {
        parts.push(sound_words(&shot.sound, most.sound));
    }
    let parts: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    let looked = if flags.is_empty() {
        String::new()
    } else {
        let words: Vec<&str> = flags.iter().map(|f| f.words.as_str()).collect();
        format!("look: {}", words.join(", "))
    };
    let said: Vec<String> = [parts.join("; "), looked]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    format!(
        "{n} ({}) {}: {}",
        shot.id,
        span(shot.cue, shot.cue + shot.dur),
        said.join(" \u{b7} ")
    )
}

/// The page's text within PAGE_TOKENS: while it is over, the longest shot line gives up 4
/// characters of its longer quoted word, and below SHORTEST leaves that part out. With every
/// quote and sound gone, the longest line leaves out its move (the image row still names it).
fn fit_page(head: &str, entries: &mut [Entry], next: &str) -> String {
    let page = |entries: &[Entry]| {
        let mut lines = vec![head.to_string()];
        lines.extend(entries.iter().map(shot_line));
        lines.push(next.to_string());
        lines.join("\n")
    };
    // The first longest line among `which`.
    let longest_of = |entries: &[Entry], which: &dyn Fn(&Entry) -> bool| {
        let mut best: Option<(usize, usize)> = None;
        for (index, entry) in entries.iter().enumerate().filter(|(_, e)| which(e)) {
            let length = shot_line(entry).chars().count();
            if best.is_none_or(|(_, most)| length > most) {
                best = Some((index, length));
            }
        }
        best.map(|(index, _)| index)
    };
    loop {
        let text = page(entries);
        if estimate_tokens(&text) <= PAGE_TOKENS {
            return text;
        }
        let open = |e: &Entry| e.most.quote > 0 || e.most.sound > 0;
        let Some(index) = longest_of(entries, &open) else {
            let moves = |e: &Entry| e.most.mv > 0 && !is_plain_shot(e.shot);
            let Some(index) = longest_of(entries, &moves) else {
                return text;
            };
            entries[index].most.mv = 0;
            continue;
        };
        let most = &mut entries[index].most;
        let field = if most.quote >= most.sound {
            &mut most.quote
        } else {
            &mut most.sound
        };
        *field = if *field > SHORTEST {
            SHORTEST.max(*field - 4)
        } else {
            0
        };
    }
}

/// The words in a row's column: what kino measured, the shot's text, sound and file, then its
/// flags and the agent's reason. Each is `(text, ink)`.
fn row_lines(
    shot: &BoardShot,
    measures: &Measures,
    record: Option<&FileFacts>,
    missing: bool,
) -> Vec<(String, String, usize)> {
    let line = |text: String| (text, "line".to_string(), 1);
    let mut lines = Vec::new();
    if has_media(shot) {
        match &shot.subject {
            BoardSubject::None(_) => lines.push(line("subject: not marked".to_string())),
            BoardSubject::Detail(subject) => {
                let inside: Vec<String> = measures.inside.iter().map(i64::to_string).collect();
                lines.push(line(format!(
                    "subject: {} \u{b7} {}% in the crop",
                    subject.what,
                    inside.join("%, ")
                )));
                let edge = measures
                    .edge
                    .map_or("null".to_string(), |edge| edge.to_string());
                let eyes = measures
                    .eyes
                    .map_or("eyes: not marked".to_string(), |eyes| {
                        format!("eyes {eyes}% from the top")
                    });
                lines.push(line(format!("edge {edge}% \u{b7} {eyes}")));
            }
        }
    }
    let text_line = match &shot.text {
        BoardText::None(_) => "text: none".to_string(),
        BoardText::Spec(text) => {
            let more: String = text
                .more
                .iter()
                .flatten()
                .map(|more| format!(" + \"{}\" {} px", clip(&more.text, QUOTE), num(more.size)))
                .collect();
            format!(
                "text: \"{}\" {} {}, {} px{more}",
                clip(&text.text, QUOTE),
                text.family,
                text.weight,
                num(text.size)
            )
        }
    };
    lines.push((text_line, "line".to_string(), 2));
    let sound = sound_words(&shot.sound, 80);
    lines.push(line(match sound.strip_prefix("sound ") {
        Some(rest) => format!("sound: {rest}"),
        None => sound,
    }));
    if !has_media(shot) {
        lines.push(line("media: none".to_string()));
    } else {
        let name = record.and_then(|r| r.name.clone()).unwrap_or_else(|| {
            shot.media
                .strip_prefix("/api/media/")
                .unwrap_or(&shot.media)
                .to_string()
        });
        let place = match (missing, &shot.in_point) {
            (true, _) => " (missing)".to_string(),
            (false, BoardInPoint::Seconds(at)) => format!(" @ {} s", sec(*at)),
            (false, BoardInPoint::None(_)) => String::new(),
        };
        lines.push(line(format!("media: {name}{place}")));
    }
    for flag in &measures.flags {
        lines.push((format!("look: {flag}"), "flag".to_string(), 1));
    }
    lines.push(if is_unplanned_shot(shot) {
        (
            "plain: no move chosen (a designed one, or none: cut)".to_string(),
            "flag".to_string(),
            2,
        )
    } else {
        (
            format!("move: {}", move_words(shot, 40)),
            "line".to_string(),
            2,
        )
    });
    lines.push((format!("why: {}", shot.why), "why".to_string(), 3));
    lines
}

// ---- the page's pictures ----------------------------------------------------------------------

/// The file as a layer: a video at `file_time` (sound off), or a picture.
fn media_layer(
    id: String,
    record: &FileFacts,
    src: &str,
    file_time: f64,
    place: [f64; 4],
) -> Layer {
    let picture = record.mime.starts_with("image/");
    let kind = if picture {
        LayerType::Image
    } else {
        LayerType::Video
    };
    let mut layer = kino_schema::create_layer_with_id(kind, id);
    layer.name = "media".to_string();
    layer.src = src.to_string();
    (layer.x, layer.y, layer.width, layer.height) = (place[0], place[1], place[2], place[3]);
    if !picture {
        layer.media_start = 0.0;
        layer.media_offset = file_time;
        layer.media_source_duration = record.duration;
        layer.volume = 0.0;
    }
    layer
}

fn file_time(shot: &BoardShot) -> f64 {
    match shot.in_point {
        BoardInPoint::Seconds(at) => at,
        BoardInPoint::None(_) => 0.0,
    }
}

/// The source frame: the file alone in a scene its own size, or none when the shot has no media
/// or its file is not in the library.
fn source_scene(shot: &BoardShot, record: Option<&FileFacts>) -> Option<Scene> {
    let record = record.filter(|r| has_media(shot) && r.has_size())?;
    let mut scene = kino_schema::create_scene_with_id(format!("source-{}", shot.id));
    scene.name = "source".to_string();
    (scene.width, scene.height, scene.duration) = (record.width, record.height, 1.0);
    scene.background = Paint::Solid("#000000".to_string());
    let place = [0.0, 0.0, record.width, record.height];
    scene.layers = vec![media_layer(
        format!("source-{}-media", shot.id),
        record,
        &shot.media,
        file_time(shot),
        place,
    )];
    Some(scene)
}

/// The still: a scene the video's size on the main scene's background, with the footage placed
/// so the crop fills it (a crop that is not a box fits the whole picture inside the frame) and
/// each text as a centered layer 86% of the width wide, its middle at `y` % from the top.
fn still_scene(shot: &BoardShot, record: Option<&FileFacts>, main: &Scene) -> Scene {
    let (width, height) = (main.width, main.height);
    let mut layers = Vec::new();
    if let Some(record) = record.filter(|r| has_media(shot) && r.has_size()) {
        let place = match shot.crop {
            BoardCrop::Box([x, y, w, h]) => {
                let crop_width = w / 100.0 * record.width;
                let crop_height = h / 100.0 * record.height;
                // One scale for both sides keeps the footage's shape; the larger fills the frame.
                let scale = (width / crop_width).max(height / crop_height);
                let center_x = (x + w / 2.0) / 100.0 * record.width;
                let center_y = (y + h / 2.0) / 100.0 * record.height;
                [
                    width / 2.0 - center_x * scale,
                    height / 2.0 - center_y * scale,
                    record.width * scale,
                    record.height * scale,
                ]
            }
            BoardCrop::Keyword(_) => {
                let scale = (width / record.width).min(height / record.height);
                let (w, h) = (record.width * scale, record.height * scale);
                [(width - w) / 2.0, (height - h) / 2.0, w, h]
            }
        };
        layers.push(media_layer(
            format!("still-{}-media", shot.id),
            record,
            &shot.media,
            file_time(shot),
            place,
        ));
    }
    for (index, text) in shot_texts(shot).iter().enumerate() {
        let size = text.size;
        let box_height = (size * 1.2 * 3.0).round();
        let middle = text.y / 100.0 * height;
        let id = if index == 0 {
            format!("still-{}-text", shot.id)
        } else {
            format!("still-{}-text-{}", shot.id, index + 1)
        };
        let mut layer = kino_schema::create_layer_with_id(LayerType::Text, id);
        layer.name = "text".to_string();
        layer.text = text.text.to_string();
        layer.font_family = text.family.to_string();
        layer.font_weight = f64::from(text.weight);
        layer.font_size = size;
        layer.fill = Paint::Solid(text.fill.to_string());
        layer.text_align = TextAlign::Center;
        layer.vertical_align = VerticalAlign::Middle;
        layer.x = js_round(width * 0.07) as f64;
        layer.y = js_round(middle - box_height / 2.0) as f64;
        layer.width = js_round(width * TEXT_WIDTH) as f64;
        layer.height = box_height;
        layers.push(layer);
    }
    let mut scene = kino_schema::create_scene_with_id(format!("still-{}", shot.id));
    scene.name = "still".to_string();
    (scene.width, scene.height, scene.duration) = (width, height, 1.0);
    scene.background = main.background.clone();
    scene.background_enabled = main.background_enabled;
    scene.layers = layers;
    scene
}

// ---- the style frame ---------------------------------------------------------------------------
// At a storyboard ask, one still of the picked type direction over a real frame of the board's
// first footage shot. kino has no default
// type, so the person sees the look they pick before anything is built. It uses the board's own
// type (the first text the board names), else the style spec's fonts with the brief's message, and
// cases the words as the direction says. No footage, no type direction or no face: no frame.

const STYLE_WORDS: usize = 6;
const STYLE_CHARS: usize = 48;

static ALL_CAPS: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| {
    regex_lite::Regex::new(r"(?i)all.?caps|uppercase|capitals").expect("caps")
});
static ALL_LOWER: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| {
    regex_lite::Regex::new(r"(?i)lowercase|all.?lower").expect("lower")
});

fn cased_by(direction: &str, words: &str) -> String {
    if ALL_CAPS.is_match(direction) {
        words.to_uppercase()
    } else if ALL_LOWER.is_match(direction) {
        words.to_lowercase()
    } else {
        words.to_string()
    }
}

/// What the style frame shows, as plain data kept on the storyboard round, or None:
/// {shot, type, text, family, weight, size, fill, y}. `direction` is the picked type direction,
/// `records` each shot's file by src, `fonts` the style spec's fonts ({display, caption}) and
/// `message` the brief's message line.
pub(crate) fn style_frame_facts(
    board: &Board,
    direction: &str,
    records: &HashMap<String, Option<FileFacts>>,
    fonts: &Value,
    message: Option<&str>,
) -> Option<Value> {
    let direction = direction.trim();
    let footage = board.shots.iter().find(|shot| {
        has_media(shot)
            && records
                .get(&shot.media)
                .and_then(Option::as_ref)
                .is_some_and(FileFacts::has_size)
    })?;
    if direction.is_empty() {
        return None;
    }
    let spec = |shot: &'_ BoardShot| match &shot.text {
        BoardText::Spec(text) => Some(text.clone()),
        BoardText::None(_) => None,
    };
    let named = spec(footage).or_else(|| board.shots.iter().find_map(spec));
    let (family, weight, size, said) = match &named {
        Some(text) => (
            text.family.clone(),
            json!(text.weight),
            json!(text.size),
            text.text.clone(),
        ),
        None => {
            let face = [&fonts["display"], &fonts["caption"]]
                .into_iter()
                .find(|face| !face.is_null())?;
            let words: Vec<&str> = message
                .unwrap_or("")
                .split_whitespace()
                .take(STYLE_WORDS)
                .collect();
            (
                face["family"].as_str().unwrap_or("").to_string(),
                if face["weight"].is_null() {
                    json!(700)
                } else {
                    face["weight"].clone()
                },
                face["size"].clone(),
                words.join(" "),
            )
        }
    };
    if family.is_empty() || said.is_empty() {
        return None;
    }
    let (fill, y) = named
        .as_ref()
        .map_or(("#ffffff".to_string(), json!(50)), |text| {
            (text.fill.clone(), json!(text.y))
        });
    Some(json!({
        "shot": footage.id, "type": direction, "text": cased_by(direction, &clip(&said, STYLE_CHARS)),
        "family": family, "weight": weight, "size": size, "fill": fill, "y": y,
    }))
}

/// The style frame as a picture (styleFrameImage): the shot's still with the facts' words in
/// their face, at the video's own width. `record` is the shot's file.
pub(crate) fn draw_style_frame(
    media: &StageMedia,
    doc: &Document,
    facts: &Value,
    record: Option<&FileFacts>,
) -> Result<RgbaFrameBuffer, AgentError> {
    let missing = || AgentError::NotFound(format!("shot {} is not on this board.", facts["shot"]));
    let shot = doc
        .board
        .as_ref()
        .and_then(|board| board.shots.iter().find(|shot| facts["shot"] == shot.id))
        .ok_or_else(missing)?;
    let main = doc
        .scenes
        .iter()
        .find(|scene| !scene.is_component)
        .ok_or_else(|| AgentError::NotFound("Project has no scenes.".to_string()))?;
    let text = kino_schema::board::BoardTextSpec {
        text: facts["text"].as_str().unwrap_or("").to_string(),
        family: facts["family"].as_str().unwrap_or("").to_string(),
        weight: facts["weight"].as_f64().unwrap_or(700.0) as u32,
        size: facts["size"]
            .as_f64()
            .unwrap_or_else(|| js_round(main.height * 0.05) as f64),
        y: facts["y"].as_f64().unwrap_or(50.0),
        fill: facts["fill"].as_str().unwrap_or("#ffffff").to_string(),
        until: None,
        more: None,
        extra: Default::default(),
    };
    let mut shot = shot.clone();
    shot.text = BoardText::Spec(text);
    let still = still_scene(&shot, record, main);
    let mut temporary = kino_schema::create_document();
    temporary.id = "style-frame".to_string();
    temporary.name = "style frame".to_string();
    temporary.scenes = vec![still];
    let still = &temporary.scenes[0];
    let options = RenderFrameOptions {
        fps: 30.0,
        ..RenderFrameOptions::default()
    };
    let mut compositor = media.compositor(&temporary)?;
    let mut renderer = CompositorFrameRenderer::new(
        &mut compositor,
        &temporary,
        still.id.clone(),
        options,
        Some(media),
    );
    let edge = main.width.max(main.height).round() as u32;
    Ok(render_single_frame(
        &mut renderer,
        0.0,
        still.width,
        still.height,
        edge,
    )?)
}

/// The longest edge a scene is drawn at to fill a `box_width` x `box_height` panel.
fn panel_edge(scene: &Scene, box_width: u32, box_height: u32) -> u32 {
    let fit = (f64::from(box_width) / scene.width).min(f64::from(box_height) / scene.height);
    let width = (scene.width * fit).round().max(2.0);
    let height = (scene.height * fit).round().max(2.0);
    width.max(height) as u32
}

/// One row before drawing: everything but the two pictures.
struct RowPlan {
    header: String,
    note: String,
    quad: Vec<[f32; 2]>,
    boxes: Vec<SubjectBox>,
    eyes: Option<EyeLine>,
    covered: Option<(f32, f32)>,
    lines: Vec<(String, String, usize)>,
}

/// A page of the board before drawing: its text, its rows, the scenes to draw and the answer's
/// data and next call.
pub(crate) struct PagePlan {
    pub text: String,
    rows: Vec<RowPlan>,
    stills: Vec<Scene>,
    sources: Vec<Option<Scene>>,
    pub data: Value,
    pub next: String,
}

/// The board's music: the name of the main scene's music layer when it plays there.
fn music_name(scene: &Scene, board: &Board) -> Option<String> {
    if board.music == "none" {
        return None;
    }
    let layer = scene.layers.iter().find(|layer| layer.id == board.music)?;
    kino_anim::media_playback_range(layer, scene.duration)?;
    Some(if layer.name.is_empty() {
        layer.id.clone()
    } else {
        layer.name.clone()
    })
}

/// The page asked for (1 when left out), or the refusal.
pub(crate) fn asked_page(input: &Value, board: &Board) -> Result<usize, AgentError> {
    let total = board.shots.len();
    let pages = total.div_ceil(BOARD_PAGE);
    let page = match &input["page"] {
        Value::Null => Some(1.0),
        value => value.as_f64(),
    };
    page.filter(|p| p.fract() == 0.0 && *p >= 1.0 && *p <= pages as f64)
        .map(|p| p as usize)
        .ok_or_else(|| {
            AgentError::InvalidInput(format!(
                "page is 1 to {pages} ({}, {BOARD_PAGE} a page).",
                plural(total, "shot")
            ))
        })
}

/// The saved storyboard, or the refusal that says how to make one.
pub(crate) fn saved_board(doc: &Document) -> Result<&Board, AgentError> {
    doc.board.as_ref().filter(|b| !b.shots.is_empty()).ok_or_else(|| {
        AgentError::NotFound(
            "No storyboard yet: edit {ops:[{op:\"board\", music, shots}]} (library {topic:\"op\", name:\"board\"}).".to_string(),
        )
    })
}

/// Plans `page` of `board`: `records` holds each shot's media src and its library file (none
/// when the file is not in the library); `sound_search` is whether sound search is on.
pub(crate) fn plan_page(
    doc: &Document,
    board: &Board,
    page: usize,
    records: &HashMap<String, Option<FileFacts>>,
    sound_search: bool,
) -> Result<PagePlan, AgentError> {
    let scene = doc
        .scenes
        .iter()
        .find(|scene| !scene.is_component)
        .ok_or_else(|| AgentError::NotFound("Project has no scenes.".to_string()))?;
    let (width, height) = (scene.width, scene.height);
    let total = board.shots.len();
    let pages = total.div_ceil(BOARD_PAGE);
    let first = (page - 1) * BOARD_PAGE;
    let shots: Vec<(usize, &BoardShot)> = board
        .shots
        .iter()
        .enumerate()
        .skip(first)
        .take(BOARD_PAGE)
        .map(|(index, shot)| (index + 1, shot))
        .collect();
    let music = music_name(scene, board);
    let which = if shots.len() > 1 {
        format!("shots {}\u{2013}{}", first + 1, first + shots.len())
    } else {
        format!("shot {}", first + 1)
    };
    let head = format!(
        "board r{}, page {page} of {pages}: {which} of {total}, {} s, {}\u{d7}{}, music {}, sound search {}",
        board.rev,
        sec(scene.duration),
        num(width),
        num(height),
        music.map_or("none".to_string(), |m| clip(&m, MUSIC_NAME)),
        if sound_search { "on" } else { "off" }
    );
    let portrait = is_portrait(width, height);
    let mut rows = Vec::new();
    let mut entries = Vec::new();
    let mut listed = Vec::new();
    let mut stills = Vec::new();
    let mut sources = Vec::new();
    for &(n, shot) in &shots {
        let record = records.get(&shot.media).and_then(Option::as_ref);
        let missing = has_media(shot) && record.is_none();
        let measures = shot_measures(shot, width, height);
        let crop = crop_of(shot);
        let (boxes, eyes) = match &shot.subject {
            BoardSubject::Detail(subject) => (
                subject
                    .boxes
                    .iter()
                    .map(|area| SubjectBox {
                        by: "agent".to_string(),
                        box_pct: area.map(|v| v as f32),
                    })
                    .collect(),
                subject.eyes.map(|y| EyeLine {
                    y: y as f32,
                    from: crop[0] as f32,
                    to: (crop[0] + crop[2]) as f32,
                }),
            ),
            BoardSubject::None(_) => (Vec::new(), None),
        };
        let (left, top, right, bottom) = (crop[0], crop[1], crop[0] + crop[2], crop[1] + crop[3]);
        let pacing = serde_json::to_value(shot.pacing).unwrap_or_default();
        let follow = serde_json::to_value(shot.follow).unwrap_or_default();
        rows.push(RowPlan {
            header: format!(
                "{n} \u{b7} {} \u{b7} {} \u{b7} {}",
                span(shot.cue, shot.cue + shot.dur),
                pacing.as_str().unwrap_or_default(),
                follow.as_str().unwrap_or_default()
            ),
            note: if missing {
                "media missing"
            } else if matches!(shot.move_spec, Some(BoardMove::Own { .. })) {
                "drawn by kino"
            } else {
                "no footage"
            }
            .to_string(),
            quad: [[left, top], [right, top], [right, bottom], [left, bottom]]
                .iter()
                .map(|p| [p[0] as f32, p[1] as f32])
                .collect(),
            boxes,
            eyes,
            covered: portrait.then_some((PORTRAIT_RIGHT as f32, PORTRAIT_BOTTOM as f32)),
            lines: row_lines(shot, &measures, record, missing),
        });
        stills.push(still_scene(shot, record, scene));
        sources.push(source_scene(shot, record));
        listed.push(json!({
            "n": n, "id": shot.id, "start": sec_value(shot.cue),
            "end": sec_value(shot.cue + shot.dur), "inside": measures.inside,
            "edge": measures.edge, "eyes": measures.eyes, "flags": measures.flags,
            "move": shot.move_spec, "plain": is_unplanned_shot(shot),
        }));
        entries.push(Entry {
            shot,
            n,
            measures,
            missing,
            most: Most {
                quote: QUOTE,
                sound: 40,
                mv: 1,
            },
        });
    }
    let (from, to) = (first + BOARD_PAGE + 1, (first + 2 * BOARD_PAGE).min(total));
    let more = if page < pages {
        let which = if from < to {
            format!("shots {from}\u{2013}{to}")
        } else {
            format!("shot {from}")
        };
        format!("more: {which} on page {}", page + 1)
    } else {
        ASK_BOARD.to_string()
    };
    let next = if page < pages {
        format!("look {{mode:\"board\", page:{}}}", page + 1)
    } else {
        "notes {action:\"checkpoint\", id:\"board\"}".to_string()
    };
    let text = fit_page(&head, &mut entries, &more);
    Ok(PagePlan {
        text,
        rows,
        stills,
        sources,
        data: json!({ "board": board.rev, "page": page, "pages": pages, "shots": listed }),
        next,
    })
}

/// Draws the page's stills and source frames (one temporary document, so its fonts load once)
/// and puts the rows together.
fn draw_page(media: &StageMedia, plan: &PagePlan) -> Result<RgbaFrameBuffer, AgentError> {
    let mut doc = kino_schema::create_document();
    doc.id = "board-view".to_string();
    doc.name = "board".to_string();
    doc.scenes = plan.stills.clone();
    doc.scenes.extend(plan.sources.iter().flatten().cloned());
    let options = RenderFrameOptions {
        fps: 30.0,
        ..RenderFrameOptions::default()
    };
    let mut compositor = media.compositor(&doc)?;
    let mut draw = |scene: &Scene, edge: u32| {
        let mut renderer = CompositorFrameRenderer::new(
            &mut compositor,
            &doc,
            scene.id.clone(),
            options.clone(),
            Some(media),
        );
        render_single_frame(&mut renderer, 0.0, scene.width, scene.height, edge)
    };
    let mut rows = Vec::with_capacity(plan.rows.len());
    for ((row, still), source) in plan.rows.iter().zip(&plan.stills).zip(&plan.sources) {
        let source_frame = match source {
            Some(scene) => Some(draw(
                scene,
                panel_edge(scene, BOARD_SOURCE_W, BOARD_SOURCE_H),
            )?),
            None => None,
        };
        let still_frame = draw(still, panel_edge(still, BOARD_STILL_W, BOARD_STILL_H))?;
        rows.push(BoardRowInput {
            header: row.header.clone(),
            source_frame,
            no_footage_note: Some(row.note.clone()),
            still_frame,
            quad_pct: Some(row.quad.clone()),
            boxes: row.boxes.clone(),
            eyes: row.eyes,
            covered: row.covered,
            lines: row.lines.clone(),
        });
    }
    Ok(compose_board_image(&rows)?)
}

/// Page 1's pace, beat and cue lines (`boardPaceLines`), then the Move Bank's picks for the song
/// cues (`bankCueLines`), then the face-and-place line of the scanned footage (`faceAndPlaceLine`).
/// Reads the saved song shape and beats, the saved references' records, the shipped bank and the
/// saved scans; writes nothing.
fn pace_and_bank_lines(
    svc: &AgentService,
    doc: &Document,
    state: &AgentState,
    records: &[MediaRecord],
) -> Vec<String> {
    let media_root = svc.media().media_path("");
    let saved = crate::references::saved_refs(state).saved;
    let name_of = |src: &str| crate::board_pace::name_of(records, src);
    let cue_media = crate::footage_scans::cue_media_for(svc, doc, state);
    let tags_of = |src: &str| cue_media.tags_of(src);
    let input = crate::board_pace::PaceInput {
        doc,
        media_root: &media_root,
        refs: crate::board_pace::measured_refs(&svc.config().data_dir, &saved),
        name_of: &name_of,
        tags_of: &tags_of,
        pool: &cue_media.pool,
        spine: state.brief.as_ref().map(|brief| &brief["style"]["spine"]),
    };
    let (mut lines, shows) = crate::board_pace::board_pace_lines(&input);
    let main = doc.scenes.iter().find(|scene| !scene.is_component);
    let used = crate::board_pace::edit_uses(main, state.deck.as_ref());
    let root = svc.config().repo_root.as_deref();
    lines.extend(crate::board_pace::bank_cue_lines(
        shows.as_ref(),
        &used,
        root,
        crate::board_pace::BANK_CUES,
        false,
    ));
    // The face-and-place line of the scanned footage (`pictureLine`): saved scans only.
    let footage = crate::footage_finder::footage_of(state);
    let picture = crate::footage_shots::face_and_place_line(
        &crate::footage_shots::saved_scans(svc, &footage),
        &crate::footage_finder::text_of(footage.get("want")),
        false,
    );
    if !picture.is_empty() {
        lines.push(format!("footage: {picture}"));
    }
    lines
}

/// The last page's step.
const ASK_BOARD: &str = "step: ask the person (notes checkpoint board)";

/// `look {mode:"board", page?}`. Page 1 of a board with shots also says where the picked heroes
/// are in the edit (kept moments only). A read-only look: nothing is written to the project.
pub(crate) async fn look_board(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: &Document,
    state: &AgentState,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let board = saved_board(doc)?;
    let page = asked_page(input, board)?;
    let first = (page - 1) * BOARD_PAGE;
    let mut records: HashMap<String, Option<FileFacts>> = HashMap::new();
    for shot in board.shots.iter().skip(first).take(BOARD_PAGE) {
        if !has_media(shot) || records.contains_key(&shot.media) {
            continue;
        }
        let found = kino_ops::components::media_id_from_source(&shot.media)
            .filter(|id| svc.media().media_path(id).exists())
            .and_then(|id| svc.media().read_record(&id).ok().flatten())
            .map(|record| FileFacts::of(&record));
        records.insert(shot.media.clone(), found);
    }
    let plan = plan_page(
        doc,
        board,
        page,
        &records,
        crate::sound_search::search_on(svc),
    )?;
    // Page 1 also says the board's pace beside the references, the song's beats after its drop,
    // what plays on the song's and the story's cues, the Move Bank's picks for those cues and
    // where the picked heroes are.
    let mut facts = Vec::new();
    if page == 1 {
        let all = svc.media().read_all_records()?;
        facts.extend(pace_and_bank_lines(svc, doc, state, &all));
        facts.extend(Box::pin(crate::heroes::heroes_lines(svc, doc, state, &all, true)).await);
    }
    let heroes = facts;

    let media = StageMedia::new(svc.media());
    let data_dir = svc.config().data_dir.clone();
    let project = project_id.to_string();
    let (plan, path, missing) = tokio::task::spawn_blocking(move || {
        let image = draw_page(&media, &plan)?;
        let path = cache_picture(&data_dir, &project, "board", rev, &image)?;
        Ok::<_, AgentError>((plan, path, media.problems()))
    })
    .await
    .map_err(|e| AgentError::Internal(format!("look worker failed: {e}")))??;

    let mut text = plan.text;
    for line in heroes {
        text.push('\n');
        text.push_str(&line);
    }
    text.push_str(&format!("\nimage {}", path.display()));
    if !missing.is_empty() {
        text.push_str(&format!("\nNot drawn: {}.", missing.join("; ")));
    }
    let mut data = json!({ "rev": rev, "mode": "board", "path": path });
    for (key, value) in plan.data.as_object().into_iter().flatten() {
        data[key] = value.clone();
    }
    // The last page leads to asking the person; while references still count, to those first.
    let mut next = plan.next;
    if next.starts_with("notes")
        && let Some(first) = crate::order::references_first(state, doc)
    {
        text = text.replacen(
            ASK_BOARD,
            &format!("step: {}, then ask board", first.step),
            1,
        );
        next = format!("{} {}", first.tool, first.input);
    }
    Ok(ToolResponse::ok(data, text).with_next(next))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(value: Value) -> BoardShot {
        let mut base = json!({
            "id": "S1", "cue": 0, "dur": 1.25, "pacing": "beat_cut", "media": "/api/media/a.mp4",
            "in": 2, "crop": [10, 0, 50, 100], "subject": "none", "follow": "steady",
            "text": "none", "sound": "none", "why": "open on the face", "alts": [],
        });
        for (key, field) in value.as_object().expect("fields") {
            base[key] = field.clone();
        }
        serde_json::from_value(base).expect("shot")
    }

    #[test]
    fn shot_measures_flags_the_crop_the_eyes_and_the_captions() {
        // A face cut by the crop's right side, eyes low on a 9:16 video, a caption under the app.
        let cut = shot(json!({
            "subject": { "what": "face", "boxes": [[50, 10, 20, 30]], "eyes": 80 },
            "text": { "text": "Hi", "family": "Inter", "weight": 700, "size": 64, "y": 70,
                "fill": "#ffffff" },
        }));
        let measured = shot_measures(&cut, 1080.0, 1920.0);
        assert_eq!(measured.inside, vec![50]);
        assert_eq!((measured.edge, measured.eyes), (Some(0), Some(80)));
        assert_eq!(
            measured.flags,
            [
                "subject 50% in the crop",
                "eyes 80% from the top",
                EYES_UNDER_CAPTIONS,
                TEXT_UNDER_CAPTIONS
            ]
        );
        // On 16:9, a subject well inside, 4% from the side, eyes in the upper third.
        let near = shot(json!({
            "crop": [0, 0, 100, 100],
            "subject": { "what": "face", "boxes": [[4, 10, 20, 30]], "eyes": 30 },
        }));
        let measured = shot_measures(&near, 1920.0, 1080.0);
        assert_eq!(measured.flags, ["subject 4% from the crop edge"]);
        let line = shot_line(&Entry {
            shot: &near,
            n: 1,
            measures: measured,
            missing: false,
            most: Most {
                quote: QUOTE,
                sound: 40,
                mv: 1,
            },
        });
        assert_eq!(
            line,
            "1 (S1) 0\u{2013}1.25 s: 100% in, eyes 30%; text none; sound none \u{b7} look: 4% from the edge, plain"
        );
    }

    #[test]
    fn style_frame_uses_the_first_footage_shot_and_cases_the_words() {
        let board = |shots: Vec<BoardShot>| Board {
            rev: 1,
            music: "none".to_string(),
            calls: Vec::new(),
            open: Vec::new(),
            shots,
            extra: Default::default(),
        };
        let plain = shot(json!({ "id": "S1", "media": "none", "in": "none", "crop": "none" }));
        let footage = shot(json!({ "id": "S2" }));
        let mut records = HashMap::new();
        records.insert(
            "/api/media/a.mp4".to_string(),
            Some(FileFacts {
                name: None,
                mime: "video/mp4".to_string(),
                width: 1920.0,
                height: 1080.0,
                duration: 9.0,
            }),
        );
        let fonts = json!({ "display": { "family": "Anton", "weight": 400 } });
        let message = Some("make the fastest local motion engine ever seen");
        // No shot names a text: the style spec's display face says the message's first 6 words.
        let shots = board(vec![plain.clone(), footage.clone()]);
        let facts = style_frame_facts(&shots, " all caps condensed ", &records, &fonts, message);
        assert_eq!(
            facts,
            Some(json!({ "shot": "S2", "type": "all caps condensed",
                "text": "MAKE THE FASTEST LOCAL MOTION ENGINE", "family": "Anton", "weight": 400,
                "size": null, "fill": "#ffffff", "y": 50 }))
        );
        // A text on another shot is the board's own type; no type direction or footage: no frame.
        let named = shot(
            json!({ "id": "S3", "media": "none", "in": "none", "crop": "none",
            "text": { "text": "Hi There", "family": "Inter", "weight": 800, "size": 72, "y": 30,
                "fill": "#ff0000" } }),
        );
        let shots = board(vec![footage, named]);
        let facts = style_frame_facts(&shots, "lowercase", &records, &fonts, None).expect("frame");
        assert_eq!(
            (&facts["text"], &facts["family"], &facts["y"]),
            (&json!("hi there"), &json!("Inter"), &json!(30.0))
        );
        assert_eq!(style_frame_facts(&shots, " ", &records, &fonts, None), None);
        assert_eq!(
            style_frame_facts(&board(vec![plain]), "caps", &records, &fonts, message),
            None
        );
    }

    #[test]
    fn fit_page_shortens_quotes_then_leaves_them_out() {
        let long = "a very long line of on-screen words that goes on and on";
        let shots: Vec<BoardShot> = (1..=4)
            .map(|n| {
                shot(json!({
                    "id": format!("S{n}"), "media": "none", "in": "none", "crop": "none",
                    "text": { "text": long, "family": "Inter", "weight": 700, "size": 64,
                        "y": 20, "fill": "#ffffff" },
                    "sound": { "media": "/api/media/s.mp3", "what": long },
                    "move": { "none": "cut" },
                }))
            })
            .collect();
        let mut entries: Vec<Entry> = shots
            .iter()
            .enumerate()
            .map(|(index, shot)| Entry {
                shot,
                n: index + 1,
                measures: shot_measures(shot, 1920.0, 1080.0),
                missing: false,
                most: Most {
                    quote: QUOTE,
                    sound: 40,
                    mv: 1,
                },
            })
            .collect();
        // A long first line leaves less room: the quotes give up 4 characters at a time.
        let head = "h".repeat(200);
        let text = fit_page(&head, &mut entries, "step: ask");
        assert!(estimate_tokens(&text) <= PAGE_TOKENS, "{text}");
        assert!(entries.iter().all(|e| e.most.quote < QUOTE), "{text}");
        assert!(
            text.contains("2 (S2) 0\u{2013}1.25 s: no footage; text \"a "),
            "{text}"
        );
        // With no room at all, every quote is left out and the page is said as it is.
        let head = "h".repeat(480);
        let text = fit_page(&head, &mut entries, "step: ask");
        assert!(
            text.contains("\n4 (S4) 0\u{2013}1.25 s: no footage\nstep: ask"),
            "{text}"
        );
    }
}
