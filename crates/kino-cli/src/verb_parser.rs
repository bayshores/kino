//! Custom CLI parser for the ten kino verbs (`status`, `edit`, `check`, `inspect`, `look`,
//! `render`, `notes`, `library`, `project`, `history`).
//!
//! Supports:
//! - Global options (`--json`, `--you`, `--project <id>`, `--data-dir <dir>`) before or after the verb
//! - `key=value` fields, dot-nested keys (`options.fps=60`), JSON values, `@file` / `-` stdin JSON
//! - Positional shorthand arguments for every verb
//! - Exact `--flag` rewrite refusals (exit code 2) with copy-pasteable `key=value` hints.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use kino_agent::ToolVerb;
use serde_json::{Map, Value};
use thiserror::Error;

/// Mistake in how a CLI command was typed. Always exits with code 2 without calling the server.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("{0}")]
pub struct UsageError(pub String);

/// Global CLI options accepted before or after any verb.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GlobalOptions {
    pub json: bool,
    pub you: bool,
    pub project: Option<String>,
    pub data_dir: Option<PathBuf>,
}

/// Record of how a word after a comma in a list field was classified (for error hints).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListGuess {
    pub word: String,
    pub list: String,
    pub joined: bool,
    pub target: bool,
}

/// Parsed result of a verb invocation.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedVerb {
    pub verb: ToolVerb,
    pub input: Value,
    pub options: GlobalOptions,
    pub guesses: Vec<ListGuess>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    Scalar,
    Bool,
    List,
    OrList,
}

#[derive(Debug, Clone, Copy)]
struct FieldSpec {
    name: &'static str,
    kind: FieldKind,
}

const fn f_scalar(name: &'static str) -> FieldSpec {
    FieldSpec {
        name,
        kind: FieldKind::Scalar,
    }
}

const fn f_bool(name: &'static str) -> FieldSpec {
    FieldSpec {
        name,
        kind: FieldKind::Bool,
    }
}

const fn f_list(name: &'static str) -> FieldSpec {
    FieldSpec {
        name,
        kind: FieldKind::List,
    }
}

const fn f_or_list(name: &'static str) -> FieldSpec {
    FieldSpec {
        name,
        kind: FieldKind::OrList,
    }
}

const STATUS_FIELDS: &[FieldSpec] = &[
    f_scalar("scene"),
    f_scalar("page"),
    f_bool("full"),
    f_scalar("why"),
    f_scalar("next"),
];
const EDIT_FIELDS: &[FieldSpec] = &[
    f_list("ops"),
    f_scalar("retry"),
    f_scalar("fix"),
    f_scalar("rev"),
    f_bool("dry_run"),
    f_scalar("request_id"),
    f_scalar("why"),
    f_scalar("next"),
];
const CHECK_FIELDS: &[FieldSpec] = &[
    f_scalar("scene"),
    f_scalar("fix"),
    f_or_list("rules"),
    f_bool("pixels"),
    f_scalar("fps"),
    f_scalar("why"),
    f_scalar("next"),
];
const LOOK_FIELDS: &[FieldSpec] = &[
    f_scalar("mode"),
    f_scalar("scene"),
    f_scalar("t"),
    f_scalar("from"),
    f_scalar("to"),
    f_scalar("layer"),
    f_scalar("anim"),
    f_scalar("ref"),
    f_scalar("rev"),
    f_scalar("width"),
    f_scalar("page"),
    f_scalar("why"),
    f_scalar("next"),
];
const INSPECT_VERB_FIELDS: &[FieldSpec] = &[
    f_list("targets"),
    f_list("fields"),
    f_scalar("why"),
    f_scalar("next"),
];
const RENDER_FIELDS: &[FieldSpec] = &[
    f_scalar("action"),
    f_scalar("quality"),
    f_scalar("preview"),
    f_scalar("from"),
    f_scalar("to"),
    f_scalar("format"),
    f_scalar("motionBlur"),
    f_bool("dither"),
    f_scalar("options"),
    f_scalar("scene"),
    f_scalar("fps"),
    f_scalar("job"),
    f_bool("wait"),
    f_scalar("out"),
    f_scalar("why"),
    f_scalar("next"),
];
const LIBRARY_FIELDS: &[FieldSpec] = &[
    f_scalar("topic"),
    f_scalar("name"),
    f_scalar("search"),
    f_bool("full"),
    f_scalar("ideas"),
    f_scalar("explore"),
    f_scalar("page"),
    f_scalar("kind"),
    f_scalar("count"),
    f_scalar("why"),
    f_scalar("next"),
];
const HISTORY_FIELDS: &[FieldSpec] = &[
    f_scalar("action"),
    f_scalar("turn"),
    f_scalar("rev"),
    f_scalar("why"),
    f_scalar("next"),
];
const NOTES_FIELDS: &[FieldSpec] = &[
    f_scalar("action"),
    f_list("steps"),
    f_scalar("done"),
    f_scalar("id"),
    f_scalar("text"),
    f_scalar("layer"),
    f_list("layers"),
    f_scalar("t"),
    f_scalar("fields"),
    f_list("log"),
    f_scalar("no_playback"),
    f_scalar("rev"),
    f_scalar("words"),
    f_scalar("read_as"),
    f_bool("reroll"),
    f_scalar("swap"),
    f_scalar("why"),
    f_scalar("next"),
];
const PROJECT_FIELDS: &[FieldSpec] = &[
    f_scalar("action"),
    f_scalar("role"),
    f_scalar("options"),
    f_scalar("id"),
    f_scalar("name"),
    f_scalar("width"),
    f_scalar("height"),
    f_scalar("duration"),
    f_scalar("background"),
    f_scalar("file"),
    f_scalar("credit"),
    f_scalar("why"),
    f_scalar("next"),
];

fn verb_fields(verb: ToolVerb) -> &'static [FieldSpec] {
    match verb {
        ToolVerb::Status => STATUS_FIELDS,
        ToolVerb::Edit => EDIT_FIELDS,
        ToolVerb::Check => CHECK_FIELDS,
        ToolVerb::Look => LOOK_FIELDS,
        ToolVerb::Inspect => INSPECT_VERB_FIELDS,
        ToolVerb::Render => RENDER_FIELDS,
        ToolVerb::Library => LIBRARY_FIELDS,
        ToolVerb::History => HISTORY_FIELDS,
        ToolVerb::Notes => NOTES_FIELDS,
        ToolVerb::Project => PROJECT_FIELDS,
    }
}

fn positional_fields(verb: ToolVerb) -> &'static [&'static str] {
    match verb {
        ToolVerb::Status => &["scene"],
        ToolVerb::Check => &["scene"],
        ToolVerb::Look => &["mode", "scene"],
        ToolVerb::Render => &["action", "job"],
        ToolVerb::Library => &["topic", "name"],
        ToolVerb::History => &["action", "turn"],
        ToolVerb::Notes => &["action", "text"],
        ToolVerb::Project => &["action", "id"],
        ToolVerb::Edit | ToolVerb::Inspect => &[],
    }
}

