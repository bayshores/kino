//! `voice_under_bed`, as the original (`engine/quality/rules/soundMix.js` `voiceUnderBed`,
//! `spokenLines`, `measuredBeds`): each spoken line, leveled as the export levels it and heard
//! with its volumes, against the beds under it (music, street sound, any sound of 3 s or more)
//! from their LUFS curves (`SpeechEntry::levels`), and the quietest two words in a row of it.
//!
//! The voices are read the way the original's `heardEdges` (`rules/speech.js`) reads them: the
//! stretch a layer is heard, its words without the ones cut on purpose, said over silence, sound
//! tags or fillers, each with the pause to the next word said.

use std::collections::HashSet;

use kino_anim::{MediaPlaybackRange, is_remapped, media_playback_range, volume_at};
use kino_audio_plan::common::layer_enabled;
use kino_audio_plan::mix::{
    BedSpec, HeardWord, LoudnessCurve, VOICE_OVER_BED, VOICE_OVER_MUSIC, bed_loudness, energy_mean,
    leveled_voice, voice_lines_split,
};
use kino_audio_plan::speech::{
    FILLERS, Transcript, TranscriptWord, cut_words_of, is_sound_tag, plain_word, speech_pieces,
};
use kino_schema::{Layer, LayerType, Scene};

use crate::check_view::CheckView;
use crate::types::{AudioLevelsData, AudioLoudnessData, CheckContext, Finding, FixSpec, Severity};

// speech.js
const HEARD: f64 = 0.05;
const JOIN: f64 = 0.1;
const WORD_EDGE: f64 = 0.05;
const MAX_MOVE: f64 = 8.0;
const SENTENCE_PAUSE: f64 = 0.3;
const TAG_WORDS: usize = 3;
// loudness.js: under this level all through, a word was not said.
const SILENT_UNDER: f64 = -40.0;
// soundMix.js
const OVER_BED: f64 = VOICE_OVER_BED;
const WORDS_OVER_BED: f64 = 3.0;
const BED_SECONDS: f64 = 3.0;

/// JS `Math.round`: halves go up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

fn lu(value: f64) -> f64 {
    js_round(value * 10.0) / 10.0 + 0.0
}

fn sec(value: f64) -> f64 {
    js_round(value * 100.0) / 100.0 + 0.0
}

/// The stretch a layer is heard (`heardRange`): its Play range without the silent ends of a fade.
#[derive(Clone, Copy)]
struct HeardRange {
    range: MediaPlaybackRange,
    heard_start: f64,
    heard_end: f64,
    in_source: f64,
    out_source: f64,
}

fn is_heard(layer: &Layer) -> bool {
    matches!(layer.layer_type, LayerType::Audio | LayerType::Video)
        && !layer.src.is_empty()
        && layer_enabled(layer)
}

fn heard_range(layer: &Layer, duration: f64) -> Option<HeardRange> {
    let range = media_playback_range(layer, duration)?;
    if range.remapped || is_remapped(layer) {
        return None;
    }
    let step = 1.0 / 60.0;
    let (mut start, mut end) = (range.start, range.end);
    while start < end && volume_at(layer, start + step / 2.0) <= HEARD {
        start += step;
    }
    while end > start && volume_at(layer, end - step / 2.0) <= HEARD {
        end -= step;
    }
    if end - start < 0.05 {
        return None;
    }
    Some(HeardRange {
        range,
        heard_start: start,
        heard_end: end,
        in_source: range.offset + (start - range.start),
        out_source: range.offset + (end - range.start),
    })
}

/// The heard stretches of other clips of the same take on the same clock (`sameClock`, heard only).
fn same_clock_heard(scene: &Scene, layer: &Layer) -> Vec<HeardRange> {
    let Some(own) = media_playback_range(layer, scene.duration) else {
        return Vec::new();
    };
    if own.remapped || is_remapped(layer) {
        return Vec::new();
    }
    scene
        .layers
        .iter()
        .filter(|other| {
            other.id != layer.id && other.src == layer.src && is_heard(other) && !is_remapped(other)
        })
        .filter(|other| {
            media_playback_range(other, scene.duration).is_some_and(|range| {
                ((range.start - range.offset) - (own.start - own.offset)).abs() <= JOIN
            })
        })
        .filter_map(|other| heard_range(other, scene.duration))
        .collect()
}

