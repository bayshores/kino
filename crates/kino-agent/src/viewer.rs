//! The viewer test and the bar, as the original agent does them (service-viewer-critique.mjs,
//! viewer.mjs, bar.mjs). kino never calls a model: `look {mode:"viewer"}` writes the packet a
//! fresh subagent watches (a frame every 0.5 s, 9 to a sheet, and heard.txt), `notes intents`
//! keeps what each beat should leave the viewer with, `notes viewer` records the answer and its
//! match, and `notes verdict` keeps the person's words on a cut (the best one is the bar).
//!
//! The state keeps the original's shape: `story` {intents, packets, viewers} and `verdicts`.
//! Packets live in `<data>/cache/packets/<project>/<kind>-<scene>-r<rev>`; a new packet deletes
//! older ones of the same kind and scene once they are 30 minutes old.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use kino_render_gpu::ffmpeg_pipe::{RgbaFrameBuffer, write_still_image};
use kino_render_gpu::look::{LookTile, compose_sheet};
use kino_schema::{Document, LayerType, Scene};
use kino_store::{AgentCodes, AgentState};
use regex_lite::Regex;
use serde_json::{Value, json};

use crate::AgentService;
use crate::look::{render_times, select_scene};
use crate::look_plan::sec;
use crate::refs::{assign_codes, code_of};
use crate::stage_media::StageMedia;
use crate::types::{AgentError, ToolResponse};

pub(crate) const VIEWER_STEP: f64 = 0.5;
pub(crate) const VIEWER_PER_SHEET: usize = 9;
pub(crate) const VIEWER_TILE: u32 = 480;
/// A report counts for this many revisions after the one it watched.
const VIEWER_RECENT: u64 = 10;
/// Viewer rounds (reports on different revisions) asked per scene.
const VIEWER_ROUNDS: usize = 2;
/// A drag this long (seconds) or longer is a story warning.
const DRAG_OVER: f64 = 5.0;
/// A start score this many points under the best later one is a warning.
const START_GAP: f64 = 3.0;
/// A packet younger than this is never deleted: a subagent may still be reading it.
const PACKET_KEEP_MS: u128 = 30 * 60 * 1000;
const VERDICTS_KEPT: usize = 8;
const BAR_POINTS: usize = 9;

pub(crate) const BAR_FORM: &str = "BAR better|worse · <what this cut does better or worse than the bar, at which times, specifically>";
const PREFER_FORM: &str = "PREFER A|B · <why, at which times>";
pub(crate) const BAR_PROBLEM: &str = "worse than the bar";
const SHOW_FIRST: &str = "fix it by showing first (a push into what explains it, a freeze, a cut to the shot that shows it); a caption is the last resort, and it never names what the ending reveals";
pub(crate) const FINAL_CALL: &str = "render {action:\"start\", quality:\"final\", wait:true}";

/// The prompt for the fresh viewer. Nothing about the maker's intent.
pub(crate) const VIEWER_PROTOCOL: &str = "You are seeing a video for the first time. Read heard.txt, then go through the sheets in order (9 frames each, left to right, top to bottom, every frame labeled with its time).\n\
For each sheet: what is happening, who this is about and what they want, what you expect next (one guess), anything you could not follow or that pulled your attention away, and every text you had time to read.\n\
At the end: the story in one sentence, the moment you cared most, where it dragged, anything that felt unfinished, and from 0 to 10 how much you wanted to keep watching at the start, the middle and the end.\n\
Do not guess the maker's intent; report what you saw. Change nothing.\n\
End with these lines: KEEP start=<0-10> middle=<0-10> end=<0-10>, then DRAG <from>-<to>s for each stretch that dragged (or DRAG none), then CARED t=<seconds> for the moment you cared most.";

fn viewer_bar_protocol(a: &str, b: &str) -> String {
    format!(
        "There are two cuts of the same video: cut A on sheets {a}, cut B on sheets {b}, each frame of B at the same story point as the frame of A in the same place. heard.txt gives what is heard in each. Do the per-sheet notes and the end questions for cut A, then the same for cut B, then compare. Which would you rather watch, and why, specifically (what you read, when it cuts, what moves, at which times)? The KEEP, DRAG and CARED lines are about cut A. Add the line: {PREFER_FORM}."
    )
}

/// What a `look {mode:"viewer"|"critique"}` call works on.
pub(crate) struct PacketLook<'a> {
    pub svc: &'a AgentService,
    pub project_id: &'a str,
    pub rev: u64,
    pub doc: Arc<Document>,
    pub scene: Scene,
    pub codes: AgentCodes,
    pub state: AgentState,
    pub input: &'a Value,
}

// ---- small shared helpers -------------------------------------------------------------------

pub(crate) fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

/// A value as the original's template strings print it: 4 for 4.0, strings without quotes.
pub(crate) fn js(value: &Value) -> String {
    match value {
        Value::Number(n) => n.as_f64().map_or_else(|| n.to_string(), |f| f.to_string()),
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub(crate) fn clip(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

pub(crate) fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

/// A number as the original's `Number()` reads it: a number, or a numeric string.
pub(crate) fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n: &f64| n.is_finite())
}

pub(crate) fn scene_name(scene: &Scene, codes: &AgentCodes) -> String {
    code_of(&scene.id, codes).unwrap_or(&scene.name).to_string()
}

/// `, scene:"s2"` in a next call when the project has more than one scene.
pub(crate) fn scene_field(doc: &Document, name: &str) -> String {
    if doc.scenes.len() > 1 {
        format!(", scene:\"{name}\"")
    } else {
        String::new()
    }
}

pub(crate) fn story_of(state: &AgentState) -> Value {
    state
        .extra
        .get("story")
        .cloned()
        .unwrap_or_else(|| json!({}))
}

pub(crate) fn style_of(state: &AgentState) -> Value {
    state
        .brief
        .as_ref()
        .map(|brief| brief["style"].clone())
        .unwrap_or(Value::Null)
}

pub(crate) fn spine_of(style: &Value) -> Vec<Value> {
    style["spine"].as_array().cloned().unwrap_or_default()
}

/// A brief with anything in it (the edit was made from a brief, not by direct edits).
pub(crate) fn has_brief(state: &AgentState) -> bool {
    state
        .brief
        .as_ref()
        .and_then(Value::as_object)
        .is_some_and(|brief| brief.iter().any(|(k, v)| k != "updatedAt" && !v.is_null()))
}

fn range_of(pair: &Value) -> Option<(f64, f64)> {
    let pair = pair.as_array().filter(|p| p.len() == 2)?;
    let (from, to) = (pair[0].as_f64()?, pair[1].as_f64()?);
    (to > from).then_some((from, to))
}

/// The signature ranges of a style spec (styleSpec.js signatureRanges).
pub(crate) fn signature_ranges(style: &Value) -> Vec<(f64, f64)> {
    let mut ranges: Vec<(f64, f64)> = Vec::new();
    let mut add = |range: (f64, f64)| {
        if !ranges.contains(&range) {
            ranges.push(range);
        }
    };
    for beat in spine_of(style) {
        if beat["role"] == "signature"
            && let Some(range) = range_of(&json!([beat["from"], beat["to"]]))
        {
            add(range);
        }
    }
    for signature in style["signatures"].as_array().into_iter().flatten() {
        if let Some(range) = range_of(&signature["at"]) {
            add(range);
        }
    }
    ranges
}

/// "Idea: ..." and one "Signature: ..." line per signature, at most 2 (signature.js ideaLines).
pub(crate) fn idea_lines(style: &Value) -> Vec<String> {
    let short = |value: &Value, most: usize| {
        clip(
            &value
                .as_str()
                .unwrap_or("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            most,
        )
    };
    let mut lines = Vec::new();
    let idea = short(&style["idea"], 120);
    if !idea.is_empty() {
        lines.push(format!("Idea: {idea}"));
    }
    let spine = spine_of(style);
    let signatures = style["signatures"].as_array().cloned().unwrap_or_default();
    for signature in signatures
        .iter()
        .filter(|s| !short(&s["what"], 80).is_empty())
        .take(2)
    {
        let beat = signature["beat"]
            .as_u64()
            .and_then(|i| spine.get(i as usize))
            .cloned()
            .unwrap_or(Value::Null);
        let time =
            range_of(&signature["at"]).or_else(|| range_of(&json!([beat["from"], beat["to"]])));
        let source = short(&signature["source"], 80);
        lines.push(format!(
            "Signature: {}{}{}",
            short(&signature["what"], 80),
            if source.is_empty() {
                String::new()
            } else {
                format!(" using {source}")
            },
            time.map(|(a, b)| format!(" @{}-{}s", sec(a), sec(b)))
                .unwrap_or_default()
        ));
    }
    lines
}

// ---- the packet ------------------------------------------------------------------------------

/// The frame times of a viewer packet: every 0.5 s from 0, inside the scene.
pub(crate) fn viewer_times(duration: f64) -> Vec<f64> {
    let mut times = Vec::new();
    let mut time = 0.0;
    while time < duration - 0.01 {
        times.push(time);
        time = sec(time + VIEWER_STEP);
    }
    if times.is_empty() { vec![0.0] } else { times }
}

/// Sheets of `times` at `edge` px, `per_sheet` frames a sheet in `columns`, each frame labeled.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sheets_of(
    media: &StageMedia,
    doc: &Document,
    scene: &Scene,
    times: &[f64],
    labels: &[String],
    edge: u32,
    per_sheet: usize,
    columns: usize,
) -> Result<Vec<RgbaFrameBuffer>, AgentError> {
    let (frames, w, h) = render_times(media, doc, scene, times, edge, false)?;
    let tiles: Vec<LookTile> = frames
        .into_iter()
        .zip(labels)
        .map(|(frame, label)| LookTile {
            frame,
            label: label.clone(),
            crop: None,
        })
        .collect();
    tiles
        .chunks(per_sheet)
        .map(|chunk| compose_sheet(chunk, columns, w, h).map_err(AgentError::from))
        .collect()
}

pub(crate) fn time_labels(times: &[f64]) -> Vec<String> {
    times.iter().map(|t| format!("{t:.1}s")).collect()
}

pub(crate) fn packet_dir(svc: &AgentService, project_id: &str, name: &str) -> PathBuf {
    svc.config()
        .data_dir
        .join("cache")
        .join("packets")
        .join(project_id)
        .join(name)
}

/// A packet folder's kind and scene ("critique-<scene>" for critique-<scene>-r27-1.5-3).
fn packet_kind(name: &str) -> Option<String> {
    let found = Regex::new(r"^((?:viewer|critique)-.+)-r\d+(?:-[\d.]+-[\d.]+)?$").ok()?;
    found.captures(name).map(|c| c[1].to_string())
}

/// Writes a packet into `folder` (emptied first): sheet-01.jpg, ... and the text file. Older
/// packets of the same kind and scene beside it are deleted once 30 minutes old.
pub(crate) fn write_packet(
    folder: &Path,
    sheets: &[RgbaFrameBuffer],
    text: &str,
    text_name: &str,
) -> Result<(Vec<PathBuf>, PathBuf), AgentError> {
    let _ = fs::remove_dir_all(folder);
    fs::create_dir_all(folder)?;
    let mut files = Vec::with_capacity(sheets.len());
    for (index, sheet) in sheets.iter().enumerate() {
        let file = folder.join(format!("sheet-{:02}.jpg", index + 1));
        write_still_image(sheet, &file, Some(85))?;
        files.push(file);
    }
    let text_file = folder.join(text_name);
    fs::write(&text_file, format!("{text}\n"))?;
    let name = folder.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if let (Some(kind), Some(parent)) = (packet_kind(name), folder.parent()) {
        for entry in fs::read_dir(parent)?.flatten() {
            let path = entry.path();
            let other = entry.file_name().to_string_lossy().to_string();
            if path == folder || packet_kind(&other).as_deref() != Some(kind.as_str()) {
                continue;
            }
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age.as_millis() > PACKET_KEEP_MS);
            if old {
                let _ = fs::remove_dir_all(&path);
            }
        }
    }
    Ok((files, text_file))
}

