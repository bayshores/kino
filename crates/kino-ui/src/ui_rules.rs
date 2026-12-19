//! Layout rules every screen follows, checked by reading the crate's source as text: hover and
//! picks never move or resize a box (AGENTS.md, "UI stays put"). Each rule names the helper
//! that does it right. A line that must break a rule says why, on that line or the one above:
//! `// steady-layout: allow <reason>`.

use std::fs;
use std::path::Path;

const ALLOW: &str = "steady-layout: allow";

/// Events sent from `on_hover`, each with where it is shown to keep every box still. A new
/// hover that changes state must be added here with that proof (a `headless_render` steady
/// check, or why it takes no room).
const STEADY_HOVER_EVENTS: &[(&str, &str)] = &[
    (
        "PointAgentModels",
        "agent menu keeps one size: headless_render steady:agent-menu",
    ),
    (
        "HoverControl",
        "top bar names float below the buttons and take no room",
    ),
    ("HoverTool", "the tool card badge is absolutely placed"),
];

/// Calls whose first argument is an id that keeps motion state between frames.
const STATEFUL_CALLS: &[&str] = &[
    "tween(",
    "tween_on(",
    "presence(",
    "presence_w(",
    "presence_h(",
    "presence_keep(",
    "presence_keep_h(",
    "key_fade(",
    "hover_tween(",
    "hover_wash(",
    "text_swap(",
    "steady_rim(",
];

/// Names that mean "position in a list", not "which item".
const POSITION_NAMES: &[&str] = &["idx", "index", "i", "ix", "pos", "position", "row", "col"];

struct Source {
    file: String,
    lines: Vec<String>,
}

fn sources() -> Vec<Source> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files: Vec<_> = fs::read_dir(&dir)
        .expect("read src")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "rs"))
        .filter(|p| p.file_name().is_some_and(|n| n != "ui_rules.rs"))
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|path| Source {
            file: path.file_name().unwrap().to_string_lossy().into_owned(),
            lines: fs::read_to_string(&path)
                .expect("read source")
                .lines()
                .map(str::to_owned)
                .collect(),
        })
        .collect()
}

fn allowed(lines: &[String], i: usize) -> bool {
    lines[i].contains(ALLOW) || (i > 0 && lines[i - 1].contains(ALLOW))
}

fn is_comment(line: &str) -> bool {
    line.trim_start().starts_with("//")
}

/// Runs `find` over every line that is not a comment or allowed; returns "file:line: text".
fn hits(sources: &[Source], find: impl Fn(&[String], usize) -> bool) -> Vec<String> {
    let mut out = Vec::new();
    for source in sources {
        for i in 0..source.lines.len() {
            if is_comment(&source.lines[i]) || allowed(&source.lines, i) {
                continue;
            }
            if find(&source.lines, i) {
                out.push(format!(
                    "  {}:{}: {}",
                    source.file,
                    i + 1,
                    source.lines[i].trim()
                ));
            }
        }
    }
    out
}

fn assert_none(rule: &str, found: Vec<String>) {
    assert!(found.is_empty(), "{rule}\n{}", found.join("\n"));
}

/// The lines of the call or closure that starts on line `i`, up to the first that closes it.
fn block(lines: &[String], i: usize, most: usize) -> &[String] {
    let end = (i..lines.len().min(i + most))
        .find(|&j| j > i && lines[j].contains("})"))
        .map_or(lines.len().min(i + most), |j| j + 1);
    &lines[i..end]
}

/// Whether a condition only reads the theme (matte or glass): switching themes redraws the whole
/// window, so a different weight or border there moves nothing while someone points or picks.
fn theme_only(condition: &str) -> bool {
    let rest = condition
        .replace("crate::theme::matte_look()", "")
        .replace("matte_look()", "")
        .replace("matte", "")
        .replace(['!', '(', ')', '&', '|'], "");
    rest.trim().is_empty()
}

/// R1: a weight picked by a state, written straight on an element.
fn weight_flip(lines: &[String], i: usize) -> bool {
    let line = &lines[i];
    line.match_indices("font_weight(if ").any(|(at, _)| {
        let condition = line[at + "font_weight(if ".len()..]
            .split(" {")
            .next()
            .unwrap_or_default();
        !theme_only(condition)
    })
}

/// R2: a border added or removed by a condition (`.when(..., |el| el.border_1())`).
fn border_toggle(lines: &[String], i: usize) -> bool {
    let line = &lines[i];
    let Some(at) = line.find(".when(").or_else(|| line.find(".when_some(")) else {
        return false;
    };
    let condition = line[at..]
        .split_once('(')
        .map_or("", |(_, rest)| rest.split(", |").next().unwrap_or(rest));
    !theme_only(condition) && block(lines, i, 6).iter().any(|l| adds_border(l))
}

