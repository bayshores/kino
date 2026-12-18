//! The `inspect` target forms beyond plain names (`backend/agent/service-check.mjs` inspect,
//! `inspect.mjs`, `cue-list.mjs`): the target aliases and the bracket-aware comma split,
//! `speech:<layer>[file,from=N]` transcripts, filtered `cues[kind=..,from=..,to=..]`, selectors
//! (`text[fontSize>40]`, `*[name~=title]`, `animation[kind=in]`, `s2 rectangle`) and globs
//! (`msg-*`, `msg-2.*`).

use std::collections::HashSet;

use kino_anim::animation_tree_entries;
use kino_audio_plan::speech::SpeechTextOptions;
use kino_blocks::footage_plan::js_num;
use kino_schema::{Animation, CueBand, CueKind, Document, Layer, Scene};
use serde_json::Value;

use crate::AgentService;
use crate::refs::{RefKind, RefResolver, closest};
use crate::types::AgentError;

/// At most this many matches are described in one answer (`MAX_INSPECT`).
pub(crate) const MAX_INSPECT: usize = 10;
/// Leftover matches named by name, at most (`MAX_NAMED`).
const MAX_NAMED: usize = 200;
/// Past MAX_INSPECT, layers the agent named are described while the answer is under this many
/// characters (`INSPECT_CHARS`); the leftover names go into one call when there are at most
/// MAX_REPEAT of them.
pub(crate) const INSPECT_CHARS: usize = 12_000;
const MAX_REPEAT: usize = 20;
/// One transcript's share of an answer, all transcripts' share, and the least worth starting
/// another one with (`service-help.mjs` SPEECH_BUDGET_ONE, SPEECH_BUDGET, SPEECH_BUDGET_MIN).
const SPEECH_BUDGET_ONE: usize = 10_000;
const SPEECH_BUDGET: usize = 15_000;
const SPEECH_BUDGET_MIN: usize = 2_000;
/// Characters of cue names and times one answer lists (`CUE_TEXT_BUDGET`).
const CUE_TEXT_BUDGET: usize = 10_000;
/// `engine/qualityFields.js` CUE_KINDS, in listing order.
const CUE_KINDS: [&str; 6] = ["marker", "beat", "onset", "accent", "word", "line"];
const LAYER_TYPES: [&str; 11] = [
    "rectangle",
    "ellipse",
    "star",
    "path",
    "text",
    "image",
    "video",
    "audio",
    "group",
    "component",
    "script",
];

/// The refusal for no targets (the original's words).
pub(crate) const NO_TARGETS: &str = "targets lists 1 to 10 names, codes or selectors, such as [\"hero-title\", \"text[fontSize>40]\"].";

/// Splits "a,b" at commas outside `[...]`: "cues[kind=beat,from=60],title" is two targets.
fn split_outside_brackets(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for c in text.chars() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(c);
    }
    parts.push(current);
    parts
        .into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

fn list_of(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items
            .iter()
            .map(|v| match v {
                Value::String(s) => s.trim().to_string(),
                other => other.to_string(),
            })
            .filter(|s| !s.is_empty())
            .collect(),
        Value::String(s) => split_outside_brackets(s),
        Value::Null => Vec::new(),
        other => vec![other.to_string()],
    }
}

/// The targets an inspect call names: `targets`, `target`, `layers` (or a `layer` list), plus
/// `speech:"vo"` (or a list) as `speech:vo`. `None` when the call names none of them (another
/// form of inspect); an empty list is refused by the caller.
pub(crate) fn given_targets(input: &Value) -> Option<Vec<String>> {
    let present = |key: &str| input.get(key).filter(|v| !v.is_null());
    let named = present("targets")
        .or_else(|| present("target"))
        .or_else(|| present("layers"))
        .or_else(|| present("layer").filter(|v| v.is_array()));
    let speech: Vec<String> = present("speech")
        .map(|v| match v {
            Value::Array(items) => items.clone(),
            other => vec![other.clone()],
        })
        .unwrap_or_default()
        .iter()
        .map(|v| {
            let name = v.as_str().map_or_else(|| v.to_string(), str::to_string);
            format!("speech:{}", name.strip_prefix("speech:").unwrap_or(&name))
        })
        .collect();
    if named.is_none() && speech.is_empty() {
        return None;
    }
    let mut targets = named.map(list_of).unwrap_or_default();
    targets.extend(speech);
    Some(targets)
}

// ---------------------------------------------------------------------------------------------
// speech:<layer>[file,from=N]

/// A speech target: the layer, whether it reads the whole file, and the first second shown
/// (`SPEECH_TARGET`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SpeechTarget {
    pub layer: String,
    pub file: bool,
    pub from: Option<f64>,
}

