//! The speech of the cut: a voice-over laid over the shots, the lines of the clips that stay heard,
//! and the captions both get.

use super::*;
use crate::footage_plan::input::Clip;
use crate::footage_plan::lines::{LINE_BAR, LinesOption, pick_lines, without_tags};
use crate::footage_plan::moments::{M, rank_moments};
use crate::footage_plan::plan::{END_CARD, SPEECH_SHARE};

/// Where the voice starts, and the quiet after it before the closing words.
const VOICE_AT: f64 = 0.4;
const VOICE_TAIL: f64 = 0.8;
/// The opening kept free of spoken lines, for the title.
pub(super) const TITLE_ROOM: f64 = 2.6;
/// A line shorter than this many words is no reason for a longer cut.
const LONG_LINE: usize = 3;

/// One spoken word, in seconds of its file or of the scene.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SpokenWord {
    pub text: String,
    pub start_s: f64,
    pub end_s: f64,
}

/// A voice-over: its words are in file time.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VoiceTrack {
    pub src: String,
    pub name: String,
    pub duration_s: f64,
    pub loud: Option<f64>,
    pub words: Vec<SpokenWord>,
}

impl VoiceTrack {
    /// How long a cut is that carries the whole voice and the closing words after it.
    pub fn cut_length(&self) -> f64 {
        round3((VOICE_AT + self.duration_s + VOICE_TAIL + END_CARD).clamp(6.0, 600.0))
    }
}

/// One line of a clip that stays heard: `clip` is its place in the clips, times are file seconds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SpokenLine {
    pub clip: usize,
    pub in_s: f64,
    pub out_s: f64,
    pub text: String,
    pub words: Vec<SpokenWord>,
}

impl SpokenLine {
    pub(super) fn length(&self) -> f64 {
        (self.out_s - self.in_s).max(MIN_SHOT_SECONDS)
    }
}

/// The captions of one stretch of speech, in scene seconds.
pub(super) struct CaptionRun {
    pub(super) id: String,
    pub(super) words: Vec<SpokenWord>,
    pub(super) until_s: Option<f64>,
}

/// The lines kept, the asked ones no clip says, and the length of cut they need.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LinePick {
    pub lines: Vec<SpokenLine>,
    pub missing: Vec<String>,
    /// Lines the clips say that are not in the cut.
    pub left: Vec<String>,
    pub duration_s: f64,
}

impl LinePick {
    /// What the receipt says about lines that are not heard, and how to hear them.
    pub fn notes(&self) -> Vec<String> {
        let list = |lines: &[String]| {
            let shown: Vec<String> = (lines.iter().take(3))
                .map(|line| format!("\"{}\"", line.replace('"', "'")))
                .collect();
            shown.join(", ")
        };
        let mut notes = Vec::new();
        if !self.left.is_empty() {
            notes.push(format!(
                "lines left out ({}): {}; compose lines:[<text>] keeps one, lines:false none",
                self.left.len(),
                list(&self.left)
            ));
        }
        if !self.missing.is_empty() {
            notes.push(format!(
                "lines not heard in the clips: {}; look {{mode:\"source\"}} lists what each clip says",
                list(&self.missing)
            ));
        }
        notes
    }
}

/// Picks the lines that stay heard. `clips` are the measured clips; `option` is compose's `lines`
/// (false, a count, or the texts); `duration_s` is the length asked for, if any.
pub fn pick_spoken_lines(
    clips: &[Value],
    option: Option<&Value>,
    duration_s: Option<f64>,
    message: &str,
) -> LinePick {
    let option = match option {
        Some(Value::Bool(false)) => LinesOption::Off,
        Some(Value::Array(list)) => {
            LinesOption::List((list.iter().filter_map(Value::as_str).map(str::to_string)).collect())
        }
        Some(Value::Number(count)) => LinesOption::Count(count.as_f64().unwrap_or(f64::NAN)),
        _ => LinesOption::Default,
    };
    let clips: Vec<Clip> = clips.iter().map(Clip::read).collect();
    let speech: Vec<M> = rank_moments(&clips, option == LinesOption::Off)
        .into_iter()
        .filter(|m| m.kind == "speech")
        .collect();
    let long: Vec<&M> = (speech.iter())
        .filter(|m| m.score >= LINE_BAR && m.words.as_ref().map_or(0, Vec::len) >= LONG_LINE)
        .collect();
    let spoken: f64 = long.iter().map(|m| m.out - m.in_).sum();
    let duration_s =
        duration_s.unwrap_or_else(|| (spoken / SPEECH_SHARE * 0.8).clamp(15.0, 45.0).round());
    let picked = pick_lines(
        &speech,
        &option,
        duration_s,
        false,
        (duration_s - TITLE_ROOM - END_CARD).max(0.0) * SPEECH_SHARE,
        &speech,
        message,
        long.len(),
    );
    let mut lines: Vec<SpokenLine> = (picked.chosen.iter())
        .filter_map(|ranked| spoken_line(&clips, &ranked.moment))
        .collect();
    lines.sort_by(|a, b| a.clip.cmp(&b.clip).then(a.in_s.total_cmp(&b.in_s)));
    LinePick {
        lines,
        missing: picked.missing,
        left: (picked.left.iter().filter_map(|l| l.moment.text.clone())).collect(),
        duration_s,
    }
}

