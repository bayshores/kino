//! Differential parity tests comparing Node JS audio/speech/caption engine modules
//! (`speech.js`, `keepLine.js`, `audioDucking.js`, `beatDetection.js`, `songBars.js`, `subtitles.js`)
//! against the Rust `kino-audio-plan` crate.

use std::collections::{BTreeMap, HashMap};

use kino_anim::media_playback_range;
use kino_audio_plan::beats::{SongSection, fft, onset_strength};
use kino_audio_plan::mix::DuckSpanInput;
use kino_audio_plan::speech::{PauseSetting, without_glued_tag};
use kino_audio_plan::{
    CaptionWord, CutSpeechOp, DefaultTextMeasurer, DuckAudioOp, KeepLineOp, LoudnessCurve,
    PausePace, SoundWindow, SubtitleEvent, TimeSpan, Transcript, TranscriptWord, analyze_beats,
    apply_cut_speech, apply_duck_audio, apply_keep_line, bar_lines, caption_words_from_speech,
    downbeat_phase, duck_stretches, find_line, format_srt, format_vtt, kept_ranges, loud_spans,
    parse_srt, parse_subtitles, parse_timestamp, parse_vtt, plain_word, read_clip_sound,
    sound_events, sound_moments, speech_flags, speech_words, subtitle_format, without_dips,
};
use kino_parity::{assert_json_approx_eq, eval_node_json_with_stdin};
use kino_schema::{Document, parse_document_value};
use serde_json::{Value, json};

fn is_uuid_like(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, &c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
}

fn canonicalize_dynamic_ids(val: &mut Value) {
    match val {
        Value::Object(map) => {
            if let Some(id_val) = map.get("id").and_then(Value::as_str)
                && (id_val.starts_with("anim_")
                    || id_val.starts_with("layer_")
                    || id_val.starts_with("cue_")
                    || is_uuid_like(id_val))
            {
                map.insert("id".to_string(), Value::String("<gen-id>".to_string()));
            }
            for v in map.values_mut() {
                canonicalize_dynamic_ids(v);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                canonicalize_dynamic_ids(item);
            }
        }
        _ => {}
    }
}

fn synthetic_beat_pcm(bpm: f64, sample_rate: usize, duration_secs: f64) -> Vec<f32> {
    let total = (sample_rate as f64 * duration_secs) as usize;
    let period_samples = (60.0 / bpm * sample_rate as f64) as usize;
    let mut pcm = vec![0.0_f32; total];
    let mut beat_idx = 0usize;
    let mut pos = (0.25 * sample_rate as f64) as usize;
    while pos < total {
        let is_downbeat = beat_idx.is_multiple_of(4);
        let click_len = (0.045 * sample_rate as f64) as usize;
        let amp = if is_downbeat { 0.95_f64 } else { 0.60_f64 };
        let freq = if is_downbeat { 110.0_f64 } else { 320.0_f64 };
        for i in 0..click_len {
            if pos + i >= total {
                break;
            }
            let t = i as f64 / sample_rate as f64;
            let env = (-t * 65.0).exp();
            let s = amp * env * (2.0 * std::f64::consts::PI * freq * t).sin()
                + (amp * 0.25 * env * (2.0 * std::f64::consts::PI * 2400.0 * t).sin());
            pcm[pos + i] = (pcm[pos + i] as f64 + s).clamp(-1.0, 1.0) as f32;
        }
        pos += period_samples;
        beat_idx += 1;
    }
    pcm
}