/// The bracket of a speech target: `(file)?,?(from=\d+(\.\d+)?)?`.
fn speech_bracket(inside: &str) -> Option<(bool, Option<f64>)> {
    let (file, rest) = match inside.strip_prefix("file") {
        Some(rest) => (true, rest),
        None => (false, inside),
    };
    let rest = rest.strip_prefix(',').unwrap_or(rest);
    if rest.is_empty() {
        return Some((file, None));
    }
    let number = rest.strip_prefix("from=")?;
    let (whole, frac) = match number.split_once('.') {
        Some((whole, frac)) => (whole, Some(frac)),
        None => (number, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || frac.is_some_and(|f| !digits(f)) {
        return None;
    }
    Some((file, number.parse().ok()))
}

pub(crate) fn speech_target(target: &str) -> Option<SpeechTarget> {
    let rest = target.trim().strip_prefix("speech:")?;
    if let Some(open) = rest.rfind('[')
        && rest.ends_with(']')
        && open > 0
        && let Some((file, from)) = speech_bracket(&rest[open + 1..rest.len() - 1])
    {
        return Some(SpeechTarget {
            layer: rest[..open].to_string(),
            file,
            from,
        });
    }
    (!rest.is_empty()).then(|| SpeechTarget {
        layer: rest.to_string(),
        file: false,
        from: None,
    })
}

/// One transcript as text (`speechList`): the words the voice says, with transcript indices,
/// scene times and the slips. Returns the text and the word count.
async fn speech_list(
    svc: &AgentService,
    doc: &Document,
    resolver: &RefResolver,
    brief: Option<&Value>,
    target: &SpeechTarget,
    budget: usize,
) -> Result<(String, usize), AgentError> {
    let layer_id = resolver
        .resolve(&target.layer, RefKind::Layer)
        .map_err(|e| AgentError::NotFound(e.message))?;
    let (scene, layer) = doc
        .scenes
        .iter()
        .find_map(|s| s.layers.iter().find(|l| l.id == layer_id).map(|l| (s, l)))
        .ok_or_else(|| AgentError::NotFound(format!("Layer \"{}\" not found.", target.layer)))?;
    let plan_error = |e: kino_audio_plan::AudioPlanError| {
        let text = match e {
            kino_audio_plan::AudioPlanError::Plan(text) => text,
            other => other.to_string(),
        };
        AgentError::InvalidInput(text.strip_prefix("speech: ").unwrap_or(&text).to_string())
    };
    let pieces =
        kino_audio_plan::check_speech_layer(scene, Some(layer), "speech").map_err(plan_error)?;
    let first = pieces[0];
    let file = crate::audio_measure::library_file_or_refuse(svc, first)
        .map_err(AgentError::InvalidInput)?;
    let started = std::time::Instant::now();
    let (transcript, how) = match crate::transcripts::saved(&file, doc, brief, &first.src, false) {
        Some(kept) => (kept, "saved transcript".to_string()),
        None => {
            let heard = Box::pin(crate::transcripts::get(&file, doc, brief, &first.src))
                .await
                .map_err(AgentError::InvalidInput)?;
            let seconds = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
            (heard, format!("transcribed in {} s", js_num(seconds)))
        }
    };
    // A cut voice reads the transcript its cuts were made on; say so when the brief names others.
    let wanted = crate::transcripts::project_names(brief);
    let heard_names = transcript.names.clone().unwrap_or_default();
    let pinned = (!kino_audio_plan::common::cut_words_extra(first).is_empty()
        && wanted != heard_names)
        .then_some(wanted);
    // The first piece lists the whole voice; another piece of a cut voice lists only its own words.
    let words = if target.file {
        kino_audio_plan::file_words(&transcript, Some(first.id.clone()))
    } else {
        kino_audio_plan::speech_words(scene, &pieces, &transcript)
            .into_iter()
            .filter(|w| layer.id == first.id || w.piece_id.as_deref() == Some(layer.id.as_str()))
            .collect()
    };
    let piece_names: Vec<String> = pieces.iter().map(|p| p.name.clone()).collect();
    let cut = kino_audio_plan::cut_speech_indices(&pieces, &transcript);
    let text = kino_audio_plan::speech_text(&SpeechTextOptions {
        layer_name: &layer.name,
        words: &words,
        transcript: &transcript,
        from: target.from,
        budget,
        how: &how,
        voice: &first.name,
        pieces: &piece_names,
        cut: &cut,
        pinned: pinned.as_deref(),
        file: target.file,
    });
    Ok((text, words.len()))
}

/// Several transcripts in turn, sharing one budget so the answer stays small; the ones that do
/// not fit are named for the next call. Returns the texts, the word count and the targets left.
pub(crate) async fn speech_lists(
    svc: &AgentService,
    doc: &Document,
    resolver: &RefResolver,
    brief: Option<&Value>,
    targets: &[String],
) -> Result<(Vec<String>, usize, Vec<String>), AgentError> {
    let mut texts = Vec::new();
    let mut left = Vec::new();
    let mut budget = SPEECH_BUDGET;
    let mut words = 0;
    for raw in targets {
        let Some(target) = speech_target(raw) else {
            continue;
        };
        if budget < SPEECH_BUDGET_MIN {
            left.push(raw.clone());
            continue;
        }
        let (text, count) = speech_list(
            svc,
            doc,
            resolver,
            brief,
            &target,
            budget.min(SPEECH_BUDGET_ONE),
        )
        .await?;
        budget = budget.saturating_sub(text.chars().count());
        words += count;
        texts.push(text);
    }
    if !left.is_empty() {
        texts.push(format!(
            "not shown, to keep this answer short: inspect {{targets:{}}}",
            Value::from(left.clone())
        ));
    }
    Ok((texts, words, left))
}

// ---------------------------------------------------------------------------------------------
// cues[kind=beat,from=60,to=90]

/// True for "cues", "cues[kind=beat]", "cues[from=60,to=90]" (`isCueTarget`).
pub(crate) fn is_cue_target(target: &str) -> bool {
    cue_inside(target).is_some()
}

fn cue_inside(target: &str) -> Option<&str> {
    let rest = target.trim().strip_prefix("cues")?;
    if rest.is_empty() {
        return Some("");
    }
    let inside = rest.strip_prefix('[')?.strip_suffix(']')?;
    (!inside.contains(']')).then_some(inside)
}

struct CueWanted {
    kinds: Vec<&'static str>,
    from: f64,
    to: f64,
}

fn parse_cue_target(target: &str) -> Result<CueWanted, String> {
    let text = target.trim();
    let inside = cue_inside(text).unwrap_or("");
    let mut kind: Option<&'static str> = None;
    let mut from = 0.0;
    let mut to = f64::INFINITY;
    for part in inside.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let pieces: Vec<&str> = part.split('=').map(str::trim).collect();
        let key = pieces[0];
        let value = pieces.get(1).copied().unwrap_or("");
        if pieces.len() > 2 || !["kind", "from", "to"].contains(&key) {
            return Err(format!(
                "{text}: write cues[kind=beat], cues[from=60,to=90] or both, as cues[kind=beat,from=60]."
            ));
        }
        if key == "kind" {
            let Some(known) = CUE_KINDS.iter().find(|k| **k == value) else {
                return Err(format!(
                    "cues[kind={value}]: kind is one of {}.",
                    CUE_KINDS.join(", ")
                ));
            };
            kind = Some(known);
        } else {
            let seconds = value
                .parse::<f64>()
                .ok()
                .filter(|s| s.is_finite() && *s >= 0.0);
            let Some(seconds) = seconds.filter(|_| !value.is_empty()) else {
                return Err(format!("{text}: {key} is a time in seconds, 0 or more."));
            };
            if key == "from" {
                from = seconds;
            } else {
                to = seconds;
            }
        }
    }
    if to < from {
        return Err(format!("{text}: to must not be before from."));
    }
    Ok(CueWanted {
        kinds: kind.map_or_else(|| CUE_KINDS.to_vec(), |k| vec![k]),
        from,
        to,
    })
}

fn cue_kind_name(kind: CueKind) -> &'static str {
    match kind {
        CueKind::Marker => "marker",
        CueKind::Beat => "beat",
        CueKind::Onset => "onset",
        CueKind::Accent => "accent",
        CueKind::Word => "word",
        CueKind::Line => "line",
    }
}