/// A pause this long (seconds) or longer starts a new heard line (`viewer.mjs` LINE_GAP).
const LINE_GAP: f64 = 0.7;

/// heard.txt's word lines (`heardLines`, `heardText`): each voice's words grouped by pauses, as
/// `  start-end s  [voice] text`, then each voice with no transcript and why.
fn heard_lines(voices: &[crate::transcripts::VoiceWords]) -> Vec<String> {
    let time = |value: f64| format!("{value:>5.1}");
    let mut words: Vec<(&str, f64, f64, &str)> = voices
        .iter()
        .filter_map(|(voice, heard)| Some((voice, heard.as_ref().ok()?)))
        .flat_map(|(voice, list)| {
            list.iter()
                .map(move |(start, end, text)| (voice.as_str(), *start, *end, text.as_str()))
        })
        .collect();
    words.sort_by(|a, b| a.1.total_cmp(&b.1));
    struct Line<'a> {
        voice: &'a str,
        start: f64,
        end: f64,
        words: Vec<&'a str>,
    }
    let mut lines: Vec<Line> = Vec::new();
    let mut open: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (voice, start, end, text) in words {
        if let Some(&index) = open.get(voice)
            && start - lines[index].end <= LINE_GAP
        {
            lines[index].words.push(text);
            lines[index].end = lines[index].end.max(end);
            continue;
        }
        open.insert(voice, lines.len());
        lines.push(Line {
            voice,
            start,
            end,
            words: vec![text],
        });
    }
    let tight = regex_lite::Regex::new(r"\s+([,.?!\u{2026}])").expect("punctuation pattern");
    let mut out: Vec<String> = lines
        .iter()
        .map(|line| {
            let text = tight.replace_all(&line.words.join(" "), "$1").into_owned();
            format!(
                "  {}-{}s  [{}] {text}",
                time(line.start),
                time(line.end),
                line.voice
            )
        })
        .collect();
    for (voice, heard) in voices {
        if let Err(why) = heard {
            out.push(format!(
                "  [{voice}] speaks, but there is no transcript ({why})"
            ));
        }
    }
    out
}

/// heard.txt: what a first-time viewer hears and when: each voice's words (from its transcript,
/// `voices`), each sound's stretch and the jumps in its recording.
pub(crate) fn heard_text(
    scene: &Scene,
    sheets: usize,
    voices: &[crate::transcripts::VoiceWords],
) -> String {
    let time = |value: f64| format!("{value:>5.1}");
    let mut out = vec![format!(
        "Video length {} s. Frames every {VIEWER_STEP} s on {sheets} sheets, {VIEWER_PER_SHEET} to a sheet, left to right, top to bottom, each labeled with its time.",
        sec(scene.duration)
    )];
    struct Section {
        start: f64,
        end: f64,
        name: String,
        src: String,
        song: Option<(f64, f64)>,
    }
    let mut sections: Vec<Section> = scene
        .layers
        .iter()
        .filter(|l| matches!(l.layer_type, LayerType::Audio | LayerType::Video))
        .filter(|l| !l.src.is_empty() && l.visible && l.volume > 0.0)
        .filter_map(|l| {
            let range = kino_anim::media_playback_range(l, scene.duration)?;
            Some(Section {
                start: sec(range.start),
                end: sec(range.end),
                name: l.name.clone(),
                src: l.src.clone(),
                song: (!range.remapped).then(|| {
                    (
                        sec(range.offset),
                        sec(range.offset + range.end - range.start),
                    )
                }),
            })
        })
        .collect();
    sections.sort_by(|a, b| a.start.total_cmp(&b.start));
    let words = heard_lines(voices);
    let said = voices
        .iter()
        .any(|(_, heard)| heard.as_ref().is_ok_and(|w| !w.is_empty()));
    out.push(if said {
        "What is heard (lines not shown as captions are a machine transcript, so a few words may be misheard):".to_string()
    } else {
        "No words are heard.".to_string()
    });
    out.extend(words);
    out.push(
        if sections.is_empty() {
            "No sound."
        } else {
            "Sound:"
        }
        .to_string(),
    );
    let mut last: Option<&Section> = None;
    for section in &sections {
        if let Some(last) = last
            && let (Some(before), Some(now)) = (last.song, section.song)
            && section.start - last.end < 0.5
        {
            let plays_on = before.1 + section.start - last.end;
            if section.src != last.src {
                out.push(format!(
                    "  {}s  a sound edit: another recording takes over (how it sounds is not measured)",
                    time(section.start)
                ));
            } else if (now.0 - plays_on).abs() > 0.3 {
                out.push(format!(
                    "  {}s  a sound edit: the recording goes from {} s to {} s (how it sounds is not measured)",
                    time(section.start),
                    sec(plays_on),
                    now.0
                ));
            }
        }
        let song = section
            .song
            .map(|(a, b)| format!(", {a} to {b} s of the recording"))
            .unwrap_or_default();
        out.push(format!(
            "  {}-{}s  [{}] sound{song}",
            time(section.start),
            time(section.end),
            section.name
        ));
        last = Some(section);
    }
    out.join("\n")
}

// ---- intents and the viewer's report ---------------------------------------------------------