const TIME_WORDS: &[&str] = &["time", "at", "seconds", "sec", "secs"];
const VALUELESS_GLOBAL_FLAGS: &[&str] = &["json", "you"];

const NOTES_ACTIONS_ALL: &[&str] = &[
    "list",
    "set_plan",
    "add",
    "reply",
    "resolve",
    "keep",
    "brief",
    "deck",
    "checkpoint",
    "answer",
    "wait",
    "helper",
    "release",
    "judge",
    "try",
    "ask",
    "withdraw",
    "radio",
    "intents",
    "viewer",
    "critique",
    "verdict",
    "needs",
    "publish",
];

fn note_action_usage(action: &str) -> Option<&'static str> {
    match action {
        "list" => Some("list"),
        "set_plan" => Some("set_plan <step> <step>"),
        "add" => Some("add <text>"),
        "reply" => Some("reply <id> <text>"),
        "resolve" => Some("resolve <id> [text]"),
        "brief" => Some("brief [fields={...}] [log=[...]] [no_playback=...]"),
        "checkpoint" => Some("checkpoint id=<board|rough|color|sound> [all=true] [words=...]"),
        "answer" => Some("answer id=C1 rev=4 words=... read_as=approve"),
        "wait" => Some("wait id=C1 seconds=50"),
        _ => None,
    }
}

/// `kino <verb> [action] --help`: how to type it and every field, read from the tool's own
/// schema so the two cannot differ.
pub fn verb_help(verb: ToolVerb, words: &[String]) -> String {
    let name = verb.as_str();
    let tools = serde_json::to_value(kino_mcp::tools::default_agent_tools()).unwrap_or_default();
    let tool = tools
        .as_array()
        .into_iter()
        .flatten()
        .find(|tool| tool["name"] == name)
        .cloned()
        .unwrap_or_default();
    let usage = words
        .iter()
        .filter(|_| verb == ToolVerb::Notes)
        .find_map(|word| note_action_usage(word))
        .map(str::to_string)
        .unwrap_or_else(|| match verb {
            ToolVerb::Edit => "'[{\"op\":...}]' | ops.json | -".to_string(),
            ToolVerb::Inspect => "<layer> [field ...]".to_string(),
            _ => (positional_fields(verb).iter())
                .map(|field| format!("[{field}]"))
                .collect::<Vec<_>>()
                .join(" "),
        });
    let mut out = format!("kino {name} {usage}");
    if let Some(text) = tool["description"].as_str() {
        out.push_str(&format!("\n\n{text}"));
    }
    out.push_str("\n\nFields (key=value):");
    for (field, schema) in tool["inputSchema"]["properties"]
        .as_object()
        .into_iter()
        .flatten()
    {
        let mut line = format!("\n  {field:<12} {}", schema_words(schema));
        if let Some(text) = schema["description"].as_str() {
            line.push_str(&format!("  {text}"));
        }
        out.push_str(line.trim_end());
    }
    if verb == ToolVerb::Edit {
        out.push_str("\n\nOne operation's fields and an example: kino library op <name>");
    }
    out
}

/// A field's values in a word or two: its choices, or its type.
fn schema_words(schema: &Value) -> String {
    let list = |key: &str| schema[key].as_array().filter(|items| !items.is_empty());
    if let Some(choices) = list("enum") {
        let words: Vec<&str> = choices.iter().filter_map(Value::as_str).collect();
        return words.join("|");
    }
    if let Some(kinds) = list("anyOf") {
        return kinds
            .iter()
            .map(schema_words)
            .collect::<Vec<_>>()
            .join(" or ");
    }
    match (&schema["const"], schema["type"].as_str()) {
        (Value::String(word), _) => word.clone(),
        (Value::Bool(word), _) => word.to_string(),
        (_, Some("array")) => format!("list of {}", schema_words(&schema["items"])),
        (_, Some("object")) => "{...}".to_string(),
        (_, Some("string")) => "text".to_string(),
        (_, Some("boolean")) => "true|false".to_string(),
        (_, Some("integer")) => "whole number".to_string(),
        (_, Some(kind)) => kind.to_string(),
        _ => "any value".to_string(),
    }
}

/// Known layer, animation, and alias field names recognized by `inspect`.
const INSPECT_FIELDS: &[&str] = &[
    // Core layer fields
    "id",
    "type",
    "name",
    "parentId",
    "animations",
    "x",
    "y",
    "width",
    "height",
    "rotation",
    "rotateX",
    "rotateY",
    "perspective",
    "skewX",
    "skewY",
    "scaleX",
    "scaleY",
    "opacity",
    "visible",
    "locked",
    "blendMode",
    "fill",
    "fillRule",
    "stroke",
    "strokeWidth",
    "strokeLineCap",
    "strokeLineJoin",
    "strokeDasharray",
    "radius",
    "cornerRadii",
    "shadow",
    "shadows",
    "strokes",
    "blur",
    "backdropBlur",
    "anchor",
    "anchorX",
    "anchorY",
    // Text fields
    "text",
    "fontSize",
    "fontFamily",
    "fontWeight",
    "fontStyle",
    "textAlign",
    "verticalAlign",
    "lineHeight",
    "letterSpacing",
    "textTransform",
    "textDecoration",
    "textStyleRanges",
    "tabularNumbers",
    "textLoop",
    "material",
    "axes",
    // Shape / vector fields
    "points",
    "innerRadius",
    "d",
    "pathData",
    "closed",
    "trimStart",
    "trimEnd",
    "trimOffset",
    "repeat",
    "mask",
    "maskInvert",
    "maskMode",
    // Media / audio / video fields
    "src",
    "fit",
    "crop",
    "volume",
    "muted",
    "fadeIn",
    "fadeOut",
    "mediaStart",
    "mediaDuration",
    "mediaOffset",
    "mediaSourceDuration",
    "mediaLoop",
    "playbackRate",
    "lowpass",
    "highpass",
    "voiceCleanup",
    "morphIn",
    "log",
    "uiZoom",
    "frameRate",
    "aboveLetterbox",
    // Metadata / component / script fields
    "role",
    "perpetual",
    "allowOverlap",
    "recipe",
    "jitter",
    "reveal",
    "effectPreset",
    "componentSceneId",
    "componentStart",
    "componentVisibility",
    "componentBackgroundEnabled",
    "componentOverrides",
    "script",
    "params",
    // Animation fields
    "kind",
    "preset",
    "effect",
    "start",
    "duration",
    "easing",
    "property",
    "from",
    "to",
    "keyframes",
    "parameters",
    "motionPath",
    "fromCurrent",
    "discrete",
    "shadowChannels",
    "step",
    "in",
    "out",
    "overlap",
    "delay",
    "stagger",
    "unit",
    // Aliases & pairs edit/inspect understand
    "color",
    "colour",
    "textColor",
    "textColour",
    "fontColor",
    "fontColour",
    "fillColor",
    "fillColour",
    "backgroundColor",
    "backgroundColour",
    "bgColor",
    "bgColour",
    "borderColor",
    "borderColour",
    "strokeColor",
    "strokeColour",
    "borderWidth",
    "font",
    "fontName",
    "family",
    "fontface",
    "weight",
    "align",
    "textAlignment",
    "lineSpacing",
    "content",
    "value",
    "label",
    "string",
    "angle",
    "rotate",
    "alpha",
    "left",
    "top",
    "url",
    "source",
    "file",
    "image",
    "position",
    "size",
    "dimensions",
    "scale",
];