fn band_name(band: CueBand) -> &'static str {
    match band {
        CueBand::Low => "low",
        CueBand::Mid => "mid",
        CueBand::High => "high",
    }
}

/// The target that asks for the cues after `next` seconds, keeping a single target's kind and end.
fn next_cue_target(wanted: &[CueWanted], next: f64) -> String {
    let [only] = wanted else {
        return format!("cues[from={}]", js_num(next));
    };
    let mut parts = Vec::new();
    if only.kinds.len() == 1 {
        parts.push(format!("kind={}", only.kinds[0]));
    }
    parts.push(format!("from={}", js_num(next)));
    if only.to.is_finite() {
        parts.push(format!("to={}", js_num(only.to)));
    }
    format!("cues[{}]", parts.join(","))
}

/// The cue list for the cue targets (`cueListText`): text, how many matched and how many are
/// shown. Refuses an unknown kind or key, or a bad time window, in the original's words.
pub(crate) fn cue_list_text(
    doc: &Document,
    targets: &[&String],
) -> Result<(String, usize, usize), String> {
    let wanted = targets
        .iter()
        .map(|t| parse_cue_target(t))
        .collect::<Result<Vec<_>, _>>()?;
    let kinds: HashSet<&str> = wanted
        .iter()
        .flat_map(|w| w.kinds.iter().copied())
        .collect();
    let windowed = wanted.iter().any(|w| w.from > 0.0 || w.to.is_finite());
    let all = doc.cues.as_deref().unwrap_or(&[]);
    let cues: Vec<_> = all
        .iter()
        .filter(|cue| {
            wanted.iter().any(|w| {
                w.kinds.contains(&cue_kind_name(cue.kind)) && cue.time >= w.from && cue.time <= w.to
            })
        })
        .collect();
    // The earliest cues that fit the budget (document.cues is kept in time order).
    let mut used = 0;
    let mut shown = 0;
    while shown < cues.len() {
        used += cues[shown].name.chars().count() + js_num(cues[shown].time).len() + 3;
        if used > CUE_TEXT_BUDGET && shown > 0 {
            break;
        }
        shown += 1;
    }
    // A footage cue names its clip (layer IDs are UUIDs) and says when no piece of it shows it.
    let pinned_to = |layer_id: &str, media: f64| {
        let placed = kino_audio_plan::footage_cue_time(doc, layer_id, media).ok();
        let name = placed
            .as_ref()
            .and_then(|p| {
                doc.scenes
                    .iter()
                    .flat_map(|s| &s.layers)
                    .find(|l| l.id == p.layer_id)
            })
            .map(|l| l.name.as_str())
            .filter(|n| !n.is_empty())
            .unwrap_or(layer_id);
        let hidden = if placed.is_some_and(|p| !p.shown) {
            ", not shown"
        } else {
            ""
        };
        format!("{name} file {}s{hidden}", js_num(media))
    };
    let mut lines = Vec::new();
    if let Some(rhythm) = &doc.rhythm {
        lines.push(format!(
            "rhythm {} bpm, first beat at {}s",
            js_num(rhythm.bpm),
            js_num(rhythm.offset)
        ));
    }
    for kind in CUE_KINDS {
        if !kinds.contains(kind) {
            continue;
        }
        let of_kind = cues
            .iter()
            .filter(|c| cue_kind_name(c.kind) == kind)
            .count();
        if of_kind == 0 {
            continue;
        }
        let listed: Vec<String> = cues[..shown]
            .iter()
            .filter(|c| cue_kind_name(c.kind) == kind)
            .map(|cue| {
                // An accent says how hard it hits and where (detect_beats): "accent-1 4.2 (0.92 low)".
                let hit = match (cue.kind, cue.weight) {
                    (CueKind::Accent, Some(weight)) => format!(
                        " ({}{})",
                        js_num(weight),
                        cue.band
                            .map_or(String::new(), |b| format!(" {}", band_name(b)))
                    ),
                    _ => String::new(),
                };
                let clip = cue.layer.as_deref().map_or(String::new(), |layer| {
                    format!(" ({})", pinned_to(layer, cue.media.unwrap_or(0.0)))
                });
                format!("{} {}{hit}{clip}", cue.name, js_num(cue.time))
            })
            .collect();
        let label = if listed.len() < of_kind {
            format!("{kind} {of_kind}, {} shown", listed.len())
        } else {
            format!("{kind} {of_kind}")
        };
        lines.push(if listed.is_empty() {
            label
        } else {
            format!("{label}: {}", listed.join(", "))
        });
    }
    if shown < cues.len() {
        let next = cues[shown].time;
        lines.push(format!(
            "{} more from {}s: inspect \"{}\" for the next ones",
            cues.len() - shown,
            js_num(next),
            next_cue_target(&wanted, next)
        ));
    }
    if cues.is_empty() {
        let named = if kinds.len() == CUE_KINDS.len() {
            String::new()
        } else {
            let mut names: Vec<&str> = CUE_KINDS
                .iter()
                .copied()
                .filter(|k| kinds.contains(k))
                .collect();
            names.dedup();
            format!("{} ", names.join(" or "))
        };
        lines.push(if windowed && !all.is_empty() {
            format!("no {named}cues in that time")
        } else {
            format!("no {named}cues yet: set_cues, add_captions and detect_beats make them")
        });
    }
    Ok((lines.join("\n"), cues.len(), shown))
}

