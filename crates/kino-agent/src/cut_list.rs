//! `inspect {targets:["cuts"]}` (`backend/agent/cut-list.mjs`): every cut in the video, one line
//! each, with what was said around it, so an agent (and the person) can see whether a cut lands
//! between sentences or inside one:
//!
//! ```text
//! cuts in s1 (24 s): 3 · words from whisper (saved transcripts; word times run early) · dB: loudness change across the cut
//! 4.2s interview-1 > broll-2 · before "…we built this" · after nothing · -38 dB
//! 9.8s broll-2 > interview-2 · before nothing · after "So the next…" MID-SENTENCE · +36 dB
//! ```
//!
//! A cut is a time inside the scene where a video or audio clip starts or ends (clips that meet
//! within CUT_JOIN seconds are one cut). "before" is the last 3 words the clips that end there
//! say, "after" the first 3 the clips that start there say; MID-SENTENCE marks a side whose file
//! goes on (or began) inside a sentence or a word there. A heard clip that plays across the cut
//! (a voice under B-roll) is named "plays on", and its words and sound count on both sides. The
//! dB is the change in loudness across the cut (each file's saved waveform peaks, times the
//! layer's volume). At most CUT_LINES cuts per answer; the last line says how to ask for the rest.
//! Nothing is transcribed or measured here: inspect reads the saved transcripts and peaks.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use kino_anim::{MediaPlaybackRange, media_playback_range, media_sound_time, volume_at};
use kino_audio_plan::speech::{FILLERS, TranscriptWord, plain_word};
use kino_blocks::footage_plan::js_num;
use kino_schema::{Document, Layer, LayerType, Scene};
use kino_store::AgentCodes;
use serde_json::Value;

use crate::AgentService;
use crate::refs::ref_name;
use crate::types::AgentError;

/// Cut lines in one answer (`CUT_LINES`).
pub(crate) const CUT_LINES: usize = 40;
const CUT_JOIN: f64 = 0.02;
const WORDS: usize = 3;
const SILENT: f64 = -60.0;
const WORD_EDGE: f64 = 0.05;
/// `engine/quality/rules/speech.js` SPEECH_TAIL and SPEECH_HEAD.
const SPEECH_TAIL: f64 = 0.6;
const SPEECH_HEAD: f64 = 0.3;
/// `engine/quality/loudness.js` EDGE_WINDOW and the short-term level's span.
const EDGE_WINDOW: f64 = 0.12;
const SHORT_TERM: f64 = 0.05;
const TAG_WORDS: usize = 3;