#[test]
fn audio_plan_subtitles_srt_vtt_parity() {
    let timestamps = vec![
        "00:00:00,000",
        "01:02:03,450",
        "02:03.45",
        "00:05.5",
        "99:59:59.999",
        "bad-timestamp",
        "00:61:00.000",
        "",
    ];

    let srt_sample = "\u{feff}1\r\n00:00:00,500 --> 00:00:02,250\r\n{\\an8}<b>Hello</b> &amp; welcome!\r\nSecond   line &nbsp; here.\r\n\r\n2\r\n00:00:02,500 --> 00:00:04,000\r\n<i>Short</i> &lt;tag&gt; test.\r\n";

    let vtt_sample = "WEBVTT - Demo Captions\n\nNOTE\nIgnored comment block\n\nSTYLE\n::cue { color: white; }\n\ncue-1\n00:00.400 --> 00:02.100 align:center line:85%\n<v Speaker>Hello <00:00.900>world <00:01.400>today!\n\n00:02.500 --> 00:04.250\nSecond cue\nwith two lines\n";

    let plain_sample = "Just plain transcript text without timestamps.";

    let format_events = vec![
        SubtitleEvent {
            start: 0.5,
            end: 2.25,
            text: "Hello & welcome!\nSecond line".to_string(),
            words: None,
        },
        SubtitleEvent {
            start: 3.125,
            end: 5.0,
            text: "Final cue.".to_string(),
            words: None,
        },
    ];

    let payload = json!({
        "timestamps": timestamps,
        "srt": srt_sample,
        "vtt": vtt_sample,
        "plain": plain_sample,
        "formatEvents": format_events,
    });

    let script = r#"
import fs from "node:fs";
import {
  parseTimestamp,
  subtitleFormat,
  parseSrt,
  formatSrt,
  parseVtt,
  formatVtt,
  parseSubtitles,
} from "./engine/subtitles.js";

const input = JSON.parse(fs.readFileSync(0, "utf8"));
const parsedTimestamps = input.timestamps.map((t) => {
  const v = parseTimestamp(t);
  return v === undefined ? null : v;
});
console.log(JSON.stringify({
  parsedTimestamps,
  formats: {
    srt: subtitleFormat(input.srt),
    vtt: subtitleFormat(input.vtt),
    plain: subtitleFormat(input.plain),
  },
  srtEvents: parseSrt(input.srt),
  vttEvents: parseVtt(input.vtt),
  autoSrt: parseSubtitles(input.srt),
  autoVtt: parseSubtitles(input.vtt),
  formattedSrt: formatSrt(input.formatEvents),
  formattedVtt: formatVtt(input.formatEvents),
}));
"#;

    let node_out = eval_node_json_with_stdin(script, &payload)
        .expect("Node subtitles parity script should succeed");

    let rust_out = json!({
        "parsedTimestamps": timestamps.iter().map(|t| parse_timestamp(t)).collect::<Vec<_>>(),
        "formats": {
            "srt": subtitle_format(srt_sample).as_str(),
            "vtt": subtitle_format(vtt_sample).as_str(),
            "plain": subtitle_format(plain_sample).as_str(),
        },
        "srtEvents": parse_srt(srt_sample).expect("rust parse_srt"),
        "vttEvents": parse_vtt(vtt_sample).expect("rust parse_vtt"),
        "autoSrt": parse_subtitles(srt_sample, None).expect("rust auto srt"),
        "autoVtt": parse_subtitles(vtt_sample, None).expect("rust auto vtt"),
        "formattedSrt": format_srt(&format_events),
        "formattedVtt": format_vtt(&format_events),
    });

    assert_json_approx_eq(&node_out, &rust_out, 1e-6, "subtitles")
        .expect("subtitles.js vs kino-audio-plan parity");
}