// ---------------------------------------------------------------------------------------------
// Selectors and globs

/// One thing a target found: a layer, or an animation on a layer.
#[derive(Clone)]
pub(crate) enum Picked<'a> {
    Layer(&'a Scene, &'a Layer),
    Animation(&'a Layer, Box<Animation>),
}

impl Picked<'_> {
    pub(crate) fn id(&self) -> &str {
        match self {
            Picked::Layer(_, layer) => &layer.id,
            Picked::Animation(_, anim) => anim.id(),
        }
    }
}

struct Condition {
    key: String,
    operator: &'static str,
    value: String,
}

struct Selector {
    scene_ref: Option<String>,
    kind: String,
    conditions: Vec<Condition>,
    bracketed: bool,
}

const OPERATORS: [&str; 7] = ["!=", ">=", "<=", "~=", "=", ">", "<"];

/// `[key op value]` groups, as the original's CONDITION regex reads them.
fn parse_conditions(text: &str) -> Option<Vec<Condition>> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let inner_end = rest.find(']')?;
        let raw = &rest.strip_prefix('[')?[..inner_end - 1];
        if raw.is_empty() {
            return None;
        }
        let inner = raw.trim();
        rest = &rest[inner_end + 1..];
        let key_end = inner
            .find(|c: char| !(c.is_ascii_alphabetic() || c == '.'))
            .unwrap_or(inner.len());
        let key = &inner[..key_end];
        let after = inner[key_end..].trim_start();
        let Some(operator) = OPERATORS.iter().find(|op| after.starts_with(**op)) else {
            continue;
        };
        if key.is_empty() {
            continue;
        }
        out.push(Condition {
            key: key.to_string(),
            operator,
            value: after[operator.len()..].trim().to_string(),
        });
    }
    Some(out)
}

