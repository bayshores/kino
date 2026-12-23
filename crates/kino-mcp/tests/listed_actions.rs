//! The words each of the ten tools lists for a field (`action`, `mode`, `topic`, ...) beside the
//! words its code takes. An agent's word that is not listed is refused before the code sees it, so
//! a word the guides tell an agent to use has to be listed too.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use kino_mcp::{JsonNode, default_agent_tools, validate_tool_input};
use serde_json::{Value, json};

/// Where the code reads a listed field: the tool, the field, the file in kino-agent, and the text
/// the reading starts and ends at. A field may be read in two places.
#[rustfmt::skip]
const READS: &[(&str, &str, &str, &str, &str)] = &[
    ("look", "mode", "look.rs", "const LOOK_MODES", "];"),
    ("look", "mode", "look.rs", "fn normalize_mode(", "\n}\n"),
    ("check", "scope", "check.rs", ".unwrap_or(if requested_scene", "let worked_on"),
    ("render", "action", "render.rs", "fn handle_render(", "\n}\n"),
    ("render", "format", "render.rs", "fn parse_format(", "\n}\n"),
    ("render", "quality", "render.rs", "match input\n        .get(\"quality\")", "{"),
    ("render", "quality", "render.rs", "let quality_tier = ", "let quality_str"),
    ("library", "topic", "library.rs", "const LIBRARY_TOPICS", "];"),
    ("library", "topic", "library.rs", "fn normalize_topic(", "\n}\n"),
    ("library", "kind", "inspire_sounds.rs", "const KINDS", "];"),
    ("library", "kind", "model_finder.rs", "input[\"kind\"].as_str()", "\n}\n"),
    ("history", "action", "history.rs", "match action.as_str()", "other =>"),
    ("notes", "action", "notes.rs", "// Global dashboard hold actions", "// Blind comparison"),
    ("notes", "action", "notes.rs", "match raw_action.as_str()", "other =>"),
    ("project", "action", "project.rs", "match raw_action.as_str()", "other =>"),
    ("project", "role", "project.rs", "let role = match role_name", "_ =>"),
];

/// Words the code takes that a tool leaves out of its list on purpose, and why.
#[rustfmt::skip]
const LEFT_OUT: &[(&str, &str, &str, &[&str])] = &[
    ("notes", "action", "the person's side: the app and the kino command send these", &[
        "approve_plan", "reopen", "always", "stopped", "dismiss", "delete", "pin", "unpin",
        "hold", "unhold", "approve", "reject", "clear_stop", "board", "pick", "inbox", "ack", "summary", "reactions",
    ]),
    ("notes", "action", "refused: this kino starts no helper agents", &["helper"]),
    ("history", "action", "the kino command's; an agent restores a revision", &["redo", "diff"]),
    ("project", "action", "an edit (rename_project) and render do these", &["rename", "export"]),
    ("look", "mode", "the kino command's pictures", &[
        "filmstrip", "sound", "grid", "safe", "alpha", "bounds", "palette", "shots", "poster",
        "proxy",
    ]),
    ("library", "topic", "the kino command's lists; search finds what is in them", &[
        "looks", "recipes", "transitions", "pieces", "templates", "stage_themes", "stickers", "luts",
    ]),
];