/// Returns true if `key` (or its leading segment before `.`) is a known `inspect` field or alias.
pub fn is_inspect_field(key: &str) -> bool {
    let first = key.trim().split('.').next().unwrap_or("");
    INSPECT_FIELDS.contains(&first)
}

/// Returns true if every comma-separated token in `word` is a known `inspect` field.
fn inspect_fields_only(word: &str) -> bool {
    let mut any = false;
    for part in word.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        any = true;
        if !is_inspect_field(trimmed) {
            return false;
        }
    }
    any
}

/// Optimal string alignment distance (adjacent transposition counts as 1).
pub fn osa_distance(a: &str, b: &str) -> usize {
    strsim::osa_distance(a, b)
}

/// Returns the single choice that `word` is a near miss of (distance <= 1, or <= 2 for len >= 8),
/// or `None` if zero or multiple choices are within threshold.
pub fn near_miss<'a>(word: &str, choices: &[&'a str]) -> Option<&'a str> {
    let lower = word.to_ascii_lowercase();
    if lower.len() < 4 {
        return choices
            .iter()
            .copied()
            .find(|c| c.to_ascii_lowercase() == lower);
    }
    let threshold = if lower.len() >= 8 { 2 } else { 1 };
    let mut seen = HashSet::new();
    let mut matched = Vec::new();
    for &choice in choices {
        if !seen.insert(choice) {
            continue;
        }
        if osa_distance(&lower, &choice.to_ascii_lowercase()) <= threshold {
            matched.push(choice);
        }
    }
    if matched.len() == 1 {
        Some(matched[0])
    } else {
        None
    }
}

/// Returns up to `count` closest choices sorted by OSA distance then lexicographical order.
pub fn closest_choices<'a>(word: &str, choices: &[&'a str], count: usize) -> Vec<&'a str> {
    let lower = word.to_ascii_lowercase();
    let mut seen = HashSet::new();
    let mut scored: Vec<(&'a str, usize)> = choices
        .iter()
        .copied()
        .filter(|c| seen.insert(*c))
        .map(|c| (c, osa_distance(&lower, &c.to_ascii_lowercase())))
        .collect();
    scored.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(b.0)));
    scored.into_iter().take(count).map(|(c, _)| c).collect()
}

/// Extracts `--json`, `--you`, `--project <id>`, and `--data-dir <dir>` from anywhere in `argv`.
pub fn split_options(argv: &[String]) -> Result<(GlobalOptions, Vec<String>), UsageError> {
    let mut options = GlobalOptions::default();
    let mut words = Vec::with_capacity(argv.len());
    let mut index = 0;
    while index < argv.len() {
        let word = &argv[index];
        if word == "--json" {
            options.json = true;
        } else if word == "--you" {
            options.you = true;
        } else if word == "--project" || word.starts_with("--project=") {
            let id = if word == "--project" {
                index += 1;
                argv.get(index).map(String::as_str).unwrap_or("")
            } else {
                &word["--project=".len()..]
            };
            if id.is_empty() || id.starts_with("--") {
                return Err(UsageError(
                    "--project needs a project id: kino --project <id> <verb> ...".to_string(),
                ));
            }
            options.project = Some(id.to_string());
        } else if word == "--data-dir" || word.starts_with("--data-dir=") {
            let dir = if word == "--data-dir" {
                index += 1;
                argv.get(index).map(String::as_str).unwrap_or("")
            } else {
                &word["--data-dir=".len()..]
            };
            if dir.is_empty() || dir.starts_with("--") {
                return Err(UsageError(
                    "--data-dir needs a directory path: kino --data-dir <dir> <verb> ..."
                        .to_string(),
                ));
            }
            options.data_dir = Some(absolute_folder(dir));
        } else if word.starts_with("--data-dir ") || word.starts_with("--project ") {
            // Both words in one pair of quotes. Read as text it would be ignored, and the call
            // would change the person's own projects instead of the ones named here.
            let (name, value) = word.split_once(' ').unwrap_or((word, ""));
            return Err(UsageError(format!(
                "\"{word}\" came as one word, so nothing was run. Pass two: {name} \"{}\"",
                value.trim()
            )));
        } else {
            words.push(word.clone());
        }
        index += 1;
    }
    Ok((options, words))
}