/// The `from` of a cut target: 0 for "cuts", 60 for "cuts[from=60]", `None` for anything else
/// (`^cuts(?:\[from=(\d+(?:\.\d+)?)\])?$`).
pub(crate) fn cut_target_from(target: &str) -> Option<f64> {
    let rest = target.trim().strip_prefix("cuts")?;
    if rest.is_empty() {
        return Some(0.0);
    }
    let number = rest.strip_prefix("[from=")?.strip_suffix(']')?;
    let (whole, frac) = match number.split_once('.') {
        Some((whole, frac)) => (whole, Some(frac)),
        None => (number, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || frac.is_some_and(|f| !digits(f)) {
        return None;
    }
    number.parse().ok()
}

/// JavaScript's `Math.round`: halves go up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `engine/numbers.js` round to 3 places, as JavaScript prints it.
fn sec(value: f64) -> String {
    js_num(js_round(value * 1000.0) / 1000.0)
}

/// The short-term levels of a file's saved peaks (`soundLevels`): dB per peak and seconds per peak.
#[derive(Debug, Clone)]
pub(crate) struct SoundLevels {
    levels: Vec<f32>,
    step: f64,
}

impl SoundLevels {
    /// The levels of a peaks record (`{available, duration, secondsPerPeak, peaks}`), or `None`
    /// without usable peaks.
    pub(crate) fn of(data: &Value) -> Option<Self> {
        let peaks: Vec<f64> = data["peaks"]
            .as_array()?
            .iter()
            .map(|p| p.as_f64().unwrap_or(f64::NAN))
            .collect();
        let step = data["secondsPerPeak"].as_f64()?;
        if data["available"] != true || peaks.is_empty() || step.is_nan() || step <= 0.0 {
            return None;
        }
        let half = js_round(SHORT_TERM / step / 2.0).max(0.0) as usize;
        let levels = (0..peaks.len())
            .map(|index| {
                let window =
                    &peaks[index.saturating_sub(half)..=(index + half).min(peaks.len() - 1)];
                let sum: f64 = window.iter().map(|p| p * p).sum();
                (10.0 * (sum / window.len() as f64).max(1e-10).log10()) as f32
            })
            .collect();
        Some(Self { levels, step })
    }

    fn index_at(&self, time: f64) -> usize {
        let last = self.levels.len() as f64 - 1.0;
        (time / self.step).floor().min(last).max(0.0) as usize
    }

    /// The median level (dB) from `from` to `to` seconds in the file (`levelBetween`).
    fn level_between(&self, from: f64, to: f64) -> f64 {
        let start = self.index_at(from.max(0.0));
        let end = start.max(self.index_at(from.max(to) - 1e-6));
        let mut values = self.levels[start..=end].to_vec();
        values.sort_by(f32::total_cmp);
        f64::from(values[values.len() / 2])
    }
}

/// The saved waveform peaks beside a media file (`<file>.peaks`, `audioPeaks.saved`), or `None`.
/// Never decodes.
pub(crate) fn saved_sound(file: &Path) -> Option<SoundLevels> {
    let bytes = std::fs::read(format!("{}.peaks", file.display())).ok()?;
    let mut saved: Value = serde_json::from_slice(&bytes).ok()?;
    let data = saved.get_mut("data")?.take();
    let valid = serde_json::from_value::<kino_audio::AudioPeaksSidecar>(data.clone())
        .is_ok_and(|peaks| peaks.is_valid());
    valid.then(|| SoundLevels::of(&data)).flatten()
}

/// What is known of one heard layer's sound: its saved transcript's words (`None` without one,
/// with `missing` saying why) and its saved levels.
#[derive(Debug, Clone)]
pub(crate) struct Heard {
    pub words: Option<Vec<TranscriptWord>>,
    pub missing: String,
    pub sound: Option<SoundLevels>,
}

/// The cut list as text, with the number of cuts and of cuts shown.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CutList {
    pub text: String,
    pub count: usize,
    pub shown: usize,
}

struct Clip<'a> {
    layer: &'a Layer,
    range: MediaPlaybackRange,
}

struct Cut<'a, 'c> {
    time: f64,
    outs: Vec<&'c Clip<'a>>,
    ins: Vec<&'c Clip<'a>>,
}

/// The layer is switched off (`enabled: false`).
fn disabled(layer: &Layer) -> bool {
    layer.extra.get("enabled") == Some(&Value::Bool(false))
}

fn is_media(layer: &Layer) -> bool {
    matches!(layer.layer_type, LayerType::Video | LayerType::Audio)
        && !layer.src.is_empty()
        && !disabled(layer)
}

/// The clips of a scene a cut can start or end: enabled video and audio layers with a file.
fn clips_of(scene: &Scene) -> Vec<Clip<'_>> {
    scene
        .layers
        .iter()
        .filter(|layer| is_media(layer))
        .filter_map(|layer| {
            media_playback_range(layer, scene.duration).map(|range| Clip { layer, range })
        })
        .collect()
}