/// notes intents {beats:[{from, to, intent}]}: what each beat should leave the viewer with.
pub(crate) fn parse_intents(beats: &Value, duration: f64) -> Result<Vec<Value>, AgentError> {
    let bad = |m: String| AgentError::InvalidInput(m);
    let example =
        "beats:[{from:0, to:6, intent:\"the viewer knows a judge called it the best project\"}]";
    let list = beats
        .as_array()
        .filter(|b| !b.is_empty() && b.len() <= 20)
        .ok_or_else(|| {
            bad(format!(
                "intents needs beats: 1 to 20 of {{from, to, intent}}, such as {example}."
            ))
        })?;
    list.iter()
        .enumerate()
        .map(|(index, beat)| {
            let from = number(&beat["from"]);
            let to = number(&beat["to"]);
            let intent = beat["intent"].as_str().unwrap_or("").trim().to_string();
            let (Some(from), Some(to)) = (from, to) else {
                return Err(bad(format!("beat {}: from and to are seconds with from < to, inside the {} s video.", index + 1, sec(duration))));
            };
            if from < 0.0 || to <= from || from >= duration + 0.01 {
                return Err(bad(format!("beat {}: from and to are seconds with from < to, inside the {} s video.", index + 1, sec(duration))));
            }
            let length = intent.chars().count();
            if !(8..=400).contains(&length) {
                return Err(bad(format!("beat {}: intent says in 8 to 400 characters what the viewer should know or feel after it.", index + 1)));
            }
            Ok(json!({ "from": sec(from), "to": sec(to.min(duration)), "intent": intent }))
        })
        .collect()
}

/// The machine lines at the end of a viewer's report: scores, drags and the moment cared most.
fn viewer_scores(report: &str) -> (Value, Vec<Value>, Value) {
    const N: &str = r"(\d+(?:\.\d+)?)";
    let scores_re = Regex::new(&format!(
        r"(?i)start\D{{0,12}}?{N}[^\n]{{0,40}}?middle\D{{0,12}}?{N}[^\n]{{0,40}}?end\D{{0,12}}?{N}"
    ))
    .expect("scores pattern");
    let scores = scores_re
        .captures_iter(report)
        .last()
        .map(|c| [&c[1], &c[2], &c[3]].map(|s| s.parse::<f64>().unwrap_or(-1.0)))
        .filter(|v| v.iter().all(|n| (0.0..=10.0).contains(n)))
        .map(|v| json!({ "start": v[0], "middle": v[1], "end": v[2] }))
        .unwrap_or(Value::Null);
    let drag_re =
        Regex::new(&format!(r"(?im)^\W*DRAG\W+{N}\s*s?\s*(?:-|–|to)\s*{N}")).expect("drag pattern");
    let drags: Vec<Value> = drag_re
        .captures_iter(report)
        .filter_map(|c| {
            let (from, to) = (sec(c[1].parse().ok()?), sec(c[2].parse().ok()?));
            (to > from).then(|| json!({ "from": from, "to": to }))
        })
        .take(10)
        .collect();
    let cared_re =
        Regex::new(&format!(r"(?im)^\W*CARED\W+(?:t\s*=\s*)?{N}")).expect("cared pattern");
    let cared = cared_re
        .captures(report)
        .and_then(|c| c[1].parse::<f64>().ok())
        .map(|t| json!(sec(t)))
        .unwrap_or(Value::Null);
    (scores, drags, cared)
}

/// A viewer's PREFER line: {cut:"A"|"B", why}, or null.
fn prefer_line(report: &str) -> Option<Value> {
    let found = Regex::new(r"(?im)^\W*PREFER\W+(A|B)\b\W*(.*)$").ok()?;
    let c = found.captures(report)?;
    Some(json!({ "cut": c[1].to_uppercase(), "why": clip(c[2].trim(), 300) }))
}

/// notes viewer {rev, report, matches:[{beat, got, note}], bugs:[{at, what}]}.
fn parse_viewer(
    input: &Value,
    beats: &[Value],
    duration: f64,
    bar: bool,
) -> Result<Value, AgentError> {
    let bad = |m: String| AgentError::InvalidInput(m);
    let report = input["report"].as_str().unwrap_or("").trim().to_string();
    let length = report.chars().count();
    if !(40..=20000).contains(&length) {
        return Err(bad("report is the fresh viewer's whole answer (40 to 20000 characters), pasted as it came back.".to_string()));
    }
    let mut matches = Vec::new();
    for (index, m) in input["matches"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let beat = m["beat"]
            .as_u64()
            .filter(|b| (1..=beats.len() as u64).contains(b));
        let Some(beat) = beat else {
            return Err(bad(format!(
                "matches[{index}]: beat is a beat number from 1 to {}.",
                beats.len()
            )));
        };
        let got = match &m["got"] {
            Value::Bool(true) => "yes".to_string(),
            Value::Bool(false) => "no".to_string(),
            other => other.as_str().unwrap_or("").to_string(),
        };
        if !["yes", "partly", "no"].contains(&got.as_str()) {
            return Err(bad(format!(
                "matches[{index}]: got is \"yes\", \"partly\" or \"no\" (did the viewer's report show they got this beat)."
            )));
        }
        matches.push(json!({ "beat": beat, "got": got, "note": clip(m["note"].as_str().unwrap_or("").trim(), 400) }));
    }
    let missing: Vec<String> = (1..=beats.len() as u64)
        .filter(|b| !matches.iter().any(|m| m["beat"] == *b))
        .map(|b| b.to_string())
        .collect();
    if !missing.is_empty() {
        return Err(bad(format!(
            "matches needs every beat: beat {} has no {{beat, got, note}}.",
            missing.join(", ")
        )));
    }
    let mut bugs = Vec::new();
    for (index, bug) in input["bugs"].as_array().into_iter().flatten().enumerate() {
        let at = number(&bug["at"]).filter(|a| *a >= 0.0);
        let what = bug["what"].as_str().unwrap_or("").trim();
        let Some(at) = at.filter(|_| !what.is_empty()) else {
            return Err(bad(format!(
                "bugs[{index}]: {{at: seconds, what: the story problem}}."
            )));
        };
        bugs.push(json!({ "at": sec(at), "what": clip(what, 300) }));
    }
    if bugs.len() > 30 {
        return Err(bad("bugs lists at most 30 story problems.".to_string()));
    }
    let prefer = if bar { prefer_line(&report) } else { None };
    if bar && prefer.is_none() {
        return Err(bad(format!(
            "report has no PREFER line: with a bar the viewer compares the last two sheets and ends with \"{PREFER_FORM}\". Ask the viewer for it."
        )));
    }
    let (scores, drags, cared) = viewer_scores(&report);
    let mut entry = json!({
        "report": report, "matches": matches, "bugs": bugs, "scores": scores,
        "drags": drags, "cared": cared, "duration": sec(duration),
    });
    if let Some(prefer) = prefer {
        entry["prefer"] = prefer;
    }
    Ok(entry)
}

/// The story warnings a viewer's scores and drags make (warn:true, they hold nothing).
fn score_bugs(entry: &Value) -> Vec<Value> {
    let mut bugs = Vec::new();
    let length = entry["duration"].as_f64().unwrap_or(0.0);
    let third = sec(length / 3.0);
    let scores = &entry["scores"];
    if let (Some(start), Some(middle), Some(end)) = (
        scores["start"].as_f64(),
        scores["middle"].as_f64(),
        scores["end"].as_f64(),
    ) {
        if middle < start {
            bugs.push(json!({ "at": third, "to": sec(2.0 * third), "warn": true,
                "what": format!("keep-watching fell from {start} at the start to {middle} in the middle: raise {third}-{} s (a push into what matters, a detail lift, a hit on the music)", sec(2.0 * third)) }));
        }
        if end < start {
            bugs.push(json!({ "at": sec(2.0 * third), "to": sec(length), "warn": true,
                "what": format!("keep-watching fell from {start} at the start to {end} at the end: raise {}-{} s", sec(2.0 * third), sec(length)) }));
        }
        let later = middle.max(end);
        if later - start >= START_GAP {
            bugs.push(json!({ "at": 0.0, "to": third, "warn": true,
                "what": format!("keep-watching at the start {start}, {later} later: the opening holds least; raise 0-{third} s (show what matters sooner, a clearer picture, a hit on the music)") }));
        }
    }
    for drag in entry["drags"].as_array().into_iter().flatten() {
        let (from, to) = (
            drag["from"].as_f64().unwrap_or(0.0),
            drag["to"].as_f64().unwrap_or(0.0),
        );
        if to - from > DRAG_OVER {
            bugs.push(json!({ "at": from, "to": to, "warn": true,
                "what": format!("dragged {from}-{to} s ({} s): cut it shorter or keep the screen moving", sec(to - from)) }));
        }
    }
    bugs
}

