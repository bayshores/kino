//! Critic review rounds (`look {mode:"critique"}` and `notes {action:"critique"}`).
//! `look {mode:"critique"}` writes the packet a fresh critic subagent reads: packet.txt (the
//! direction, the person's verdicts and open notes, the open findings, the pages and what to ask
//! on each) and the pages (the bar beside this cut, seams across each cut, frames around each
//! finding and beat boundary). `notes {action:"critique"}` records its lines: P0s are a fix list,
//! lines that would cut a designed moment are questions for the person, UP lines raise the edit.
//!
//! Persisted in agent state under `critique: {sceneId: {packets, rounds}}`.

use std::fs;
use std::sync::Arc;

use kino_audio_plan::shown_with_groups;
use kino_quality::Severity;
use kino_quality::check_view::{CheckViewOptions, create_check_view};
use kino_schema::{Document, LayerType, Scene};
use kino_store::AgentState;
use kino_text::FontRegistry;
use regex_lite::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::AgentService;
use crate::call_target::{call_scene, worked_on_scene};
use crate::check_facts;
use crate::look::attach_pictures;
use crate::look_plan::sec;
use crate::motion_trace::motion_look_text;
use crate::note::{Note, NoteStatus};
use crate::realism;
use crate::refs::{assign_codes, code_of, ref_name};
use crate::stage_media::StageMedia;
use crate::stops::StopStatus;
use crate::types::{AgentError, ToolResponse};
use crate::viewer::{
    BAR_FORM, BAR_PROBLEM, FINAL_CALL, PacketLook, VIEWER_TILE, anchor_lines, bar_cut, bar_of,
    bar_pairs, clip, idea_lines, js, keep_viewer, now_ms, number, packet_dir, plural, scene_field,
    scene_name, sheets_of, signature_ranges, spine_of, style_of, viewer_report, write_packet,
};

const CRITIQUE_WAIVER: &str = "critique";
const CRITIQUE_FRAMES: usize = 9;
const CRITIQUE_SEAMS: usize = 4;
const SEAM_OFFSETS: [f64; 5] = [-0.2, -0.1, 0.0, 0.1, 0.2];
const SEAM_MERGE: f64 = 0.1;
const SEAM_TILE: u32 = 320;
/// Findings about the brief the critic sees beside every error (findingsFor's brief tier).
const BRIEF_RULES: [&str; 9] = [
    "style_avoided",
    "style_wanted",
    "off_brand_font",
    "own_words",
    "deck_unused",
    "brand_consistency",
    "vocabulary_budget",
    "role_font_drift",
    "busy_edit",
];

const CRITIQUE_FORM: &str =
    "P0|P1|P2 t=<seconds> · <where> · <problem> → <exact change> · <what stays>";
const UP_FORM: &str = "UP t=<seconds> · add <what> · serves <the idea or beat it serves>";
const OWN_FORM: &str = "OWN t=<seconds> · <the moment only this product could have>";
const GENERIC_FORM: &str = "GENERIC · <why it could be any product> → <the moment only this product could have, from its real material>";
const GENERIC_PROBLEM: &str = "generic: no moment only this product could have";

const AI_EDIT_QUESTIONS: [&str; 7] = [
    "Does each device (tilt, whip, roll, type-on, stream, glow) come from the story at that moment, or is it decoration?",
    "Do the captions break as spoken phrases and appear and leave with the words, or as fixed chunks?",
    "Does each cut land on an action or the voice (a word, a breath, a hit), or between them?",
    "Do the title and the end card feel designed for this product, or like a template?",
    "At each hit (a flash, a punch, a cut on a loud beat), does the picture change as much as your saved references do at theirs (the brightness swing and flashes kino measured on them, when the packet lists them), or is the hit decoration on a moment that has none?",
    "Was the type (face, weight, size, reveal) chosen from the references and the footage, or left at whatever came first?",
    "Do the text reveals look like stock ones (a blur-rise, a blur plus fade, the same fade on every line), or does each reveal follow the story or a reference?",
];

fn bar_protocol() -> String {
    format!(
        "There is a bar: the best earlier cut, judged by the person. The bar pages show it beside this cut at the same story points. Before anything else, one line: {BAR_FORM}. Name the times and the exact differences (captions, cut timing, devices, title and end card); never call it better because it does more. worse is a P0 on the fix list."
    )
}

/// The critic's instructions: what it reads, what it may not do, how it answers.
fn critique_protocol() -> String {
    let questions: Vec<String> = AI_EDIT_QUESTIONS
        .iter()
        .enumerate()
        .map(|(i, q)| format!("{}. {q}", i + 1))
        .collect();
    [
        "You are a fresh-eyes critic of a motion video. Read packet.txt, then each page in order. Never edit anything; you have only this packet.".to_string(),
        format!("First line, always: is there a moment only this product could have? Name it ({OWN_FORM}) or say there is none ({GENERIC_FORM})."),
        "Then answer ONLY with lines in this form, one problem a line, worst first, nothing else (no scores, no praise, no summary):".to_string(),
        format!("  {CRITIQUE_FORM}"),
        "  P0 = breaks the video: the story is unclear, a motion is jarring, text is unreadable, or it goes against the direction or a rejected line.".to_string(),
        "  P1 = weakens it. P2 = polish.".to_string(),
        "  A designed move (a transition, flash, freeze, typed text, rewind, fast cut run, set piece) is the maker's choice: if it bothers you, say what bothers you and the change you would make; kino turns it into a question for the person, never a cut.".to_string(),
        "  t is the second it happens. where names the layer, shot or beat. The change is one exact edit (a time, a size, a move, a cut), not \"improve\". what stays says what must not change.".to_string(),
        "  Example: P0 t=4.2 · cut to shot 3 · the eye has nowhere to land after the cut → start the title 0.2 s after the cut, centered · the cut time".to_string(),
        format!("Is it an AI edit? Answer each: {} Each failure is a line (P0 when it makes the whole video read as machine-made).", questions.join(" ")),
        "For each page answer: after each cut, does the eye know where to look? Does the brightness hold across the seam (no accidental flash or dip; a planned flash on a hit is fine, check holds flashes to 3 a second)? Does any element hang at the frame edge? Does this beat do its spine purpose? Can every text be read in the time shown?".to_string(),
        "Then the elevation pass: what would make it impressive, not only correct. Answer each in this form, best first:".to_string(),
        format!("  {UP_FORM}"),
        "  1. the most forgettable 10 s, and what would make it the best moment of the video; 2. the poster frame: the one still that sells it (add poster: why); 3. what a top editor would add (a push into the part of the screen that matters, a detail lift, a hit on the music); 4. where the music should drop out or hit.".to_string(),
        "  Example: UP t=12 · add a slow push into the reply box with the rest dimmed · serves the payoff beat".to_string(),
        "  Signature moments may be polished, never cut or shrunk.".to_string(),
        "If nothing is wrong, the defect pass is the single line: none (the UP lines still follow).".to_string(),
    ]
    .join("\n")
}

// ---- the critic's lines ----------------------------------------------------------------------

struct Patterns {
    moment: Regex,
    shrink: Regex,
    defect: Regex,
    own: Regex,
    generic: Regex,
    up: Regex,
    line: Regex,
    loose: Regex,
    score: Regex,
    bar: Regex,
    bullet: Regex,
    drop_shadow: Regex,
    drops: Regex,
}