/// `(scene )?(kind)?([conditions])*` (`parseSelector`); `None` for a plain name.
fn parse_selector(target: &str) -> Option<Selector> {
    let text = target.trim();
    // `kind[...][...]`: a kind of letters and *, then only bracket groups.
    let body_of = |body: &str| -> Option<(String, String, Vec<Condition>)> {
        let kind_end = body
            .find(|c: char| !(c.is_ascii_alphabetic() || c == '*'))
            .unwrap_or(body.len());
        let (kind, condition_text) = body.split_at(kind_end);
        let conditions = parse_conditions(condition_text)?;
        Some((kind.to_string(), condition_text.to_string(), conditions))
    };
    // The scene prefix is tried first, as the original's pattern does.
    let with_scene = text
        .split_once(char::is_whitespace)
        .and_then(|(scene, body)| {
            body_of(body.trim_start()).map(|found| (Some(scene.to_string()), found))
        });
    let (scene_ref, (kind, condition_text, conditions)) =
        with_scene.or_else(|| body_of(text).map(|found| (None, found)))?;
    if kind.is_empty() && condition_text.is_empty() {
        return None;
    }
    let lower = if kind.is_empty() {
        "*".to_string()
    } else {
        kind.to_ascii_lowercase()
    };
    if !(lower == "*"
        || lower == "layer"
        || lower == "animation"
        || LAYER_TYPES.contains(&lower.as_str()))
    {
        return None;
    }
    Some(Selector {
        scene_ref,
        kind: lower,
        conditions,
        bracketed: !condition_text.is_empty(),
    })
}

fn read_path<'v>(object: &'v Value, key: &str) -> Option<&'v Value> {
    key.split('.')
        .try_fold(object, |value, part| value.get(part))
}

/// A value as JS `String(value)` writes it.
fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.as_f64().map_or_else(|| n.to_string(), js_num),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| match v {
                Value::Null => String::new(),
                other => js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

fn condition_holds(object: &Value, conditions: &[Condition]) -> bool {
    conditions.iter().all(|c| {
        let actual = read_path(object, &c.key);
        let wanted = c.value.parse::<f64>().ok().filter(|n| n.is_finite());
        let number = actual.and_then(Value::as_f64).zip(wanted);
        let text = c.value.strip_prefix(['"', '\'']).unwrap_or(&c.value);
        let text = text.strip_suffix(['"', '\'']).unwrap_or(text);
        match (c.operator, number) {
            ("=", Some((a, b))) => a == b,
            ("=", None) => js_string(actual) == text,
            ("!=", Some((a, b))) => a != b,
            ("!=", None) => js_string(actual) != text,
            (">", Some((a, b))) => a > b,
            ("<", Some((a, b))) => a < b,
            (">=", Some((a, b))) => a >= b,
            ("<=", Some((a, b))) => a <= b,
            ("~=", _) => {
                let shown = match actual {
                    None | Some(Value::Null) => String::new(),
                    other => js_string(other),
                };
                shown.to_lowercase().contains(&text.to_lowercase())
            }
            _ => false,
        }
    })
}

fn glob(pattern: &str) -> impl Fn(&str) -> bool {
    let pattern: Vec<char> = pattern.to_lowercase().chars().collect();
    move |text: &str| {
        let text: Vec<char> = text.to_lowercase().chars().collect();
        // Classic two-pointer wildcard match: * is any run, ? one character.
        let (mut p, mut t, mut star, mut mark) = (0, 0, None, 0);
        while t < text.len() {
            if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
                p += 1;
                t += 1;
            } else if p < pattern.len() && pattern[p] == '*' {
                star = Some(p);
                mark = t;
                p += 1;
            } else if let Some(s) = star {
                p = s + 1;
                mark += 1;
                t = mark;
            } else {
                return false;
            }
        }
        pattern[p..].iter().all(|c| *c == '*')
    }
}