/// Matches a word that looks like a CLI option (`--time`, `--time=3`, `-t`), excluding lone `-`,
/// negative numbers (`-5`), and strings with spaces (`Use -5 px`).
fn is_option_word(word: &str) -> bool {
    let rest = if let Some(s) = word.strip_prefix("--") {
        s
    } else if let Some(s) = word.strip_prefix('-') {
        s
    } else {
        return false;
    };
    let name = rest.split('=').next().unwrap_or("");
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn looks_like_option(word: &str) -> bool {
    is_option_word(word) || word == "--"
}

/// True if `word` is a `key=value` or dot-nested `a.b=value` assignment.
fn is_field_word(word: &str) -> bool {
    let Some((key, _)) = word.split_once('=') else {
        return false;
    };
    is_valid_field_key(key)
}

fn is_valid_field_key(key: &str) -> bool {
    if key.is_empty() {
        return false;
    }
    key.split('.').all(|seg| {
        let mut chars = seg.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        (first.is_ascii_alphabetic() || first == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn is_simple_ident(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphabetic() || b == b'_')
}

/// Quotes a word for shell pasting when it contains spaces or shell special chars.
fn shell_word(word: &str) -> String {
    let safe = !word.is_empty()
        && word.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'_' | b'.' | b',' | b':' | b'/' | b'@' | b'%' | b'+' | b'=' | b'~' | b'-'
                )
        });
    if safe {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

fn plain_key(word: &str) -> String {
    word.to_ascii_lowercase()
        .chars()
        .filter(|&c| c != '-' && c != '_')
        .collect()
}

#[derive(Debug, Clone, Copy)]
struct FieldMatch {
    spec: Option<FieldSpec>,
    all_fields: &'static [FieldSpec],
}

fn field_for(verb: ToolVerb, name: &str) -> FieldMatch {
    let all = verb_fields(verb);
    let wanted = plain_key(name);

    // 1. Exact normalized match
    if let Some(&spec) = all.iter().find(|f| plain_key(f.name) == wanted) {
        return FieldMatch {
            spec: Some(spec),
            all_fields: all,
        };
    }

    // 2. Time aliases (--time, --at, --seconds, --sec, --secs) -> t
    if TIME_WORDS.contains(&wanted.as_str())
        && let Some(&spec) = all.iter().find(|f| f.name == "t")
    {
        return FieldMatch {
            spec: Some(spec),
            all_fields: all,
        };
    }

    // 3. Longest field of len >= 2 that wanted starts with (e.g. --layers -> layer)
    let mut starts_with: Vec<FieldSpec> = all
        .iter()
        .copied()
        .filter(|f| f.name.len() >= 2 && wanted.starts_with(&plain_key(f.name)))
        .collect();
    starts_with.sort_by_key(|a| std::cmp::Reverse(a.name.len()));
    if let Some(&spec) = starts_with.first() {
        return FieldMatch {
            spec: Some(spec),
            all_fields: all,
        };
    }

    // 4. Unique field starting with wanted (len >= 3, e.g. --dry -> dry_run)
    if wanted.len() >= 3 {
        let start_of: Vec<FieldSpec> = all
            .iter()
            .copied()
            .filter(|f| plain_key(f.name).starts_with(&wanted))
            .collect();
        if start_of.len() == 1 {
            return FieldMatch {
                spec: Some(start_of[0]),
                all_fields: all,
            };
        }
    }

    // 5. Near-miss spelling match
    let names: Vec<&str> = all.iter().map(|f| f.name).collect();
    let normalized = name.replace('-', "_");
    if let Some(near) = near_miss(&normalized, &names)
        && let Some(&spec) = all.iter().find(|f| f.name == near)
    {
        return FieldMatch {
            spec: Some(spec),
            all_fields: all,
        };
    }

    FieldMatch {
        spec: None,
        all_fields: all,
    }
}

fn is_list_field(verb: ToolVerb, name: &str) -> bool {
    let found = field_for(verb, name);
    found
        .spec
        .is_some_and(|s| s.name == name && s.kind == FieldKind::List)
}

fn is_target_word(word: &str) -> bool {
    if word.starts_with("targets=") || word.starts_with("layer=") || word.starts_with("layers=") {
        return true;
    }
    if word.trim_start().starts_with('{') {
        return word.contains("\"targets\"");
    }
    !is_field_word(word) && !looks_like_option(word)
}

fn kino_own_words(argv: &[String]) -> HashSet<usize> {
    let mut own = HashSet::new();
    let mut verb_seen = false;
    let mut place = 0;
    while place < argv.len() {
        let word = &argv[place];
        if word == "--json"
            || word == "--you"
            || word.starts_with("--project=")
            || word.starts_with("--data-dir=")
        {
            own.insert(place);
        } else if word == "--project" || word == "--data-dir" {
            own.insert(place);
            own.insert(place + 1);
            place += 1;
        } else if !verb_seen {
            verb_seen = true;
            own.insert(place);
        }
        place += 1;
    }
    own
}

fn joined_list<F>(
    name: &str,
    words: &[String],
    mut index: usize,
    initial_value: &str,
    target_besides: Option<&F>,
) -> (String, usize, Vec<ListGuess>)
where
    F: Fn(usize) -> bool,
{
    let mut value = initial_value.to_string();
    let mut guesses = Vec::new();
    let mut before: Vec<(String, usize)> = Vec::new();

    while let Some(next) = words.get(index + 1) {
        if looks_like_option(next) || is_field_word(next) {
            break;
        }
        if !(value.trim().ends_with(',') || next.trim().starts_with(',')) {
            break;
        }
        if name == "fields" && !inspect_fields_only(next) {
            guesses.push(ListGuess {
                word: next.clone(),
                list: name.to_string(),
                joined: false,
                target: false,
            });
            value = trim_trailing_commas(&value);
            break;
        }
        before.push((value.clone(), index));
        index += 1;
        value.push_str(next);
        if !next.replace(',', "").trim().is_empty() {
            guesses.push(ListGuess {
                word: next.clone(),
                list: name.to_string(),
                joined: true,
                target: false,
            });
        }
    }

    if name == "fields"
        && let Some(check_besides) = target_besides
        && !before.is_empty()
    {
        let last = &words[index];
        let single_token =
            !last.is_empty() && !last.contains(',') && !last.chars().any(char::is_whitespace);
        if single_token && !check_besides(index) {
            let (prev_val, prev_idx) = before.pop().unwrap();
            value = trim_trailing_commas(&prev_val);
            index = prev_idx;
            guesses.pop();
            guesses.push(ListGuess {
                word: last.clone(),
                list: name.to_string(),
                joined: false,
                target: true,
            });
        }
    }

    (value, index, guesses)
}

fn trim_trailing_commas(s: &str) -> String {
    let trimmed = s.trim_end_matches(|c: char| c.is_whitespace() || c == ',');
    trimmed.to_string()
}

fn list_items(value: &str) -> Vec<String> {
    if value.trim_start().starts_with('[')
        && let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(value)
    {
        return arr
            .into_iter()
            .map(|v| match v {
                Value::String(s) => s,
                other => other.to_string(),
            })
            .collect();
    }
    value
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn option_places(argv: &[String], verb: ToolVerb) -> Vec<(usize, String)> {
    let mut words = Vec::new();
    let mut seen_verb = false;
    let mut at = 0;
    while at < argv.len() {
        let word = &argv[at];
        if word == "--project" || word == "--data-dir" {
            at += 2;
            continue;
        }
        if word == "--json"
            || word == "--you"
            || word.starts_with("--project=")
            || word.starts_with("--data-dir=")
        {
            at += 1;
            continue;
        }
        if !seen_verb {
            seen_verb = true;
            at += 1;
            continue;
        }
        words.push((at, word.clone()));
        at += 1;
    }

    if verb != ToolVerb::Notes {
        return words;
    }

    let fields: Vec<&str> = verb_fields(ToolVerb::Notes)
        .iter()
        .map(|f| f.name)
        .collect();
    let given = |key: &str| {
        let prefix = format!("{key}=");
        words.iter().any(|(_, w)| w.starts_with(&prefix))
    };
    let action = words
        .iter()
        .find_map(|(_, w)| w.strip_prefix("action="))
        .or_else(|| {
            words
                .iter()
                .find(|(_, w)| !looks_like_option(w) && !is_field_word(w))
                .map(|(_, w)| w.as_str())
        })
        .unwrap_or("");

    let lead = usize::from(!given("action"))
        + usize::from(matches!(action, "reply" | "resolve") && !given("id"));

    let notes_word = |word: &str| -> bool {
        if !word.starts_with("--") || !looks_like_option(word) {
            return false;
        }
        let name = word[2..]
            .split('=')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .replace('-', "_");
        fields.contains(&name.as_str())
            || NOTES_ACTIONS_ALL.contains(&name.as_str())
            || TIME_WORDS.contains(&name.as_str())
    };

    let mut places = Vec::new();
    let mut plain_words = 0;
    let mut in_text = false;
    for (idx, word) in words {
        if in_text {
            if notes_word(&word) {
                places.push((idx, word));
            }
            continue;
        }
        let is_opt = if word.starts_with("--") {
            looks_like_option(&word)
        } else {
            is_option_word(&word) && fields.contains(&word[1..].split('=').next().unwrap_or(""))
        };
        if !is_opt && !is_field_word(&word) {
            if plain_words >= lead {
                in_text = true;
                continue;
            }
            plain_words += 1;
        }
        places.push((idx, word));
    }
    places
}

enum RewrittenWord {
    Literal(String),
    Placeholder(String),
}

struct ListTracker {
    at: usize,
    items: Vec<String>,
}

fn refuse_unknown_options(argv: &[String], verb: ToolVerb) -> Result<(), UsageError> {
    let flags: Vec<(usize, String)> = option_places(argv, verb)
        .into_iter()
        .filter(|(_, w)| looks_like_option(w))
        .collect();
    if flags.is_empty() {
        return Ok(());
    }

    let first = &flags[0].1;
    if first == "--help" || first == "-h" {
        return Err(UsageError(format!(
            "Unknown option \"{first}\". For help: kino help"
        )));
    }

    if verb == ToolVerb::Notes {
        for (_, word) in &flags {
            let trimmed = word.trim_start_matches('-');
            let action_name = trimmed.split('=').next().unwrap_or("").to_ascii_lowercase();
            if let Some(usage) = note_action_usage(&action_name) {
                return Err(UsageError(format!(
                    "Unknown option \"--{action_name}\". {action_name} is a notes action, the word after notes: kino notes {usage} (kino help)"
                )));
            }
        }
    }

    let flag_indices: HashSet<usize> = flags.iter().map(|(i, _)| *i).collect();
    let own = kino_own_words(argv);
    let target_at = |place: usize| -> bool {
        !own.contains(&place)
            && is_target_word(&argv[place])
            && !(place > 0
                && !own.contains(&(place - 1))
                && looks_like_option(&argv[place - 1])
                && !argv[place - 1].contains('='))
    };

    let mut typed: Vec<RewrittenWord> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut unmatched = false;
    let mut fields: &'static [FieldSpec] = verb_fields(verb);
    let mut lists: HashMap<String, ListTracker> = HashMap::new();

    let mut index = 0;
    while index < argv.len() {
        let word = &argv[index];
        if !flag_indices.contains(&index) {
            if is_field_word(word)
                && let Some((name, typed_value)) = word.split_once('=')
                && is_list_field(verb, name)
            {
                let start = index;
                let besides = |last: usize| -> bool {
                    (0..argv.len()).any(|place| (place < start || place > last) && target_at(place))
                };
                let (value, last, _) = if verb == ToolVerb::Inspect {
                    joined_list(name, argv, index, typed_value, Some(&besides))
                } else {
                    joined_list(name, argv, index, typed_value, None::<&fn(usize) -> bool>)
                };
                index = last;
                let items = list_items(&value);
                if let Some(tracker) = lists.get_mut(name) {
                    for item in items {
                        if !tracker.items.contains(&item) {
                            tracker.items.push(item);
                        }
                    }
                    let json = serde_json::to_string(&tracker.items).unwrap_or_default();
                    typed[tracker.at] = RewrittenWord::Literal(format!("{name}={json}"));
                } else {
                    let at = typed.len();
                    let rendered = if value == typed_value {
                        word.clone()
                    } else {
                        let json = serde_json::to_string(&items).unwrap_or_default();
                        format!("{name}={json}")
                    };
                    lists.insert(name.to_string(), ListTracker { at, items });
                    typed.push(RewrittenWord::Literal(rendered));
                }
                index += 1;
                continue;
            }
            typed.push(RewrittenWord::Literal(word.clone()));
            index += 1;
            continue;
        }

        if word == "--" {
            names.push("\"--\" (not needed)".to_string());
            index += 1;
            continue;
        }

        let stripped = word
            .strip_prefix("--")
            .or_else(|| word.strip_prefix('-'))
            .unwrap_or(word);
        let (raw_name, inline) = match stripped.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (stripped, None),
        };
        let lower_name = raw_name.to_ascii_lowercase();
        if VALUELESS_GLOBAL_FLAGS.contains(&lower_name.as_str()) && word.starts_with("--") {
            names.push(format!("\"{word}\" (--{lower_name} takes no value)"));
            typed.push(RewrittenWord::Literal(format!("--{lower_name}")));
            index += 1;
            continue;
        }

        let flag_label = word.split('=').next().unwrap_or(word);
        names.push(format!("\"{flag_label}\""));
        let found = field_for(verb, raw_name);
        fields = found.all_fields;
        let Some(spec) = found.spec else {
            unmatched = true;
            typed.push(RewrittenWord::Literal(word.clone()));
            index += 1;
            continue;
        };

        let next = argv.get(index + 1).map(String::as_str);
        let is_bool = spec.kind == FieldKind::Bool;
        let takes_next = inline.is_none()
            && next.is_some_and(|n| {
                !looks_like_option(n)
                    && !is_field_word(n)
                    && (!is_bool || n == "true" || n == "false")
            });

        let mut value: Option<String> = if let Some(v) = inline {
            Some(v.to_string())
        } else if takes_next {
            next.map(str::to_string)
        } else if is_bool {
            Some("true".to_string())
        } else {
            None
        };

        let flag_at = index;
        if takes_next {
            index += 1;
        }

        if spec.kind == FieldKind::List
            && let Some(ref cur_val) = value
        {
            let besides = |last: usize| -> bool {
                (0..argv.len()).any(|place| (place < flag_at || place > last) && target_at(place))
            };
            let (joined_val, last_idx, _) = if verb == ToolVerb::Inspect {
                joined_list(spec.name, argv, index, cur_val, Some(&besides))
            } else {
                joined_list(spec.name, argv, index, cur_val, None::<&fn(usize) -> bool>)
            };
            value = Some(joined_val);
            index = last_idx;
        }

        if spec.kind == FieldKind::List
            && let Some(ref val) = value
        {
            let items = list_items(val);
            if let Some(tracker) = lists.get_mut(spec.name) {
                for item in items {
                    if !tracker.items.contains(&item) {
                        tracker.items.push(item);
                    }
                }
                let json = serde_json::to_string(&tracker.items).unwrap_or_default();
                typed[tracker.at] = RewrittenWord::Literal(format!("{}={json}", spec.name));
            } else {
                let at = typed.len();
                let json = serde_json::to_string(&items).unwrap_or_default();
                lists.insert(spec.name.to_string(), ListTracker { at, items });
                typed.push(RewrittenWord::Literal(format!("{}={json}", spec.name)));
            }
        } else if let Some(val) = value {
            typed.push(RewrittenWord::Literal(format!("{}={val}", spec.name)));
        } else {
            typed.push(RewrittenWord::Placeholder(format!("{}=<value>", spec.name)));
        }
        index += 1;
    }

    let what = format!(
        "Unknown option{} {}.",
        if names.len() > 1 { "s" } else { "" },
        names.join(", ")
    );
    if unmatched {
        let visible: Vec<&str> = fields
            .iter()
            .map(|f| f.name)
            .filter(|&n| n != "why" && n != "next")
            .collect();
        let listed = join_and(&visible);
        return Err(UsageError(format!(
            "{what} kino takes fields as key=value, and the fields of {} are {listed}. (kino help)",
            verb.as_str()
        )));
    }

    let command = typed
        .into_iter()
        .map(|w| match w {
            RewrittenWord::Literal(s) => shell_word(&s),
            RewrittenWord::Placeholder(p) => p,
        })
        .collect::<Vec<_>>()
        .join(" ");
    Err(UsageError(format!(
        "{what} kino takes fields as key=value: kino {command} (kino help)"
    )))
}

fn join_and(items: &[&str]) -> String {
    match items.len() {
        0 => String::new(),
        1 => items[0].to_string(),
        _ => format!(
            "{} and {}",
            items[..items.len() - 1].join(", "),
            items[items.len() - 1]
        ),
    }
}

/// Parses a value string as JSON when valid, otherwise returns it as a JSON string.
pub fn parse_value(text: &str) -> Value {
    serde_json::from_str::<Value>(text).unwrap_or_else(|_| Value::String(text.to_string()))
}

/// Resolves `~` against `$HOME` and relative paths against the current working directory.
pub fn absolute_folder(folder: &str) -> PathBuf {
    let expanded = if folder == "~" {
        std::env::var("HOME").unwrap_or_else(|_| "~".to_string())
    } else if let Some(rest) = folder.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_else(|_| "~".to_string());
        format!("{home}/{rest}")
    } else {
        folder.to_string()
    };
    let path = Path::new(&expanded);
    if path.is_absolute() {
        normalize_path(path)
    } else if let Ok(cwd) = std::env::current_dir() {
        normalize_path(&cwd.join(path))
    } else {
        path.to_path_buf()
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Returns true if `value` is a kino-internal media import identifier rather than a local path.
pub fn is_kino_import_id(value: &str) -> bool {
    let trimmed = value.trim();
    let lower = trimmed.to_ascii_lowercase();
    // Found ids and web addresses are not paths: they reach import as written.
    for prefix in [
        "openverse:",
        "freesound:",
        "commons:",
        "archive:",
        "smithsonian:",
        "polyhaven:",
        "yt:",
        "sfx:",
        "music:",
        "clip:",
        "http://",
        "https://",
    ] {
        if lower.starts_with(prefix) {
            return true;
        }
    }
    // Found footage code: F1, F13, F1.15 (1-3 digits, optional .digits)
    if let Some(rest) = lower.strip_prefix('f') {
        let mut parts = rest.split('.');
        let first = parts.next().unwrap_or("");
        if (1..=3).contains(&first.len()) && first.bytes().all(|b| b.is_ascii_digit()) {
            match parts.next() {
                None => return true,
                Some(frac) => {
                    if !frac.is_empty()
                        && frac.bytes().all(|b| b.is_ascii_digit())
                        && parts.next().is_none()
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn read_stdin_string(stdin_override: Option<&str>) -> Result<String, UsageError> {
    if let Some(text) = stdin_override {
        return Ok(text.to_string());
    }
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .map_err(|e| UsageError(format!("Could not read stdin: {e}")))?;
    Ok(buf)
}

fn read_json_source(source: &str, stdin_override: Option<&str>) -> Result<Value, UsageError> {
    if source == "-" || source == "@-" {
        let text = read_stdin_string(stdin_override)?;
        return serde_json::from_str(&text)
            .map_err(|e| UsageError(format!("Invalid JSON from stdin: {e}")));
    }
    let trimmed = source.trim_start();
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        return serde_json::from_str(source)
            .map_err(|e| UsageError(format!("Invalid JSON input: {e}")));
    }
    let path_str = source.strip_prefix('@').unwrap_or(source);
    let path = absolute_folder(path_str);
    let text = std::fs::read_to_string(&path)
        .map_err(|e| UsageError(format!("Could not read {}: {e}", path.display())))?;
    serde_json::from_str(&text)
        .map_err(|e| UsageError(format!("Invalid JSON in {}: {e}", path.display())))
}

/// Inserts a value at a dot-separated key path inside a JSON object map.
fn set_nested_value(map: &mut Map<String, Value>, key: &str, value: Value) {
    let parts: Vec<&str> = key.split('.').collect();
    if parts.len() == 1 {
        map.insert(key.to_string(), value);
        return;
    }
    let mut cursor = map;
    for seg in &parts[..parts.len() - 1] {
        let entry = cursor
            .entry((*seg).to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        cursor = entry.as_object_mut().unwrap();
    }
    cursor.insert(parts[parts.len() - 1].to_string(), value);
}

fn plan_steps(words: &[String]) -> Vec<String> {
    let unquoted_comma = words.iter().any(|w| {
        let t = w.trim();
        t.starts_with(',')
            || t.ends_with(',')
            || (t.contains(',') && !t.chars().any(char::is_whitespace))
    });
    if unquoted_comma {
        words
            .join(" ")
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    } else {
        words.to_vec()
    }
}

/// Splits a comma-separated selector string without splitting commas inside `[...]`.
fn split_inspect_targets(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut bracket_depth: usize = 0;
    for ch in text.chars() {
        match ch {
            '[' => {
                bracket_depth += 1;
                current.push(ch);
            }
            ']' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                current.push(ch);
            }
            ',' if bracket_depth == 0 => {
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    parts.push(trimmed.to_string());
                }
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        parts.push(trimmed.to_string());
    }
    parts
}

/// Formats the note printed on stderr when an `inspect` call failed after comma-list guessing.
pub fn guess_note(guesses: &[ListGuess]) -> String {
    if guesses.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = guesses
        .iter()
        .map(|g| {
            if g.target {
                format!(
                    "\"{}\" as the layer, animation or scene to inspect, not as one of {}, since no other word names one",
                    g.word, g.list
                )
            } else if g.joined {
                let extra = if g.list == "fields" {
                    " (inspect has that field)"
                } else {
                    ""
                };
                format!("\"{}\" as more of {}{extra}", g.word, g.list)
            } else {
                let unknown: Vec<&str> = g
                    .word
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !is_inspect_field(s))
                    .collect();
                let near: Vec<&str> = unknown
                    .iter()
                    .filter_map(|u| near_miss(u, INSPECT_FIELDS))
                    .collect();
                let near_text = if near.is_empty() {
                    String::new()
                } else {
                    format!(
                        " ({} {})",
                        near.join(", "),
                        if near.len() > 1 { "are fields" } else { "is one" }
                    )
                };
                format!(
                    "\"{}\" as a layer, animation or scene to inspect, not as one of {}: inspect has no field {}{near_text}",
                    g.word,
                    g.list,
                    unknown.join(", ")
                )
            }
        })
        .collect();

    let joined_parts = if parts.len() > 1 {
        format!(
            "{} and {}",
            parts[..parts.len() - 1].join(", "),
            parts[parts.len() - 1]
        )
    } else {
        parts[0].clone()
    };
    let suffix = if guesses.iter().any(|g| g.list == "fields") {
        " Write fields as one word, fields=x,width, so nothing is guessed."
    } else {
        ""
    };
    format!("kino took {joined_parts}.{suffix}")
}

/// Parses CLI arguments for one of the ten kino verbs.
pub fn parse_command(argv: &[String]) -> Result<ParsedVerb, UsageError> {
    parse_command_with_stdin(argv, None)
}

/// Parses CLI arguments for one of the ten kino verbs, using `stdin_override` when `-` or `@-` is passed.
pub fn parse_command_with_stdin(
    argv: &[String],
    stdin_override: Option<&str>,
) -> Result<ParsedVerb, UsageError> {
    let (options, words) = split_options(argv)?;
    let Some(verb_word) = words.first() else {
        return Err(UsageError("Missing command. (kino help)".to_string()));
    };
    let Some(verb) = ToolVerb::parse(verb_word) else {
        return Err(UsageError(format!(
            "Unknown command \"{verb_word}\". (kino help)"
        )));
    };

    refuse_unknown_options(argv, verb)?;

    let rest = &words[1..];
    let mut input = Map::new();
    if let Some(ref project) = options.project {
        input.insert("project".to_string(), Value::String(project.clone()));
    }

    let mut free: Vec<String> = Vec::new();
    let mut given: HashSet<String> = HashSet::new();
    let mut guesses: Vec<ListGuess> = Vec::new();

    let mut at = 0;
    while at < rest.len() {
        let word = &rest[at];
        if word.trim_start().starts_with('{') && verb != ToolVerb::Edit {
            let obj = serde_json::from_str::<Value>(word)
                .map_err(|e| UsageError(format!("Invalid JSON object: {e}")))?;
            if let Value::Object(map) = obj {
                for (k, v) in map {
                    input.insert(k, v);
                }
            }
            at += 1;
            continue;
        }

        // Standalone @file or @- JSON object for non-edit verbs
        if (word.starts_with('@') && word.len() > 1) && verb != ToolVerb::Edit {
            let loaded = read_json_source(word, stdin_override)?;
            if let Value::Object(map) = loaded {
                for (k, v) in map {
                    input.insert(k, v);
                }
            } else {
                return Err(UsageError(format!(
                    "{word} must contain a JSON object for kino {}.",
                    verb.as_str()
                )));
            }
            at += 1;
            continue;
        }

        if let Some((raw_key, raw_val)) = word.split_once('=')
            && is_valid_field_key(raw_key)
        {
            // Dot-nested key (e.g., options.fps=60)
            if raw_key.contains('.') {
                let value = if raw_val.starts_with('@') && raw_val.len() > 1 {
                    read_json_source(raw_val, stdin_override)?
                } else {
                    parse_value(raw_val)
                };
                set_nested_value(&mut input, raw_key, value);
                given.insert(raw_key.to_string());
                at += 1;
                continue;
            }

            if is_simple_ident(raw_key) {
                let name =
                    if verb == ToolVerb::Inspect && (raw_key == "layer" || raw_key == "layers") {
                        "targets"
                    } else {
                        raw_key
                    };
                let mut typed = raw_val.to_string();
                if is_list_field(verb, name) {
                    let start = at;
                    let besides = |last: usize| -> bool {
                        rest.iter().enumerate().any(|(place, each)| {
                            (place < start || place > last) && is_target_word(each)
                        })
                    };
                    let (joined_val, last_idx, read_guesses) = if verb == ToolVerb::Inspect {
                        joined_list(name, rest, at, &typed, Some(&besides))
                    } else {
                        joined_list(name, rest, at, &typed, None::<&fn(usize) -> bool>)
                    };
                    typed = joined_val;
                    at = last_idx;
                    guesses.extend(read_guesses);
                }

                let mut value = if typed.starts_with('@') && typed.len() > 1 {
                    read_json_source(&typed, stdin_override)?
                } else {
                    parse_value(&typed)
                };

                if let Value::String(ref s) = value {
                    let found = field_for(verb, name);
                    if found
                        .spec
                        .is_some_and(|spec| spec.name == name && spec.kind == FieldKind::OrList)
                    {
                        value =
                            Value::Array(list_items(s).into_iter().map(Value::String).collect());
                    }
                }

                if given.contains(name) && is_list_field(verb, name) {
                    let existing_items = value_to_list_items(input.get(name));
                    let new_items = value_to_list_items(Some(&value));
                    let mut merged = existing_items;
                    for item in new_items {
                        if !merged.contains(&item) {
                            merged.push(item);
                        }
                    }
                    input.insert(
                        name.to_string(),
                        Value::Array(merged.into_iter().map(Value::String).collect()),
                    );
                } else {
                    input.insert(name.to_string(), value);
                }
                given.insert(name.to_string());
                at += 1;
                continue;
            }
        }

        free.push(word.clone());
        at += 1;
    }

    apply_verb_positionals(verb, &mut input, free, stdin_override)?;

    Ok(ParsedVerb {
        verb,
        input: Value::Object(input),
        options,
        guesses,
    })
}

fn value_to_list_items(value: Option<&Value>) -> Vec<String> {
    match value {
        None => Vec::new(),
        Some(Value::Array(arr)) => arr
            .iter()
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect(),
        Some(Value::String(s)) => list_items(s),
        Some(other) => list_items(&other.to_string()),
    }
}

fn apply_verb_positionals(
    verb: ToolVerb,
    input: &mut Map<String, Value>,
    mut free: Vec<String>,
    stdin_override: Option<&str>,
) -> Result<(), UsageError> {
    let first_action = input
        .get("action")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| free.first().cloned());

    if verb == ToolVerb::Edit {
        if let Some(source) = free.first() {
            let loaded = read_json_source(source, stdin_override)?;
            match loaded {
                Value::Array(ops) => {
                    input.insert("ops".to_string(), Value::Array(ops));
                }
                Value::Object(map) => {
                    for (k, v) in map {
                        input.insert(k, v);
                    }
                }
                _ => {
                    return Err(UsageError(
                        "kino edit expects a JSON array of ops or an object with ops.".to_string(),
                    ));
                }
            }
        }
        return Ok(());
    }

    if verb == ToolVerb::Inspect {
        if !free.is_empty() {
            let mut combined: Vec<Value> = Vec::new();
            if let Some(existing) = input.get("targets") {
                match existing {
                    Value::Array(arr) => {
                        for item in arr {
                            match item {
                                Value::String(s) => {
                                    for part in split_inspect_targets(s) {
                                        combined.push(Value::String(part));
                                    }
                                }
                                other => combined.push(other.clone()),
                            }
                        }
                    }
                    Value::String(s) => {
                        for part in split_inspect_targets(s) {
                            combined.push(Value::String(part));
                        }
                    }
                    other => combined.push(other.clone()),
                }
            }
            for item in free {
                let trimmed = item.trim();
                if !trimmed.is_empty() {
                    combined.push(Value::String(trimmed.to_string()));
                }
            }
            input.insert("targets".to_string(), Value::Array(combined));
        }
        return Ok(());
    }

    if verb == ToolVerb::Notes && matches!(first_action.as_deref(), Some("reply" | "resolve")) {
        if !input.contains_key("action") && !free.is_empty() {
            input.insert("action".to_string(), Value::String(free.remove(0)));
        }
        if !input.contains_key("id") && !free.is_empty() {
            input.insert("id".to_string(), Value::String(free.remove(0)));
        }
        if !input.contains_key("text") && !free.is_empty() {
            input.insert("text".to_string(), Value::String(free.join(" ")));
        }
        return Ok(());
    }

    if verb == ToolVerb::Notes && first_action.as_deref() == Some("set_plan") {
        if !input.contains_key("action") && !free.is_empty() {
            input.insert("action".to_string(), Value::String(free.remove(0)));
        }
        if !free.is_empty() {
            let mut words = Vec::new();
            if let Some(existing) = input.get("steps") {
                match existing {
                    Value::Array(arr) => {
                        for v in arr {
                            words.push(match v {
                                Value::String(s) => s.clone(),
                                other => other.to_string(),
                            });
                        }
                    }
                    Value::String(s) => words.push(s.clone()),
                    other => words.push(other.to_string()),
                }
            }
            words.extend(free);
            let steps = plan_steps(&words).into_iter().map(Value::String).collect();
            input.insert("steps".to_string(), Value::Array(steps));
        }
        return Ok(());
    }

    if verb == ToolVerb::Project && first_action.as_deref() == Some("record") {
        if !input.contains_key("action") && !free.is_empty() {
            input.insert("action".to_string(), Value::String(free.remove(0)));
        }
        let mut record_options = match input.remove("options") {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        let extra_keys: Vec<String> = input
            .keys()
            .filter(|k| !matches!(k.as_str(), "action" | "options" | "project"))
            .cloned()
            .collect();
        for key in extra_keys {
            if let Some(val) = input.remove(&key) {
                record_options.insert(key, val);
            }
        }
        if !free.is_empty() && !record_options.contains_key("step") {
            record_options.insert("step".to_string(), Value::String(free.remove(0)));
        }
        if !free.is_empty()
            && record_options.get("step").and_then(Value::as_str) == Some("mark")
            && !record_options.contains_key("label")
        {
            record_options.insert("label".to_string(), Value::String(free.join(" ")));
        }
        input.insert("options".to_string(), Value::Object(record_options));
        return Ok(());
    }

    if verb == ToolVerb::Project && first_action.as_deref() == Some("import") {
        if !input.contains_key("action") && !free.is_empty() {
            input.insert("action".to_string(), Value::String(free.remove(0)));
        }
        for alias in ["path", "source"] {
            if let Some(val) = input.remove(alias)
                && !input.contains_key("file")
            {
                let as_str = match val {
                    Value::String(s) => s,
                    other => other.to_string(),
                };
                input.insert("file".to_string(), Value::String(as_str));
            }
        }
        if !input.contains_key("file") && !free.is_empty() {
            input.insert("file".to_string(), Value::String(free.remove(0)));
        }
        if let Some(Value::String(file_str)) = input.get("file").cloned()
            && !is_kino_import_id(&file_str)
        {
            let abs = absolute_folder(&file_str).to_string_lossy().into_owned();
            input.insert("file".to_string(), Value::String(abs));
        }
        return Ok(());
    }

    if verb == ToolVerb::Look {
        let mode = input
            .get("mode")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| free.first().cloned());
        if mode.as_deref() == Some("try") {
            if !input.contains_key("mode") && !free.is_empty() {
                input.insert("mode".to_string(), Value::String(free.remove(0)));
            }
            if free.len() >= 2 && is_round_code(&free[0]) && !input.contains_key("round") {
                input.insert("round".to_string(), Value::String(free.remove(0)));
            }
            if !free.is_empty() && !input.contains_key("option") {
                input.insert("option".to_string(), Value::String(free.remove(0)));
            }
            return Ok(());
        }
    }

    // Generic positional filling (skipping fields already supplied as key=value)
    let remaining_names: Vec<&str> = positional_fields(verb)
        .iter()
        .copied()
        .filter(|name| !input.contains_key(*name))
        .collect();
    for (idx, name) in remaining_names.iter().enumerate() {
        let word = if verb == ToolVerb::Notes && *name == "text" {
            if idx < free.len() {
                let joined = free[idx..].join(" ");
                if joined.is_empty() {
                    None
                } else {
                    Some(joined)
                }
            } else {
                None
            }
        } else {
            free.get(idx).cloned()
        };
        if let Some(w) = word {
            input.insert((*name).to_string(), Value::String(w));
        }
    }

    // history restore <rev>, history undo <rev>
    if verb == ToolVerb::History
        && matches!(
            input.get("action").and_then(Value::as_str),
            Some("restore" | "revert" | "undo")
        )
        && let Some(Value::String(turn)) = input.get("turn").cloned()
        && !turn.is_empty()
        && turn.bytes().all(|b| b.is_ascii_digit())
        && let Ok(rev_num) = turn.parse::<u64>()
    {
        input.insert("rev".to_string(), Value::from(rev_num));
        input.remove("turn");
    }

    // Absolutize render `out`
    if verb == ToolVerb::Render
        && let Some(Value::String(out)) = input.get("out").cloned()
        && !out.is_empty()
    {
        let abs = absolute_folder(&out).to_string_lossy().into_owned();
        input.insert("out".to_string(), Value::String(abs));
    }

    // Absolutize project manage exports `out`
    if verb == ToolVerb::Project
        && let Some(Value::Object(opts)) = input.get_mut("options")
        && opts.get("resource").and_then(Value::as_str) == Some("exports")
        && let Some(Value::String(out)) = opts.get("out").cloned()
        && !out.is_empty()
    {
        let abs = absolute_folder(&out).to_string_lossy().into_owned();
        opts.insert("out".to_string(), Value::String(abs));
    }

    Ok(())
}

fn is_round_code(word: &str) -> bool {
    let mut chars = word.chars();
    matches!(chars.next(), Some('T' | 't')) && {
        let rest = chars.as_str();
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
    }
}