#[test]
fn audio_plan_beat_detection_and_bars_parity() {
    let mut re_in = Vec::with_capacity(64);
    let mut im_in = Vec::with_capacity(64);
    for i in 0..64 {
        let t = i as f64 / 64.0;
        re_in.push(
            (2.0 * std::f64::consts::PI * 3.0 * t).sin()
                + 0.5 * (2.0 * std::f64::consts::PI * 7.0 * t).cos(),
        );
        im_in.push(0.25 * (2.0 * std::f64::consts::PI * 5.0 * t).sin());
    }
    let mut rust_re = re_in.clone();
    let mut rust_im = im_in.clone();
    fft(&mut rust_re, &mut rust_im);

    let sample_rate = 22050usize;
    let pcm_120 = synthetic_beat_pcm(120.0, sample_rate, 8.0);
    let pcm_96 = synthetic_beat_pcm(96.0, sample_rate, 8.0);

    let sections = vec![
        SongSection {
            kind: "drop".to_string(),
            at: 2.25,
            weight: Some(1.0),
            bar: None,
        },
        SongSection {
            kind: "lift".to_string(),
            at: 6.25,
            weight: Some(0.8),
            bar: None,
        },
    ];

    let payload = json!({
        "fftRe": re_in,
        "fftIm": im_in,
        "sampleRate": sample_rate,
        "pcm120": pcm_120.iter().map(|&v| v as f64).collect::<Vec<_>>(),
        "pcm96": pcm_96.iter().map(|&v| v as f64).collect::<Vec<_>>(),
        "sections": sections,
    });

    let script = r#"
import fs from "node:fs";
import { fft, onsetStrength, analyzeBeats } from "./engine/beatDetection.js";
import { downbeatPhase, barLines } from "./engine/songBars.js";

const input = JSON.parse(fs.readFileSync(0, "utf8"));
const re = Float64Array.from(input.fftRe);
const im = Float64Array.from(input.fftIm);
fft(re, im);

const s120 = Float32Array.from(input.pcm120);
const s96 = Float32Array.from(input.pcm96);

const str120 = onsetStrength(s120, input.sampleRate);
const b120 = analyzeBeats(s120, input.sampleRate);
const b96 = analyzeBeats(s96, input.sampleRate);

console.log(JSON.stringify({
  fftRe: Array.from(re),
  fftIm: Array.from(im),
  fluxLen120: str120.flux.length,
  fluxHead120: Array.from(str120.flux.slice(0, 32)),
  b120,
  b96,
  phase120: downbeatPhase(b120, input.sections),
  bars120: barLines(b120, input.sections),
}));
"#;

    let node_out = eval_node_json_with_stdin(script, &payload)
        .expect("Node beatDetection parity script should succeed");

    let rust_str120 = onset_strength(&pcm_120, sample_rate as f64);
    let rust_b120 = analyze_beats(&pcm_120, sample_rate as f64);
    let rust_b96 = analyze_beats(&pcm_96, sample_rate as f64);
    let rust_phase120 = downbeat_phase(&rust_b120, &sections);
    let rust_bars120 = bar_lines(&rust_b120, &sections);

    let rust_out = json!({
        "fftRe": rust_re,
        "fftIm": rust_im,
        "fluxLen120": rust_str120.flux.len(),
        "fluxHead120": &rust_str120.flux[..32.min(rust_str120.flux.len())],
        "b120": rust_b120,
        "b96": rust_b96,
        "phase120": rust_phase120,
        "bars120": rust_bars120,
    });

    assert_json_approx_eq(&node_out, &rust_out, 1e-4, "beatDetection")
        .expect("beatDetection.js vs kino-audio-plan parity");
}

