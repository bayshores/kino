//! The one list of ops `edit` takes. The check for unknown ops, `library {topic:"op"}` and the
//! dispatch in `edit` all read it. A new op goes into [`OPS`], its fields into
//! `skills/kino/references/fields.md` and an example into `op_examples.json`: tests fail for an op
//! that has one of these and not the others.

use std::sync::LazyLock;

use kino_ops::ENGINE_OPERATION_TYPES;

/// The code that runs an op.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Runner {
    /// `kino_ops::apply_operations`, straight on the document.
    Engine,
    /// `doc_ops`: becomes engine ops, read from the document.
    Doc,
    /// `scene_ops`: scenes and layers from recipes and moves.
    Scene,
    /// `layout_ops`: places layers by slots and by each other.
    Layout,
    /// `blocks_bridge`: drawn marks, placing and dealt decks.
    Block,
    /// `reach_ops`: needs files, sounds, fonts or another project.
    Reach,
    /// `footage_compose`: a whole scene from footage.
    Footage,
    /// `timeline_ops`, through `reach_ops`.
    Timeline,
    /// `stage_op` and `camera_op`, through `reach_ops`.
    Stage,
}

impl Runner {
    /// Whether `reach_ops` prepares the op, and applies it unless `edit` has a branch of its own.
    pub(crate) fn reaches(self) -> bool {
        matches!(
            self,
            Self::Reach | Self::Footage | Self::Timeline | Self::Stage
        )
    }
}

/// Every op by what runs it. The first row that has an op wins: `frame_shot` measures the picture
/// here, and the engine's own is what that sends on.
const OPS: &[(Runner, &[&str])] = &[
    (Runner::Doc, &["set_font", "pick_variant"]),
    (
        Runner::Scene,
        &[
            "move",
            "recipe",
            "transition",
            "compose",
            "format",
            "variants",
            "apply_look",
        ],
    ),
    (
        Runner::Layout,
        &["place", "align", "snap", "distribute", "stack", "fit"],
    ),
    (
        Runner::Block,
        &["deal_deck", "doodle", "splatter", "hatch", "pen"],
    ),
    (
        Runner::Reach,
        &[
            // Other projects and the workspace.
            "copy_layers",
            "copy_scene",
            "copy_animations",
            "apply_easing",
            "apply_text_effect",
            "use_piece",
            "duplicate_layers",
            "split_layer",
            "multi_transform",
            "import_svg",
            "trace_image",
            "borrow_rhythm",
            "make_sound",
            "credit",
            "shoot",
            "bend_time",
            // The project's own kit.
            "set_brand",
            "remove_brand",
            "source",
            "split_image",
            "frame",
            "mark_subject",
            "frame_shot",
            "lift_dark",
            "deblock_upscaled",
            "match_references",
            "board",
            "match_color",
            "match_cut",
            "isolate_voice",
            // Footage, measured on this computer.
            "track",
            "pin",
            "stabilize",
            "cut_out",
            "depth",
            "lip_sync",
            "pose",
        ],
    ),
    (Runner::Footage, &[crate::footage_compose::OP]),
    (
        Runner::Timeline,
        &[
            "set_cue",
            "remove_cue",
            "make_template",
            "use_template",
            "retime",
            "shift",
        ],
    ),
    (Runner::Stage, &["add_side", "stand", "fly_to", "focus_on"]),
    (Runner::Engine, ENGINE_OPERATION_TYPES),
];

/// Other words for an op: the op, the type of layer an `add_layer` word makes, and the words.
const OTHER_NAMES: &[(&str, Option<&str>, &[&str])] = &[
    (
        "add_layer",
        Some("text"),
        &["add_text", "add_title", "add_label"],
    ),
    (
        "add_layer",
        Some("rectangle"),
        &[
            "add_rectangle",
            "add_rect",
            "add_box",
            "add_shape",
            "add_square",
        ],
    ),
    (
        "add_layer",
        Some("ellipse"),
        &["add_ellipse", "add_circle", "add_oval"],
    ),
    ("add_layer", Some("star"), &["add_star"]),
    ("add_layer", Some("path"), &["add_path", "add_line"]),
    (
        "add_layer",
        Some("image"),
        &["add_image", "add_picture", "add_photo", "add_logo"],
    ),
    ("add_layer", Some("video"), &["add_video"]),
    (
        "add_layer",
        Some("audio"),
        &["add_audio", "add_music", "add_sound"],
    ),
    ("add_layer", Some("group"), &["add_group"]),
    ("add_layer", None, &["create_layer", "new_layer"]),
    (
        "add_animation",
        None,
        &["animate", "add_anim", "create_animation"],
    ),
    (
        "update_layer",
        None,
        &[
            "edit_layer",
            "modify_layer",
            "change_layer",
            "set_layer",
            "set_text",
            "update_text",
            "edit_text",
        ],
    ),
    (
        "delete_layer",
        None,
        &["remove_layer", "delete_layers", "remove_layers"],
    ),
    (
        "update_animation",
        None,
        &["edit_animation", "modify_animation"],
    ),
    ("delete_animation", None, &["remove_animation"]),
    ("add_scene", None, &["create_scene", "new_scene"]),
    ("delete_scene", None, &["remove_scene"]),
    ("update_scene", None, &["edit_scene", "set_scene"]),
    (
        "add_captions",
        None,
        &["generate_captions", "auto_captions", "add_subtitles"],
    ),
    (
        "duplicate_layers",
        None,
        &["duplicate_layer", "duplicate", "copy_layer"],
    ),
    ("group_layers", None, &["group"]),
    ("ungroup_layer", None, &["ungroup"]),
    ("match_color", None, &["color_match"]),
];