/// A report's open story bugs: a preference for the bar, its bugs, every missed beat and the
/// scores' and drags' warnings, by time.
fn open_story_bugs(entry: &Value, beats: &[Value]) -> Vec<Value> {
    let mut all = Vec::new();
    if entry["prefer"]["bar"] == true {
        let why = entry["prefer"]["why"]
            .as_str()
            .filter(|w| !w.is_empty())
            .unwrap_or("no reason given");
        all.push(json!({ "at": 0.0, "what": format!("the viewer preferred the bar: {why}"), "warn": true }));
    }
    all.extend(entry["bugs"].as_array().cloned().unwrap_or_default());
    for m in entry["matches"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["got"] == "no")
    {
        let beat = m["beat"].as_u64().unwrap_or(1) as usize;
        let intent = beats.get(beat - 1);
        let note = m["note"].as_str().filter(|n| !n.is_empty());
        let words = note
            .or_else(|| intent.and_then(|i| i["intent"].as_str()))
            .unwrap_or("");
        all.push(json!({
            "at": intent.and_then(|i| i["from"].as_f64()).unwrap_or(0.0),
            "what": format!("beat {beat} missed: {words}").trim().to_string(),
        }));
    }
    all.extend(score_bugs(entry));
    all.sort_by(|a, b| {
        a["at"]
            .as_f64()
            .unwrap_or(0.0)
            .total_cmp(&b["at"].as_f64().unwrap_or(0.0))
    });
    all
}

/// A final render of a video this long or longer asks a fresh viewer's report.
const VIEWER_UNDER: f64 = 15.0;
const VIEWER_WAIVER: &str = "viewer";

/// Why a scene still asks a fresh viewer's report, or None (viewer.mjs viewerGap).
fn viewer_gap(story: &Value, scene_id: &str, rev: u64) -> Option<String> {
    let viewers = story["viewers"].as_array().cloned().unwrap_or_default();
    let Some(latest) = viewers.iter().rfind(|v| v["sceneId"] == scene_id) else {
        return Some("no viewer report yet".to_string());
    };
    let latest_rev = latest["rev"].as_u64().unwrap_or(0);
    if rev.saturating_sub(latest_rev) > VIEWER_RECENT {
        return Some(format!(
            "the last viewer report watched rev {latest_rev}, more than {VIEWER_RECENT} revisions ago"
        ));
    }
    if viewer_rounds(&viewers, scene_id) >= VIEWER_ROUNDS && rev > latest_rev {
        return None;
    }
    let beats = story["intents"][scene_id]["beats"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    // The scores' and drags' bugs are warnings: shown with the report, they hold nothing.
    let bugs: Vec<Value> = open_story_bugs(latest, &beats)
        .into_iter()
        .filter(|b| b["warn"] != true)
        .collect();
    if bugs.is_empty() {
        return None;
    }
    let listed: Vec<String> = bugs
        .iter()
        .take(3)
        .map(|b| format!("@{}s {}", js(&b["at"]), js(&b["what"])))
        .collect();
    Some(format!(
        "rev {latest_rev}'s viewer report has {}: {}{}",
        plural(bugs.len(), "open story bug"),
        listed.join("; "),
        if bugs.len() > 3 { "; ..." } else { "" }
    ))
}

// ---- captions that spoil the ending (`viewer.mjs` captionSpoilers) ---------------------------

/// Words too plain to say what an ending reveals (`viewer.mjs` PLAIN).
const PLAIN: [&str; 34] = [
    "viewer",
    "viewers",
    "know",
    "knows",
    "feel",
    "feels",
    "sees",
    "that",
    "this",
    "with",
    "they",
    "their",
    "them",
    "what",
    "when",
    "where",
    "from",
    "into",
    "about",
    "after",
    "before",
    "there",
    "then",
    "have",
    "been",
    "will",
    "just",
    "more",
    "also",
    "only",
    "every",
    "each",
    "gets",
    "understands",
];
/// The waiver code that lets a caption (its id), a scene (its id) or every scene ("*") name the
/// ending early.
const SPOILER_WAIVER: &str = "spoiler";
/// A voice saying the words this close (seconds) to the caption counts as saying them with it.
const HEARD_SLACK: f64 = 0.5;

/// The words of `text` long enough to carry meaning (4+ letters, not plain).
fn content_words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '\''))
        .filter(|word| word.len() >= 4 && !PLAIN.contains(word))
        .map(str::to_string)
        .collect()
}

/// The intents' beats in start order.
fn by_start(beats: &[Value]) -> Vec<&Value> {
    let mut sorted: Vec<&Value> = beats.iter().collect();
    sorted.sort_by(|a, b| {
        a["from"]
            .as_f64()
            .unwrap_or(0.0)
            .total_cmp(&b["from"].as_f64().unwrap_or(0.0))
    });
    sorted
}

/// The words only the last beat's intent uses: what the ending reveals (`endingWords`).
fn ending_words(beats: &[Value]) -> Vec<String> {
    if beats.len() < 2 {
        return Vec::new();
    }
    let sorted = by_start(beats);
    let (last, before) = sorted.split_last().expect("two beats");
    let before: std::collections::HashSet<String> = before
        .iter()
        .flat_map(|beat| content_words(beat["intent"].as_str().unwrap_or("")))
        .collect();
    let mut out: Vec<String> = Vec::new();
    for word in content_words(last["intent"].as_str().unwrap_or("")) {
        if !before.contains(&word) && !out.contains(&word) {
            out.push(word);
        }
    }
    out
}

/// When a layer is on screen: its own and its parents' first show to their last hide
/// (`shownSpan`), or None when it never is.
fn shown_span(layer: &kino_schema::Layer, scene: &Scene) -> Option<(f64, f64)> {
    let (mut from, mut to) = (0.0f64, scene.duration);
    let mut item = Some(layer);
    let mut hops = 0;
    while let Some(now) = item {
        let starts = |kind: &str| -> Vec<f64> {
            now.animations
                .iter()
                .filter(|a| a.kind_str() == kind)
                .map(kino_schema::Animation::start)
                .collect()
        };
        let (shows, hides) = (starts("show"), starts("hide"));
        if !shows.is_empty() {
            from = from.max(shows.iter().copied().fold(f64::INFINITY, f64::min));
        }
        if !hides.is_empty() {
            to = to.min(hides.iter().copied().fold(f64::NEG_INFINITY, f64::max));
        }
        hops += 1;
        item = now
            .parent_id
            .as_deref()
            .filter(|_| hops <= scene.layers.len())
            .and_then(|id| scene.layers.iter().find(|l| l.id == id));
    }
    (to > from).then_some((from, to))
}

/// One caption on screen: its layer id, when it shows and its words (`captionWindows`).
struct CaptionWindow {
    id: String,
    start: f64,
    end: f64,
    text: String,
}

/// The scene's caption layers with plain text, each with when it shows, by start.
fn caption_windows(scene: &Scene) -> Vec<CaptionWindow> {
    let quotes = Regex::new("[\u{201c}\u{201d}\"]").expect("quote pattern");
    let spaces = Regex::new(r"\s+").expect("space pattern");
    let mut list: Vec<CaptionWindow> = scene
        .layers
        .iter()
        .filter(|l| {
            l.layer_type == LayerType::Text
                && l.role == Some(kino_schema::LayerRole::Caption)
                && !l.text.trim().is_empty()
                && !kino_quality::has_text_changes(l)
        })
        .filter_map(|l| {
            let (start, end) = shown_span(l, scene)?;
            let text = quotes.replace_all(&l.text, "");
            let text = spaces.replace_all(&text, " ").trim().to_string();
            Some(CaptionWindow {
                id: l.id.clone(),
                start,
                end,
                text,
            })
        })
        .collect();
    list.sort_by(|a, b| a.start.total_cmp(&b.start));
    list
}

/// A caption shown before the last beat that names what the ending reveals.
struct Spoiler {
    start: f64,
    text: String,
    words: Vec<String>,
}

/// Captions shown before the last beat that use the ending's own words when no voice says them
/// then (`captionSpoilers`): `heard` is the voices' words on the scene's clock, `waived` the
/// caption ids a "spoiler" waiver lets through.
fn caption_spoilers(
    scene: &Scene,
    beats: &[Value],
    heard: &[(f64, f64, String)],
    waived: &[&str],
) -> Vec<Spoiler> {
    let ending = ending_words(beats);
    if ending.is_empty() {
        return Vec::new();
    }
    let from = by_start(beats)
        .last()
        .and_then(|beat| beat["from"].as_f64())
        .unwrap_or(0.0);
    caption_windows(scene)
        .into_iter()
        .filter(|caption| caption.start < from && !waived.contains(&caption.id.as_str()))
        .filter_map(|caption| {
            let said: std::collections::HashSet<String> =
                content_words(&caption.text).into_iter().collect();
            let voiced: std::collections::HashSet<String> = heard
                .iter()
                .filter(|(start, end, _)| {
                    *end >= caption.start - HEARD_SLACK && *start <= caption.end + HEARD_SLACK
                })
                .flat_map(|(_, _, text)| content_words(text))
                .collect();
            let words: Vec<String> = ending
                .iter()
                .filter(|word| said.contains(*word) && !voiced.contains(*word))
                .cloned()
                .collect();
            (!words.is_empty()).then(|| Spoiler {
                start: sec(caption.start),
                text: caption.text,
                words,
            })
        })
        .collect()
}