/// Other words for a word above: the code takes both in one line. An agent sends the listed one.
#[rustfmt::skip]
const SAME_AS: &[(&str, &str, &str, &[&str])] = &[
    ("look", "mode", "sheet", &["contact"]),
    ("look", "mode", "frame", &["still"]),
    ("look", "mode", "zoom", &["crop"]),
    ("look", "mode", "compare", &["diff"]),
    ("look", "mode", "board", &["storyboard"]),
    ("look", "mode", "safe", &["safe_area"]),
    ("look", "mode", "alpha", &["matte"]),
    ("look", "mode", "bounds", &["boxes"]),
    ("look", "mode", "palette", &["colors"]),
    ("look", "mode", "audio", &["waveform"]),
    ("look", "mode", "shots", &["cuts"]),
    ("look", "mode", "poster", &["thumb"]),
    ("look", "mode", "video", &["watch"]),
    ("render", "action", "start", &["render"]),
    ("render", "action", "queue", &["list"]),
    ("render", "action", "cancel", &["stop"]),
    ("render", "quality", "final", &["high"]),
    ("render", "format", "mov", &["prores"]),
    ("render", "format", "png_zip", &["zip"]),
    ("render", "format", "lottie", &["json"]),
    ("render", "format", "jpeg", &["jpg"]),
    ("library", "topic", "topics", &["index", "summary"]),
    ("library", "topic", "op", &["ops", "operation", "operations"]),
    ("library", "topic", "rules", &["rule", "quality"]),
    ("library", "topic", "guide", &["guides", "help"]),
    ("library", "topic", "easings", &["easing"]),
    ("library", "topic", "presets", &["preset"]),
    ("library", "topic", "fonts", &["font"]),
    ("library", "topic", "sounds", &["sound", "sound_effects", "sfx"]),
    ("library", "topic", "soundtrack", &["soundtracks"]),
    ("library", "topic", "effects", &["effect"]),
    ("library", "topic", "text_effects", &["text_effect"]),
    ("library", "topic", "blocks", &["block"]),
    ("library", "topic", "moves", &["move"]),
    ("library", "topic", "techniques", &["technique", "deck"]),
    ("library", "topic", "formats", &["format"]),
    ("library", "topic", "looks", &["look"]),
    ("library", "topic", "recipes", &["recipe"]),
    ("library", "topic", "transitions", &["transition"]),
    ("library", "topic", "pieces", &["piece"]),
    ("library", "topic", "templates", &["template"]),
    ("library", "topic", "stage_themes", &["stage_theme", "stages", "themes"]),
    ("library", "topic", "stickers", &["sticker", "doodles"]),
    ("library", "topic", "luts", &["lut"]),
    ("library", "kind", "model", &["models", "3d"]),
    ("history", "action", "revert", &["undo"]),
    ("notes", "action", "list", &["get"]),
    ("notes", "action", "set_plan", &["plan", "plan_done"]),
    ("notes", "action", "checkpoint", &["stop"]),
    ("project", "action", "create", &["new"]),
    ("project", "action", "archive", &["delete", "trash"]),
];

fn agent_source() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../kino-agent/src")
}

/// Every field of the ten tools that lists its words.
fn listed_fields() -> Vec<(String, String, Vec<String>)> {
    let tools = default_agent_tools();
    assert_eq!(tools.len(), 10);
    let mut found = Vec::new();
    for tool in &tools {
        let name = tool.get("name").and_then(JsonNode::as_str).expect("name");
        let fields = tool.get("inputSchema").and_then(|s| s.get("properties"));
        let Some(JsonNode::Object(fields)) = fields else {
            panic!("{name} has no fields");
        };
        for (field, node) in fields {
            if let Some(JsonNode::Array(words)) = node.get("enum") {
                let words = words.iter().filter_map(JsonNode::as_str);
                found.push((
                    name.into(),
                    field.clone(),
                    words.map(String::from).collect(),
                ));
            }
        }
    }
    found
}

/// The words the code takes for a field, by the line that has them (one match arm).
fn taken(tool: &str, field: &str) -> Vec<BTreeSet<String>> {
    let mut lines = Vec::new();
    for (_, _, file, from, to) in (READS.iter()).filter(|read| (read.0, read.1) == (tool, field)) {
        let text = std::fs::read_to_string(agent_source().join(file)).expect("source");
        let (_, code) = text
            .split_once(from)
            .unwrap_or_else(|| panic!("{file}: {from}"));
        let (code, _) = code
            .split_once(to)
            .unwrap_or_else(|| panic!("{file}: {to}"));
        // The arms of a match, else every word of a list.
        let is_arm = |line: &&str| line.contains("=>") && line.trim_start().starts_with('"');
        let is_match = code.contains("=>");
        for line in code.lines().filter(|line| !is_match || is_arm(line)) {
            let words = line.split('"').skip(1).step_by(2).filter(|w| !w.is_empty());
            lines.push(words.map(|w| w.replace('-', "_")).collect());
        }
    }
    lines
}