/// The cuts of a scene in time order (`sceneCuts`); the scene's own start and end are not cuts.
fn scene_cuts<'a, 'c>(scene: &Scene, clips: &'c [Clip<'a>]) -> Vec<Cut<'a, 'c>> {
    let mut edges: Vec<(f64, bool, &Clip)> = Vec::new();
    for clip in clips {
        if clip.range.start > CUT_JOIN {
            edges.push((clip.range.start, true, clip));
        }
        if clip.range.end < scene.duration - CUT_JOIN {
            edges.push((clip.range.end, false, clip));
        }
    }
    edges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut cuts: Vec<Cut> = Vec::new();
    for (time, starts, clip) in edges {
        if cuts.last().is_none_or(|cut| time - cut.time > CUT_JOIN) {
            cuts.push(Cut {
                time,
                outs: Vec::new(),
                ins: Vec::new(),
            });
        }
        let cut = cuts.last_mut().expect("a cut");
        if starts {
            cut.ins.push(clip);
        } else {
            cut.outs.push(clip);
        }
    }
    cuts
}

fn ends_sentence(text: &str) -> bool {
    text.trim()
        .trim_end_matches(['"', '\'', '\u{201d}', '\u{2019}', ')', ']'])
        .ends_with(['.', '!', '?', '\u{2026}'])
}

fn is_filler(text: &str) -> bool {
    let plain = plain_word(text);
    if FILLERS.contains(&plain.as_str()) {
        return true;
    }
    // /^m+h+m+$/
    let rest = plain.trim_start_matches('m');
    let after_h = rest.trim_start_matches('h');
    rest.len() < plain.len()
        && after_h.len() < rest.len()
        && !after_h.is_empty()
        && after_h.chars().all(|c| c == 'm')
}

fn position(text: &str, any: &[char]) -> Option<usize> {
    text.find(any)
}

/// Two words of one tag: no punctuation and no gap between them.
fn touching(before: &TranscriptWord, after: &TranscriptWord) -> bool {
    !before
        .text
        .trim()
        .ends_with(['.', ',', '!', '?', ';', ':', '\u{2026}'])
        // A gap that is not a number is no gap, as in the original.
        && (after.start - before.end).partial_cmp(&0.1) != Some(std::cmp::Ordering::Greater)
}

/// The word ends inside an open tag ("[camera", "music)(upbeat").
fn ends_in_tag(text: &str) -> bool {
    let last = |c: char| text.rfind(c).map_or(-1, |i| i as i64);
    last('[').max(last('(')) > last(']').max(last(')'))
}

/// The word that closes the tag opened at `words[index]`, within TAG_WORDS touching words.
fn tag_close(words: &[TranscriptWord], index: usize) -> Option<usize> {
    let mut next = index + 1;
    while next <= index + TAG_WORDS && next < words.len() {
        if !touching(&words[next - 1], &words[next]) {
            return None;
        }
        if words[next].text.contains([']', ')']) {
            return Some(next);
        }
        next += 1;
    }
    None
}

/// A sound written as one word over and over is no voice (`soundAsWords`).
fn sound_as_words(words: &[&TranscriptWord]) -> bool {
    if words.len() < 3 {
        return false;
    }
    let distinct: HashSet<String> = words.iter().map(|w| plain_word(&w.text)).collect();
    distinct.len() as f64 / words.len() as f64 <= 0.34
}

/// The words a voice really says (`spokenWords`): tags, "(unclear)" entries and fillers go, and
/// a transcript of one sound written over and over says nothing.
fn spoken_words(words: &[TranscriptWord]) -> Vec<&TranscriptWord> {
    let mut kept: Vec<&TranscriptWord> = Vec::new();
    let mut index = 0;
    while index < words.len() {
        let word = &words[index];
        let text = word.text.as_str();
        if !text.contains(['[', ']', '(', ')']) {
            if !word.unclear
                && !text.contains('♪')
                && !plain_word(text).is_empty()
                && !is_filler(text)
            {
                kept.push(word);
            }
            index += 1;
            continue;
        }
        let close = position(text, &[']', ')']);
        let open = position(text, &['[', '(']);
        if let Some(close) = close
            && open.is_none_or(|open| close < open)
        {
            // A tag whose opening bracket was lost: the words touching it just before are the tag.
            let mut joined = word;
            let mut count = 0;
            while count < TAG_WORDS && kept.last().is_some_and(|last| touching(last, joined)) {
                joined = kept.pop().expect("a kept word");
                count += 1;
            }
        }
        while ends_in_tag(&words[index].text) {
            match tag_close(words, index) {
                Some(end) => index = end,
                None => break,
            }
        }
        index += 1;
    }
    if sound_as_words(&kept) {
        Vec::new()
    } else {
        kept
    }
}