/// The transcript indices left out on purpose (`removedWords`).
fn removed_words(
    layer: &Layer,
    range: &HeardRange,
    transcript: &Transcript,
    pieces: &[&Layer],
    siblings: &[HeardRange],
) -> HashSet<usize> {
    let mut removed = cut_words_of(pieces, transcript);
    let near: Vec<&HeardRange> = siblings
        .iter()
        .filter(|heard| {
            heard.heard_start - range.heard_end <= MAX_MOVE
                && range.heard_start - heard.heard_end <= MAX_MOVE
        })
        .collect();
    if !near.is_empty() {
        let played: Vec<&HeardRange> = std::iter::once(range).chain(near).collect();
        let from = played
            .iter()
            .map(|s| s.in_source)
            .fold(f64::INFINITY, f64::min);
        let to = played
            .iter()
            .map(|s| s.out_source)
            .fold(f64::NEG_INFINITY, f64::max);
        for (index, word) in transcript.words.iter().enumerate() {
            if word.start >= from
                && word.end <= to
                && !played.iter().any(|s| {
                    word.start < s.out_source - WORD_EDGE && word.end > s.in_source + WORD_EDGE
                })
            {
                removed.insert(index);
            }
        }
    }
    let to_scene = |time: f64| range.range.start + (time - range.range.offset);
    for (index, word) in transcript.words.iter().enumerate() {
        let (from, to) = (to_scene(word.start), to_scene(word.end));
        if from >= range.heard_start
            && to <= range.heard_end
            && [from, (from + to) / 2.0, to]
                .iter()
                .all(|&time| volume_at(layer, time) <= HEARD)
        {
            removed.insert(index);
        }
    }
    removed
}

/// The loudest short-term level from `from` to `to` file seconds (`peakBetween`).
fn peak_between(sound: &AudioLoudnessData, from: f64, to: f64) -> f64 {
    let last = sound.db.len().saturating_sub(1);
    let index_at = |time: f64| ((time / sound.step).floor().max(0.0) as usize).min(last);
    let start = index_at(from.max(0.0));
    let end = start.max(index_at(from.max(to) - 1e-6));
    sound.db[start..=end]
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max)
}

/// A word said, with the seconds to the next word the recording says (`withPauses`).
#[derive(Clone, Copy)]
struct Said<'a> {
    word: &'a TranscriptWord,
    pause_after: f64,
}

fn with_pauses<'a>(words: &[&'a TranscriptWord]) -> Vec<Said<'a>> {
    let mut next: Option<&TranscriptWord> = None;
    let mut timed: Vec<Said<'a>> = Vec::with_capacity(words.len());
    for &word in words.iter().rev() {
        timed.push(Said {
            word,
            pause_after: next.map_or(f64::INFINITY, |n| n.start - word.end),
        });
        if !is_sound_tag(&word.text) {
            next = Some(word);
        }
    }
    timed.reverse();
    timed
}

fn is_filler(text: &str) -> bool {
    let plain = plain_word(text);
    if FILLERS.contains(&plain.as_str()) {
        return true;
    }
    // /^m+h+m+$/
    let chars: Vec<char> = plain.chars().collect();
    let ms = chars.iter().take_while(|&&c| c == 'm').count();
    let hs = chars[ms..].iter().take_while(|&&c| c == 'h').count();
    let tail = &chars[ms + hs..];
    ms > 0 && hs > 0 && !tail.is_empty() && tail.iter().all(|&c| c == 'm')
}

fn touching(before: &TranscriptWord, after: &TranscriptWord) -> bool {
    let ends_mark = before
        .text
        .trim()
        .ends_with(['.', ',', '!', '?', ';', ':', '…']);
    !ends_mark && after.start - before.end <= 0.1
}