fn spoken_line(clips: &[Clip], moment: &M) -> Option<SpokenLine> {
    let clip = clips.iter().position(|c| c.key == moment.clip)?;
    // A listener stretches the last word over the silence after it, even into a fade to black.
    let out_s = (black_in(&clips[clip]).iter())
        .find(|(from, _)| *from > moment.in_ && *from < moment.out)
        .map_or(moment.out, |(from, _)| *from);
    let words = (moment.words.iter().flatten())
        .filter(|w| !w.unclear && w.start >= moment.in_ - 0.05 && w.end <= moment.out + 0.05)
        .map(|w| SpokenWord {
            text: w.text.clone(),
            start_s: w.start,
            end_s: w.end.min(out_s),
        })
        .collect();
    Some(SpokenLine {
        clip,
        in_s: moment.in_,
        out_s,
        text: spoken_text(moment.text.as_deref().unwrap_or_default()),
        words,
    })
}

/// The voice as a layer.
pub(super) fn voice_layer(scene_id: &str, voice: &VoiceTrack, duration_s: f64) -> Operation {
    let length = voice.duration_s.min(duration_s - VOICE_AT);
    json!({
        "type": "add_layer",
        "sceneId": scene_id,
        "layerType": "audio",
        "properties": {
            "id": "voice",
            "name": "Voice",
            "src": voice.src,
            "mediaStart": VOICE_AT,
            "mediaDuration": round3(length),
            "mediaOffset": 0.0,
            "mediaSourceDuration": round3(voice.duration_s),
            "volume": 1.0,
        }
    })
}

/// `text` without the tags a listener writes for sounds, such as "[giggles]".
fn spoken_text(text: &str) -> String {
    without_tags(text).trim().to_string()
}

/// `words` (file time) moved by `shift` onto the scene, those that start before `until`.
fn on_scene(words: &[SpokenWord], shift: f64, until: f64) -> Vec<SpokenWord> {
    (words.iter())
        .map(|w| {
            let start_s = round3(w.start_s + shift);
            SpokenWord {
                text: spoken_text(&w.text),
                start_s,
                end_s: round3((w.end_s + shift).min(until)).max(round3(start_s + 0.04)),
            }
        })
        .filter(|w| !w.text.is_empty() && w.start_s >= 0.0 && w.start_s + 0.04 < until)
        .collect()
}

/// The captions of the voice, or of each line's shot.
pub(super) fn caption_runs(
    voice: Option<&VoiceTrack>,
    lines: &[SpokenLine],
    slots: &[CompiledShotSlot],
    duration_s: f64,
) -> Vec<CaptionRun> {
    let mut runs = Vec::new();
    if let Some(voice) = voice {
        runs.push(CaptionRun {
            id: "said-voice".into(),
            words: on_scene(&voice.words, VOICE_AT, duration_s - END_CARD + 0.5),
            until_s: None,
        });
    }
    for slot in slots {
        let Some(line) = slot.line.and_then(|i| lines.get(i)) else {
            continue;
        };
        let until = round3(slot.end_s - 0.05);
        runs.push(CaptionRun {
            id: format!("said-{}", slot.index + 1),
            words: on_scene(&line.words, slot.start_s - line.in_s, until),
            until_s: Some(until),
        });
    }
    runs.retain(|run| !run.words.is_empty());
    runs
}

/// Whether a spoken line runs somewhere in `from..to`.
pub(super) fn line_spoken(slots: &[CompiledShotSlot], from: f64, to: f64) -> bool {
    (slots.iter()).any(|s| s.line.is_some() && s.start_s < to - 1e-6 && s.end_s > from + 1e-6)
}

/// Where the first spoken line after `at` starts.
pub(super) fn next_line(slots: &[CompiledShotSlot], at: f64) -> f64 {
    (slots.iter())
        .filter(|s| s.line.is_some() && s.start_s >= at)
        .map(|s| s.start_s)
        .fold(f64::INFINITY, f64::min)
}

/// The lighter of two colors: captions lie on footage, over their own dark shadow.
pub(super) fn lighter<'a>(a: &'a str, b: &'a str) -> &'a str {
    if contrast_ratio(a, "#000000") >= contrast_ratio(b, "#000000") {
        a
    } else {
        b
    }
}

/// The agent ops that finish the cut: captions, the song under the speech, made graphics.
pub(super) fn after_ops(
    captions: &[CaptionRun],
    (font, ink): (&str, &str),
    speech_layers: &[String],
    duck_to: Option<f64>,
    cards: Vec<Value>,
) -> Vec<Value> {
    let mut ops: Vec<Value> = (captions.iter())
        .map(|run| {
            let words: Vec<Value> = (run.words.iter())
                .map(|w| json!({ "text": w.text, "at": w.start_s, "end": w.end_s }))
                .collect();
            let at = run.words[0].start_s;
            let mut op = json!({ "op": "move", "name": "caption-words", "id": run.id, "at": at,
                "words": words, "fontFamily": font, "fill": ink });
            if let Some(until) = run.until_s {
                op["dur"] = json!(round3(until - at));
            }
            op
        })
        .collect();
    if let Some(to) = duck_to.filter(|_| !speech_layers.is_empty()) {
        ops.push(
            json!({ "op": "duck_audio", "layer": "dna-music", "under": speech_layers,
            "fade": 0.25, "to": to }),
        );
    }
    ops.extend(cards);
    ops
}