/// What one clip says next to a cut: its words and whether that side is cut mid-sentence, or why
/// there are none.
enum Said<'w> {
    Words(Vec<&'w TranscriptWord>, bool),
    Missing(String),
}

/// The words one clip says next to the cut (`wordsAt`).
fn words_at<'w>(clip: &Clip, outs: bool, heard: &'w HashMap<String, Heard>) -> Said<'w> {
    let Some(entry) = heard.get(&clip.layer.id) else {
        return Said::Missing("muted".into());
    };
    let Some(all) = &entry.words else {
        return Said::Missing(entry.missing.clone());
    };
    if clip.range.remapped {
        return Said::Missing("speed changed".into());
    }
    let words = spoken_words(all);
    let in_source = clip.range.offset;
    let out_source = clip.range.offset + clip.range.duration;
    if outs {
        let heard_words: Vec<&TranscriptWord> = words
            .iter()
            .copied()
            .filter(|w| w.start < out_source - WORD_EDGE && w.end > in_source)
            .collect();
        let next = words.iter().find(|w| w.start >= out_source - WORD_EDGE);
        let cut_word = words
            .iter()
            .any(|w| w.start < out_source - WORD_EDGE && w.end > out_source + WORD_EDGE);
        let mid = cut_word
            || heard_words.last().zip(next).is_some_and(|(last, next)| {
                !ends_sentence(&last.text) && next.start - out_source <= SPEECH_TAIL
            });
        let skip = heard_words.len().saturating_sub(WORDS);
        return Said::Words(heard_words[skip..].to_vec(), mid);
    }
    let heard_words: Vec<&TranscriptWord> = words
        .iter()
        .copied()
        .filter(|w| w.end > in_source + WORD_EDGE && w.start < out_source)
        .collect();
    let previous = words.iter().rev().find(|w| w.end <= in_source + WORD_EDGE);
    let cut_word = words
        .iter()
        .any(|w| w.start < in_source - WORD_EDGE && w.end > in_source + WORD_EDGE);
    let mid = cut_word
        || previous.is_some_and(|previous| {
            !heard_words.is_empty()
                && !ends_sentence(&previous.text)
                && in_source - previous.end <= SPEECH_HEAD
        });
    Said::Words(heard_words.into_iter().take(WORDS).collect(), mid)
}

/// The words a clip playing across the cut says just before it or just after (`wordsAcross`):
/// its voice is not cut there, so it is never mid-sentence.
fn words_across<'w>(
    clip: &Clip,
    time: f64,
    outs: bool,
    heard: &'w HashMap<String, Heard>,
) -> Said<'w> {
    let entry = &heard[&clip.layer.id];
    let Some(all) = &entry.words else {
        return Said::Missing(entry.missing.clone());
    };
    if clip.range.remapped {
        return Said::Missing("speed changed".into());
    }
    let words = spoken_words(all);
    let at = media_sound_time(clip.layer, time);
    if outs {
        let before: Vec<&TranscriptWord> = words
            .into_iter()
            .filter(|w| w.start < at && w.end > clip.range.offset)
            .collect();
        let skip = before.len().saturating_sub(WORDS);
        return Said::Words(before[skip..].to_vec(), false);
    }
    let end = clip.range.offset + clip.range.duration;
    let after = words
        .into_iter()
        .filter(|w| w.start >= at && w.start < end)
        .take(WORDS)
        .collect();
    Said::Words(after, false)
}

fn said(words: &[&TranscriptWord]) -> String {
    words
        .iter()
        .map(|w| w.text.trim())
        .collect::<Vec<_>>()
        .join(" ")
}