fn ends_in_tag(text: &str) -> bool {
    let at = |c: char| text.rfind(c).map_or(-1, |i| i as i64);
    at('[').max(at('(')) > at(']').max(at(')'))
}

fn closes(text: &str) -> bool {
    text.contains([']', ')'])
}

fn tag_close(words: &[Said<'_>], index: usize) -> Option<usize> {
    let mut next = index + 1;
    while next <= index + TAG_WORDS && next < words.len() {
        if !touching(words[next - 1].word, words[next].word) {
            return None;
        }
        if closes(&words[next].word.text) {
            return Some(next);
        }
        next += 1;
    }
    None
}

/// The words a voice really says (`spokenWords`), or none when the transcript holds only sound.
fn spoken_words<'a>(words: &[Said<'a>]) -> Vec<Said<'a>> {
    let mut kept: Vec<Said<'a>> = Vec::new();
    let mut index = 0;
    while index < words.len() {
        let said = words[index];
        let text = said.word.text.as_str();
        if !text.contains(['[', ']', '(', ')']) {
            if !said.word.unclear
                && !text.contains('♪')
                && !plain_word(text).is_empty()
                && !is_filler(text)
            {
                kept.push(said);
            }
            index += 1;
            continue;
        }
        let close = text.find([']', ')']);
        let open = text.find(['[', '(']);
        if let Some(close) = close
            && open.is_none_or(|open| close < open)
        {
            let mut joined = said.word;
            let mut count = 0;
            while count < TAG_WORDS && kept.last().is_some_and(|last| touching(last.word, joined)) {
                joined = kept.pop().map(|last| last.word).unwrap_or(joined);
                count += 1;
            }
        }
        while ends_in_tag(&words[index].word.text) {
            match tag_close(words, index) {
                Some(end) => index = end,
                None => break,
            }
        }
        index += 1;
    }
    if kept.len() >= 3 {
        let distinct: HashSet<String> = kept.iter().map(|s| plain_word(&s.word.text)).collect();
        if distinct.len() as f64 / kept.len() as f64 <= 0.34 {
            return Vec::new();
        }
    }
    kept
}

/// The voice may stop after this word: its text ends a sentence, or a pause follows (`breakAfter`).
fn break_after(said: &Said<'_>) -> bool {
    let text = said
        .word
        .text
        .trim()
        .trim_end_matches(['"', '\'', '”', '’', ')', ']']);
    text.ends_with(['.', '!', '?', '…']) || said.pause_after >= SENTENCE_PAUSE
}

/// A heard voice: its layer, entry index, heard stretch and the words it says.
struct Voice<'a> {
    layer: &'a Layer,
    entry: usize,
    range: HeardRange,
    words: Vec<Said<'a>>,
}

/// The heard voices of the scene (`heardEdges`, the parts `spokenLines` reads).
fn heard_voices<'a>(scene: &'a Scene, ctx: &'a CheckContext<'_>) -> Vec<Voice<'a>> {
    let mut voices = Vec::new();
    for (entry_index, entry) in ctx.speech.iter().enumerate() {
        if entry.music {
            continue;
        }
        let Some(layer) = scene.layers.iter().find(|l| l.id == entry.layer_id) else {
            continue;
        };
        if !is_heard(layer) {
            continue;
        }
        let Some(range) = heard_range(layer, scene.duration) else {
            continue;
        };
        let Some(transcript) = entry.transcript.as_ref() else {
            continue;
        };
        let pieces = speech_pieces(scene, layer);
        let siblings = same_clock_heard(scene, layer);
        let cut = removed_words(layer, &range, transcript, &pieces, &siblings);
        let sound = entry
            .loudness
            .as_ref()
            .filter(|s| !s.db.is_empty() && s.step > 0.0);
        let kept: Vec<&TranscriptWord> = transcript
            .words
            .iter()
            .enumerate()
            .filter(|(index, word)| {
                !cut.contains(index)
                    && (sound.is_none()
                        || word.end <= word.start
                        || sound
                            .is_some_and(|s| peak_between(s, word.start, word.end) >= SILENT_UNDER))
            })
            .map(|(_, word)| word)
            .collect();
        voices.push(Voice {
            layer,
            entry: entry_index,
            range,
            words: spoken_words(&with_pauses(&kept)),
        });
    }
    voices
}