/// How an op names the layers it works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayersNamed {
    /// `layer`: a list of them is that many ops.
    One,
    /// `layers`: a single `layer` is a list of one.
    List,
}

/// The ops that take only one of the two; the rest take either, or no layer.
const LAYERS_NAMED: &[(LayersNamed, &[&str])] = &[
    (
        LayersNamed::One,
        &[
            "delete_layer",
            "add_animation",
            "convert_to_shape",
            "outline_text",
            "ungroup_layer",
            "remove_mask",
            "detach_component",
        ],
    ),
    (
        LayersNamed::List,
        &[
            "place",
            "align",
            "snap",
            "distribute",
            "stack",
            "fit",
            "align_layers",
            "group_layers",
            "create_mask",
            "move_layers",
            "duplicate_layers",
            "update_layers",
            "set_layer_flags",
        ],
    ),
];

/// The ops on the whole project: the open scene is not filled in for them.
const NO_SCENE: &[&str] = &[
    "rename_project",
    "update_project",
    "waive_check",
    "unwaive_check",
    "add_scene",
    "set_cues",
    "set_data",
    "set_code",
    "add_sequence",
    "deal_deck",
];

pub(crate) fn layers_named(op: &str) -> Option<LayersNamed> {
    let mut rows = LAYERS_NAMED.iter();
    let (named, _) = rows.find(|(_, ops)| ops.contains(&op))?;
    Some(*named)
}

/// Whether `op` works in one scene, the open one when it names none.
pub(crate) fn has_a_scene(op: &str) -> bool {
    !NO_SCENE.contains(&op)
}

/// What runs `op`; `None` for a name that is no op.
pub(crate) fn runner(op: &str) -> Option<Runner> {
    OPS.iter()
        .find(|(_, ops)| ops.contains(&op))
        .map(|(runner, _)| *runner)
}

/// Every op `edit` takes, in order of name.
pub(crate) fn all_known_ops() -> &'static [String] {
    static ALL: LazyLock<Vec<String>> = LazyLock::new(|| {
        let mut ops: Vec<String> = OPS
            .iter()
            .flat_map(|(_, ops)| ops.iter().map(|op| (*op).to_string()))
            .collect();
        ops.sort();
        ops.dedup();
        ops
    });
    &ALL
}

/// The op a word names: an op's own name in any spelling, or another word for it.
pub(crate) fn known_op(word: &str) -> Option<&'static str> {
    let snake = to_snake_case(word);
    let own = all_known_ops().iter().find(|op| **op == snake);
    own.map(String::as_str)
        .or_else(|| op_alias(&snake).map(|(op, _)| op))
}

/// The op another word stands for, and the type of layer it makes.
pub(crate) fn op_alias(snake: &str) -> Option<(&'static str, Option<&'static str>)> {
    OTHER_NAMES
        .iter()
        .find(|(_, _, words)| words.contains(&snake))
        .map(|(op, layer_type, _)| (*op, *layer_type))
}