/// The spoiler gate's words (`viewerNeeded`, `refuseWithoutViewer`): a caption before the last
/// beat naming what the ending reveals, unless a voice says those words then or it is waived.
/// Saved transcripts are read (`heard`) only when a caption is flagged.
fn spoiler_words(
    state: &AgentState,
    doc: &Document,
    scene: &Scene,
    codes: &AgentCodes,
    heard: impl FnOnce() -> Vec<(f64, f64, String)>,
) -> Option<String> {
    let skip: Vec<&str> = doc
        .check_waivers
        .iter()
        .flatten()
        .filter(|w| w.code == SPOILER_WAIVER)
        .map(|w| w.target.as_str())
        .collect();
    if skip.contains(&"*") || skip.contains(&scene.id.as_str()) {
        return None;
    }
    let story = story_of(state);
    let beats = story["intents"][&scene.id]["beats"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if caption_spoilers(scene, &beats, &[], &skip).is_empty() {
        return None;
    }
    let spoilers = caption_spoilers(scene, &beats, &heard(), &skip);
    let first = spoilers.first()?;
    let name = crate::refs::ref_name(&scene.id, codes);
    Some(format!(
        "{name}: the caption \"{}\" at {} s gives away the ending ({}) before its last beat. Fix the caption (show it, or leave out the ending's words); the check runs again on the next render.",
        clip(&first.text, 60),
        js(&json!(first.start)),
        first
            .words
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

/// What the viewer pass still asks of a final render (refuseWithoutViewer's words), or None: a
/// scene 15 s or longer with footage and a caption that spoils the ending, or no fresh report
/// free of story bugs. Since run 8 this rides on the final render's receipt instead of holding
/// it. Speech without footage is not counted. `heard` gives the voices' saved words, read only
/// when a caption may spoil the ending.
pub(crate) fn viewer_open(
    state: &AgentState,
    doc: &Document,
    scene: &Scene,
    rev: u64,
    codes: &AgentCodes,
    heard: impl FnOnce() -> Vec<(f64, f64, String)>,
) -> Option<String> {
    if scene.duration < VIEWER_UNDER {
        return None;
    }
    let waived = doc
        .check_waivers
        .iter()
        .flatten()
        .any(|w| w.code == VIEWER_WAIVER && (w.target == "*" || w.target == scene.id));
    let footage = scene
        .layers
        .iter()
        .any(|l| l.visible && !l.src.is_empty() && l.layer_type == LayerType::Video);
    if waived || !footage {
        return None;
    }
    if let Some(words) = spoiler_words(state, doc, scene, codes, heard) {
        return Some(words);
    }
    let why = viewer_gap(&story_of(state), &scene.id, rev)?;
    let name = crate::refs::ref_name(&scene.id, codes);
    Some(format!(
        "{name}: {why}. A final render needs a fresh viewer's report (look {{mode:\"viewer\"}}, then notes {{action:\"viewer\"}}) with no open story bugs."
    ))
}

fn viewer_rounds(viewers: &[Value], scene_id: &str) -> usize {
    let mut revs: Vec<u64> = viewers
        .iter()
        .filter(|v| v["sceneId"] == scene_id)
        .filter_map(|v| v["rev"].as_u64())
        .collect();
    revs.sort_unstable();
    revs.dedup();
    revs.len()
}

/// A direction miss: the moment the viewer cared most is outside every signature.
fn direction_miss(entry: &Value, ranges: &[(f64, f64)]) -> Option<String> {
    let cared = entry["cared"].as_f64()?;
    if ranges.is_empty()
        || ranges
            .iter()
            .any(|(a, b)| cared >= a - 0.5 && cared <= b + 0.5)
    {
        return None;
    }
    let list: Vec<String> = ranges
        .iter()
        .map(|(a, b)| format!("{}-{} s", sec(*a), sec(*b)))
        .collect();
    Some(format!(
        "direction miss: the viewer cared most about {cared} s, outside every signature ({}); build on that moment or make the signature land harder",
        list.join(", ")
    ))
}

/// A viewer's report on the rev `input.rev` packet, matched against the intents saved before it.
pub(crate) struct ViewerReport {
    pub entry: Value,
    pub bugs: Vec<Value>,
    pub text: String,
    pub data: Value,
    pub warns: usize,
}

pub(crate) fn viewer_report(
    state: &AgentState,
    scene: &Scene,
    name: &str,
    input: &Value,
    again: &str,
) -> Result<ViewerReport, AgentError> {
    let story = story_of(state);
    let intents = &story["intents"][&scene.id];
    if !intents.is_object() {
        return Err(AgentError::InvalidInput(format!(
            "{name} has no intents: write them before any viewer watches (notes {{action:\"intents\", beats}})."
        )));
    }
    let rev = input["rev"].as_u64().unwrap_or(0);
    let packets = story["packets"].as_array().cloned().unwrap_or_default();
    let Some(packet) = packets
        .iter()
        .find(|p| p["rev"] == rev && p["sceneId"] == scene.id.as_str())
    else {
        return Err(AgentError::InvalidInput(format!(
            "There is no viewer packet of {name} at rev {}: rev is the revision look {{mode:\"viewer\"}} made the packet of.",
            input["rev"]
                .as_u64()
                .map_or("?".to_string(), |r| r.to_string())
        )));
    };
    if intents["at"].as_i64().unwrap_or(0) > packet["at"].as_i64().unwrap_or(0) {
        return Err(AgentError::InvalidInput(format!(
            "The intents changed after the rev {rev} packet was made: make a new packet (look {{mode:\"{again}\"}}) and give it to a new fresh viewer."
        )));
    }
    let beats = intents["beats"].as_array().cloned().unwrap_or_default();
    let bar_side = packet["barSide"].as_str();
    let mut entry = parse_viewer(input, &beats, scene.duration, bar_side.is_some())?;
    if let Some(side) = bar_side
        && entry["prefer"].is_object()
    {
        entry["prefer"]["bar"] = json!(entry["prefer"]["cut"] == side);
    }
    entry["rev"] = json!(rev);
    entry["sceneId"] = json!(scene.id);
    entry["at"] = json!(now_ms());
    let all = open_story_bugs(&entry, &beats);
    let (warns, bugs): (Vec<Value>, Vec<Value>) = all.into_iter().partition(|b| b["warn"] == true);
    let miss = direction_miss(&entry, &signature_ranges(&style_of(state)));
    let count = |got: &str| {
        entry["matches"]
            .as_array()
            .map_or(0, |m| m.iter().filter(|x| x["got"] == got).count())
    };
    let scores = &entry["scores"];
    let scores_text = if scores.is_object() {
        format!(
            " · keep {}/{}/{}",
            js(&scores["start"]),
            js(&scores["middle"]),
            js(&scores["end"])
        )
    } else {
        String::new()
    };
    let head = format!(
        "viewer report saved for {name} rev {rev}: beats yes {} · partly {} · no {}{scores_text}",
        count("yes"),
        count("partly"),
        count("no")
    );
    let mut warn_text: Vec<String> = warns
        .iter()
        .map(|b| {
            format!(
                "  warn @{}s {}",
                js(&b["at"]),
                b["what"].as_str().unwrap_or("")
            )
        })
        .collect();
    if let Some(miss) = &miss {
        warn_text.push(format!("  {miss}"));
    }
    let later = if warn_text.is_empty() {
        String::new()
    } else {
        format!(
            "\nStory warnings (fix before the final render; they hold nothing):\n{}",
            warn_text.join("\n")
        )
    };
    let mut viewers = story["viewers"].as_array().cloned().unwrap_or_default();
    viewers.push(entry.clone());
    let round = viewer_rounds(&viewers, &scene.id);
    let after = if round >= VIEWER_ROUNDS {
        format!(
            "Fix them ({SHOW_FIRST}); this was viewer round {round} of {VIEWER_ROUNDS}, so no new viewer is asked for (a cut changed over {VIEWER_RECENT} revisions is watched again)."
        )
    } else {
        format!(
            "Fix them ({SHOW_FIRST}), then one new packet (look {{mode:\"{again}\"}}, round {} of {VIEWER_ROUNDS}) for a new fresh viewer.",
            round + 1
        )
    };
    let text = if bugs.is_empty() {
        format!(
            "{head}; no open story bugs.{}",
            if later.is_empty() {
                " A final render may go ahead."
            } else {
                &later
            }
        )
    } else {
        let listed: Vec<String> = bugs
            .iter()
            .map(|b| format!("  @{}s {}", js(&b["at"]), b["what"].as_str().unwrap_or("")))
            .collect();
        format!(
            "{head}; {}:\n{}\n{after}{later}",
            plural(bugs.len(), "open story bug"),
            listed.join("\n")
        )
    };
    let mut data = json!({ "rev": rev, "bugs": bugs });
    if !warns.is_empty() {
        data["warnings"] = json!(warns);
    }
    if let Some(miss) = miss {
        data["miss"] = json!(miss);
    }
    Ok(ViewerReport {
        entry,
        bugs,
        text,
        data,
        warns: warn_text.len(),
    })
}

/// Saves a viewer's report in the story (the last 10 kept).
pub(crate) fn keep_viewer(draft: &mut AgentState, entry: Value) {
    let story = draft
        .extra
        .entry("story".to_string())
        .or_insert_with(|| json!({}));
    if !story.is_object() {
        *story = json!({});
    }
    let mut viewers = story["viewers"].as_array().cloned().unwrap_or_default();
    viewers.push(entry);
    let skip = viewers.len().saturating_sub(10);
    story["viewers"] = json!(viewers[skip..]);
}

fn intents_call() -> &'static str {
    "notes {action:\"intents\", beats:[{from:0, to:5, intent:\"<what the viewer should know or feel after this beat>\"}]}"
}

/// A video with no brief owes no intents: its viewer matches one beat, the whole scene.
fn whole_intents(state: &AgentState, scene: &Scene, rev: u64) -> Option<Value> {
    (!has_brief(state)).then(|| {
        json!({
            "beats": [{ "from": 0.0, "to": scene.duration, "intent": "the whole video (no brief: what does it leave you knowing or feeling?)" }],
            "rev": rev, "whole": true,
        })
    })
}

// ---- the bar ---------------------------------------------------------------------------------

/// The bar (the verdict marked best), or None.
pub(crate) fn bar_of(state: &AgentState) -> Option<Value> {
    state
        .extra
        .get("verdicts")?
        .as_array()?
        .iter()
        .rev()
        .find(|v| v["best"] == true)
        .cloned()
}

/// The verdicts as packet lines: the anchors the critic reads before judging.
pub(crate) fn anchor_lines(state: &AgentState) -> Vec<String> {
    let verdicts = state
        .extra
        .get("verdicts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if verdicts.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![
        "The person's verdicts on past cuts (anchors: judge this cut by the same taste):"
            .to_string(),
    ];
    for v in &verdicts {
        let wrong = v["wrong"]
            .as_str()
            .map(|w| format!("; what was wrong: {w}"))
            .unwrap_or_default();
        lines.push(format!(
            "  {} rev {}{}: \"{}\"{wrong}",
            v["of"].as_str().unwrap_or("?"),
            v["rev"],
            if v["best"] == true {
                " (THE BAR, the best so far)"
            } else {
                ""
            },
            v["words"].as_str().unwrap_or("")
        ));
    }
    lines
}

/// The bar's cut, ready to draw.
pub(crate) struct BarCut {
    pub verdict: Value,
    pub name: String,
    pub doc: Document,
    pub scene: Scene,
    pub spine: Vec<Value>,
}

pub(crate) async fn bar_cut(
    svc: &AgentService,
    state: &AgentState,
) -> Result<Option<BarCut>, AgentError> {
    let Some(verdict) = bar_of(state) else {
        return Ok(None);
    };
    let of = verdict["of"].as_str().unwrap_or("").to_string();
    let rev = verdict["rev"].as_u64().unwrap_or(0);
    let Some(entry) = svc.store().get_project_readonly(&of).await? else {
        return Ok(None);
    };
    let doc = if entry.revision == rev {
        (*entry.document).clone()
    } else {
        match svc.store().get_project_revision(&of, rev).await? {
            Some(doc) => doc,
            None => return Ok(None),
        }
    };
    let Some(scene) = doc.scenes.first().cloned() else {
        return Ok(None);
    };
    let spine = spine_of(&style_of(&svc.agent_state().read(&of).await?));
    Ok(Some(BarCut {
        verdict,
        name: doc.name.clone(),
        doc,
        scene,
        spine,
    }))
}

/// Matching story points of this cut and the bar: shared beats at their middles, else 9 even
/// fractions of each (bar.mjs barPairs).
pub(crate) fn bar_pairs(
    duration: f64,
    bar_duration: f64,
    spine: &[Value],
    bar_spine: &[Value],
) -> Vec<(f64, f64, String)> {
    let mid = |b: &Value| Some((b["from"].as_f64()? + b["to"].as_f64()?) / 2.0);
    let mut pairs = Vec::new();
    for beat in spine {
        let theirs = bar_spine
            .iter()
            .find(|o| o["role"] == beat["role"] && mid(o).is_some());
        if let (Some(theirs), Some(ours)) = (theirs, mid(beat)) {
            pairs.push((
                sec(ours),
                sec(mid(theirs).unwrap_or(0.0)),
                beat["role"].as_str().unwrap_or("beat").to_string(),
            ));
        }
    }
    if pairs.len() >= 3 {
        pairs.truncate(12);
        return pairs;
    }
    (0..BAR_POINTS)
        .map(|i| {
            let f = (i as f64 + 0.5) / BAR_POINTS as f64;
            (
                sec(f * duration),
                sec(f * bar_duration),
                format!("{}%", (f * 100.0).round()),
            )
        })
        .collect()
}

/// The bar's time at the same story point as `at` in this cut (bar.mjs barTimeAt).
fn bar_time_at(
    at: f64,
    duration: f64,
    bar_duration: f64,
    spine: &[Value],
    bar_spine: &[Value],
) -> f64 {
    let mut sorted = vec![(0.0, 0.0)];
    let add = |ours: f64, theirs: f64, sorted: &mut Vec<(f64, f64)>| {
        let (a, b) = *sorted.last().expect("starts with one");
        if ours > a && theirs > b {
            sorted.push((ours, theirs));
        }
    };
    let mut beats: Vec<&Value> = spine.iter().collect();
    beats.sort_by(|a, b| {
        a["from"]
            .as_f64()
            .unwrap_or(0.0)
            .total_cmp(&b["from"].as_f64().unwrap_or(0.0))
    });
    for beat in beats {
        let theirs = bar_spine.iter().find(|o| o["role"] == beat["role"]);
        if let (Some(ours), Some(theirs)) = (
            beat["from"].as_f64(),
            theirs.and_then(|t| t["from"].as_f64()),
        ) && ours < duration
            && theirs < bar_duration
        {
            add(ours, theirs, &mut sorted);
        }
    }
    add(duration, bar_duration, &mut sorted);
    let Some(right) = sorted.iter().position(|(ours, _)| *ours >= at) else {
        return sec(bar_duration - 1.0 / 30.0);
    };
    if right == 0 {
        return 0.0;
    }
    let ((a0, b0), (a1, b1)) = (sorted[right - 1], sorted[right]);
    sec((bar_duration - 1.0 / 30.0).min(b0 + ((at - a0) / (a1 - a0)) * (b1 - b0)))
}

// ---- look {mode:"viewer"} --------------------------------------------------------------------

pub(crate) async fn look_viewer(look: PacketLook<'_>) -> Result<ToolResponse, AgentError> {
    let PacketLook {
        svc,
        project_id,
        rev,
        doc,
        scene,
        codes,
        state,
        input,
    } = look;
    let name = scene_name(&scene, &codes);
    let story = story_of(&state);
    let given = match input.get("beats") {
        Some(beats) => Some(json!({ "beats": parse_intents(beats, scene.duration)?, "rev": rev })),
        None => None,
    };
    let saved = Some(story["intents"][&scene.id].clone()).filter(Value::is_object);
    let Some(intents) = given
        .clone()
        .or(saved.clone())
        .or_else(|| whole_intents(&state, &scene, rev))
    else {
        return Err(AgentError::InvalidInput(format!(
            "Write what each beat of {name} should leave the viewer knowing or feeling first ({}), before any viewer watches it.",
            intents_call()
        )));
    };
    let bar = bar_cut(svc, &state).await?;
    let bar_side = bar.as_ref().map(|_| if rev % 2 == 1 { "A" } else { "B" });
    let times = viewer_times(scene.duration);
    let style = style_of(&state);
    let spine = spine_of(&style);
    let folder = packet_dir(svc, project_id, &format!("viewer-{}-r{rev}", scene.id));
    let media = StageMedia::new(svc.media());
    // Each voice's words, from its transcript (made when missing), before the frames are drawn.
    let brief = state.brief.as_ref();
    let voices = Box::pin(crate::transcripts::scene_voices(svc, &doc, brief, &scene)).await;
    let bar_voices = match bar.as_ref() {
        Some(bar) => {
            Box::pin(crate::transcripts::scene_voices(
                svc, &bar.doc, brief, &bar.scene,
            ))
            .await
        }
        None => Vec::new(),
    };
    let (pngs, heard, bar_name) = {
        let scene = scene.clone();
        let times = times.clone();
        tokio::task::spawn_blocking(move || {
            let mut pngs = sheets_of(
                &media,
                &doc,
                &scene,
                &times,
                &time_labels(&times),
                VIEWER_TILE,
                VIEWER_PER_SHEET,
                3,
            )?;
            let mut heard = heard_text(&scene, pngs.len(), &voices);
            let mut bar_name = None;
            if let (Some(bar), Some(side)) = (bar, bar_side) {
                let bar_times: Vec<f64> = times
                    .iter()
                    .map(|t| {
                        bar_time_at(*t, scene.duration, bar.scene.duration, &spine, &bar.spine)
                    })
                    .collect();
                let theirs = sheets_of(
                    &media,
                    &bar.doc,
                    &bar.scene,
                    &bar_times,
                    &time_labels(&bar_times),
                    VIEWER_TILE,
                    VIEWER_PER_SHEET,
                    3,
                )?;
                let bar_heard = heard_text(&bar.scene, theirs.len(), &bar_voices);
                let ours = std::mem::take(&mut pngs);
                if side == "A" {
                    pngs = theirs.into_iter().chain(ours).collect();
                    heard = format!("Cut A\n{bar_heard}\n\nCut B\n{heard}");
                } else {
                    pngs = ours.into_iter().chain(theirs).collect();
                    heard = format!("Cut A\n{heard}\n\nCut B\n{bar_heard}");
                }
                bar_name = Some(bar.name);
            }
            Ok::<_, AgentError>((pngs, heard, bar_name))
        })
        .await
        .map_err(|e| AgentError::Internal(format!("viewer packet worker failed: {e}")))??
    };
    let (sheets, heard_file) = write_packet(&folder, &pngs, &heard, "heard.txt")?;
    let half = pngs.len() / 2;
    let range = |from: usize, to: usize| format!("{from:02} to {to:02}");
    let bar_part = if bar_name.is_some() {
        format!(
            "\n{}",
            viewer_bar_protocol(&range(1, half), &range(half + 1, pngs.len()))
        )
    } else {
        String::new()
    };
    let prompt = format!(
        "Read {}, then the sheets {}/sheet-01.jpg to sheet-{:02}.jpg in order.\n{VIEWER_PROTOCOL}{bar_part}",
        heard_file.display(),
        folder.display(),
        pngs.len()
    );
    let beats = intents["beats"].as_array().map_or(0, Vec::len);
    let beats_word = if beats == 1 {
        "1 beat's intent".to_string()
    } else {
        format!("{}' intents", plural(beats, "beat"))
    };
    let idea = idea_lines(&style);
    let mut lines = vec![
        format!("viewer packet {name} rev {rev}: {} of {VIEWER_PER_SHEET} frames (every 0.5 s) and heard.txt in {}", plural(pngs.len(), "sheet"), folder.display()),
        "Start a fresh subagent that never saw the brief, the plan or this chat, and give it only this prompt:".to_string(),
        "---".to_string(),
        prompt.clone(),
        "---".to_string(),
        format!("Then match its answer against your {beats_word} (yourself, or a second fresh agent given the intents and the answer), and record both: notes {{action:\"viewer\", rev:{rev}, report:\"<its whole answer>\", matches:[{{beat:1, got:\"yes\"|\"partly\"|\"no\", note}}], bugs:[{{at, what}}]}}. A bug is a story problem with its time: confusion, a missed beat, a drag, too much to read."),
    ];
    if !idea.is_empty() {
        lines.push(format!("Match it against the idea too (did its \"moment you cared most\" land on the signature?): {}", idea.join(" · ")));
    }
    let shown: Vec<&str> = heard.lines().collect();
    lines.push("heard.txt:".to_string());
    lines.extend(shown.iter().take(40).map(ToString::to_string));
    if shown.len() > 40 {
        lines.push(format!("... {} more lines in heard.txt", shown.len() - 40));
    }
    let matches: Vec<String> = (1..=beats)
        .map(|b| format!("{{beat:{b}, got:\"<yes|partly|no>\", note:\"<what its answer shows>\"}}"))
        .collect();
    let next = format!(
        "notes {{action:\"viewer\", rev:{rev}, report:\"<the fresh viewer's whole answer>\", matches:[{}], bugs:[]}}",
        matches.join(", ")
    );
    let at = now_ms();
    let scene_id = scene.id.clone();
    let save_intents = given.is_some() || saved.is_none();
    svc.agent_state()
        .update(project_id, |draft| {
            let story = draft
                .extra
                .entry("story".to_string())
                .or_insert_with(|| json!({}));
            if !story.is_object() {
                *story = json!({});
            }
            if save_intents {
                let mut kept = intents.clone();
                kept["at"] = json!(at);
                if !story["intents"].is_object() {
                    story["intents"] = json!({});
                }
                story["intents"][&scene_id] = kept;
            }
            let mut packets: Vec<Value> = story["packets"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|p| !(p["rev"] == rev && p["sceneId"] == scene_id.as_str()))
                .collect();
            let mut packet = json!({ "rev": rev, "sceneId": scene_id, "at": at });
            if let Some(side) = bar_side {
                packet["barSide"] = json!(side);
            }
            packets.push(packet);
            let skip = packets.len().saturating_sub(6);
            story["packets"] = json!(packets[skip..]);
        })
        .await?;
    Ok(ToolResponse::ok(
        json!({ "rev": rev, "mode": "viewer", "folder": folder, "sheets": sheets, "heard": heard_file, "prompt": prompt }),
        lines.join("\n"),
    )
    .with_next(next))
}

// ---- notes intents, viewer, verdict ----------------------------------------------------------

struct NotesScene {
    doc: Arc<Document>,
    rev: u64,
    scene: Scene,
    name: String,
    state: AgentState,
}

async fn notes_scene(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<NotesScene, AgentError> {
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let doc = Arc::clone(&entry.document);
    let state = svc.agent_state().read(project_id).await?;
    let codes = assign_codes(&state.codes, &doc, &Default::default());
    let scene = select_scene(&doc, &codes, &state, input)?.clone();
    let name = scene_name(&scene, &codes);
    Ok(NotesScene {
        doc,
        rev: entry.revision,
        scene,
        name,
        state,
    })
}

/// notes {action:"intents", scene?, beats:[{from, to, intent}]}.
pub(crate) async fn notes_intents(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let NotesScene {
        doc,
        rev,
        scene,
        name,
        ..
    } = notes_scene(svc, project_id, input).await?;
    let beats = parse_intents(&input["beats"], scene.duration)?;
    let listed: Vec<String> = beats
        .iter()
        .enumerate()
        .map(|(i, b)| format!("{}. {}-{}s", i + 1, js(&b["from"]), js(&b["to"])))
        .collect();
    let at = now_ms();
    let kept = json!({ "beats": beats, "rev": rev, "at": at });
    svc.agent_state()
        .update(project_id, |draft| {
            let story = draft
                .extra
                .entry("story".to_string())
                .or_insert_with(|| json!({}));
            if !story.is_object() {
                *story = json!({});
            }
            if !story["intents"].is_object() {
                story["intents"] = json!({});
            }
            story["intents"][&scene.id] = kept;
        })
        .await?;
    Ok(ToolResponse::ok(
        json!({ "beats": beats }),
        format!("intents saved for {name}: {}. look {{mode:\"viewer\"}} makes the packet a fresh viewer watches.", listed.join(" · ")),
    )
    .with_next(format!("look {{mode:\"viewer\"{}}}", scene_field(&doc, &name))))
}

/// notes {action:"viewer", rev, report, matches, bugs}.
pub(crate) async fn notes_viewer(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let NotesScene {
        scene, name, state, ..
    } = notes_scene(svc, project_id, input).await?;
    let report = viewer_report(&state, &scene, &name, input, "viewer")?;
    let next = if report.bugs.is_empty() && report.warns == 0 {
        FINAL_CALL
    } else {
        "status {}"
    };
    let entry = report.entry;
    svc.agent_state()
        .update(project_id, |draft| keep_viewer(draft, entry))
        .await?;
    Ok(ToolResponse::ok(report.data, report.text).with_next(next))
}

/// notes {action:"verdict", of?, rev, words, wrong?, best?}: the person's verdict on a cut, in
/// their words; best:true makes it the bar. Without rev: the saved verdicts.
pub(crate) async fn notes_verdict(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    by: &str,
) -> Result<ToolResponse, AgentError> {
    let bad = |m: &str| AgentError::InvalidInput(m.to_string());
    if input.get("rev").is_none() {
        let state = svc.agent_state().read(project_id).await?;
        let verdicts = state
            .extra
            .get("verdicts")
            .cloned()
            .unwrap_or_else(|| json!([]));
        let lines = anchor_lines(&state);
        let text = if lines.is_empty() {
            "No verdicts saved: notes {action:\"verdict\", of, rev, words, wrong?, best?} saves the person's words on a cut.".to_string()
        } else {
            lines.join("\n")
        };
        return Ok(ToolResponse::ok(json!({ "verdicts": verdicts }), text));
    }
    let rev = number(&input["rev"])
        .filter(|r| r.fract() == 0.0 && *r >= 1.0)
        .map(|r| r as u64);
    let Some(rev) = rev else {
        return Err(bad(
            "verdict needs rev: the revision the person judged, such as {action:\"verdict\", of:\"app-trailer\", rev:391, words:\"<their words>\", best:true}.",
        ));
    };
    let words = input["words"].as_str().unwrap_or("").trim().to_string();
    if !(3..=600).contains(&words.chars().count()) {
        return Err(bad(
            "words is the person's verdict in their own words (3 to 600 characters), never a summary of yours.",
        ));
    }
    let wrong = clip(
        input["wrong"]
            .as_str()
            .or_else(|| input["text"].as_str())
            .unwrap_or("")
            .trim(),
        400,
    );
    let best = input["best"] == true;
    let of = input["of"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(project_id)
        .to_string();
    let entry = svc
        .store()
        .get_project_readonly(&of)
        .await?
        .ok_or_else(|| {
            AgentError::NotFound(format!("No project \"{of}\" to hold that verdict."))
        })?;
    if best && entry.revision != rev && svc.store().get_project_revision(&of, rev).await?.is_none()
    {
        return Err(AgentError::NotFound(format!(
            "rev {rev} of {} is no longer kept, so it cannot be the bar (history lists what is).",
            entry.document.name
        )));
    }
    let mut saved = json!({ "of": of, "rev": rev, "words": words, "best": best, "at": now_ms(), "by": if by == "you" { "you" } else { "agent" } });
    if !wrong.is_empty() {
        saved["wrong"] = json!(wrong);
    }
    let kept = saved.clone();
    svc.agent_state()
        .update(project_id, |draft| {
            let list = draft
                .extra
                .get("verdicts")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut others: Vec<Value> = list
                .into_iter()
                .filter(|v| !(v["of"] == kept["of"] && v["rev"] == kept["rev"]))
                .map(|mut v| {
                    if best {
                        v["best"] = json!(false);
                    }
                    v
                })
                .collect();
            others.push(kept);
            let skip = others.len().saturating_sub(VERDICTS_KEPT);
            draft
                .extra
                .insert("verdicts".to_string(), json!(others[skip..]));
        })
        .await?;
    let text = format!(
        "{} saved: {} rev {rev}: \"{words}\". {}",
        if best { "bar" } else { "verdict" },
        entry.document.name,
        if best {
            "The critic and the viewer now compare every cut with it; the critic's first line compares with it."
        } else {
            "The critic reads it as an anchor."
        }
    );
    Ok(ToolResponse::ok(json!({ "verdict": saved }), text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heard_lines_group_words_by_voice_and_pause() {
        let words = |list: &[(f64, f64, &str)]| {
            Ok(list
                .iter()
                .map(|(a, b, t)| (*a, *b, t.to_string()))
                .collect())
        };
        let voices = vec![
            (
                "Host".to_string(),
                words(&[
                    (0.2, 0.5, "Hi"),
                    (0.6, 0.9, ","),
                    (1.0, 1.4, "there"),
                    (3.0, 3.5, "Bye"),
                ]),
            ),
            (
                "Guest".to_string(),
                Err("whisper-cli was not found".to_string()),
            ),
        ];
        assert_eq!(
            heard_lines(&voices),
            vec![
                "    0.2-  1.4s  [Host] Hi, there",
                "    3.0-  3.5s  [Host] Bye",
                "  [Guest] speaks, but there is no transcript (whisper-cli was not found)",
            ]
        );
    }

    #[test]
    fn a_caption_naming_the_ending_before_its_beat_is_open() {
        use kino_schema::{Animation, CheckWaiver, VisibilityAnimation};
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 20.0;
        let mut shot = kino_schema::create_layer_with_id(LayerType::Video, "shot");
        shot.src = "media/shot.mp4".to_string();
        let mut caption = kino_schema::create_layer_with_id(LayerType::Text, "cap");
        caption.role = Some(kino_schema::LayerRole::Caption);
        caption.text = "The \u{201c}ring\u{201d} was in   his pocket".to_string();
        for (start, show) in [(2.0, true), (5.0, false)] {
            let at = VisibilityAnimation {
                id: format!("v{start}"),
                name: String::new(),
                start,
                enabled: None,
                extra: Default::default(),
            };
            caption.animations.push(if show {
                Animation::Show(at)
            } else {
                Animation::Hide(at)
            });
        }
        doc.scenes[0].layers.extend([shot, caption]);
        let mut state = AgentState::default();
        let beats = json!([
            { "from": 10, "to": 20, "intent": "the ring reveals the proposal" },
            { "from": 0, "to": 10, "intent": "we meet the couple" },
        ]);
        state.extra.insert(
            "story".into(),
            json!({ "intents": { (doc.scenes[0].id.clone()): { "beats": beats } } }),
        );
        let scene = doc.scenes[0].clone();
        let codes = assign_codes(&state.codes, &doc, &Default::default());
        let name = crate::refs::ref_name(&scene.id, &codes);
        assert_eq!(
            ending_words(beats.as_array().unwrap()),
            ["ring", "reveals", "proposal"]
        );
        let open = |doc: &Document, heard: Vec<(f64, f64, String)>| {
            viewer_open(&state, doc, &scene, 4, &codes, || heard).expect("open")
        };
        assert_eq!(
            open(&doc, Vec::new()),
            format!(
                "{name}: the caption \"The ring was in his pocket\" at 2 s gives away the ending (ring) before its last beat. Fix the caption (show it, or leave out the ending's words); the check runs again on the next render."
            )
        );
        // The voice saying the word then (a speech caption), or a "spoiler" waiver on the caption,
        // leaves only the viewer pass.
        let said = vec![(5.3, 5.6, "ring,".to_string())];
        assert!(open(&doc, said).contains("no viewer report yet"));
        let mut waived = doc.clone();
        waived.check_waivers = Some(vec![CheckWaiver {
            code: SPOILER_WAIVER.to_string(),
            target: "cap".to_string(),
            reason: "the title".to_string(),
            detail: None,
            extra: Default::default(),
        }]);
        assert!(open(&waived, Vec::new()).contains("no viewer report yet"));
    }

    #[test]
    fn a_viewer_report_reads_its_machine_lines_and_misses() {
        let beats =
            vec![json!({ "from": 0.0, "to": 6.0, "intent": "the viewer knows who it is about" })];
        let input = json!({
            "report": "Sheet 1: a person at a desk.\nKEEP start=7 middle=4 end=8\nDRAG 2-9s\nCARED t=3.5",
            "matches": [{ "beat": 1, "got": "no", "note": "never said who" }],
        });
        let entry = parse_viewer(&input, &beats, 12.0, false).expect("parse");
        assert_eq!(
            entry["scores"],
            json!({ "start": 7.0, "middle": 4.0, "end": 8.0 })
        );
        assert_eq!(entry["drags"], json!([{ "from": 2.0, "to": 9.0 }]));
        assert_eq!(entry["cared"], json!(3.5));
        let bugs = open_story_bugs(&entry, &beats);
        let held: Vec<&Value> = bugs.iter().filter(|b| b["warn"] != true).collect();
        assert_eq!(held.len(), 1, "{bugs:?}");
        assert_eq!(held[0]["what"], "beat 1 missed: never said who");
        assert!(bugs.iter().any(|b| {
            b["what"]
                .as_str()
                .unwrap_or("")
                .starts_with("dragged 2-9 s")
        }));
        assert_eq!(viewer_times(1.2), vec![0.0, 0.5, 1.0]);
        assert!(
            parse_intents(
                &json!([{ "from": 3, "to": 2, "intent": "something long" }]),
                5.0
            )
            .is_err()
        );
    }
}