#[test]
fn audio_plan_speech_and_cut_speech_parity() {
    let transcript = Transcript {
        words: vec![
            TranscriptWord {
                text: "So".into(),
                start: 0.2,
                end: 0.45,
                p: 0.96,
                cut: None,
                unclear: false,
            },
            TranscriptWord {
                text: "um".into(),
                start: 0.5,
                end: 0.72,
                p: 0.91,
                cut: None,
                unclear: false,
            },
            TranscriptWord {
                text: "we".into(),
                start: 0.78,
                end: 0.95,
                p: 0.98,
                cut: None,
                unclear: false,
            },
            TranscriptWord {
                text: "we".into(),
                start: 0.98,
                end: 1.15,
                p: 0.97,
                cut: None,
                unclear: false,
            },
            TranscriptWord {
                text: "built".into(),
                start: 1.18,
                end: 1.48,
                p: 0.95,
                cut: None,
                unclear: false,
            },
            TranscriptWord {
                text: "kino.".into(),
                start: 2.65,
                end: 3.10,
                p: 0.42,
                cut: None,
                unclear: false,
            },
            TranscriptWord {
                text: "[laughter]".into(),
                start: 3.20,
                end: 3.70,
                p: 0.88,
                cut: None,
                unclear: false,
            },
            TranscriptWord {
                text: "Fast!".into(),
                start: 3.85,
                end: 4.30,
                p: 0.99,
                cut: None,
                unclear: false,
            },
        ],
        duration: Some(5.0),
        language: Some("en".into()),
        ..Transcript::default()
    };

    let doc_json = json!({
        "version": 6,
        "id": "doc_speech",
        "name": "Speech Parity",
        "scenes": [{
            "id": "sc1",
            "name": "Main",
            "width": 1920,
            "height": 1080,
            "duration": 5.0,
            "fps": 30,
            "layers": [{
                "id": "v1",
                "type": "video",
                "name": "Host",
                "src": "/media/host.mp4",
                "x": 0,
                "y": 0,
                "width": 1920,
                "height": 1080,
                "startTime": 0.0,
                "endTime": 5.0,
                "mediaStart": 0.0,
                "mediaDuration": 5.0,
                "volume": 1.0
            }]
        }]
    });

    let sound_windows = vec![
        SoundWindow {
            t: 0.0,
            d: 1.0,
            top: vec![("speech".into(), 0.85)],
            db: Some(-18.0),
        },
        SoundWindow {
            t: 1.0,
            d: 1.0,
            top: vec![("laughter".into(), 0.72)],
            db: Some(-16.0),
        },
        SoundWindow {
            t: 2.0,
            d: 1.0,
            top: vec![("laughter".into(), 0.68)],
            db: Some(-17.0),
        },
        SoundWindow {
            t: 4.0,
            d: 1.0,
            top: vec![("applause".into(), 0.81)],
            db: Some(-14.0),
        },
    ];

    let payload = json!({
        "doc": doc_json,
        "transcript": transcript,
        "soundWindows": sound_windows,
        "plainInputs": ["Hello!", "don't", "  (Test)  "],
        "gluedInputs": ["hello[laughter]", "[music]world", "normal"],
    });

    let script = r#"
import fs from "node:fs";
import { parseDocument } from "./engine/model.js";
import {
  plainWord,
  withoutGluedTag,
  speechWords,
  speechFlags,
  captionWordsFromSpeech,
  readClipSound,
  soundEvents,
  soundMoments,
  applyCutSpeech,
} from "./engine/speech.js";

const input = JSON.parse(fs.readFileSync(0, "utf8"));
const doc = parseDocument(JSON.stringify(input.doc));
const scene = doc.scenes[0];
const layer = scene.layers[0];
const words = speechWords(scene, [layer], input.transcript);
const flags = speechFlags(words);
const capWords = captionWordsFromSpeech(words);
const clipSound = readClipSound(input.transcript);
const evs = soundEvents(input.soundWindows);
const moms = soundMoments(evs.events);

const cutReport = applyCutSpeech(doc, {
  sceneId: "sc1",
  layerId: "v1",
  words: [1, 2],
  pauses: "tight",
  ripple: true,
  transcript: input.transcript,
});

console.log(JSON.stringify({
  plain: input.plainInputs.map((s) => plainWord(s)),
  glued: input.gluedInputs.map((s) => withoutGluedTag(s)),
  words: words.map((w) => ({
    index: w.index,
    text: w.text,
    start: w.start,
    end: w.end,
    cut: w.cut,
    p: w.p,
    unclear: Boolean(w.unclear),
    pieceId: w.piece?.id ?? null,
  })),
  flags,
  capWords,
  clipSound,
  soundEvents: evs,
  soundMoments: moms,
  cutDoc: parseDocument(JSON.stringify(doc)),
  cutReport,
}));
"#;

    let mut node_out = eval_node_json_with_stdin(script, &payload)
        .expect("Node speech parity script should succeed");

    let mut rust_doc: Document = parse_document_value(doc_json).expect("parse doc");
    let rust_words = speech_words(
        &rust_doc.scenes[0],
        &[&rust_doc.scenes[0].layers[0]],
        &transcript,
    );
    let rust_flags = speech_flags(&rust_words);
    let rust_cap_words =
        caption_words_from_speech(&rust_words, &BTreeMap::new()).expect("rust caption_words");
    let rust_clip_sound = read_clip_sound(&transcript);
    let rust_evs = sound_events(&sound_windows, 0.35);
    let rust_moms = sound_moments(&rust_evs.events);

    let cut_op = CutSpeechOp {
        scene_id: "sc1".into(),
        layer_id: "v1".into(),
        words: Some(vec![1, 2]),
        spans: None,
        pauses: Some(PauseSetting::Pace(PausePace::Tight)),
        restore: None,
        ripple: Some(true),
        morph: None,
        transcript: transcript.clone(),
    };
    let rust_cut_report = apply_cut_speech(&mut rust_doc, &cut_op).expect("rust apply_cut_speech");

    let plain_out: Vec<String> = ["Hello!", "don't", "  (Test)  "]
        .iter()
        .map(|s| plain_word(s))
        .collect();
    let glued_out: Vec<String> = ["hello[laughter]", "[music]world", "normal"]
        .iter()
        .map(|s| without_glued_tag(s))
        .collect();

    let rust_doc_norm =
        parse_document_value(serde_json::to_value(&rust_doc).expect("serialize rust cutDoc"))
            .expect("normalize rust cutDoc");

    let mut rust_out = json!({
        "plain": plain_out,
        "glued": glued_out,
        "words": rust_words,
        "flags": rust_flags,
        "capWords": rust_cap_words,
        "clipSound": rust_clip_sound,
        "soundEvents": rust_evs,
        "soundMoments": rust_moms,
        "cutDoc": serde_json::to_value(&rust_doc_norm).expect("serialize rust cutDoc norm"),
        "cutReport": rust_cut_report,
    });

    canonicalize_dynamic_ids(&mut node_out);
    canonicalize_dynamic_ids(&mut rust_out);

    assert_json_approx_eq(&node_out, &rust_out, 1e-4, "speech")
        .expect("speech.js vs kino-audio-plan parity");
}