/// What one side of a cut says, as text, and whether any of it came from a transcript
/// (`sideText`).
fn side_text(
    clips: &[&Clip],
    across: &[&Clip],
    time: f64,
    outs: bool,
    heard: &HashMap<String, Heard>,
) -> (String, bool) {
    if clips.is_empty() && across.is_empty() {
        return ("nothing".into(), false);
    }
    let found: Vec<Said> = clips
        .iter()
        .map(|clip| words_at(clip, outs, heard))
        .chain(
            across
                .iter()
                .map(|clip| words_across(clip, time, outs, heard)),
        )
        .collect();
    let spoken: Vec<(&Vec<&TranscriptWord>, bool)> = found
        .iter()
        .filter_map(|entry| match entry {
            Said::Words(words, mid) if !words.is_empty() => Some((words, *mid)),
            _ => None,
        })
        .collect();
    if spoken.is_empty() {
        let mut why: Vec<&str> = Vec::new();
        for entry in &found {
            let reason = match entry {
                Said::Missing(reason) => reason.as_str(),
                Said::Words(..) => "no words",
            };
            if !why.contains(&reason) {
                why.push(reason);
            }
        }
        return (why.join(", "), false);
    }
    let text = spoken
        .iter()
        .map(|(words, _)| {
            if outs {
                format!("\"…{}\"", said(words))
            } else {
                format!("\"{}…\"", said(words))
            }
        })
        .collect::<Vec<_>>()
        .join(" + ");
    let mid = if spoken.iter().any(|(_, mid)| *mid) {
        " MID-SENTENCE"
    } else {
        ""
    };
    (format!("{text}{mid}"), true)
}

/// The loudness of one side of a cut (`sideLevel`): the loudest heard clip there (those playing
/// across it included) in dB times its volume, SILENT with none, `None` when a heard clip has no
/// saved peaks.
fn side_level(
    clips: &[&Clip],
    across: &[&Clip],
    time: f64,
    outs: bool,
    heard: &HashMap<String, Heard>,
) -> Option<f64> {
    let mut loudest = SILENT;
    let sides = clips
        .iter()
        .map(|clip| {
            let at = if outs {
                clip.range.end - 1e-3
            } else {
                clip.range.start + 1e-3
            };
            (clip.layer, at)
        })
        .chain(across.iter().map(|clip| (clip.layer, time)));
    for (layer, at) in sides {
        let volume = volume_at(layer, at);
        let Some(entry) = heard.get(&layer.id).filter(|_| volume > 0.0) else {
            continue;
        };
        let sound = entry.sound.as_ref()?;
        let file = media_sound_time(layer, at);
        let level = if outs {
            sound.level_between(file - EDGE_WINDOW, file)
        } else {
            sound.level_between(file, file + EDGE_WINDOW)
        };
        loudest = loudest.max(level + 20.0 * volume.log10());
    }
    Some(loudest.max(SILENT))
}