#[test]
fn every_listed_word_is_taken_and_every_word_taken_is_listed_or_left_out_on_purpose() {
    let mut wrong = Vec::new();
    for (tool, field, listed) in listed_fields() {
        let lines = taken(&tool, &field);
        let taken: BTreeSet<&str> = lines.iter().flatten().map(String::as_str).collect();
        assert!(
            !taken.is_empty(),
            "say in READS where {tool} {field} is read"
        );
        // Each word has one place: the tool's list, LEFT_OUT or SAME_AS.
        let mut placed: Vec<String> = listed.iter().map(|w| w.replace('-', "_")).collect();
        let of_field = |t: &str, f: &str| (t, f) == (tool.as_str(), field.as_str());
        for (_, _, _, words) in LEFT_OUT.iter().filter(|out| of_field(out.0, out.1)) {
            placed.extend(words.iter().map(|w| w.to_string()));
        }
        for (_, _, word, others) in SAME_AS.iter().filter(|same| of_field(same.0, same.1)) {
            for other in *others {
                let one_line =
                    |line: &BTreeSet<String>| line.contains(*word) && line.contains(*other);
                if !placed.iter().any(|w| w == word) || !lines.iter().any(one_line) {
                    wrong.push(format!("{tool} {field} \"{other}\" is not \"{word}\""));
                }
            }
            placed.extend(others.iter().map(|w| w.to_string()));
        }
        for word in &taken {
            match placed.iter().filter(|w| w == word).count() {
                0 => wrong.push(format!("{tool} does not list {field} \"{word}\"")),
                1 => {}
                _ => wrong.push(format!("{tool} {field} \"{word}\" has two places")),
            }
        }
        for word in placed.iter().filter(|w| !taken.contains(w.as_str())) {
            wrong.push(format!("{tool} {field} \"{word}\": no code takes it"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn every_call_the_guides_name_passes_the_tool_list() {
    let mut texts = Vec::new();
    let crate_folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    read_texts(&agent_source(), &mut texts);
    read_texts(&crate_folder.join("src"), &mut texts);
    read_texts(&crate_folder.join("../../skills/kino"), &mut texts);
    let tools = default_agent_tools();
    let schema = |tool: &str| {
        (tools.iter())
            .find(|t| t.get("name").and_then(JsonNode::as_str) == Some(tool))
            .and_then(|t| t.get("inputSchema"))
            .unwrap_or_else(|| panic!("no tool {tool}"))
    };
    let mut wrong = BTreeSet::new();
    // A whole call, `{"tool":"notes","action":"release"}`.
    for (file, text) in texts.iter().filter(|(file, _)| file.ends_with(".md")) {
        for (at, _) in text.match_indices("{\"tool\":") {
            let mut call = serde_json::Deserializer::from_str(&text[at..]).into_iter::<Value>();
            let call = call.next().expect("a call");
            let call = call.unwrap_or_else(|error| panic!("{file}: {error}"));
            let tool = call["tool"].as_str().expect("tool");
            if let Err(why) = validate_tool_input(tool, schema(tool), &call) {
                wrong.insert(format!("{file}: {call}: {why:?}"));
            }
        }
    }
    // A call in words, `notes {action:"release"`.
    for (tool, field, _) in listed_fields() {
        let schema = schema(&tool);
        for (file, text) in &texts {
            for call in text.split(&format!("{tool} {{")).skip(1) {
                let call = call.trim_start_matches('"');
                let Some(value) = call.strip_prefix(field.as_str()) else {
                    continue;
                };
                let value = value.trim_start_matches(['"', ':', ' ']);
                let word: &str = value.split(['"', '|', '}', ',', ' ']).next().unwrap_or("");
                if word.starts_with(|c: char| c.is_ascii_lowercase())
                    && validate_tool_input(&tool, schema, &json!({ &field: word })).is_err()
                {
                    wrong.insert(format!("{file}: {tool} {{{field}:\"{word}\"}}"));
                }
            }
        }
    }
    let wrong: Vec<String> = wrong.into_iter().collect();
    assert!(
        wrong.is_empty(),
        "refused by the tool list:\n{}",
        wrong.join("\n")
    );
}

/// The guides and the code's own texts under `folder`: no tests, no comments, and a string's `\"`
/// read as `"`.
fn read_texts(folder: &Path, texts: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(folder).expect("folder") {
        let path = entry.expect("entry").path();
        let name = path.display().to_string();
        if path.is_dir() {
            read_texts(&path, texts);
        } else if (name.ends_with(".rs") && !name.ends_with("tests.rs")) || name.ends_with(".md") {
            let text = std::fs::read_to_string(&path).expect("text");
            let code = text.split("#[cfg(test)]\nmod ").next().unwrap_or(&text);
            let said: Vec<&str> = (code.lines())
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect();
            texts.push((name, said.join("\n").replace("\\\"", "\"")));
        }
    }
}