pub(crate) fn to_snake_case(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    let mut prev_lower_or_digit = false;
    for ch in raw.trim().chars() {
        if ch == '-' || ch == ' ' {
            if !out.ends_with('_') {
                out.push('_');
            }
            prev_lower_or_digit = false;
        } else if ch.is_ascii_uppercase() {
            if prev_lower_or_digit && !out.ends_with('_') {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            prev_lower_or_digit = false;
        } else {
            out.push(ch.to_ascii_lowercase());
            prev_lower_or_digit = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;

    use super::*;

    /// The functions that run ops; the others only describe or prepare them.
    const RUNS: &[&str] = &[
        "apply",
        "expand",
        "expand_block_op",
        "expand_doc_op",
        "apply_agent_ops_all",
        "apply_single_operation",
        "apply_audio_caption_operation",
        "apply_animation_group_op",
    ];

    fn quoted(text: &str) -> Vec<String> {
        text.split('"')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect()
    }

    /// The ops one source file names: `op_type == "x"`, and the arms of a `match` on an op's type.
    /// Each comes with the function that names it.
    fn ops_named_in(source: &str) -> Vec<(String, String)> {
        let mut found = Vec::new();
        // The functions a line is in, one inside the other, each with its indent.
        let mut inside: Vec<(usize, String)> = Vec::new();
        let mut arms = None;
        for line in source.lines() {
            let text = line.trim_start();
            let indent = line.len() - text.len();
            if let Some((before, after)) = text.split_once("fn ")
                && (before.is_empty() || before.starts_with("pub") || before == "async ")
            {
                let name = |c: char| c.is_ascii_alphanumeric() || c == '_';
                inside.push((indent, after.chars().take_while(|c| name(*c)).collect()));
            }
            if text == "}" && inside.last().is_some_and(|(at, _)| *at == indent) {
                inside.pop();
            }
            let function = inside.last().map_or("", |(_, name)| name);
            let mut names = Vec::new();
            for word in [
                "op_type == \"",
                "op_type != \"",
                "op_name == \"",
                "op_name != \"",
            ] {
                let compared = line.split(word).skip(1);
                names.extend(compared.filter_map(|rest| Some(rest.split_once('"')?.0.to_string())));
            }
            if arms == Some(indent) && text.starts_with('}') {
                arms = None;
            }
            if arms.is_some_and(|start| indent == start + 4)
                && (text.starts_with('"') || text.starts_with("| \""))
            {
                let pattern = text.split("=>").next().unwrap_or(text);
                names.extend(quoted(pattern.split(" if ").next().unwrap_or(pattern)));
            }
            if text.ends_with('{')
                && text.contains("match ")
                && (text.contains("match op_type") || text.contains("\"type\")"))
            {
                arms = Some(indent);
            }
            found.extend(names.into_iter().map(|name| (name, function.to_string())));
        }
        found
    }

    fn sources(folder: &Path, found: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(folder).expect("source folder") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs")
                && !path.to_string_lossy().ends_with("tests.rs")
            {
                let text = std::fs::read_to_string(&path).expect("source");
                let code = text.split("#[cfg(test)]\nmod ").next().unwrap_or(&text);
                found.push((path.display().to_string(), code.to_string()));
            }
        }
    }

    #[test]
    fn every_op_the_code_handles_is_listed_and_every_listed_op_runs() {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut files = Vec::new();
        sources(&crates.join("kino-agent/src"), &mut files);
        sources(&crates.join("kino-ops/src"), &mut files);
        // `edit` names this one by its constant.
        let mut runs = BTreeSet::from([crate::footage_compose::OP.to_string()]);
        let mut unlisted: BTreeMap<String, String> = BTreeMap::new();
        for (path, code) in &files {
            for (op, function) in ops_named_in(code) {
                if runner(&op).is_none() {
                    unlisted.insert(op.clone(), format!("{function} in {path}"));
                }
                if RUNS.contains(&function.as_str()) {
                    runs.insert(op);
                }
            }
        }
        assert!(
            unlisted.is_empty(),
            "handled, but not in op_list::OPS: {unlisted:?}"
        );
        let idle: Vec<&String> = all_known_ops()
            .iter()
            .filter(|op| !runs.contains(*op))
            .collect();
        assert!(idle.is_empty(), "listed, but nothing runs them: {idle:?}");
    }

    #[test]
    fn an_op_has_one_runner_and_another_word_names_one_listed_op() {
        let mut twice = Vec::new();
        let mut seen = BTreeSet::new();
        for op in OPS.iter().flat_map(|(_, ops)| ops.iter()) {
            if !seen.insert(*op) {
                twice.push(*op);
            }
        }
        assert_eq!(twice, ["frame_shot"]);
        assert_eq!(runner("frame_shot"), Some(Runner::Reach));
        for (op, _, words) in OTHER_NAMES {
            assert!(runner(op).is_some(), "{op} is no op");
            for word in *words {
                assert!(seen.insert(word), "{word} names two things");
                assert_eq!(known_op(word), Some(*op));
            }
        }
    }

    #[test]
    fn every_fact_is_of_a_listed_op() {
        let mut seen = BTreeSet::new();
        for op in LAYERS_NAMED.iter().flat_map(|(_, ops)| ops.iter()) {
            assert!(seen.insert(*op), "{op} names its layers in two ways");
        }
        for op in seen.iter().chain(NO_SCENE) {
            assert!(runner(op).is_some(), "{op} is no op");
        }
        assert!(has_a_scene("add_layer") && !has_a_scene("add_scene"));
    }

    /// The examples load into a map: of two for one op, only the last would ever show.
    #[test]
    fn an_op_has_one_example() {
        let mut seen = BTreeSet::new();
        let examples: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("op_examples.json")).expect("examples");
        let ops = examples.iter().map(|one| one["op"].as_str().expect("op"));
        let twice: Vec<&str> = ops.filter(|op| !seen.insert(*op)).collect();
        assert!(twice.is_empty(), "two examples: {twice:?}");
    }
}