/// A layer's animations as stored, nested ones too unless `top_only`.
fn animations_of(layer: &Layer, top_only: bool) -> Vec<Animation> {
    animation_tree_entries(&layer.animations, false, true)
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| !top_only || entry.parents.is_empty())
        .map(|entry| entry.stored)
        .collect()
}

/// A name with * or ? ("msg-*", "msg-2.*"): the layers whose name or ID matches, or, with a dot,
/// the top animations of those layers whose kind, name or effect matches the part after it
/// (`globMatches`). `None` when the target is no glob.
pub(crate) fn glob_matches<'a>(doc: &'a Document, target: &str) -> Option<Vec<Picked<'a>>> {
    if !target.contains(['*', '?']) || target.contains('[') || target.contains(char::is_whitespace)
    {
        return None;
    }
    let dot = target.rfind('.').filter(|d| *d > 0);
    let layer_glob = glob(dot.map_or(target, |d| &target[..d]));
    let layers = doc.scenes.iter().flat_map(|scene| {
        scene
            .layers
            .iter()
            .filter(|l| layer_glob(&l.id) || layer_glob(&l.name))
            .map(move |l| (scene, l))
    });
    let Some(dot) = dot else {
        return Some(layers.map(|(s, l)| Picked::Layer(s, l)).collect());
    };
    let job_glob = glob(&target[dot + 1..]);
    let mut out = Vec::new();
    for (_, layer) in layers {
        for anim in animations_of(layer, true) {
            let effect = match &anim {
                Animation::Effect(e) => Some(e.effect.clone()),
                _ => None,
            };
            let words = [
                Some(anim.kind_str().to_string()),
                Some(anim.name().to_string()),
                effect,
            ];
            if words.iter().flatten().any(|w| !w.is_empty() && job_glob(w)) {
                out.push(Picked::Animation(layer, Box::new(anim)));
            }
        }
    }
    Some(out)
}

/// What a selector matches (`inspectTargets`' selector branch), or `None` when the target is a
/// plain name (a bare "layer" is every layer unless something is named layer).
pub(crate) fn selector_matches<'a>(
    doc: &'a Document,
    resolver: &RefResolver,
    target: &str,
) -> Result<Option<Vec<Picked<'a>>>, AgentError> {
    let Some(selector) = parse_selector(target) else {
        return Ok(None);
    };
    let named = || {
        [RefKind::Layer, RefKind::Animation, RefKind::Scene]
            .into_iter()
            .any(|kind| resolver.resolve(target, kind).is_ok())
    };
    if !(!selector.conditions.is_empty()
        || selector.scene_ref.is_some()
        || selector.kind != "layer"
        || selector.bracketed
        || !named())
    {
        return Ok(None);
    }
    let scene_id = match &selector.scene_ref {
        Some(scene) => Some(
            resolver
                .resolve(scene, RefKind::Scene)
                .map_err(|e| AgentError::NotFound(e.message))?,
        ),
        None => None,
    };
    let mut out = Vec::new();
    for scene in &doc.scenes {
        if scene_id.as_ref().is_some_and(|id| *id != scene.id) {
            continue;
        }
        for layer in &scene.layers {
            if selector.kind == "animation" {
                for anim in animations_of(layer, false) {
                    let value = serde_json::to_value(&anim).unwrap_or(Value::Null);
                    if condition_holds(&value, &selector.conditions) {
                        out.push(Picked::Animation(layer, Box::new(anim)));
                    }
                }
                continue;
            }
            let kind_fits = selector.kind == "*"
                || selector.kind == "layer"
                || layer.layer_type.as_str() == selector.kind;
            if !kind_fits {
                continue;
            }
            let fits = selector.conditions.is_empty() || {
                let value = serde_json::to_value(layer).unwrap_or(Value::Null);
                condition_holds(&value, &selector.conditions)
            };
            if fits {
                out.push(Picked::Layer(scene, layer));
            }
        }
    }
    Ok(Some(out))
}