fn patterns() -> Result<Patterns, AgentError> {
    const T: &str = r"t\s*=\s*(\d+(?:\.\d+)?)\s*s?(?:\s*(?:-|–|to)\s*\d+(?:\.\d+)?\s*s?)?";
    let re =
        |p: &str| Regex::new(p).map_err(|e| AgentError::Internal(format!("critic pattern: {e}")));
    Ok(Patterns {
        moment: re(
            r"(?i)\b(set[- ]?pieces?|signatures?|reveals?|payoffs?|slam|key moment|hero shot|title drop|transitions?|flash(es)?|freeze[- ]?frames?|freezes?|typed|typing|typewriter|type[- ]on|rewind|stutter|strobe\w*|whip\w*|glitch\w*|zoom[- ]through|speed[- ]ramp|beat[- ]kick|cut runs?|fast cuts|montage|pop[- ]in|smash)\b",
        )?,
        shrink: re(
            r"(?i)\bcuts?\s+(it|them|this|that|the|out|down|back)\b|\bcuts?\s+to\s+\d|\b(remove|delete|drop|shrink|smaller|shorten|simplify|tone (it )?down|reduce|lose|kill|strip|trim|slow (it |them )?down|slower|calm\w*|soften|fewer cuts|merge)\b|\bone (continuous|long|single) (take|shot)\b|\bhold (each|every|it|them)\b|\bno pop|\bwithout (the )?(flash|pop|cuts?|transition|freeze)|\breplace\b.*\b(plain|hard cut|caption)\b",
        )?,
        defect: re(
            r"(?i)\b(unreadable|illegible|can'?t (be )?read|cannot (be )?read|hard to read|too (fast|quick|small|short|brief) to (be )?read|not (easily )?readable|not legible|read(able)? in time|reading time|contrast|clipped|cut[- ]off|off[- ]frame|frame edge|safe zone|overlap\w*|cover(s|ed|ing)|hidden|hides?|hiding|obscur\w*|blocks? (the|its|a|our) (text|words?|title|caption|line|price|face|logo|product)|out of sync|off[- ]sync|desync\w*|lip[- ]?sync\w*|sync (is )?(off|drifts?|late|early)|frozen|typo|misspell\w*)\b",
        )?,
        own: re(&format!(r"(?i)^OWN\s+{T}\s*[·|]\s*(.+?)\s*$"))?,
        generic: re(r"(?i)^GENERIC\s*[·|:]\s*(.+?)\s*(?:→|->|=>|⟶|[·|])\s*(.+?)\s*$")?,
        up: re(&format!(
            r"(?i)^UP\s+{T}\s*[·|]\s*(?:add\s+)?(.+?)\s*[·|]\s*(?:serves\s+)?(.+?)\s*$"
        ))?,
        line: re(&format!(
            r"(?i)^(P[012])\s+{T}\s*[·|]\s*(.+?)\s*[·|]\s*(.+?)\s*(?:→|->|=>|⟶)\s*(.+?)\s*[·|]\s*(.+?)\s*$"
        ))?,
        loose: re(&format!(r"(?i)^(P[012])\s+{T}\s*[·|]\s*(.+?)\s*$"))?,
        score: re(r"(?i)\b\d+(?:\.\d+)?\s*/\s*10\b|\b(?:score|rating)\s*[:=]\s*\d")?,
        bar: re(r"(?i)^BAR\s+(better|worse|same|equal)\s*[·|:]\s*(.+?)\s*$")?,
        bullet: re(r"^(?:[-*]|\d+[.)])\s+")?,
        drop_shadow: re(r"(?i)\bdrop(\s+shadow)")?,
        drops: re(r"(?i)\bdrops?\b")?,
    })
}

impl Patterns {
    /// SHRINK, where "drop shadow" is never a drop (the original's lookahead).
    fn shrinks(&self, change: &str) -> bool {
        self.shrink
            .is_match(&self.drop_shadow.replace_all(change, "dropped-shadow$1"))
    }
}

fn in_signature(at: f64, ranges: &[(f64, f64)]) -> bool {
    ranges.iter().any(|(a, b)| at >= a - 0.25 && at <= b + 0.25)
}