#[test]
fn audio_plan_keep_line_and_duck_audio_parity() {
    let words = vec![
        CaptionWord {
            text: "Wait,".into(),
            start: 0.2,
            end: 0.45,
        },
        CaptionWord {
            text: "no".into(),
            start: 0.5,
            end: 0.7,
        },
        CaptionWord {
            text: "no".into(),
            start: 0.72,
            end: 0.9,
        },
        CaptionWord {
            text: "this".into(),
            start: 1.0,
            end: 1.2,
        },
        CaptionWord {
            text: "is".into(),
            start: 1.25,
            end: 1.4,
        },
        CaptionWord {
            text: "incredible!".into(),
            start: 1.45,
            end: 2.0,
        },
    ];
    let queries = vec![
        "this is incredible",
        "Wait, no this is",
        "no no this",
        "not in transcript",
    ];

    let transcript = Transcript {
        words: vec![
            TranscriptWord {
                text: "Hello".into(),
                start: 0.5,
                end: 0.9,
                p: 0.99,
                cut: None,
                unclear: false,
            },
            TranscriptWord {
                text: "everyone".into(),
                start: 0.95,
                end: 1.4,
                p: 0.98,
                cut: None,
                unclear: false,
            },
            TranscriptWord {
                text: "watch".into(),
                start: 2.0,
                end: 2.35,
                p: 0.99,
                cut: None,
                unclear: false,
            },
            TranscriptWord {
                text: "this".into(),
                start: 2.4,
                end: 2.75,
                p: 0.99,
                cut: None,
                unclear: false,
            },
            TranscriptWord {
                text: "magic".into(),
                start: 2.8,
                end: 3.3,
                p: 0.97,
                cut: None,
                unclear: false,
            },
        ],
        duration: Some(6.0),
        language: Some("en".into()),
        ..Transcript::default()
    };

    let doc_json = json!({
        "version": 6,
        "id": "doc_mix",
        "name": "Mix Parity",
        "scenes": [{
            "id": "sc1",
            "name": "Main",
            "width": 1920,
            "height": 1080,
            "duration": 6.0,
            "fps": 30,
            "layers": [
                {
                    "id": "clip1",
                    "type": "video",
                    "name": "Interview",
                    "src": "/media/interview.mp4",
                    "x": 0,
                    "y": 0,
                    "width": 1920,
                    "height": 1080,
                    "startTime": 0.0,
                    "endTime": 6.0,
                    "mediaStart": 0.0,
                    "mediaDuration": 6.0,
                    "volume": 1.0
                },
                {
                    "id": "song1",
                    "type": "audio",
                    "name": "Background Song",
                    "src": "/media/song.mp3",
                    "startTime": 0.0,
                    "endTime": 6.0,
                    "mediaStart": 0.0,
                    "mediaDuration": 30.0,
                    "volume": 0.85
                }
            ]
        }]
    });

    let levels_clip = LoudnessCurve {
        step: 0.25,
        momentary: vec![
            Some(-40.0),
            Some(-38.0),
            Some(-18.0),
            Some(-17.0),
            Some(-19.0),
            Some(-20.0),
            Some(-40.0),
            Some(-39.0),
            Some(-16.0),
            Some(-15.5),
            Some(-16.5),
            Some(-17.0),
            Some(-18.0),
            Some(-38.0),
            Some(-40.0),
            Some(-40.0),
            Some(-40.0),
            Some(-40.0),
            Some(-40.0),
            Some(-40.0),
            Some(-40.0),
            Some(-40.0),
            Some(-40.0),
            Some(-40.0),
        ],
    };

    let stretch_inputs = vec![
        DuckSpanInput {
            start: 0.5,
            end: 1.4,
            name: Some("Interview".into()),
            voice: None,
            unlined: None,
            earlier: None,
            ramps: None,
        },
        DuckSpanInput {
            start: 2.0,
            end: 3.3,
            name: Some("Interview".into()),
            voice: None,
            unlined: None,
            earlier: None,
            ramps: None,
        },
    ];

    let payload = json!({
        "words": words,
        "queries": queries,
        "doc": doc_json,
        "transcript": transcript,
        "levelsClip": levels_clip,
        "stretchInputs": [
            { "start": 0.5, "end": 1.4, "name": "Interview" },
            { "start": 2.0, "end": 3.3, "name": "Interview" }
        ],
    });

    let script = r#"
import fs from "node:fs";
import { parseDocument } from "./engine/model.js";
import { mediaPlaybackRange } from "./engine/playback.js";
import { findLine, keptRanges, applyKeepLine } from "./engine/keepLine.js";
import { duckStretches, loudSpans, withoutDips, applyDuckAudio } from "./engine/audioDucking.js";

const input = JSON.parse(fs.readFileSync(0, "utf8"));
const found = input.queries.map((q) => findLine(input.words, q) ?? null);

const docForKeep = parseDocument(JSON.stringify(input.doc));
const keepReport = applyKeepLine(docForKeep, {
  sceneId: "sc1",
  layerId: "clip1",
  line: "watch this magic",
  subtitle: false,
  duckId: "song1",
  dip: 0.2,
  transcript: input.transcript,
});
const kept = keptRanges(docForKeep.scenes[0].layers[0]);

const docForDuck = parseDocument(JSON.stringify(input.doc));
const clipLayer = docForDuck.scenes[0].layers[0];
const range = mediaPlaybackRange(clipLayer, docForDuck.scenes[0].duration);
const stretches = duckStretches(input.stretchInputs, 0.2, 6.0, 0.35, [], 0.8);
const spans = loudSpans(input.levelsClip, clipLayer, range, [{ start: 0, end: 6 }]);
const duckReport = applyDuckAudio(docForDuck, {
  sceneId: "sc1",
  layerId: "song1",
  under: ["clip1"],
  to: 0.25,
  fade: 0.2,
  speech: { clip1: input.transcript },
});
const undipped = withoutDips(docForDuck.scenes[0].layers[1]);

console.log(JSON.stringify({
  found,
  keepDoc: parseDocument(JSON.stringify(docForKeep)),
  keepReport,
  kept,
  stretches,
  spans,
  duckDoc: parseDocument(JSON.stringify(docForDuck)),
  duckReport,
  undippedAnimCount: undipped.animations.length,
}));
"#;

    let mut node_out = eval_node_json_with_stdin(script, &payload)
        .expect("Node keepLine + audioDucking parity script should succeed");

    let rust_found: Vec<_> = queries.iter().map(|q| find_line(&words, q)).collect();

    let mut rust_doc_keep: Document = parse_document_value(doc_json.clone()).expect("parse doc");
    let keep_op = KeepLineOp {
        scene_id: "sc1".into(),
        layer_id: "clip1".into(),
        line: Some("watch this magic".into()),
        subtitle: Some(false),
        duck_id: Some("song1".into()),
        dip: Some(0.2),
        transcript: Some(transcript.clone()),
        ..KeepLineOp::default()
    };
    let rust_keep_report = apply_keep_line(&mut rust_doc_keep, &keep_op, &DefaultTextMeasurer)
        .expect("rust apply_keep_line");
    let rust_kept = kept_ranges(&rust_doc_keep.scenes[0].layers[0]);

    let mut rust_doc_duck: Document = parse_document_value(doc_json).expect("parse doc");
    let clip_range = media_playback_range(
        &rust_doc_duck.scenes[0].layers[0],
        rust_doc_duck.scenes[0].duration,
    )
    .expect("clip playback range");
    let rust_stretches = duck_stretches(&stretch_inputs, 0.2, 6.0, 0.35, &[], 0.8, None);
    let rust_spans = loud_spans(
        &levels_clip,
        &rust_doc_duck.scenes[0].layers[0],
        clip_range,
        &[TimeSpan {
            start: 0.0,
            end: 6.0,
        }],
    );
    let mut speech_map = HashMap::new();
    speech_map.insert("clip1".to_string(), transcript);
    let duck_op = DuckAudioOp {
        scene_id: "sc1".into(),
        layer_id: "song1".into(),
        under: vec!["clip1".into()],
        to: Some(0.25),
        fade: Some(0.2),
        fade_up: None,
        replace: false,
        own_line: false,
        payoff_stop: false,
        join: None,
        speech: speech_map,
        levels: HashMap::new(),
    };
    let rust_duck_report =
        apply_duck_audio(&mut rust_doc_duck, &duck_op).expect("rust apply_duck_audio");
    let rust_undipped = without_dips(&rust_doc_duck.scenes[0].layers[1]);

    let rust_doc_keep_norm =
        parse_document_value(serde_json::to_value(&rust_doc_keep).expect("serialize keepDoc"))
            .expect("normalize keepDoc");
    let rust_doc_duck_norm =
        parse_document_value(serde_json::to_value(&rust_doc_duck).expect("serialize duckDoc"))
            .expect("normalize duckDoc");

    let mut rust_out = json!({
        "found": rust_found,
        "keepDoc": serde_json::to_value(&rust_doc_keep_norm).expect("serialize keepDoc norm"),
        "keepReport": rust_keep_report,
        "kept": rust_kept,
        "stretches": rust_stretches,
        "spans": rust_spans,
        "duckDoc": serde_json::to_value(&rust_doc_duck_norm).expect("serialize duckDoc norm"),
        "duckReport": rust_duck_report,
        "undippedAnimCount": rust_undipped.animations.len(),
    });

    canonicalize_dynamic_ids(&mut node_out);
    canonicalize_dynamic_ids(&mut rust_out);

    assert_json_approx_eq(&node_out, &rust_out, 1e-4, "keepLine_and_duckAudio")
        .expect("keepLine.js + audioDucking.js vs kino-audio-plan parity");
}