/// Whether `line` sets a border width (`border_1()`, `border_t_1()`, `border_0()`...).
fn adds_border(line: &str) -> bool {
    line.match_indices(".border_").any(|(at, _)| {
        let rest = &line[at + ".border_".len()..];
        let Some(name) = rest.split('(').next() else {
            return false;
        };
        let width = name
            .strip_prefix(|c: char| "tblrxy".contains(c))
            .and_then(|n| n.strip_prefix('_'))
            .unwrap_or(name);
        !width.is_empty() && width.chars().all(|c| c.is_ascii_digit())
    })
}

/// R3: a width or height worked out from how many items there are.
fn size_from_count(lines: &[String], i: usize) -> bool {
    let line = &lines[i];
    let sizes = [".w(", ".min_w(", ".max_w(", ".h(", ".min_h(", ".max_h("];
    sizes.iter().any(|s| line.contains(s))
        && [".len()", ".count()", "stops as f32"]
            .iter()
            .any(|n| line.contains(n))
}

/// R4: events a hover sends that are not on the steady list.
fn unlisted_hover_events(lines: &[String], i: usize) -> Vec<String> {
    if !lines[i].contains(".on_hover(") {
        return Vec::new();
    }
    let mut events = Vec::new();
    for line in block(lines, i, 8) {
        for (at, _) in line.match_indices("Event::") {
            let name: String = line[at + "Event::".len()..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !STEADY_HOVER_EVENTS.iter().any(|(e, _)| *e == name) {
                events.push(name);
            }
        }
    }
    events
}

/// R5: motion state kept under a list position, so it follows the slot instead of the item.
fn id_by_position(lines: &[String], i: usize) -> bool {
    let line = &lines[i];
    STATEFUL_CALLS.iter().any(|call| {
        line.match_indices(call).any(|(at, _)| {
            let after = &line[at + call.len()..];
            let Some(tuple) = after.strip_prefix('(') else {
                return false;
            };
            let Some(inside) = tuple.split(')').next() else {
                return false;
            };
            inside
                .rsplit(',')
                .next()
                .is_some_and(|last| POSITION_NAMES.contains(&last.trim()))
                && inside.contains(',')
        })
    })
}

#[test]
fn picked_words_keep_their_width() {
    assert_none(
        "R1: a weight that follows a state changes the words' width and shoves their \
         neighbors. Use components::steady_weight / steady_words with picked_weight.",
        hits(&sources(), weight_flip),
    );
}

#[test]
fn borders_are_never_toggled_by_state() {
    assert_none(
        "R2: a border added by a condition moves the content by its width. Always draw it and \
         fade its color, or use components::steady_rim.",
        hits(&sources(), border_toggle),
    );
}

#[test]
fn sizes_never_follow_item_counts() {
    assert_none(
        "R3: a box sized by how many items it holds grows and shrinks as they change. Give it \
         one size (let the items share it, or scroll).",
        hits(&sources(), size_from_count),
    );
}

#[test]
fn every_hover_state_has_a_steady_check() {
    let mut found = Vec::new();
    for source in sources() {
        for i in 0..source.lines.len() {
            if allowed(&source.lines, i) {
                continue;
            }
            for event in unlisted_hover_events(&source.lines, i) {
                found.push(format!("  {}:{}: {event}", source.file, i + 1));
            }
        }
    }
    assert_none(
        "R4: a hover that changes state can move things. Prove it does not (a headless_render \
         steady check) and add it to ui_rules::STEADY_HOVER_EVENTS.",
        found,
    );
}

#[test]
fn motion_state_follows_items_not_slots() {
    assert_none(
        "R5: motion state keyed by a list position jumps to another item when the list changes. \
         Key it by the item's id.",
        hits(&sources(), id_by_position),
    );
}

#[test]
fn each_rule_catches_its_pattern() {
    let lines = |s: &str| s.lines().map(str::to_owned).collect::<Vec<_>>();
    let bold = lines(".font_weight(if active { FontWeight::BOLD } else { FontWeight::MEDIUM })");
    assert!(weight_flip(&bold, 0));
    let rim = lines(".when(selected, |el| {\n    el.border_1().border_color(rim)\n})");
    assert!(border_toggle(&rim, 0));
    let tint = lines(".when(selected, |el| el.border_color(rim))");
    assert!(!border_toggle(&tint, 0));
    let theme = lines(".when(!crate::theme::matte_look(), |el| el.border_1())");
    assert!(!border_toggle(&theme, 0));
    let count = lines(".min_w(px(stops as f32 * 58.0))");
    assert!(size_from_count(&count, 0));
    let hover = lines(".on_hover(move |over, _, _| {\n    h(StageEvent::ShowPanel(*over));\n})");
    assert_eq!(unlisted_hover_events(&hover, 0), vec!["ShowPanel"]);
    let slot = lines("tween_on((\"chip-tone\", idx), active, move |t| {");
    assert!(id_by_position(&slot, 0));
    let item = lines("tween_on((\"chip-tone\", shot.id), active, move |t| {");
    assert!(!id_by_position(&item, 0));
    let mut allowed_line = bold.clone();
    allowed_line[0].push_str(" // steady-layout: allow fixed-width cell");
    assert!(allowed(&allowed_line, 0));
}