/// A measured curve as the mix math reads it (a quiet step is no reading).
fn curve_of(levels: &AudioLevelsData) -> LoudnessCurve {
    LoudnessCurve {
        step: levels.step,
        momentary: levels
            .lufs
            .iter()
            .map(|v| v.is_finite().then_some(*v))
            .collect(),
    }
}

/// A spoken line with its levels (`spokenLines`).
struct SpokenLine<'a> {
    layer: &'a Layer,
    text: String,
    start: f64,
    end: f64,
    lufs: f64,
    heard: Vec<HeardWord>,
}

fn name_of(layer: &Layer) -> &str {
    if layer.name.is_empty() {
        &layer.id
    } else {
        &layer.name
    }
}

/// `voice_under_bed`: a spoken line less than 6 LU over the beds under it (music, street sound,
/// any other sound of 3 s or more), or two words in a row of it less than 3 LU over them.
pub fn check_voice_under_bed(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.speech.iter().all(|entry| entry.levels.is_none()) {
        return Vec::new();
    }
    let scene = &view.scene;
    let curves: Vec<Option<LoudnessCurve>> = ctx
        .speech
        .iter()
        .map(|entry| entry.levels.as_ref().map(curve_of))
        .collect();

    let mut lines: Vec<SpokenLine<'_>> = Vec::new();
    for voice in heard_voices(scene, ctx) {
        let Some(curve) = curves[voice.entry].as_ref() else {
            continue;
        };
        if voice.words.len() < 2 || !leveled_voice(voice.layer) {
            continue;
        }
        let words: Vec<&Said<'_>> = voice
            .words
            .iter()
            .filter(|s| {
                s.word.end > voice.range.range.offset && s.word.start < voice.range.out_source
            })
            .collect();
        let tuples: Vec<(String, f64, f64)> = words
            .iter()
            .map(|s| (s.word.text.clone(), s.word.start, s.word.end))
            .collect();
        let breaks = |index: usize| index + 1 >= words.len() || break_after(words[index]);
        for line in voice_lines_split(curve, voice.layer, voice.range.range, &tuples, &breaks) {
            lines.push(SpokenLine {
                layer: voice.layer,
                text: line
                    .words
                    .iter()
                    .map(|(text, _, _)| text.trim())
                    .collect::<Vec<_>>()
                    .join(" "),
                start: line.start,
                end: line.end,
                lufs: line.lufs,
                heard: line.heard,
            });
        }
    }

    let mut findings = Vec::new();
    for line in lines {
        // measuredBeds: sound layers with a curve playing 3 s or more, but the line's own.
        let beds: Vec<BedSpec<'_>> = ctx
            .speech
            .iter()
            .zip(&curves)
            .filter_map(|(entry, curve)| {
                let curve = curve.as_ref()?;
                let layer = scene.layers.iter().find(|l| l.id == entry.layer_id)?;
                if layer.id == line.layer.id || !layer_enabled(layer) {
                    return None;
                }
                let range = media_playback_range(layer, scene.duration)?;
                (!range.remapped && range.end - range.start >= BED_SECONDS).then_some(BedSpec {
                    curve,
                    layer,
                    range,
                })
            })
            .filter(|bed| bed.range.start < line.end && bed.range.end > line.start)
            .collect();
        let Some(bed) = bed_loudness(&beds, line.start, line.end) else {
            continue;
        };
        let over = line.lufs - bed;
        // The beds heard from `from` to `to`, loudest first, by name.
        let heard = |from: f64, to: f64| {
            let mut list: Vec<(f64, &str)> = beds
                .iter()
                .filter_map(|item| {
                    bed_loudness(std::slice::from_ref(item), from, to)
                        .map(|lufs| (lufs, name_of(item.layer)))
                })
                .collect();
            list.sort_by(|a, b| b.0.total_cmp(&a.0));
            list.iter()
                .map(|(_, name)| *name)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let name = &line.layer.name;
        if over < OVER_BED {
            let text: String = line.text.chars().take(60).collect();
            findings.push(
                Finding::new(
                    "voice_under_bed",
                    Severity::Warn,
                    format!(
                        "\"{text}\" ({name}) is only {} LU over {} under it: the words are hard to follow.",
                        lu(over),
                        heard(line.start, line.end)
                    ),
                )
                .with_layer(line.layer.id.clone())
                .with_span(sec(line.start), sec(line.end))
                .with_measured(
                    format!(
                        "voice {} LUFS, beds {} LUFS as heard ({name} leveled, volumes and ducks applied)",
                        lu(line.lufs),
                        lu(bed)
                    ),
                    format!(
                        "the voice {OVER_BED} LU or more over the beds: duck_audio them under the voice without to (it dips {VOICE_OVER_MUSIC} LU under the measured voice)"
                    ),
                ),
            );
            continue;
        }
        // The quietest two words in a row, against the beds under just them.
        let mut worst: Option<(&[HeardWord], f64, f64, f64)> = None;
        for pair in line.heard.windows(2) {
            let values: Vec<f64> = pair.iter().filter_map(|word| word.lufs).collect();
            let (Some(voice), Some(under)) = (
                energy_mean(&values),
                bed_loudness(&beds, pair[0].start, pair[1].end),
            ) else {
                continue;
            };
            if worst.is_none_or(|(_, _, _, least)| voice - under < least) {
                worst = Some((pair, voice, under, voice - under));
            }
        }
        let Some((pair, voice, under, least)) = worst else {
            continue;
        };
        if least >= WORDS_OVER_BED {
            continue;
        }
        let (from, to) = (pair[0].start, pair[1].end);
        let words = pair
            .iter()
            .map(|word| word.text.trim())
            .collect::<Vec<_>>()
            .join(" ");
        let covering = heard(from, to);
        let text: String = line.text.chars().take(50).collect();
        let drop_db = (WORDS_OVER_BED - least).max(1.0);
        // Never treat a muted bed (volume <= 0.0) as 1.0 or emit an update that unmutes it.
        let loudest_bed = beds
            .iter()
            .filter(|item| item.layer.volume > 0.0)
            .filter_map(|item| {
                bed_loudness(std::slice::from_ref(item), from, to).map(|lufs| (lufs, item.layer))
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, layer)| layer);
        let fix = if let Some(bed_layer) = loudest_bed {
            let cur_vol = bed_layer.volume;
            let floor = 0.05_f64.min(cur_vol);
            let next_vol =
                ((cur_vol * 10_f64.powf(-drop_db / 20.0)).clamp(floor, cur_vol) * 1000.0).round()
                    / 1000.0;
            let mut props = std::collections::BTreeMap::new();
            props.insert("volume".to_string(), serde_json::json!(next_vol));
            FixSpec::Layer {
                layer_id: bed_layer.id.clone(),
                properties: props,
                auto: true,
                why: Some(format!(
                    "dipped {} by {} dB so \"{words}\" sits cleanly over the bed",
                    name_of(bed_layer),
                    lu(drop_db)
                )),
            }
        } else {
            FixSpec::hint(format!(
                "Lift \"{words}\": a volume ramp on {name} up {} dB from {} to {} s, or dip {covering} under those words.",
                lu(WORDS_OVER_BED - least),
                sec((from - 0.1).max(0.0)),
                sec(to)
            ))
        };
        findings.push(
            Finding::new(
                "voice_under_bed",
                Severity::Warn,
                format!(
                    "\"{words}\" in \"{text}\" ({name}) is buried: only {} LU over {covering} under it.",
                    lu(least)
                ),
            )
            .with_layer(line.layer.id.clone())
            .with_span(sec(from), sec(to))
            .with_measured(
                format!(
                    "those words {} LUFS, beds {} LUFS as heard; the whole line {} LU over them",
                    lu(voice),
                    lu(under),
                    lu(over)
                ),
                format!("every 2 words in a row {WORDS_OVER_BED} LU or more over the beds"),
            )
            .with_fix(fix),
        );
    }
    findings
}