/// notes critique {lines}: each line checked against the critic's forms.
fn parse_critique(
    lines: &Value,
    duration: f64,
    moves: &[String],
    signatures: &[(f64, f64)],
) -> Result<Vec<Value>, AgentError> {
    let bad = |m: String| AgentError::InvalidInput(m);
    let p = patterns()?;
    let raw: Vec<String> = match lines {
        Value::Array(list) => list
            .iter()
            .map(|l| l.as_str().map_or_else(|| l.to_string(), str::to_string))
            .collect(),
        Value::String(text) => text.lines().map(str::to_string).collect(),
        _ => Vec::new(),
    };
    let list: Vec<String> = raw
        .iter()
        .map(|l| p.bullet.replace(l.trim(), "").replace("**", ""))
        .filter(|l| !l.is_empty())
        .collect();
    if list.is_empty() {
        return Err(bad(format!(
            "lines is the critic's answer: a list of \"{CRITIQUE_FORM}\" lines and \"{UP_FORM}\" lines, or [\"none\"]."
        )));
    }
    let none = Regex::new(r"(?i)^none\.?$").map_err(|e| AgentError::Internal(e.to_string()))?;
    let kept: Vec<&String> = list.iter().filter(|l| !none.is_match(l)).collect();
    if kept.len() > 40 {
        return Err(bad(
            "lines holds at most 40 critic lines: ask the critic for the worst 40.".to_string(),
        ));
    }
    let past = |index: usize, at: &str| {
        bad(format!(
            "lines[{index}]: t={at} is past the end of the {} s video.",
            sec(duration)
        ))
    };
    let mut parsed = Vec::with_capacity(kept.len());
    for (index, line) in kept.into_iter().enumerate() {
        if let Some(c) = p.generic.captures(line) {
            parsed.push(json!({ "level": "P0", "generic": true, "at": 0.0, "where": "the whole video",
                "problem": format!("{GENERIC_PROBLEM}: {}", clip(&c[1], 200)), "change": clip(&c[2], 240), "keep": "the story" }));
            continue;
        }
        if let Some(c) = p.bar.captures(line) {
            let why = clip(&c[2], 400);
            parsed.push(if c[1].eq_ignore_ascii_case("better") {
                json!({ "level": "BAR", "verdict": "better", "why": why })
            } else {
                json!({ "level": "P0", "bar": true, "at": 0.0, "where": "the whole video",
                    "problem": format!("{BAR_PROBLEM}: {}", clip(&why, 220)),
                    "change": "make the parts the bar does better as well as the bar does them", "keep": "what this cut does better" })
            });
            continue;
        }
        if let Some(c) = p.own.captures(line) {
            let at: f64 = c[1].parse().unwrap_or(0.0);
            if at > duration + 0.5 {
                return Err(past(index, &c[1]));
            }
            parsed.push(json!({ "level": "OWN", "at": sec(at), "what": clip(&c[2], 240) }));
            continue;
        }
        let up = p.up.captures(line);
        let full = if up.is_none() {
            p.line.captures(line)
        } else {
            None
        };
        let parts: Option<[String; 6]> = match (&up, full) {
            (Some(_), _) => None,
            (None, Some(c)) => Some([
                c[1].to_string(),
                c[2].to_string(),
                c[3].to_string(),
                c[4].to_string(),
                c[5].to_string(),
                c[6].to_string(),
            ]),
            (None, None) => p.loose.captures(line).and_then(|c| {
                let bits: Vec<&str> = c[3]
                    .split(['·', '|'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                (bits.len() >= 4).then(|| {
                    let n = bits.len();
                    [
                        c[1].to_string(),
                        c[2].to_string(),
                        bits[0].to_string(),
                        bits[1..n - 2].join(" · "),
                        bits[n - 2].to_string(),
                        bits[n - 1].to_string(),
                    ]
                })
            }),
        };
        if up.is_none() && parts.is_none() {
            return Err(bad(format!(
                "lines[{index}] is not \"{CRITIQUE_FORM}\", \"{UP_FORM}\", \"{OWN_FORM}\" or \"{GENERIC_FORM}\": {}. Ask the critic to rewrite it in that form.",
                clip(line, 120)
            )));
        }
        if p.score.is_match(line) {
            return Err(bad(format!(
                "lines[{index}] gives a score: the critic names problems and exact changes, never scores."
            )));
        }
        let at_text = up.as_ref().map_or_else(
            || parts.as_ref().map(|x| x[1].clone()).unwrap_or_default(),
            |c| c[1].to_string(),
        );
        let at: f64 = at_text.parse().unwrap_or(0.0);
        if at > duration + 0.5 {
            return Err(past(index, &at_text));
        }
        if let Some(c) = up {
            let add = clip(&c[2], 240);
            let mut entry =
                json!({ "level": "UP", "at": sec(at), "add": add, "serves": clip(&c[3], 160) });
            if in_signature(at, signatures) && p.shrinks(&p.drops.replace_all(&add, "")) {
                entry["cutsSignature"] = json!(true);
                entry["ask"] = json!(true);
            }
            parsed.push(entry);
            continue;
        }
        let [level, _, place, problem, change, keep] = parts.expect("checked above");
        let mut entry = json!({ "level": level.to_uppercase(), "at": sec(at), "where": clip(&place, 120),
            "problem": clip(&problem, 240), "change": clip(&change, 240), "keep": clip(&keep, 160) });
        let defect = p.defect.is_match(&problem);
        let about = format!("{place} {problem}").to_lowercase();
        let named = p.moment.is_match(&about)
            || moves
                .iter()
                .any(|tag| !tag.is_empty() && about.contains(&tag.to_lowercase()));
        let shrinks = p.shrinks(&change);
        if shrinks && !defect && (in_signature(at, signatures) || named) {
            entry["ask"] = json!(true);
        }
        parsed.push(entry);
    }
    Ok(parsed)
}

fn blocks_render(line: &Value) -> bool {
    line["level"] == "P0" && line["ask"] != true
}

fn text_of(line: &Value, key: &str) -> String {
    js(&line[key])
}

fn line_text(line: &Value) -> String {
    let t = |k: &str| text_of(line, k);
    let ask = if line["ask"] == true { "ask " } else { "" };
    let after = |text: String, head: &str| {
        text.chars()
            .skip(head.chars().count() + 2)
            .collect::<String>()
    };
    match line["level"].as_str().unwrap_or("") {
        "OWN" => format!("OWN t={} · {}", t("at"), t("what")),
        "BAR" => format!("BAR {} · {}", t("verdict"), t("why")),
        _ if line["bar"] == true => format!("BAR worse · {}", after(t("problem"), BAR_PROBLEM)),
        _ if line["generic"] == true => format!(
            "GENERIC · {} → {}",
            after(t("problem"), GENERIC_PROBLEM),
            t("change")
        ),
        "UP" => format!(
            "{ask}UP t={} · add {} · serves {}",
            t("at"),
            t("add"),
            t("serves")
        ),
        level => format!(
            "{ask}{level} t={} · {} · {} → {} · {}",
            t("at"),
            t("where"),
            t("problem"),
            t("change"),
            t("keep")
        ),
    }
}

// ---- the record --------------------------------------------------------------------------------

/// The spine's beats as [role, purpose] pairs (null without a spine), kept on each round.
fn critique_spine(state: &AgentState) -> Value {
    let style = style_of(state);
    match style["spine"].as_array() {
        Some(spine) => json!(
            spine
                .iter()
                .map(|b| json!([b["role"], b["purpose"]]))
                .collect::<Vec<_>>()
        ),
        None => Value::Null,
    }
}

fn direction_key(spine: &Value) -> String {
    let digest = Sha256::digest(spine.to_string().as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

fn purpose_words(purpose: &Value) -> Vec<String> {
    let mut words: Vec<String> = purpose
        .as_str()
        .unwrap_or("")
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    words.sort();
    words.dedup();
    words
}

/// Whether two spines tell a different story.
fn new_story(before: &Value, now: &Value) -> bool {
    let (Some(before), Some(now)) = (before.as_array(), now.as_array()) else {
        return false;
    };
    if before.is_empty() || now.is_empty() {
        return false;
    }
    let kept = before
        .iter()
        .filter(|pair| {
            let words = purpose_words(&pair[1]);
            now.iter().any(|other| {
                if other[0] != pair[0] {
                    return false;
                }
                let theirs = purpose_words(&other[1]);
                let shared = words.iter().filter(|w| theirs.contains(w)).count();
                shared * 2 >= words.len().max(theirs.len())
            })
        })
        .count();
    kept * 2 < before.len().max(now.len())
}

struct Record {
    packets: Vec<Value>,
    rounds: Vec<Value>,
    last: Option<Value>,
}

/// A scene's critique record as it counts now: rounds made under another story do not count.
fn critique_of(state: &AgentState, scene_id: &str) -> Record {
    let kept = state
        .extra
        .get("critique")
        .map(|c| c[scene_id].clone())
        .unwrap_or(Value::Null);
    let packets = kept["packets"].as_array().cloned().unwrap_or_default();
    let all = kept["rounds"].as_array().cloned().unwrap_or_default();
    let spine = critique_spine(state);
    let key = direction_key(&spine);
    let rounds = all
        .iter()
        .filter(|r| {
            r["direction"].is_null()
                || r["direction"] == key.as_str()
                || r["spine"].is_null()
                || !new_story(&r["spine"], &spine)
        })
        .cloned()
        .collect();
    Record {
        packets,
        rounds,
        last: all.last().cloned(),
    }
}

/// Why a line is about something that no longer exists, or None.
fn stale_reason(line: &Value, scene: &Scene) -> Option<String> {
    if line["generic"] == true || line["bar"] == true {
        return None;
    }
    let at = line["at"].as_f64()?;
    if at > scene.duration + 0.5 {
        return Some(format!(
            "t={at} is past the {} s end now",
            sec(scene.duration)
        ));
    }
    let shots = line["shots"].as_array().cloned().unwrap_or_default();
    if !shots.is_empty()
        && shots
            .iter()
            .all(|s| !scene.layers.iter().any(|l| s["id"] == l.id.as_str()))
    {
        let names: Vec<String> = shots.iter().map(|s| text_of(s, "name")).collect();
        return Some(format!(
            "{} {} deleted",
            names.join(", "),
            if shots.len() > 1 { "are" } else { "is" }
        ));
    }
    None
}

/// The person's answer at the critique stop about lines of `rev` or later: (stop rev, fix it).
fn person_call(state: &AgentState, scene_id: &str, rev: u64) -> Option<(u64, bool)> {
    let stop = state.stops.iter().rev().find(|s| {
        s["kind"] == "critique" && s["scene"] == scene_id && s["rev"].as_u64().unwrap_or(0) >= rev
    })?;
    // A stop nobody saw is no answer about the lines.
    if stop["answer"]["read_as"] == crate::stop_answer::NO_PERSON {
        return None;
    }
    (StopStatus::of(stop) == Some(StopStatus::Answered)).then(|| {
        (
            stop["rev"].as_u64().unwrap_or(0),
            stop["answer"]["read_as"] == "redo",
        )
    })
}

/// The latest critic round's lines the person decides (the ones that would cut a designed moment,
/// and the P0 lines still open), for the critique stop: (scene id, lines), or None when none is.
pub(crate) fn lines_to_ask(
    state: &AgentState,
    doc: &Document,
    scene: Option<&str>,
) -> Option<(String, Vec<String>)> {
    let scene = match scene {
        Some(name) => doc.scenes.iter().find(|s| s.id == name || s.name == name)?,
        None => crate::scene_ops::default_scene(doc)?,
    };
    let record = critique_of(state, &scene.id);
    let latest = record.last.or_else(|| record.rounds.last().cloned())?;
    let lines: Vec<String> = latest["lines"]
        .as_array()?
        .iter()
        .filter(|l| (l["ask"] == true || blocks_render(l)) && stale_reason(l, scene).is_none())
        .map(line_text)
        .collect();
    (!lines.is_empty()).then(|| (scene.id.clone(), lines))
}

fn waived(doc: &Document, scene_id: &str) -> bool {
    doc.check_waivers
        .iter()
        .flatten()
        .any(|w| w.code == CRITIQUE_WAIVER && (w.target == "*" || w.target == scene_id))
}

/// A scene's open P0 lines as they stand now, or None (critiqueStanding).
fn critique_standing(
    state: &AgentState,
    doc: &Document,
    scene: &Scene,
    revision: u64,
) -> Option<Vec<Value>> {
    if waived(doc, &scene.id) {
        return None;
    }
    let record = critique_of(state, &scene.id);
    let latest = record.last.or_else(|| record.rounds.last().cloned())?;
    let rev = latest["rev"].as_u64().unwrap_or(0);
    let open: Vec<Value> = latest["lines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|l| blocks_render(l) && stale_reason(l, scene).is_none())
        .cloned()
        .collect();
    if open.is_empty() {
        return None;
    }
    match person_call(state, &scene.id, rev) {
        Some((at, fix)) if !fix || revision > at => None,
        _ => Some(open),
    }
}

/// A scene this long or longer asks a critic round before its final render.
const CRITIQUE_UNDER: f64 = 10.0;
/// Thresholds for a real edit: a brief plus more layers than a rough pass, or a
/// video this long with this many layers.
const ROUGH_LAYERS: usize = 30;
const REAL_EDIT_SECONDS: f64 = 15.0;
const REAL_EDIT_LAYERS: usize = 10;

pub(crate) fn real_edit(state: &AgentState, doc: &Document) -> bool {
    let seconds = doc.scenes.iter().map(|s| s.duration).fold(0.0, f64::max);
    let layers: usize = doc.scenes.iter().map(|s| s.layers.len()).sum();
    crate::viewer::has_brief(state)
        && (layers > ROUGH_LAYERS || (seconds >= REAL_EDIT_SECONDS && layers >= REAL_EDIT_LAYERS))
}

/// The critic round a final render offers once: a
/// real edit's scene of 10 s or more, or any scene with something made in its footage, with no
/// critic round yet, not waived and no open lines.
pub(crate) fn critique_offered(
    state: &AgentState,
    doc: &Document,
    scene: &Scene,
    revision: u64,
) -> bool {
    !waived(doc, &scene.id)
        && critique_standing(state, doc, scene, revision).is_none()
        && critique_of(state, &scene.id).rounds.is_empty()
        && ((scene.duration >= CRITIQUE_UNDER && real_edit(state, doc))
            || !realism::made(scene, None).is_empty())
}

/// What the critic pass still asks of a final render (refuseOpenCritique's words), or None: a real
/// edit's first critic round, a BAR line when the project has a bar, or the latest round's open P0
/// lines. Since run 8 this rides on the final render's receipt instead of holding it.
pub(crate) fn critique_open(
    state: &AgentState,
    doc: &Document,
    scene: &Scene,
    revision: u64,
    codes: &kino_store::AgentCodes,
) -> Option<(&'static str, String)> {
    if waived(doc, &scene.id) {
        return None;
    }
    let name = crate::refs::ref_name(&scene.id, codes);
    let record = critique_of(state, &scene.id);
    let Some(open) = critique_standing(state, doc, scene, revision) else {
        if scene.duration >= CRITIQUE_UNDER && record.rounds.is_empty() && real_edit(state, doc) {
            return Some((
                "critique",
                format!(
                    "{name} has had no critic round: a fresh critic reads it before the final render."
                ),
            ));
        }
        let bar = bar_of(state)?;
        let latest = record.last.or_else(|| record.rounds.last().cloned())?;
        let compared = latest["lines"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|l| l["level"] == "BAR" || l["bar"] == true);
        if compared {
            return None;
        }
        return Some((
            "bar",
            format!(
                "{name}: rev {}'s critic did not compare it with the bar (rev {} of {}): a final render needs a BAR better line.",
                js(&latest["rev"]),
                js(&bar["rev"]),
                js(&bar["of"])
            ),
        ));
    };
    let rev = record
        .last
        .or_else(|| record.rounds.last().cloned())
        .map(|l| js(&l["rev"]))
        .unwrap_or_default();
    let listed: Vec<String> = open.iter().take(3).map(line_text).collect();
    Some((
        "critique",
        format!(
            "{name}: rev {rev}'s critic found {}: {}{}",
            plural(open.len(), "P0 line"),
            listed.join(" | "),
            if open.len() > 3 { " | ..." } else { "" }
        ),
    ))
}

/// The latest round's P0 and ask lines about something deleted since, for the final render's
/// receipt: "critic P0 t=4.6 from rev 12 dropped (Scarf is deleted)" (staleCriticNotes).
pub(crate) fn stale_critic_notes(state: &AgentState, scene: &Scene) -> Vec<String> {
    let record = critique_of(state, &scene.id);
    let Some(latest) = record.last.or_else(|| record.rounds.last().cloned()) else {
        return Vec::new();
    };
    latest["lines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|l| blocks_render(l) || l["ask"] == true)
        .filter_map(|l| {
            let why = stale_reason(l, scene)?;
            Some(format!(
                "critic {} t={} from rev {} dropped ({why})",
                js(&l["level"]),
                js(&l["at"]),
                js(&latest["rev"])
            ))
        })
        .take(3)
        .collect()
}

/// The direction a critic judges by: the idea, the story spine and style bible, else the brief.
/// What the film is made of comes from its document, not from what the brief guessed.
fn critique_direction(state: &AgentState, scene: &Scene) -> (Vec<String>, Vec<Value>) {
    let style = style_of(state);
    let spine = spine_of(&style);
    let mut lines = idea_lines(&style);
    lines.push(format!("Made of: {}", crate::drawn_film::made_of(scene)));
    if !spine.is_empty() {
        lines.push("Story spine (each beat's purpose):".to_string());
        for beat in &spine {
            let uses: Vec<String> = beat["uses"]
                .as_array()
                .into_iter()
                .flatten()
                .map(js)
                .collect();
            let uses = if uses.is_empty() {
                String::new()
            } else {
                format!(" (uses {})", uses.join(", "))
            };
            lines.push(format!(
                "  {} {}-{}s: {}{uses}",
                text_of(beat, "role"),
                text_of(beat, "from"),
                text_of(beat, "to"),
                text_of(beat, "purpose")
            ));
        }
    } else {
        lines.push("Brief (no story spine yet):".to_string());
        let brief = state.brief.clone().unwrap_or(Value::Null);
        let guessed = |key: &str, field: &Value| key == "made_from" && field["by"] != "you";
        let fields = brief["fields"].as_object().into_iter().flatten();
        for (key, field) in fields.filter(|(key, field)| !guessed(key, field)).take(8) {
            let value = field["text"].as_str().or_else(|| field.as_str());
            if let Some(value) = value {
                lines.push(format!("  {key}: {}", clip(value, 200)));
            }
        }
        if lines
            .last()
            .is_some_and(|l| l == "Brief (no story spine yet):")
        {
            lines.push("  (no brief saved)".to_string());
        }
    }
    if let Some(fonts) = style["fonts"].as_object() {
        let list: Vec<String> = fonts
            .iter()
            .map(|(role, font)| {
                let size = font["size"]
                    .as_f64()
                    .map(|s| format!(" {s}"))
                    .unwrap_or_default();
                format!("{role} {}{size}", font["family"].as_str().unwrap_or("?"))
            })
            .collect();
        lines.push(format!("Fonts by role: {}", list.join(" · ")));
    }
    if let Some(color) = style["accent"]["color"].as_str() {
        let share = style["accent"]["share"]
            .as_f64()
            .map(|s| format!(" on at most {}% of the frame", (s * 100.0).round()))
            .unwrap_or_default();
        lines.push(format!("Accent: {color}{share}"));
    }
    if let Some(moves) = style["moves"].as_array().filter(|m| !m.is_empty()) {
        let list: Vec<String> = moves
            .iter()
            .map(|m| {
                format!(
                    "{} ({})",
                    text_of(m, "tag"),
                    m["where"].as_str().unwrap_or("anywhere")
                )
            })
            .collect();
        lines.push(format!("Named moves: {}", list.join(" · ")));
    }
    let words = |key: &str| -> Vec<String> {
        style[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|w| w.as_str().map(str::to_string))
            .collect()
    };
    let (wants, avoids, rejected) = (words("wants"), words("avoids"), words("rejected"));
    if !wants.is_empty() || !avoids.is_empty() {
        let or_dash = |list: &[String]| {
            if list.is_empty() {
                "-".to_string()
            } else {
                list.join(", ")
            }
        };
        lines.push(format!(
            "Style: wants {} · avoids {}",
            or_dash(&wants),
            or_dash(&avoids)
        ));
    }
    if !rejected.is_empty() {
        let quoted: Vec<String> = rejected.iter().map(|r| format!("\"{r}\"")).collect();
        lines.push(format!(
            "Rejected by the person (must not appear): {}",
            quoted.join(", ")
        ));
    }
    (lines, spine)
}

/// The times worth a close frame: each finding and each spine beat boundary, merged within 0.3 s.
fn critique_times(
    findings: &[(f64, String)],
    spine: &[Value],
    duration: f64,
) -> Vec<(f64, String)> {
    let mut raw: Vec<(f64, String)> = findings.to_vec();
    for beat in spine {
        let role = text_of(beat, "role");
        if let Some(from) = beat["from"].as_f64() {
            raw.push((from, format!("{role} starts")));
        }
        if let Some(to) = beat["to"].as_f64() {
            raw.push((to, format!("{role} ends")));
        }
    }
    let last = (duration - 1.0 / 30.0).max(0.0);
    let mut raw: Vec<(f64, String)> = raw
        .into_iter()
        .map(|(t, why)| (sec(t.clamp(0.0, last)), why))
        .collect();
    raw.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, String)> = Vec::new();
    for (time, why) in raw {
        if let Some(prev) = merged.last_mut()
            && time - prev.0 < 0.3
        {
            if !prev.1.contains(&why) {
                prev.1 = format!("{}, {why}", prev.1);
            }
            continue;
        }
        merged.push((time, why));
    }
    merged
}

/// Where the picture changes: the start of each video and of each image that fills half the frame.
fn cut_times(scene: &Scene, from: f64, to: f64) -> Vec<f64> {
    let half = scene.width * scene.height / 2.0;
    let mut starts: Vec<f64> = scene
        .layers
        .iter()
        .filter(|l| shown_with_groups(&scene.layers, l))
        .filter(|l| {
            l.layer_type == LayerType::Video
                || (l.layer_type == LayerType::Image && l.width * l.height >= half)
        })
        .filter_map(|l| kino_anim::media_playback_range(l, scene.duration).map(|r| r.start))
        .filter(|t| *t > 0.05 && *t < scene.duration - 0.05 && *t >= from - 1e-6 && *t <= to + 1e-6)
        .collect();
    starts.sort_by(f64::total_cmp);
    let mut cuts: Vec<f64> = Vec::new();
    for time in starts {
        if !cuts.iter().any(|c| (c - time).abs() <= SEAM_MERGE + 1e-6) {
            cuts.push(sec(time));
        }
    }
    cuts.truncate(24);
    cuts
}

/// The pictures on screen at `at`: [{id, name}] of video and image layers playing then.
fn shots_at(scene: &Scene, at: f64) -> Vec<Value> {
    scene
        .layers
        .iter()
        .filter(|l| matches!(l.layer_type, LayerType::Video | LayerType::Image))
        .filter(|l| shown_with_groups(&scene.layers, l))
        .filter(|l| {
            kino_anim::media_playback_range(l, scene.duration)
                .is_some_and(|r| r.start <= at + 1e-6 && at < r.end - 1e-6)
        })
        .map(|l| json!({ "id": l.id, "name": if l.name.is_empty() { &l.id } else { &l.name } }))
        .collect()
}

// ---- look {mode:"critique"} ------------------------------------------------------------------

/// Keeps `value` of `rev` in the scene's `list` (packets or rounds), at most `most` of them.
fn keep_in(
    draft: &mut AgentState,
    scene_id: &str,
    list: &str,
    rev: u64,
    value: Value,
    most: usize,
) {
    let all = draft
        .extra
        .entry("critique".to_string())
        .or_insert_with(|| json!({}));
    if !all.is_object() {
        *all = json!({});
    }
    let mut entry = all[scene_id].clone();
    if !entry.is_object() {
        entry = json!({});
    }
    for name in ["packets", "rounds"] {
        if !entry[name].is_array() {
            entry[name] = json!([]);
        }
    }
    let mut kept = entry[list].as_array().cloned().unwrap_or_default();
    kept.retain(|v| v["rev"] != rev);
    kept.push(value);
    let skip = kept.len().saturating_sub(most);
    entry[list] = json!(kept[skip..]);
    all[scene_id] = entry;
}

#[derive(Clone)]
struct Page {
    times: Vec<f64>,
    labels: Vec<String>,
    edge: u32,
    columns: usize,
    bar: bool,
    about: String,
    ask: String,
}

pub(crate) async fn look_critique(look: PacketLook<'_>) -> Result<ToolResponse, AgentError> {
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
    let field = scene_field(&doc, &name);
    let kept = critique_of(&state, &scene.id);
    let made = realism::made(&scene, realism::named(input, &kept.packets));
    let most = realism::rounds(&made);
    if kept.rounds.len() >= most && !kept.rounds.iter().any(|r| r["rev"] == rev) {
        let open = critique_standing(&state, &doc, &scene, rev);
        let (said, next) = match &open {
            Some(lines) => (
                format!(
                    "Its open lines are a fix list: {}",
                    lines
                        .iter()
                        .take(3)
                        .map(line_text)
                        .collect::<Vec<_>>()
                        .join(" | ")
                ),
                format!(
                    "edit {{ops:[\"<the edit for: {}>\"]}}",
                    text_of(&lines[0], "change")
                ),
            ),
            None => (
                "Nothing it found is still open.".to_string(),
                FINAL_CALL.to_string(),
            ),
        };
        return Err(AgentError::InvalidInput(format!(
            "{name} had its critic rounds ({} a story); another is not asked for. {said} The final render does not wait on them; its receipt lists what is open. Next: {next}",
            plural(most, "round")
        )));
    }
    let duration = scene.duration;
    let from = input
        .get("from")
        .and_then(number)
        .unwrap_or(0.0)
        .clamp(0.0, duration);
    let to = input
        .get("to")
        .and_then(number)
        .unwrap_or(duration)
        .clamp(0.0, duration);
    if to <= from {
        return Err(AgentError::InvalidInput(format!(
            "from and to are seconds with from < to, inside the {} s video.",
            sec(duration)
        )));
    }
    let in_range = |t: f64| t >= from - 1e-6 && t <= to + 1e-6;
    let whole = from <= 1e-6 && to >= duration - 1e-6;
    let stretch = if whole {
        String::new()
    } else {
        format!("-{}-{}", sec(from), sec(to))
    };
    let folder = packet_dir(
        svc,
        project_id,
        &format!("critique-{}-r{rev}{stretch}", scene.id),
    );
    let next = format!(
        "notes {{action:\"critique\", rev:{rev}, lines:[\"<the critic's lines, as it wrote them>\"]{field}}}"
    );

    // page:n of a packet made at this rev: the saved page, not every page drawn again.
    if let Some(page) = input.get("page").and_then(Value::as_u64)
        && kept.packets.iter().any(|p| p["rev"] == rev)
        && folder.join("packet.txt").exists()
    {
        let mut sheets: Vec<String> = fs::read_dir(&folder)?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with("sheet-") && n.ends_with(".jpg"))
            .collect();
        sheets.sort();
        if !sheets.is_empty() {
            let number = (page as usize).clamp(1, sheets.len());
            let file = folder.join(&sheets[number - 1]);
            let mut answer = ToolResponse::ok(
                json!({ "rev": rev, "mode": "critique", "folder": folder, "page": number, "count": sheets.len(), "path": file }),
                format!(
                    "critique packet {name} rev {rev}: page {number} of {} (saved) in {}\nimage {}",
                    sheets.len(),
                    folder.display(),
                    file.display()
                ),
            );
            attach_pictures(&mut answer, input)?;
            return Ok(answer.with_next(next));
        }
    }

    let (direction, spine) = critique_direction(&state, &scene);
    let open_notes: Vec<&Value> = {
        let open: Vec<&Value> = state
            .notes
            .iter()
            .filter(|n| Note::read(n).is_none_or(|n| n.status != NoteStatus::Resolved))
            .collect();
        open[open.len().saturating_sub(12)..].to_vec()
    };
    let media = StageMedia::new(svc.media());
    let mut fonts = FontRegistry::with_bundled();
    media.register_fonts(&mut fonts, &doc);
    let facts = check_facts::gather(svc, project_id, &doc, &state, Some(&fonts));
    let report = svc.cached_data_check(project_id, rev, &doc, &scene, None, &facts)?;
    let mut listed: Vec<_> = report
        .findings
        .iter()
        .filter(|f| {
            !f.waived && (f.severity == Severity::Error || BRIEF_RULES.contains(&f.rule.as_str()))
        })
        .filter(|f| f.at.is_none_or(in_range))
        .collect();
    listed.sort_by(|a, b| {
        (a.severity != Severity::Error)
            .cmp(&(b.severity != Severity::Error))
            .then(a.at.unwrap_or(0.0).total_cmp(&b.at.unwrap_or(0.0)))
    });
    listed.truncate(12);
    let finding_times: Vec<(f64, String)> = listed
        .iter()
        .filter_map(|f| {
            f.at.map(|at| {
                (
                    at,
                    format!(
                        "{} {}",
                        if f.severity == Severity::Error {
                            "E"
                        } else {
                            "W"
                        },
                        f.rule
                    ),
                )
            })
        })
        .collect();
    // The motion trace of the stretch, as look motion gives it in the original (from the model).
    let view_options = CheckViewOptions {
        fonts: Some(&fonts),
        fps: None,
        reuse: true,
    };
    let pace = crate::check::drawn_pace_for(svc, &doc, &scene).await;
    let trace = create_check_view(&doc, &scene.id, &view_options)
        .map(|view| {
            motion_look_text(
                &view,
                &doc,
                &ref_name(&scene.id, &codes),
                from,
                to,
                &report.findings,
                &codes,
                pace.clone(),
            )
        })
        .map_err(|e| {
            AgentError::Internal(format!("the motion trace could not read the scene: {e}"))
        })?;
    let mut seams = cut_times(&scene, from, to);
    let near = |a: f64, b: f64| (a - b).abs() < 0.1;
    let inside = |cut: &f64| *cut > from && *cut < to;
    let inner: Vec<f64> = (pace.cuts.iter().copied())
        .filter(|cut| inside(cut) && !seams.iter().any(|seam| near(*seam, *cut)))
        .collect();
    seams.extend(inner);
    seams.sort_by(f64::total_cmp);
    let mut moments = critique_times(&finding_times, &spine, duration);
    moments.retain(|(t, _)| in_range(*t));
    moments.truncate(36);

    let last = (duration - 1.0 / 30.0).max(0.0);
    let mut pages: Vec<Page> = Vec::new();
    let bar = if whole {
        bar_cut(svc, &state).await?
    } else {
        None
    };
    let pairs = bar
        .as_ref()
        .map(|b| bar_pairs(duration, b.scene.duration, &spine, &b.spine));
    if let (Some(bar), Some(pairs)) = (&bar, &pairs) {
        let points: Vec<String> = pairs
            .iter()
            .map(|(at, _, why)| format!("{why} {at}s"))
            .collect();
        let theirs: Vec<String> = pairs.iter().map(|(_, at, _)| format!("{at}s")).collect();
        let label = |at: f64, why: &str| clip(&format!("{at}s {why}"), 44);
        pages.push(Page {
            times: pairs.iter().map(|p| p.0).collect(),
            labels: pairs.iter().map(|p| label(p.0, &p.2)).collect(),
            edge: VIEWER_TILE,
            columns: 3,
            bar: false,
            about: format!("THIS CUT at the story points: {}", points.join(", ")),
            ask: "Compare it with the next page, frame by frame.".to_string(),
        });
        pages.push(Page {
            times: pairs.iter().map(|p| p.1).collect(),
            labels: pairs.iter().map(|p| label(p.1, &p.2)).collect(),
            edge: VIEWER_TILE, columns: 3, bar: true,
            about: format!("THE BAR ({} rev {}, {} s) at the same points: {}", bar.name, bar.verdict["rev"], sec(bar.scene.duration), theirs.join(", ")),
            ask: "Which cut is better at each point, and why, specifically (captions, cut timing, devices, title and end card)?".to_string(),
        });
    }
    for (index, chunk) in seams.chunks(CRITIQUE_SEAMS).enumerate() {
        let mut times = Vec::new();
        let mut labels = Vec::new();
        for (n, time) in chunk.iter().enumerate() {
            for offset in SEAM_OFFSETS {
                times.push(sec((time + offset).clamp(0.0, last)));
                labels.push(format!(
                    "cut {} {offset:+.1}s",
                    index * CRITIQUE_SEAMS + n + 1
                ));
            }
        }
        let named: Vec<String> = chunk
            .iter()
            .enumerate()
            .map(|(n, t)| format!("{} @{t}s", index * CRITIQUE_SEAMS + n + 1))
            .collect();
        pages.push(Page {
            times, labels, edge: SEAM_TILE, columns: SEAM_OFFSETS.len(), bar: false,
            about: format!("seams, a row a cut, frames at -0.2 -0.1 0 0.1 0.2 s across it: cut {}", named.join(", ")),
            ask: "After each cut, does the eye know where to look? Does the brightness hold across it (no accidental flash or dip; a planned flash on a hit is fine)? Does anything pop, jump or vanish?".to_string(),
        });
    }
    for chunk in moments.chunks(CRITIQUE_FRAMES) {
        let beats: Vec<String> = spine
            .iter()
            .filter(|b| {
                chunk.iter().any(|(t, _)| {
                    *t >= b["from"].as_f64().unwrap_or(0.0) - 0.3
                        && *t <= b["to"].as_f64().unwrap_or(0.0) + 0.3
                })
            })
            .map(|b| {
                format!(
                    "{}: {}",
                    text_of(b, "role"),
                    b["purpose"].as_str().unwrap_or("?")
                )
            })
            .collect();
        let purpose = if beats.is_empty() {
            String::new()
        } else {
            format!(" ({})", beats.join("; "))
        };
        pages.push(Page {
            times: chunk.iter().map(|(t, _)| *t).collect(),
            labels: chunk.iter().map(|(t, why)| clip(&format!("{t}s {why}"), 44)).collect(),
            edge: VIEWER_TILE, columns: 3, bar: false,
            about: format!("frames: {}", chunk.iter().map(|(t, why)| format!("{t}s ({why})")).collect::<Vec<_>>().join(", ")),
            ask: format!("Does any element hang at the frame edge? Can every text be read? Does each beat do its purpose{purpose}?"),
        });
    }
    if pages
        .iter()
        .all(|p| p.bar || p.about.starts_with("THIS CUT"))
    {
        let times: Vec<f64> = (0..CRITIQUE_FRAMES)
            .map(|i| {
                sec((from + (to - from) * (i as f64 + 0.5) / CRITIQUE_FRAMES as f64).min(last))
            })
            .collect();
        pages.push(Page {
            labels: times.iter().map(|t| format!("{t}s")).collect(),
            times,
            edge: VIEWER_TILE,
            columns: 3,
            bar: false,
            about: "frames spread over the stretch".to_string(),
            ask: "Does the eye know where to look? Can every text be read?".to_string(),
        });
    }

    let sheet = |n: usize| format!("sheet-{n:02}.jpg");
    let mut packet = vec![format!(
        "Video {name}, {} s, {}x{}; this packet covers {}-{}s at rev {rev} (critic round {} of {most}).",
        sec(duration),
        scene.width,
        scene.height,
        sec(from),
        sec(to),
        (kept.rounds.len() + 1).min(most)
    )];
    packet.extend(direction);
    packet.extend(anchor_lines(&state));
    packet.push(
        if open_notes.is_empty() {
            "The person's open notes: none"
        } else {
            "The person's open notes:"
        }
        .to_string(),
    );
    for note in &open_notes {
        let time = note["time"]
            .as_f64()
            .map(|t| format!("@{t}s "))
            .unwrap_or_default();
        packet.push(format!(
            "  {time}\"{}\"",
            clip(note["text"].as_str().unwrap_or(""), 200)
        ));
    }
    packet.push(
        if listed.is_empty() {
            "Gates and findings about the brief: none open"
        } else {
            "Gates and findings about the brief (kino's checks):"
        }
        .to_string(),
    );
    for f in &listed {
        let target = f
            .item_id
            .as_deref()
            .or(f.layer_id.as_deref())
            .map(|id| code_of(id, &codes).unwrap_or(id).to_string())
            .unwrap_or_default();
        packet.push(format!(
            "  {} {} {} {target}: {}",
            f.at.map_or_else(|| "whole".to_string(), |at| format!("t={}", sec(at))),
            if f.severity == Severity::Error {
                "GATE"
            } else {
                "brief"
            },
            f.rule,
            clip(&f.message, 160)
        ));
    }
    packet.push("Pages (read in order; answer each page's questions):".to_string());
    for (index, page) in pages.iter().enumerate() {
        packet.push(format!(
            "  page {} = {}: {}\n    {}",
            index + 1,
            sheet(index + 1),
            page.about,
            page.ask
        ));
    }
    packet.push("Motion trace (from the model, 0.5 s a line):".to_string());
    packet.push(trace);
    let packet = packet.join("\n");

    let bar_doc = bar.map(|b| (b.doc, b.scene));
    let renders = pages.clone();
    let pngs = {
        let doc = Arc::clone(&doc);
        let scene = scene.clone();
        tokio::task::spawn_blocking(move || {
            let mut out = Vec::with_capacity(renders.len());
            for page in renders {
                let (doc, scene) = match (&bar_doc, page.bar) {
                    (Some((d, s)), true) => (d, s),
                    _ => (&*doc, &scene),
                };
                let mut sheets = sheets_of(
                    &media,
                    doc,
                    scene,
                    &page.times,
                    &page.labels,
                    page.edge,
                    page.times.len().max(1),
                    page.columns,
                )?;
                out.push(sheets.remove(0));
            }
            Ok::<_, AgentError>(out)
        })
        .await
        .map_err(|e| AgentError::Internal(format!("critique packet worker failed: {e}")))??
    };
    let (sheets, packet_file) = write_packet(&folder, &pngs, &packet, "packet.txt")?;
    let first = pages
        .iter()
        .position(|p| !p.bar && !p.about.starts_with("THIS CUT"))
        .unwrap_or(0)
        + 1;
    let shown_page = input
        .get("page")
        .and_then(Value::as_u64)
        .map_or(first, |p| p as usize)
        .clamp(1, sheets.len());
    let shown_file = sheets[shown_page - 1].clone();
    let critic = format!(
        "{}{}",
        if pairs.is_some() {
            format!("{}\n", bar_protocol())
        } else {
            String::new()
        },
        critique_protocol()
    );
    let prompt = format!(
        "Read {}, then {}/sheet-01.jpg to {} in order.\n{critic}",
        packet_file.display(),
        folder.display(),
        sheet(sheets.len())
    );
    let shown: Vec<&str> = packet.lines().collect();
    let others = if sheets.len() > 1 {
        ", look {mode:\"critique\", page} for others"
    } else {
        ""
    };
    let mut realism_prompt = Value::Null;
    let mut lines = vec![
        format!(
            "critique packet {name} rev {rev}: {} ({}, {}) and packet.txt in {}; page {shown_page} shown{others}",
            plural(pages.len(), "page"),
            plural(seams.len(), "seam"),
            plural(moments.len(), "moment"),
            folder.display()
        ),
        "Start one fresh subagent that never saw this chat; give it only this prompt:".to_string(),
        "---".to_string(),
        prompt.clone(),
        "---".to_string(),
        format!(
            "Then record its lines as they came: notes {{action:\"critique\", rev:{rev}, lines:[\"P0 t=...\"]}}. Its P0s are a fix list, and the final render does not wait on them."
        ),
    ];
    if let Some(second) = realism::packet(
        svc,
        &doc,
        &scene,
        made.clone(),
        (from, to),
        &folder.join("shot"),
    )
    .await?
    {
        lines.push("Something made stands in this footage: start a second fresh subagent with only this prompt. Do not tell it what was added, or that anything was:".to_string());
        lines.extend(["---".to_string(), second.clone(), "---".to_string()]);
        lines.push(
            "Put both critics' lines into the one notes call, the FILMED or ADDED line too."
                .to_string(),
        );
        realism_prompt = json!(second);
    }
    lines.push("packet.txt:".to_string());
    lines.extend(shown.iter().take(40).map(ToString::to_string));
    if shown.len() > 40 {
        lines.push(format!("... {} more lines in packet.txt", shown.len() - 40));
    }
    lines.push(format!("image {}", shown_file.display()));
    let mut made_packet = json!({ "rev": rev, "at": now_ms() });
    if pairs.is_some() {
        made_packet["bar"] = json!(true);
    }
    if !made.is_empty() {
        made_packet["made"] = json!(made);
    }
    svc.agent_state()
        .update(project_id, |draft| {
            keep_in(draft, &scene.id, "packets", rev, made_packet, 4);
        })
        .await?;
    let mut answer = ToolResponse::ok(
        json!({ "rev": rev, "mode": "critique", "folder": folder, "packet": packet_file, "sheets": sheets,
            "page": shown_page, "seams": seams.len(), "moments": moments.len(), "prompt": prompt, "realismPrompt": realism_prompt, "path": shown_file }),
        lines.join("\n"),
    );
    attach_pictures(&mut answer, input)?;
    Ok(answer.with_next(next))
}

// ---- notes critique --------------------------------------------------------------------------

/// notes {action:"critique", rev, lines, report?, matches?, bugs?}: a fresh critic's lines.
pub(crate) async fn notes_critique(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let doc = Arc::clone(&entry.document);
    let state = svc.agent_state().read(project_id).await?;
    let codes = assign_codes(&state.codes, &doc, &Default::default());
    let scene = call_scene(&doc, &codes, input, worked_on_scene(&doc, &state))?.clone();
    let name = scene_name(&scene, &codes);
    let again = format!(
        "Next: look {{mode:\"critique\"{}}}",
        scene_field(&doc, &name)
    );
    let kept = critique_of(&state, &scene.id);
    let rev = input.get("rev").and_then(number).map_or(0, |r| r as u64);
    let Some(packet) = kept.packets.iter().find(|p| p["rev"] == rev) else {
        let given = input.get("rev").map_or("?".to_string(), Value::to_string);
        return Err(AgentError::InvalidInput(format!(
            "There is no critique packet of {name} at rev {given}: rev is the revision look {{mode:\"critique\"}} made the packet of. {again}"
        )));
    };
    if let Some(last) = kept.last.as_ref().or(kept.rounds.last())
        && last["rev"].as_u64().unwrap_or(0) >= rev
        && last["lines"]
            .as_array()
            .is_some_and(|l| l.iter().any(blocks_render))
    {
        return Err(AgentError::InvalidInput(format!(
            "rev {}'s critic found P0 lines: fix them, then a new packet (look {{mode:\"critique\"}}) for a fresh critic to re-read. {again}",
            last["rev"]
        )));
    }
    let rounds: Vec<&Value> = kept.rounds.iter().filter(|r| r["rev"] != rev).collect();
    let made = realism::made(&scene, realism::named(input, &kept.packets));
    let most = realism::rounds(&made);
    if rounds.len() >= most {
        return Err(AgentError::InvalidInput(format!(
            "{name} already had its critic rounds: its lines are a fix list, and the final render does not wait on them. Next: {FINAL_CALL}"
        )));
    }
    let style = style_of(&state);
    let moves: Vec<String> = style["moves"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["tag"].as_str().map(str::to_string))
        .collect();
    let signatures = signature_ranges(&style);
    let (given, said) = realism::verdict(input.get("lines").unwrap_or(&Value::Null));
    let mut parsed = parse_critique(&given, scene.duration, &moves, &signatures)?;
    // Each line keeps the shots on screen at its time in the packet's cut (staleReason).
    let packet_doc = if rev == entry.revision {
        Some((*doc).clone())
    } else {
        svc.store()
            .get_project_revision(project_id, rev)
            .await
            .ok()
            .flatten()
    };
    if let Some(packet_scene) = packet_doc
        .as_ref()
        .and_then(|d| d.scenes.iter().find(|s| s.id == scene.id))
    {
        for line in parsed.iter_mut() {
            if ["P0", "P1", "P2"].contains(&line["level"].as_str().unwrap_or(""))
                && line["generic"] != true
                && line["bar"] != true
            {
                line["shots"] = json!(shots_at(packet_scene, line["at"].as_f64().unwrap_or(0.0)));
            }
        }
    }
    if packet["bar"] == true
        && let Some(bar) = bar_of(&state)
        && !parsed
            .iter()
            .any(|l| l["level"] == "BAR" || l["bar"] == true)
    {
        return Err(AgentError::InvalidInput(format!(
            "This project has a bar (rev {}): the critic's first line compares with it, \"BAR better|worse · <why, specifically>\". Ask the critic for that line. {again}",
            bar["rev"]
        )));
    }
    if !parsed.iter().any(blocks_render) && rev != entry.revision {
        return Err(AgentError::InvalidInput(format!(
            "The video changed since the rev {rev} packet (it is rev {} now): a round with no P0 says nothing about it. Make a new packet for a fresh critic. {again}",
            entry.revision
        )));
    }
    let spine = critique_spine(&state);
    let mut round = json!({ "rev": rev, "lines": parsed, "at": now_ms(), "direction": direction_key(&spine), "spine": spine });
    if let Some((filmed, why)) = &said {
        round["filmed"] = json!({ "yes": filmed, "why": why });
    }
    let count = |level: &str| parsed.iter().filter(|l| l["level"] == level).count();
    let p0: Vec<&Value> = parsed.iter().filter(|l| blocks_render(l)).collect();
    let viewer = match input.get("report").filter(|r| r.is_string()) {
        Some(_) => Some(viewer_report(
            &state,
            &scene,
            &name,
            input,
            if p0.is_empty() { "viewer" } else { "critique" },
        )?),
        None => None,
    };
    let go_ahead = if viewer.as_ref().is_some_and(|v| !v.bugs.is_empty()) {
        ""
    } else {
        "A final render may go ahead."
    };
    let asks: Vec<&Value> = parsed.iter().filter(|l| l["ask"] == true).collect();
    let number = rounds.len() + 1;
    let ups = if count("UP") > 0 {
        format!(" · UP {}", count("UP"))
    } else {
        String::new()
    };
    let head = format!(
        "critique round {number} of {most} saved for {name} rev {rev}: P0 {} · P1 {} · P2 {}{ups}",
        count("P0"),
        count("P1"),
        count("P2")
    );
    let after = if number >= most {
        "That was the last critic round. Make the changes you agree with (P1 too when cheap), keeping what each says stays; then render final: it does not wait on these lines, and its receipt lists the ones still open."
    } else {
        "Make each P0's exact change (P1 too when cheap), keeping what it says stays; then look {mode:\"critique\"} for a fresh critic to re-read."
    };
    let listed: Vec<String> = p0
        .iter()
        .copied()
        .chain(
            parsed
                .iter()
                .filter(|l| l["level"] == "P1" && l["ask"] != true)
                .take(5),
        )
        .map(|l| format!("  {}", line_text(l)))
        .collect();
    let asked = if asks.is_empty() {
        String::new()
    } else {
        format!(
            "\n{} {} cut or flatten a designed moment (a transition, flash, freeze, typed text, set piece, signature, reveal or payoff): not yours to change; ask the person, notes {{action:\"checkpoint\", id:\"critique\"}}:\n{}",
            asks.len(),
            if asks.len() == 1 {
                "line would"
            } else {
                "lines would"
            },
            asks.iter()
                .map(|l| format!("  {}", line_text(l)))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    let up_lines: Vec<&Value> = parsed
        .iter()
        .filter(|l| l["level"] == "UP" && l["ask"] != true)
        .collect();
    let own = parsed.iter().find(|l| l["level"] == "OWN");
    let own_text = match own {
        Some(own) => format!("\nOnly this product: {} (make it land harder, never cut it).", line_text(own)),
        None if parsed.iter().any(|l| l["generic"] == true) => String::new(),
        None => "\nThe critic did not say which moment only this product could have: ask it for an OWN or GENERIC line next round.".to_string(),
    };
    let raise = if up_lines.is_empty() {
        format!(
            "\nNo UP lines: the critic skipped the elevation pass{}.",
            if number < most {
                "; ask it for UP lines next round"
            } else {
                ""
            }
        )
    } else {
        format!(
            "\nTo raise it (suggestions, not gates; act on the best one):\n{}",
            up_lines
                .iter()
                .take(6)
                .map(|l| format!("  {}", line_text(l)))
                .collect::<Vec<_>>()
                .join("\n")
        )
    } + &own_text;
    let idea = clip(
        state
            .brief
            .as_ref()
            .and_then(|b| b["fields"]["idea"]["text"].as_str())
            .unwrap_or("")
            .replace(['"', '\n'], " ")
            .trim(),
        80,
    );
    let against = if idea.is_empty() {
        String::new()
    } else {
        format!(" against the idea \"{idea}\"")
    };
    let body = if p0.is_empty() {
        let worth = if listed.is_empty() {
            String::new()
        } else {
            format!("Worth fixing:\n{}\n", listed.join("\n"))
        };
        format!(
            "{head}; {}. {worth}{go_ahead}",
            if asks.is_empty() {
                "no P0"
            } else {
                "no P0 to fix"
            }
        )
    } else {
        format!(
            "{head}; fix list{against}, worst first:\n{}\n{after}",
            listed.join("\n")
        )
    };
    let real = if made.is_empty() && said.is_none() {
        String::new()
    } else {
        let left = most.saturating_sub(number);
        realism::compared(rounds.last().copied(), p0.len(), said.as_ref(), left)
    };
    let text = format!(
        "{body}{real}{raise}{asked}{}",
        viewer
            .as_ref()
            .map(|v| format!("\n{}", v.text))
            .unwrap_or_default()
    );
    let next = if !asks.is_empty() {
        "notes {action:\"checkpoint\", id:\"critique\"}".to_string()
    } else if p0.is_empty() {
        if viewer.as_ref().is_some_and(|v| !v.bugs.is_empty()) {
            "status {}".to_string()
        } else {
            FINAL_CALL.to_string()
        }
    } else {
        format!(
            "edit {{ops:[\"<the edit for: {}>\"]}}",
            text_of(p0[0], "change")
        )
    };
    let mut data = json!({ "rev": rev, "round": number, "lines": parsed });
    let viewer_entry = viewer.map(|v| {
        data["viewer"] = v.data;
        v.entry
    });
    svc.agent_state()
        .update(project_id, |draft| {
            keep_in(draft, &scene.id, "rounds", rev, round, usize::MAX);
            if let Some(viewer) = viewer_entry {
                keep_viewer(draft, viewer);
            }
        })
        .await?;
    Ok(ToolResponse::ok(data, text).with_next(next))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn critic_lines_parse_into_a_fix_list_and_questions() {
        let lines = json!([
            "OWN t=1 · the real reply box",
            "P0 t=2 · title · the eye has nowhere to land → start the title 0.2 s after the cut · the cut time",
            "P1 t=3 · the rewind · it feels long → shorten the rewind to 0.4 s · the rewind",
            "P2 t=4 · logo · drop shadow too soft · make the drop shadow darker · the logo",
            "UP t=4 · add a slow push into the reply · serves the payoff",
        ]);
        let parsed = parse_critique(&lines, 5.0, &[], &[]).expect("parse");
        assert_eq!(parsed.len(), 5);
        assert!(blocks_render(&parsed[1]));
        assert_eq!(
            parsed[2]["ask"], true,
            "shortening a designed rewind is the person's call"
        );
        assert_eq!(parsed[3]["change"], "make the drop shadow darker");
        assert!(parsed[3]["ask"].is_null());
        assert_eq!(
            line_text(&parsed[4]),
            "UP t=4 · add a slow push into the reply · serves the payoff"
        );
        assert!(parse_critique(&json!(["P0 t=9 · a · b → c · d"]), 5.0, &[], &[]).is_err());
        assert!(parse_critique(&json!(["P1 t=1 · a · 7/10 → c · d"]), 5.0, &[], &[]).is_err());
        assert!(
            parse_critique(&json!(["none"]), 5.0, &[], &[])
                .expect("none")
                .is_empty()
        );
    }

    #[test]
    fn a_final_render_names_the_open_viewer_and_critic_passes() {
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 20.0;
        let mut shot = kino_schema::create_layer_with_id(LayerType::Video, "shot");
        shot.name = "Shot".to_string();
        shot.src = "media/shot.mp4".to_string();
        doc.scenes[0].layers.push(shot);
        let scene = doc.scenes[0].clone();
        let mut state = AgentState::default();
        let codes = assign_codes(&state.codes, &doc, &Default::default());
        let name = crate::refs::ref_name(&scene.id, &codes);
        // A short scene is offered the critic by itself once something burns in its footage.
        let mut short = doc.clone();
        short.scenes[0].duration = 4.0;
        (
            short.scenes[0].layers[0].width,
            short.scenes[0].layers[0].height,
        ) = (scene.width, scene.height);
        assert!(!critique_offered(&state, &short, &short.scenes[0], 4));
        let mut fire = kino_schema::create_layer_with_id(LayerType::Rectangle, "fire");
        let burns = json!({ "kind": "effect", "id": "f", "name": "Fire", "effect": "fire", "start": 0.0,
                            "duration": 4.0, "easing": "linear", "to": {} });
        fire.animations
            .push(serde_json::from_value(burns).expect("fire"));
        short.scenes[0].layers.push(fire);
        assert!(critique_offered(&state, &short, &short.scenes[0], 4));
        let viewer =
            crate::viewer::viewer_open(&state, &doc, &scene, 4, &codes, Vec::new, || false)
                .expect("viewer");
        assert!(
            viewer.starts_with(&format!(
                "{name}: no viewer report yet. A final render needs"
            )),
            "{viewer}"
        );
        // The latest round's P0 about a picture still there is open; one about a deleted picture
        // is dropped on the receipt.
        let line = |at: f64, id: &str, shot: &str| {
            json!({ "level": "P0", "at": at, "where": "title", "problem": "lost", "change": "hold it",
                    "keep": "the cut", "shots": [{ "id": id, "name": shot }] })
        };
        let sid = scene.id.clone();
        state.extra.insert(
            "critique".to_string(),
            json!({ sid: { "rounds": [{ "rev": 3, "lines": [line(2.0, "shot", "Shot"), line(3.0, "gone", "Scarf")] }] } }),
        );
        assert_eq!(
            critique_open(&state, &doc, &scene, 4, &codes),
            Some((
                "critique",
                format!(
                    "{name}: rev 3's critic found 1 P0 line: P0 t=2 · title · lost → hold it · the cut"
                )
            ))
        );
        assert_eq!(
            stale_critic_notes(&state, &scene),
            vec!["critic P0 t=3 from rev 3 dropped (Scarf is deleted)".to_string()]
        );
        // With the bar set, a round that never compared with it asks for a BAR line.
        state.extra.get_mut("critique").expect("critique")[&scene.id]["rounds"][0]["lines"] =
            json!([]);
        state.extra.insert(
            "verdicts".to_string(),
            json!([{ "of": "other", "rev": 7, "best": true }]),
        );
        let (kind, words) = critique_open(&state, &doc, &scene, 4, &codes).expect("bar");
        assert_eq!(kind, "bar");
        assert!(words.contains("rev 3's critic did not compare it with the bar (rev 7 of other)"));
    }
}
