//! What a screen reader finds on each screen. gpui builds the tree VoiceOver reads only once a
//! screen reader connects; these tests connect one to an offscreen window and read that tree.

use serde_json::Value;

use crate::fixtures::{BASE_FIXTURES, DESIGN_FIXTURES, fixture};
use crate::shell::{KinoWorkspaceView, register_workspace_keybindings};
use crate::state::{AppState, OverlayState};
use crate::theme::BundledFonts;

/// Draws `state` with a screen reader connected and gives gpui's tree of what it can read.
fn tree(state: AppState, cx: &mut gpui::TestAppContext) -> Value {
    cx.update(register_workspace_keybindings);
    let (_, cx) = cx.add_window_view(|_, cx| {
        KinoWorkspaceView::with_exact_state(state, BundledFonts::default(), None, cx)
    });
    cx.simulate_resize(gpui::size(gpui::px(1440.0), gpui::px(900.0)));
    cx.simulate_accessibility_activation();
    let json = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.debug_a11y_tree_json()
    });
    serde_json::from_str(&json.expect("a tree once a screen reader is connected")).expect("json")
}

/// The words said for a node: its own name, else the text inside it.
fn spoken(nodes: &Value, key: &str) -> String {
    let node = &nodes[key];
    let said = |field: &str| {
        node["aria"][field]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let own = said("label");
    if !own.is_empty() {
        return own;
    }
    if ["Label", "Status"].contains(&node["aria"]["role"].as_str().unwrap_or("")) {
        return said("value");
    }
    let inside: Vec<String> = children(node)
        .map(|child| spoken(nodes, child))
        .filter(|words| !words.is_empty())
        .collect();
    inside.join(" ")
}

fn children(node: &Value) -> impl Iterator<Item = &str> {
    node["children"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// The tree as indented lines, in reading order.
fn outline(nodes: &Value, key: &str, depth: usize, out: &mut String) {
    let node = &nodes[key];
    let aria = &node["aria"];
    let mut line = format!(
        "{}{} \"{}\"",
        "  ".repeat(depth),
        aria["role"].as_str().unwrap_or("?"),
        spoken(nodes, key)
    );
    for field in ["value", "expanded", "selected", "toggled", "on_action"] {
        if !aria[field].is_null() {
            line.push_str(&format!(" {field}={}", aria[field]));
        }
    }
    out.push_str(&line);
    out.push('\n');
    for child in children(node) {
        outline(nodes, child, depth + 1, out);
    }
}

/// Every control a screen reader reaches says what it is, on every screen.
/// `KINO_SCREEN_READER_DIR=<dir>` also writes each screen's tree there as text.
#[gpui::test]
fn every_control_says_what_it_is(cx: &mut gpui::TestAppContext) {
    let keep = std::env::var_os("KINO_SCREEN_READER_DIR").map(std::path::PathBuf::from);
    let mut silent = Vec::new();
    for name in DESIGN_FIXTURES.iter().chain(BASE_FIXTURES) {
        let tree = tree(fixture(name).expect("fixture"), cx);
        let nodes = &tree["nodes"];
        if let Some(dir) = &keep {
            let mut text = String::new();
            outline(nodes, tree["root"].as_str().expect("root"), 0, &mut text);
            std::fs::create_dir_all(dir).expect("folder");
            std::fs::write(dir.join(format!("{name}.txt")), text).expect("write tree");
        }
        for (key, node) in nodes.as_object().expect("nodes") {
            let acts = node["aria"]["on_action"].is_array();
            if acts && spoken(nodes, key).is_empty() {
                silent.push(format!(
                    "  {name}: {} {} at {}",
                    node["aria"]["role"], node["element_id"], node["source_location"]
                ));
            }
        }
    }
    silent.sort();
    silent.dedup();
    assert!(
        silent.is_empty(),
        "controls with no name (add .aria_label):\n{}",
        silent.join("\n")
    );
}

/// Every node's role with the words said for it.
fn heard(tree: &Value) -> Vec<(String, String)> {
    let nodes = &tree["nodes"];
    let role = |node: &Value| node["aria"]["role"].as_str().unwrap_or("?").to_string();
    (nodes.as_object().expect("nodes").iter())
        .map(|(key, node)| (role(node), spoken(nodes, key)))
        .collect()
}

/// What a person can see but not press is read too: questions, answers, dialogs and news.
#[gpui::test]
fn questions_messages_dialogs_and_news_are_read(cx: &mut gpui::TestAppContext) {
    let said = |heard: &[(String, String)], role: &str, words: &str| {
        let found = heard.iter().any(|(r, w)| r == role && w.starts_with(words));
        assert!(found, "no {role} says {words:?} in {heard:#?}");
    };
    let waiting = heard(&tree(fixture("waiting").expect("fixture"), cx));
    said(&waiting, "Label", "The song ends 2 seconds too early.");
    said(&waiting, "Status", "The song ends 2 seconds too early.");
    said(&waiting, "Group", "You");
    said(&waiting, "Label", "The first cut is ready.");
    said(&waiting, "MultilineTextInput", "Or tell me something else");

    let mut state = fixture("populated").expect("fixture");
    state.overlay = OverlayState::Confirm {
        title: "Delete this video?".into(),
        detail: "It cannot be brought back.".into(),
        confirm_label: "Delete".into(),
        action_id: "delete".into(),
    };
    let asked = heard(&tree(state, cx));
    said(&asked, "Dialog", "Delete this video?");
    said(&asked, "Label", "It cannot be brought back.");
    said(&asked, "Button", "Delete");
}