/// The refusal for a name that is no layer, animation or scene, with the closest names of all
/// three kinds; an ambiguous name says which is which.
pub(crate) fn unknown_name(resolver: &RefResolver, name: &str) -> AgentError {
    let mut suggestions = Vec::new();
    for kind in [RefKind::Layer, RefKind::Animation, RefKind::Scene] {
        if let Err(error) = resolver.resolve(name, kind) {
            if error.ambiguous {
                return AgentError::InvalidInput(error.message);
            }
            suggestions.extend(error.suggestions);
        }
    }
    let best = closest(name, &suggestions, 3);
    AgentError::NotFound(format!(
        "No layer, animation or scene \"{name}\".{}",
        if best.is_empty() {
            String::new()
        } else {
            format!(" Did you mean {}?", best.join(", "))
        }
    ))
}

/// The line for matches not described: their names (up to MAX_NAMED), and the call that gets
/// them when they are few and the agent named some of them. `left` holds each match's name and
/// whether the agent named it; `fields` says the first call asked for fields.
pub(crate) fn more_matched_line(left: &[(String, bool)], fields: bool) -> String {
    let names: Vec<&str> = left
        .iter()
        .take(MAX_NAMED)
        .map(|(name, _)| name.as_str())
        .collect();
    let call = if left.len() <= MAX_REPEAT && left.iter().any(|(_, named)| *named) {
        format!(
            " Get them with inspect {{targets:{}}}{}.",
            Value::from(names.clone()),
            if fields { " (same fields)" } else { "" }
        )
    } else {
        " narrow the selector or name them.".to_string()
    };
    format!(
        "+{} more matched ({}{});{call}",
        left.len(),
        names.join(", "),
        if left.len() > MAX_NAMED { ", …" } else { "" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_forms_parse_as_the_original() {
        assert_eq!(
            split_outside_brackets("cues[kind=beat,from=60], title ,text[fontSize>40]"),
            vec!["cues[kind=beat,from=60]", "title", "text[fontSize>40]"]
        );
        let t = |text: &str| speech_target(text);
        assert_eq!(
            t("speech:vo[file,from=12.5]"),
            Some(SpeechTarget {
                layer: "vo".into(),
                file: true,
                from: Some(12.5)
            })
        );
        assert_eq!(t("speech:vo[from=3]").unwrap().from, Some(3.0));
        assert_eq!(t("speech:vo[x]").unwrap().layer, "vo[x]");
        assert_eq!(t("speech:"), None);
        assert!(is_cue_target("cues[kind=beat]") && !is_cue_target("cuesy"));
        let sel = parse_selector("s2 text[fontSize>40][name~=\"Title\"]").unwrap();
        assert_eq!(
            (sel.scene_ref.as_deref(), sel.kind.as_str()),
            (Some("s2"), "text")
        );
        assert_eq!(sel.conditions.len(), 2);
        assert!(parse_selector("title").is_none() && parse_selector("[x>=0]").is_some());
        assert!(glob("msg-*")("MSG-2") && !glob("msg-?")("msg-22"));
        let from = crate::cut_list::cut_target_from;
        assert_eq!(
            (from("cuts"), from(" cuts[from=7.5]"), from("cuts[x]")),
            (Some(0.0), Some(7.5), None)
        );
    }

    #[test]
    fn named_layers_past_the_limit_get_the_call_that_reads_them() {
        let left = [("title".to_string(), true), ("L12".to_string(), false)];
        assert_eq!(
            more_matched_line(&left, true),
            "+2 more matched (title, L12); Get them with inspect {targets:[\"title\",\"L12\"]} (same fields)."
        );
        assert!(
            more_matched_line(&left[1..], false).ends_with("; narrow the selector or name them.")
        );
    }

    /// The same scene, words and peaks as a hand-run of `backend/agent/cut-list.mjs` cutListText,
    /// whose answers these are.
    #[test]
    fn cut_list_matches_the_original() {
        use crate::cut_list::{Heard, SoundLevels, cut_list_text};
        use kino_audio_plan::speech::TranscriptWord;
        use kino_schema::{LayerType, create_layer, create_scene_with_id};
        use serde_json::json;
        let clip = |id: &str, kind, start, duration, offset, volume| {
            let mut layer = create_layer(kind);
            layer.id = id.into();
            layer.name = id.into();
            layer.src = format!("/api/media/{id}.mp4");
            layer.media_start = start;
            layer.media_duration = duration;
            layer.media_offset = offset;
            layer.media_source_duration = 60.0;
            layer.volume = volume;
            layer
        };
        let mut scene = create_scene_with_id("s1");
        scene.duration = 12.0;
        scene.layers = vec![
            clip("interview-1", LayerType::Video, 0.0, 4.2, 10.0, 1.0),
            clip("broll-2", LayerType::Video, 4.2, 5.6, 0.0, 0.0),
            clip("interview-2", LayerType::Video, 9.8, 2.2, 30.0, 1.0),
            clip("song", LayerType::Audio, 0.0, 12.0, 0.0, 0.5),
            clip("bed", LayerType::Audio, 2.0, 6.0, 0.0, 1.0),
        ];
        let peaks = |k: usize| {
            let peaks: Vec<f64> = (0..6000).map(|i| ((i * k) % 100) as f64 / 100.0).collect();
            SoundLevels::of(
                &json!({ "available": true, "duration": 60, "secondsPerPeak": 0.01, "peaks": peaks }),
            )
        };
        let words = |list: &[(&str, f64, f64)]| {
            Some(
                list.iter()
                    .map(|&(text, start, end)| TranscriptWord {
                        text: text.into(),
                        start,
                        end,
                        p: 1.0,
                        cut: None,
                        unclear: false,
                    })
                    .collect(),
            )
        };
        let untranscribed = "not transcribed yet (check {pixels:true} transcribes it)";
        let mut heard = std::collections::HashMap::from([
            (
                "interview-1".to_string(),
                Heard {
                    words: words(&[
                        ("So", 12.5, 12.7),
                        ("we", 13.0, 13.2),
                        ("built", 13.3, 13.6),
                        ("this", 13.7, 14.0),
                        ("[Music]", 14.0, 14.05),
                        ("for", 14.15, 14.4),
                        ("you.", 14.5, 14.9),
                    ]),
                    missing: untranscribed.into(),
                    sound: peaks(37),
                },
            ),
            (
                "interview-2".to_string(),
                Heard {
                    words: words(&[
                        ("and", 29.6, 29.95),
                        ("um", 30.0, 30.1),
                        ("the", 30.2, 30.4),
                        ("next", 30.5, 30.8),
                        ("one.", 30.9, 31.2),
                        ("Done!", 31.5, 31.8),
                    ]),
                    missing: untranscribed.into(),
                    sound: peaks(53),
                },
            ),
            (
                "song".to_string(),
                Heard {
                    words: None,
                    missing: "music".into(),
                    sound: peaks(11),
                },
            ),
            (
                "bed".to_string(),
                Heard {
                    words: None,
                    missing: untranscribed.into(),
                    sound: None,
                },
            ),
        ]);
        let name = |id: &str| id.to_string();
        let all = cut_list_text(&scene, &heard, &name, 0.0);
        assert_eq!((all.count, all.shown), (4, 4));
        assert_eq!(all.text, [
            "cuts in s1 (12 s): 4 · words from whisper (saved transcripts; word times run early) · dB: loudness change across the cut",
            "2s nothing > bed (interview-1+song play on) · before no words, music · after \"So we built…\" · dB unknown",
            "4.2s interview-1 > broll-2 (song+bed play on) · before \"…we built this\" MID-SENTENCE · after muted, music, not transcribed yet (check {pixels:true} transcribes it) · dB unknown",
            "8s bed > nothing (song plays on) · before not transcribed yet (check {pixels:true} transcribes it), music · after music · dB unknown",
            "9.8s broll-2 > interview-2 (song plays on) · before muted, music · after \"the next one.…\" MID-SENTENCE · +5 dB",
        ].join("\n"));
        heard.remove("bed");
        let later = cut_list_text(&scene, &heard, &name, 5.0);
        assert_eq!((later.count, later.shown), (4, 2));
        assert_eq!(later.text, [
            "cuts in s1 (12 s): 4, 2 from 5s · words from whisper (saved transcripts; word times run early) · dB: loudness change across the cut",
            "8s bed > nothing (song plays on) · before muted, music · after music · +0 dB",
            "9.8s broll-2 > interview-2 (song plays on) · before muted, music · after \"the next one.…\" MID-SENTENCE · +5 dB",
        ].join("\n"));
        // Past CUT_LINES cuts, the last line is the call for the next page.
        scene.layers = (0..42)
            .map(|i| {
                clip(
                    &format!("c{i}"),
                    LayerType::Audio,
                    i as f64 * 0.25,
                    0.25,
                    0.0,
                    1.0,
                )
            })
            .collect();
        let paged = cut_list_text(&scene, &Default::default(), &name, 0.0);
        assert_eq!((paged.count, paged.shown), (42, 40));
        let lines: Vec<&str> = paged.text.lines().collect();
        assert_eq!(
            (lines.len(), lines[1], lines[41]),
            (
                42,
                "0.25s c0 > c1 · before muted · after muted · +0 dB",
                "2 more from 10.25s: inspect \"cuts[from=10.25]\" for the next ones"
            )
        );
    }
}