/// The cut list of `scene` (`cutListText`). `heard` holds each heard layer (a layer not in it is
/// muted); `name` names a layer or scene; `from` (seconds) starts the list at a later cut.
pub(crate) fn cut_list_text(
    scene: &Scene,
    heard: &HashMap<String, Heard>,
    name: &dyn Fn(&str) -> String,
    from: f64,
) -> CutList {
    let clips = clips_of(scene);
    let cuts = scene_cuts(scene, &clips);
    let listed: Vec<&Cut> = cuts.iter().filter(|cut| cut.time >= from - 1e-6).collect();
    let shown = &listed[..listed.len().min(CUT_LINES)];
    let names = |list: &[&Clip]| {
        if list.is_empty() {
            "nothing".to_string()
        } else {
            list.iter()
                .map(|clip| name(&clip.layer.id))
                .collect::<Vec<_>>()
                .join("+")
        }
    };
    let mut whisper = false;
    let mut lines: Vec<String> = shown
        .iter()
        .map(|cut| {
            // The heard clips playing across the cut: a voice under B-roll goes on through it.
            let across: Vec<&Clip> = clips
                .iter()
                .filter(|clip| {
                    heard.contains_key(&clip.layer.id)
                        && clip.range.start < cut.time - CUT_JOIN
                        && clip.range.end > cut.time + CUT_JOIN
                })
                .collect();
            let (before, said_before) = side_text(&cut.outs, &across, cut.time, true, heard);
            let (after, said_after) = side_text(&cut.ins, &across, cut.time, false, heard);
            whisper |= said_before || said_after;
            let out = side_level(&cut.outs, &across, cut.time, true, heard);
            let into = side_level(&cut.ins, &across, cut.time, false, heard);
            let jump = match (out, into) {
                (Some(out), Some(into)) => format!(
                    "{}{} dB",
                    if into - out >= 0.0 { "+" } else { "" },
                    js_num(js_round(into - out))
                ),
                _ => "dB unknown".to_string(),
            };
            let on = if across.is_empty() {
                String::new()
            } else {
                format!(
                    " ({} play{} on)",
                    names(&across),
                    if across.len() == 1 { "s" } else { "" }
                )
            };
            format!(
                "{}s {} > {}{on} · before {before} · after {after} · {jump}",
                sec(cut.time),
                names(&cut.outs),
                names(&cut.ins)
            )
        })
        .collect();
    let mut head = format!(
        "cuts in {} ({} s): {}",
        name(&scene.id),
        sec(scene.duration),
        cuts.len()
    );
    if from > 0.0 {
        head.push_str(&format!(", {} from {}s", listed.len(), js_num(from)));
    }
    if whisper {
        head.push_str(" · words from whisper (saved transcripts; word times run early)");
    }
    if !shown.is_empty() {
        head.push_str(" · dB: loudness change across the cut");
    }
    if cuts.is_empty() {
        lines.push(if clips.is_empty() {
            "no cuts: the scene has no video or audio clips".into()
        } else {
            "no cuts: every clip plays from the scene's start to its end".into()
        });
    } else if shown.is_empty() {
        lines.push(format!("no cuts from {}s", js_num(from)));
    }
    if listed.len() > shown.len() {
        let next = sec(listed[shown.len()].time);
        lines.push(format!(
            "{} more from {next}s: inspect \"cuts[from={next}]\" for the next ones",
            listed.len() - shown.len()
        ));
    }
    lines.insert(0, head);
    CutList {
        text: lines.join("\n"),
        count: cuts.len(),
        shown: shown.len(),
    }
}

/// The cuts of the video (its longest shown scene) with the words around each from the saved
/// transcripts and the loudness from the saved peaks (`cutListFor`). Nothing is transcribed here.
pub(crate) fn cut_list_for(
    svc: &AgentService,
    doc: &Document,
    codes: &AgentCodes,
    brief: Option<&Value>,
    from: f64,
) -> Result<CutList, AgentError> {
    let scene = crate::check_facts::video_scene(doc)
        .ok_or_else(|| AgentError::InvalidInput("cuts: the project has no scene.".into()))?;
    let mut heard = HashMap::new();
    for layer in scene.layers.iter().filter(|layer| is_media(layer)) {
        let audible = layer.volume > 0.0
            || layer
                .animations
                .iter()
                .any(|a| kino_audio_plan::common::anim_to_volume(a).is_some());
        if !audible {
            continue;
        }
        let file = crate::audio_measure::library_file_or_refuse(svc, layer)
            .map_err(AgentError::InvalidInput)?;
        let music = crate::timeline_ops::music_beats(&file).is_some();
        let transcript = if music {
            None
        } else {
            crate::transcripts::saved(&file, doc, brief, &layer.src, false)
        };
        heard.insert(
            layer.id.clone(),
            Heard {
                words: transcript.map(|t| t.words),
                missing: if music {
                    "music".into()
                } else {
                    "not transcribed yet (check {pixels:true} transcribes it)".into()
                },
                sound: saved_sound(&file),
            },
        );
    }
    Ok(cut_list_text(
        scene,
        &heard,
        &|id| ref_name(id, codes),
        from,
    ))
}
