//! Exact ten-tool MCP catalog, `compactTool` / `compactSchema` byte ordering, token budget
//! measurement, `keepUnknownKeys` handling, `schemaRefusal` formatting, and `x-kino-tools`
//! hot-reload helpers.

use std::collections::HashSet;

use kino_agent::{ToolResponse, ToolVerb};
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Serialize, Serializer};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::preview::{PREVIEW_TOOL, PREVIEW_URI};
use crate::session::{estimate_json_tokens, estimate_text_tokens};

/// Maximum estimated token budget for the MCP `tools/list` response.
pub const TOOL_LIST_TOKEN_BUDGET: usize = 5_800;

/// Maximum character length Claude Code displays for server `instructions`.
pub const INSTRUCTIONS_CHAR_LIMIT: usize = 4_096;

/// Notice appended once when `x-kino-tools` detects an update and reloads tools live.
pub const RELOADED_LINE: &str =
    "kino was updated: its tools were reloaded, so new modes and actions work now.";

/// Notice appended when `x-kino-tools` detects an update that could not be fetched.
pub const RECONNECT_LINE: &str = "kino was updated; reconnect the kino MCP server (/mcp in Claude Code) to get the new tools. Until then the kino command takes the same call (kino look mode=critique).";

/// The 23 `notes` actions an agent may send (matches `backend/agent/actions.mjs`).
pub const NOTES_ACTIONS: &[&str] = &[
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

/// The 20 `library` topics (matches `backend/agent/actions.mjs`).
pub const LIBRARY_TOPICS: &[&str] = &[
    "topics",
    "op",
    "rules",
    "search",
    "easings",
    "presets",
    "fonts",
    "media",
    "sounds",
    "music",
    "effects",
    "text-effects",
    "blocks",
    "moves",
    "guide",
    "inspire",
    "soundtrack",
    "footage",
    "techniques",
    "formats",
];

/// The 3 `library inspire` search kinds (matches `backend/agent/actions.mjs`).
pub const SEARCH_KINDS: &[&str] = &["videos", "shorts", "sounds"];

/// The 18 `look` modes.
pub const LOOK_MODES: &[&str] = &[
    "sheet",
    "review",
    "frame",
    "frames",
    "motion",
    "zoom",
    "strip",
    "compare",
    "changed",
    "variants",
    "try",
    "source",
    "board",
    "heroes",
    "reference",
    "versus",
    "viewer",
    "critique",
];

/// The 6 tools that preserve unknown input keys instead of stripping them.
pub const KEEP_UNKNOWN_KEYS_TOOLS: &[&str] =
    &["edit", "look", "render", "library", "notes", "project"];

/// The 4 tools that load up front in Claude Code (`_meta["anthropic/alwaysLoad"] = true`).
pub const ALWAYS_LOAD_TOOLS: &[&str] = &["status", "edit", "check", "look"];

/// Server instructions returned during `initialize` (stays under 4,096 characters).
pub const AGENT_INSTRUCTIONS: &str = concat!(
    "kino makes motion videos: animated promos, social clips, explainers, title cards, logo animations, kinetic text and captions, rendered to MP4, GIF, WebM, MOV, PNG or Lottie. Use kino's tools whenever the person wants a video or animation made, changed, checked or exported. The loop: mcp__kino__status (read the open project) → mcp__kino__edit (all changes for a step in one call) → mcp__kino__check (quality gates) → mcp__kino__look (see rendered frames) → mcp__kino__render (export the file).\n\n",
    "Load the other tools by searching for them when needed: mcp__kino__project (create, open, import media and fonts, share), mcp__kino__library (exact op fields, easings, fonts, recipes), mcp__kino__inspect (exact layer details), mcp__kino__history (undo a turn, restore a version) and mcp__kino__notes (the plan and the person's notes). Installed as a plugin, the names start with mcp__plugin_kino_kino__ instead.\n\n",
    "How to work:\n",
    "- Start with status, and deal with notes in its inbox first. A person may be watching in the kino app and can leave notes, approve or undo.\n",
    "- New video: project create, then the brief from the chat (notes brief; library guide direction), then notes set_plan with a few steps; set_plan {done:[n]} ticks one off.\n",
    "- Every answer ends with next: the most likely next call, written out. When unsure, send it as it is; put your own words where it has <angle brackets>.\n",
    "- Read each edit's receipt instead of calling status again. Refer to layers, scenes and animations by name or code (L1, s1, A1).\n",
    "- A refused edit saves nothing: its next call resends it with the fix (retry and fix).\n",
    "- Check errors (in a real edit, warnings too, but not taste ones) block a final render; check fix:\"auto\" applies the safe fixes.\n",
    "- Ask each stop when status next: names it (notes checkpoint). A stop may answer waiting_for_you: send its ask to the person and end your turn. Until they answer, that project's writes answer {waiting}; record their reply with notes answer.\n",
    "- A question for the person with 2 to 4 answers (a length, a song, a wording) goes in the app, not the chat: notes {action:\"ask\", question, options:[{name, detail}], recommend:\"A\"}, then notes {action:\"ask\", id} waits for their answer.\n",
    "- Look once per pass, then look mode:\"changed\" after fixes. Before a final render, look mode:\"review\" until every moment is reviewed, and fix what it shows.\n",
    "- Media belongs to the person: prefer their own files and licensed CC or Commons sources. Only import external URLs or third-party clips they provide or ask for, and keep source credits with each file so they can review rights before publishing.\n",
    "- Footage: look mode:\"source\" shows every clip (never FFmpeg sheets, grabs or re-encodes). To crop it to another shape, look source on its layer first, then mark the subject (library guide framing).\n",
    "- Unsure of an op's fields: library topic:\"op\". Without the kino skill: library topic:\"guide\".\n",
    "- If a tool says kino is not running, ask the person to open the kino app.\n",
    "- Every tool takes why (a few words: the reason for this call) and next (what you do after it); the person watching sees them. project defaults to the open one; scene is a name or code (s1)."
);

/// Extra instruction paragraph included when `claude/channel` notifications are enabled.
pub const CHANNEL_INSTRUCTIONS: &str = "Notes from the person watching the kino dashboard arrive as <channel source=\"kino\" project=\"…\" note_id=\"N1\">. Read the note, act on it with the kino tools, then answer with notes {action:\"reply\" or \"resolve\", id, project}. Share-link comments arrive the same way with comment_id; answer them as the line says.";

const SCHEMA_KEY_ORDER: &[&str] = &[
    "type",
    "description",
    "enum",
    "const",
    "default",
    "minimum",
    "exclusiveMinimum",
    "maximum",
    "exclusiveMaximum",
    "minLength",
    "maxLength",
    "pattern",
    "format",
    "minItems",
    "maxItems",
    "items",
    "properties",
    "required",
    "additionalProperties",
    "anyOf",
    "oneOf",
    "allOf",
];

const TOOL_KEY_ORDER: &[&str] = &[
    "name",
    "title",
    "description",
    "inputSchema",
    "outputSchema",
    "annotations",
    "execution",
    "_meta",
];

const HINT_ORDER: &[&str] = &[
    "title",
    "readOnlyHint",
    "destructiveHint",
    "idempotentHint",
    "openWorldHint",
];

const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const MIN_SAFE_INTEGER: i64 = -9_007_199_254_740_991;

/// Ordered JSON AST that preserves exact key ordering when serialized without requiring
/// `serde_json/preserve_order`.
#[derive(Debug, Clone, PartialEq)]
pub enum JsonNode {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Array(Vec<JsonNode>),
    Object(Vec<(String, JsonNode)>),
}

impl Serialize for JsonNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            JsonNode::Null => serializer.serialize_unit(),
            JsonNode::Bool(v) => serializer.serialize_bool(*v),
            JsonNode::Int(v) => serializer.serialize_i64(*v),
            JsonNode::Float(v) => serializer.serialize_f64(*v),
            JsonNode::Str(v) => serializer.serialize_str(v),
            JsonNode::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            JsonNode::Object(entries) => {
                let mut map = serializer.serialize_map(Some(entries.len()))?;
                for (k, v) in entries {
                    map.serialize_entry(k, v)?;
                }
                map.end()
            }
        }
    }
}

impl JsonNode {
    pub fn obj(entries: Vec<(&str, JsonNode)>) -> Self {
        JsonNode::Object(
            entries
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
        )
    }

    pub fn s(value: &str) -> Self {
        JsonNode::Str(value.to_string())
    }

    pub fn str_array(values: &[&str]) -> Self {
        JsonNode::Array(values.iter().map(|v| JsonNode::s(v)).collect())
    }

    /// Serialize this node to a compact JSON string preserving key order.
    pub fn to_json_string(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "null".to_string())
    }

    /// Convert to a [`Box<RawValue>`] for verbatim inclusion in JSON-RPC responses.
    pub fn to_raw_value(&self) -> Result<Box<RawValue>, serde_json::Error> {
        RawValue::from_string(serde_json::to_string(self)?)
    }

    /// Convert a standard `serde_json::Value` into a `JsonNode`.
    pub fn from_value(value: &Value) -> Self {
        match value {
            Value::Null => JsonNode::Null,
            Value::Bool(b) => JsonNode::Bool(*b),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    JsonNode::Int(i)
                } else if let Some(f) = n.as_f64() {
                    JsonNode::Float(f)
                } else {
                    JsonNode::Null
                }
            }
            Value::String(s) => JsonNode::Str(s.clone()),
            Value::Array(items) => JsonNode::Array(items.iter().map(Self::from_value).collect()),
            Value::Object(map) => JsonNode::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), Self::from_value(v)))
                    .collect(),
            ),
        }
    }

    /// Look up a field by name if this node is an object.
    pub fn get(&self, key: &str) -> Option<&JsonNode> {
        match self {
            JsonNode::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Return string contents if this node is a `Str`.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonNode::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn is_empty_object(&self) -> bool {
        matches!(self, JsonNode::Object(entries) if entries.is_empty())
    }

    fn is_plain_string_schema(&self) -> bool {
        matches!(
            self,
            JsonNode::Object(entries)
                if entries.len() == 1
                    && entries[0].0 == "type"
                    && matches!(&entries[0].1, JsonNode::Str(s) if s == "string")
        )
    }
}

fn order_keys<'a>(
    entries: &'a [(String, JsonNode)],
    order: &[&str],
) -> Vec<&'a (String, JsonNode)> {
    let mut sorted: Vec<&(String, JsonNode)> = entries.iter().collect();
    sorted.sort_by(|(a, _), (b, _)| {
        let ra = order.iter().position(|&k| k == a).unwrap_or(order.len());
        let rb = order.iter().position(|&k| k == b).unwrap_or(order.len());
        ra.cmp(&rb).then_with(|| a.cmp(b))
    });
    sorted
}

/// Remove redundant JSON Schema keywords and emit keys in `SCHEMA_KEY_ORDER` (preserving
/// declared property order under `properties`). Matches `compactSchema` in `tools.mjs`.
pub fn compact_schema(node: &JsonNode) -> JsonNode {
    let JsonNode::Object(entries) = node else {
        return node.clone();
    };
    let mut out = Vec::with_capacity(entries.len());
    for (key, value) in order_keys(entries, SCHEMA_KEY_ORDER) {
        if key == "$schema" {
            continue;
        }
        if key == "maximum" && matches!(value, JsonNode::Int(v) if *v == MAX_SAFE_INTEGER) {
            continue;
        }
        if key == "minimum" && matches!(value, JsonNode::Int(v) if *v == MIN_SAFE_INTEGER) {
            continue;
        }
        if key == "propertyNames" && value.is_plain_string_schema() {
            continue;
        }
        if key == "additionalProperties" && value.is_empty_object() {
            continue;
        }
        let next_val = match key.as_str() {
            "items" | "additionalProperties" | "propertyNames" | "not" | "contains" => {
                match value {
                    JsonNode::Array(items) => {
                        JsonNode::Array(items.iter().map(compact_schema).collect())
                    }
                    _ => compact_schema(value),
                }
            }
            "anyOf" | "oneOf" | "allOf" | "prefixItems" => match value {
                JsonNode::Array(items) => {
                    JsonNode::Array(items.iter().map(compact_schema).collect())
                }
                _ => value.clone(),
            },
            "properties" | "$defs" | "definitions" | "patternProperties" => match value {
                JsonNode::Object(props) => JsonNode::Object(
                    props
                        .iter()
                        .map(|(name, child)| (name.clone(), compact_schema(child)))
                        .collect(),
                ),
                _ => value.clone(),
            },
            _ => value.clone(),
        };
        out.push((key.clone(), next_val));
    }
    JsonNode::Object(out)
}

/// Compact one MCP tool definition into `TOOL_KEY_ORDER` and `HINT_ORDER`.
/// Matches `compactTool` in `tools.mjs`.
pub fn compact_tool(tool: &JsonNode) -> JsonNode {
    let JsonNode::Object(entries) = tool else {
        return tool.clone();
    };
    let mut out = Vec::with_capacity(entries.len());
    for (key, value) in order_keys(entries, TOOL_KEY_ORDER) {
        if key == "execution"
            && matches!(
                value,
                JsonNode::Object(exec_entries)
                    if exec_entries.len() == 1
                        && exec_entries[0].0 == "taskSupport"
                        && matches!(&exec_entries[0].1, JsonNode::Str(s) if s == "forbidden")
            )
        {
            continue;
        }
        let next_val = match key.as_str() {
            "inputSchema" | "outputSchema" => compact_schema(value),
            "annotations" => match value {
                JsonNode::Object(hints) => JsonNode::Object(
                    order_keys(hints, HINT_ORDER)
                        .into_iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                ),
                _ => value.clone(),
            },
            _ => value.clone(),
        };
        out.push((key.clone(), next_val));
    }
    JsonNode::Object(out)
}

fn reads_hints() -> JsonNode {
    JsonNode::obj(vec![
        ("readOnlyHint", JsonNode::Bool(true)),
        ("destructiveHint", JsonNode::Bool(false)),
        ("idempotentHint", JsonNode::Bool(true)),
        ("openWorldHint", JsonNode::Bool(false)),
    ])
}

fn writes_hints() -> JsonNode {
    JsonNode::obj(vec![
        ("readOnlyHint", JsonNode::Bool(false)),
        ("destructiveHint", JsonNode::Bool(false)),
        ("idempotentHint", JsonNode::Bool(false)),
        ("openWorldHint", JsonNode::Bool(false)),
    ])
}

fn can_lose_data_hints() -> JsonNode {
    JsonNode::obj(vec![
        ("readOnlyHint", JsonNode::Bool(false)),
        ("destructiveHint", JsonNode::Bool(true)),
        ("idempotentHint", JsonNode::Bool(false)),
        ("openWorldHint", JsonNode::Bool(false)),
    ])
}

fn str_prop() -> JsonNode {
    JsonNode::obj(vec![("type", JsonNode::s("string"))])
}

fn str_prop_desc(desc: &str) -> JsonNode {
    JsonNode::obj(vec![
        ("type", JsonNode::s("string")),
        ("description", JsonNode::s(desc)),
    ])
}

fn bool_prop() -> JsonNode {
    JsonNode::obj(vec![("type", JsonNode::s("boolean"))])
}

fn bool_prop_desc(desc: &str) -> JsonNode {
    JsonNode::obj(vec![
        ("type", JsonNode::s("boolean")),
        ("description", JsonNode::s(desc)),
    ])
}

fn int_min(min: i64) -> JsonNode {
    JsonNode::obj(vec![
        ("type", JsonNode::s("integer")),
        ("minimum", JsonNode::Int(min)),
    ])
}

fn num_min(min: i64) -> JsonNode {
    JsonNode::obj(vec![
        ("type", JsonNode::s("number")),
        ("minimum", JsonNode::Int(min)),
    ])
}

fn obj_schema(mut properties: Vec<(&str, JsonNode)>, required: &[&str]) -> JsonNode {
    properties.push(("why", str_prop()));
    properties.push(("next", str_prop()));
    let mut entries = vec![
        ("type", JsonNode::s("object")),
        ("properties", JsonNode::obj(properties)),
    ];
    if !required.is_empty() {
        entries.push(("required", JsonNode::str_array(required)));
    }
    JsonNode::obj(entries)
}

/// Build the exact ten default MCP tool definitions in canonical byte order.
pub fn default_agent_tools() -> Vec<JsonNode> {
    let tools = vec![
        // 1. status
        JsonNode::obj(vec![
            ("name", JsonNode::s("status")),
            ("title", JsonNode::s("Read the project")),
            (
                "description",
                JsonNode::s(
                    "Read the open motion project as an outline: one line per layer: name, code (L1), type, position, size, look, animations (A1 in fade 0.2–0.8); layers already read are only counted. Also: direction, step and deck (trust them over memory), the plan, check counts, the person's notes (inbox). No project open: lists projects.",
                ),
            ),
            (
                "inputSchema",
                obj_schema(
                    vec![
                        (
                            "project",
                            str_prop_desc("Id or name; default: the open one"),
                        ),
                        ("scene", str_prop()),
                        ("page", int_min(1)),
                        ("full", bool_prop_desc("Repeat unchanged layers")),
                    ],
                    &[],
                ),
            ),
            ("annotations", reads_hints()),
            (
                "_meta",
                JsonNode::obj(vec![("anthropic/alwaysLoad", JsonNode::Bool(true))]),
            ),
        ]),
        // 2. edit (keepUnknownKeys)
        JsonNode::obj(vec![
            ("name", JsonNode::s("edit")),
            ("title", JsonNode::s("Edit the project")),
            (
                "description",
                JsonNode::s(concat!(
                    "Change the motion project (layers, animations, scenes) with a list of ops, saved as one revision. The receipt: new names, codes, changes, check counts.\n",
                    "Each op is {op, ...fields}; refer to things by name, code (L3, s1, A2) or layer.kind (title.in); one scene needs no sceneId.\n",
                    "Common ops: add_layer {layerType:rectangle|ellipse|text|image|video|audio|group|script, name, properties:{x,y,width,height,fill,text,fontSize}} · update_layer {layer, properties} · delete_layer · add_animation {layer, preset, start, duration} (preset-fade, move, …) · set_font {layers, family, weight}\n",
                    "library {topic:\"op\", name} gives exact fields. A refused edit saves nothing; resend it fixed: {retry:\"E1\", fix:{\"3\":{fields}}}."
                )),
            ),
            (
                "inputSchema",
                obj_schema(
                    vec![
                        (
                            "ops",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("array")),
                                (
                                    "description",
                                    JsonNode::s(
                                        "add_layer may hold animations:[{preset, start, duration}]. compose {format, look, duration, beats:[{recipe, text}]} builds a scene, format {name, slots} a whole video; recipe, move, place/align/stack/fit, set_brand, set_cue, variants, templates, retime: library blocks. at: seconds, \"after:x\", \"with:x+0.1\", \"cue:x\", \"auto\".",
                                    ),
                                ),
                                ("minItems", JsonNode::Int(1)),
                                ("maxItems", JsonNode::Int(200)),
                                (
                                    "items",
                                    JsonNode::obj(vec![("type", JsonNode::s("object"))]),
                                ),
                            ]),
                        ),
                        (
                            "retry",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                (
                                    "description",
                                    JsonNode::s("A refused edit's code: send its ops again"),
                                ),
                                ("maxLength", JsonNode::Int(16)),
                            ]),
                        ),
                        (
                            "fix",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("object")),
                                (
                                    "description",
                                    JsonNode::s(
                                        "With retry: op number → fields to change (null removes one), a whole op, or null to drop it",
                                    ),
                                ),
                            ]),
                        ),
                        (
                            "rev",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("integer")),
                                (
                                    "description",
                                    JsonNode::s(
                                        "The rev you read: rebased, or refused if it no longer applies",
                                    ),
                                ),
                                ("minimum", JsonNode::Int(1)),
                            ]),
                        ),
                        ("project", str_prop()),
                        (
                            "dry_run",
                            bool_prop_desc("Plan: the receipt, nothing saved"),
                        ),
                        (
                            "request_id",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                (
                                    "description",
                                    JsonNode::s("Repeat-safe: the same id is saved once"),
                                ),
                                ("maxLength", JsonNode::Int(128)),
                            ]),
                        ),
                    ],
                    &[],
                ),
            ),
            ("annotations", writes_hints()),
            (
                "_meta",
                JsonNode::obj(vec![("anthropic/alwaysLoad", JsonNode::Bool(true))]),
            ),
        ]),
        // 3. check
        JsonNode::obj(vec![
            ("name", JsonNode::s("check")),
            ("title", JsonNode::s("Check quality")),
            (
                "description",
                JsonNode::s(concat!(
                    "Check the animation's quality: the top 10 findings, each with a measured value, what is required and a fix op.\n",
                    "Errors (type size, overlap, contrast, reading time, …) block a final render, in a real edit warnings too; taste and advice never.\n",
                    "fix:\"auto\" applies the fixes marked (auto) as one edit. rules: only these rule codes (true: repeat the Rules line). pixels:false skips pixel checks.\n",
                    "A deliberate exception: edit with waive_check {code, target, reason}."
                )),
            ),
            (
                "inputSchema",
                obj_schema(
                    vec![
                        ("project", str_prop()),
                        ("scene", str_prop()),
                        (
                            "fix",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                ("const", JsonNode::s("auto")),
                            ]),
                        ),
                        (
                            "rules",
                            JsonNode::obj(vec![(
                                "anyOf",
                                JsonNode::Array(vec![
                                    JsonNode::obj(vec![
                                        ("type", JsonNode::s("boolean")),
                                        ("const", JsonNode::Bool(true)),
                                    ]),
                                    JsonNode::obj(vec![
                                        ("type", JsonNode::s("array")),
                                        ("maxItems", JsonNode::Int(40)),
                                        ("items", str_prop()),
                                    ]),
                                ]),
                            )]),
                        ),
                        ("pixels", bool_prop()),
                        (
                            "fps",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("number")),
                                (
                                    "description",
                                    JsonNode::s("Frame rate to judge judder at (default 30)"),
                                ),
                                ("minimum", JsonNode::Int(1)),
                                ("maximum", JsonNode::Int(120)),
                            ]),
                        ),
                    ],
                    &[],
                ),
            ),
            ("annotations", writes_hints()),
            (
                "_meta",
                JsonNode::obj(vec![("anthropic/alwaysLoad", JsonNode::Bool(true))]),
            ),
        ]),
        // 4. look (keepUnknownKeys)
        JsonNode::obj(vec![
            ("name", JsonNode::s("look")),
            ("title", JsonNode::s("See frames")),
            (
                "description",
                JsonNode::s(concat!(
                    "See frames. Modes:\n",
                    "sheet (default): 12 frames by shot; from/to stretch.\n",
                    "review: key moments, findings, seams; repeat: changed. Final needs it.\n",
                    "frame: at t, 1280 px max; times:[2-4] side by side.\n",
                    "frames: from/to (every:n), or times:[60]; layer crops.\n",
                    "motion: graph + trace (movers, cover, slivers, cuts).\n",
                    "zoom: one layer close up.\n",
                    "strip: 6 frames of anim; every:true all.\n",
                    "compare: beside rev.\n",
                    "changed: since your last look.\n",
                    "variants: in rows.\n",
                    "try: try/sketch clip (option?, round?, t|from/to|times|every).\n",
                    "source: all clips or layer crop; times:[s].\n",
                    "board: storyboard, 4 shots a page.\n",
                    "reference: an inspire ref near t.\n",
                    "versus: beside saved refs, gaps; final runs it.\n",
                    "viewer: fresh-viewer packet; beats: intents.\n",
                    "critique: fresh-critic packet; P0s block final."
                )),
            ),
            (
                "inputSchema",
                obj_schema(
                    vec![
                        (
                            "mode",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                ("enum", JsonNode::str_array(LOOK_MODES)),
                            ]),
                        ),
                        ("scene", str_prop()),
                        ("t", num_min(0)),
                        ("from", num_min(0)),
                        ("to", num_min(0)),
                        ("layer", str_prop()),
                        ("anim", str_prop()),
                        ("ref", str_prop()),
                        ("rev", int_min(1)),
                        (
                            "width",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("integer")),
                                ("minimum", JsonNode::Int(64)),
                                ("maximum", JsonNode::Int(1920)),
                            ]),
                        ),
                        ("page", int_min(1)),
                        ("project", str_prop()),
                    ],
                    &[],
                ),
            ),
            ("annotations", reads_hints()),
            (
                "_meta",
                JsonNode::obj(vec![("anthropic/alwaysLoad", JsonNode::Bool(true))]),
            ),
        ]),
        // 5. inspect
        JsonNode::obj(vec![
            ("name", JsonNode::s("inspect")),
            ("title", JsonNode::s("Inspect layers")),
            (
                "description",
                JsonNode::s(
                    "Exact properties of up to 10 layers or animations: non-default fields, every animation. Targets: names, codes or selectors like text, text[fontSize>40], *[name~=title], animation[kind=in], s2 rectangle. fields: only those keys. cues (or cues[kind=beat]) lists named moments and rhythm; speech:<layer> a voice's words; cuts the cut list.",
                ),
            ),
            (
                "inputSchema",
                obj_schema(
                    vec![
                        (
                            "targets",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("array")),
                                ("minItems", JsonNode::Int(1)),
                                ("maxItems", JsonNode::Int(20)),
                                ("items", str_prop()),
                            ]),
                        ),
                        (
                            "fields",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("array")),
                                ("maxItems", JsonNode::Int(20)),
                                ("items", str_prop()),
                            ]),
                        ),
                        ("project", str_prop()),
                    ],
                    &["targets"],
                ),
            ),
            ("annotations", reads_hints()),
        ]),
        // 6. render (keepUnknownKeys, preview)
        JsonNode::obj(vec![
            ("name", JsonNode::s("render")),
            ("title", JsonNode::s("Render video")),
            (
                "description",
                JsonNode::s(
                    "Export: start, wait (checked, 55s), status, queue, cancel. draft: half size/30fps; preview:fast: 640px/15fps. from/to: draft excerpt. final: full size, gated. awaiting_approval: wait {job:id}. More: library rules render.",
                ),
            ),
            (
                "inputSchema",
                obj_schema(
                    vec![
                        (
                            "action",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                (
                                    "enum",
                                    JsonNode::str_array(&[
                                        "start", "wait", "status", "cancel", "queue",
                                    ]),
                                ),
                            ]),
                        ),
                        (
                            "quality",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                ("enum", JsonNode::str_array(&["draft", "final"])),
                            ]),
                        ),
                        (
                            "preview",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                ("const", JsonNode::s("fast")),
                            ]),
                        ),
                        ("from", num_min(0)),
                        (
                            "to",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("number")),
                                ("exclusiveMinimum", JsonNode::Int(0)),
                            ]),
                        ),
                        (
                            "format",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                (
                                    "enum",
                                    JsonNode::str_array(&[
                                        "mp4",
                                        "webm",
                                        "mov",
                                        "gif",
                                        "png",
                                        "jpeg",
                                        "apng",
                                        "png-sequence",
                                        "lottie",
                                    ]),
                                ),
                            ]),
                        ),
                        (
                            "motionBlur",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("number")),
                                ("minimum", JsonNode::Int(0)),
                                ("maximum", JsonNode::Int(1)),
                            ]),
                        ),
                        ("dither", bool_prop()),
                        (
                            "options",
                            JsonNode::obj(vec![("type", JsonNode::s("object"))]),
                        ),
                        ("scene", str_prop()),
                        (
                            "fps",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("number")),
                                ("minimum", JsonNode::Int(1)),
                                ("maximum", JsonNode::Int(120)),
                            ]),
                        ),
                        ("job", str_prop()),
                        ("wait", bool_prop_desc("start: answer with checked files")),
                        ("out", str_prop_desc("Absolute folder")),
                        ("project", str_prop()),
                    ],
                    &[],
                ),
            ),
            ("annotations", can_lose_data_hints()),
            (
                "_meta",
                JsonNode::obj(vec![(
                    "ui",
                    JsonNode::obj(vec![("resourceUri", JsonNode::s(PREVIEW_URI))]),
                )]),
            ),
        ]),
        // 7. library (keepUnknownKeys)
        JsonNode::obj(vec![
            ("name", JsonNode::s("library")),
            ("title", JsonNode::s("Look up docs")),
            (
                "description",
                JsonNode::s(
                    "How kino works: op {name} (fields), rules {name} (captions, beats, cues…), search {search}, fonts {search}, media {page}, sounds|music {search}, blocks (recipes, looks), inspire {search|name|ideas} (YouTube edits), techniques.",
                ),
            ),
            (
                "inputSchema",
                obj_schema(
                    vec![
                        (
                            "topic",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                ("enum", JsonNode::str_array(LIBRARY_TOPICS)),
                            ]),
                        ),
                        (
                            "name",
                            JsonNode::obj(vec![(
                                "anyOf",
                                JsonNode::Array(vec![
                                    str_prop(),
                                    JsonNode::obj(vec![
                                        ("type", JsonNode::s("array")),
                                        ("maxItems", JsonNode::Int(8)),
                                        ("items", str_prop()),
                                    ]),
                                ]),
                            )]),
                        ),
                        ("search", str_prop()),
                        ("full", bool_prop()),
                        (
                            "ideas",
                            JsonNode::obj(vec![("type", JsonNode::s("object"))]),
                        ),
                        ("explore", JsonNode::obj(vec![])),
                        ("page", int_min(1)),
                        (
                            "kind",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                ("enum", JsonNode::str_array(SEARCH_KINDS)),
                            ]),
                        ),
                        ("count", int_min(1)),
                    ],
                    &["topic"],
                ),
            ),
            ("annotations", reads_hints()),
        ]),
        // 8. history
        JsonNode::obj(vec![
            ("name", JsonNode::s("history")),
            ("title", JsonNode::s("Undo and versions")),
            (
                "description",
                JsonNode::s(
                    "Undo turns (groups of edits) or saved revisions. list; revert {turn} undoes one turn, keeping later ones; restore {rev} brings one back.",
                ),
            ),
            (
                "inputSchema",
                obj_schema(
                    vec![
                        (
                            "action",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                ("enum", JsonNode::str_array(&["list", "revert", "restore"])),
                            ]),
                        ),
                        ("turn", str_prop()),
                        ("rev", int_min(1)),
                        ("project", str_prop()),
                    ],
                    &[],
                ),
            ),
            ("annotations", writes_hints()),
        ]),
        // 9. notes (keepUnknownKeys)
        JsonNode::obj(vec![
            ("name", JsonNode::s("notes")),
            ("title", JsonNode::s("Plan and notes")),
            (
                "description",
                JsonNode::s(
                    "Plan, notes. set_plan {steps}, {done:[2]}; reply {id, text}; resolve {id}; add {text}; keep {id, layers}; brief {fields?, log?, no_playback?}; deck {reroll|swap}; checkpoint {id} asks a stop; answer {id, rev, words, read_as, rejected?}; ask {question, options}; radio {apply?}; helper {text}; release; judge {refs|videos:[[a,b]]}. intents {beats:[{from,to,intent}]}; viewer {rev, report, matches, bugs}; critique {rev, lines, +matches, bugs}; verdict {of, rev, words, best}: theirs, best = bar; needs {items:[{what,why,ask,options}]} or {id, answer|status}: material. publish {where}.",
                ),
            ),
            (
                "inputSchema",
                obj_schema(
                    vec![
                        (
                            "action",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                ("enum", JsonNode::str_array(NOTES_ACTIONS)),
                            ]),
                        ),
                        (
                            "steps",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("array")),
                                ("maxItems", JsonNode::Int(12)),
                                (
                                    "items",
                                    JsonNode::obj(vec![(
                                        "anyOf",
                                        JsonNode::Array(vec![
                                            str_prop(),
                                            JsonNode::obj(vec![
                                                ("type", JsonNode::s("object")),
                                                (
                                                    "properties",
                                                    JsonNode::obj(vec![
                                                        ("text", str_prop()),
                                                        ("done", bool_prop()),
                                                    ]),
                                                ),
                                                ("required", JsonNode::str_array(&["text"])),
                                            ]),
                                        ]),
                                    )]),
                                ),
                            ]),
                        ),
                        (
                            "done",
                            JsonNode::obj(vec![(
                                "anyOf",
                                JsonNode::Array(vec![
                                    JsonNode::obj(vec![("type", JsonNode::s("integer"))]),
                                    JsonNode::obj(vec![
                                        ("type", JsonNode::s("array")),
                                        (
                                            "items",
                                            JsonNode::obj(vec![("type", JsonNode::s("integer"))]),
                                        ),
                                    ]),
                                ]),
                            )]),
                        ),
                        ("id", str_prop()),
                        (
                            "text",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                ("maxLength", JsonNode::Int(2000)),
                            ]),
                        ),
                        ("layer", str_prop()),
                        (
                            "layers",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("array")),
                                ("items", str_prop()),
                            ]),
                        ),
                        ("t", num_min(0)),
                        (
                            "fields",
                            JsonNode::obj(vec![("type", JsonNode::s("object"))]),
                        ),
                        (
                            "log",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("array")),
                                ("items", JsonNode::obj(vec![])),
                            ]),
                        ),
                        ("no_playback", str_prop()),
                        ("rev", JsonNode::obj(vec![("type", JsonNode::s("integer"))])),
                        ("words", str_prop()),
                        ("read_as", str_prop()),
                        ("reroll", bool_prop()),
                        (
                            "swap",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("object")),
                                (
                                    "properties",
                                    JsonNode::obj(vec![
                                        ("out", str_prop()),
                                        ("in", str_prop()),
                                        ("why", str_prop()),
                                    ]),
                                ),
                                ("required", JsonNode::str_array(&["out", "in", "why"])),
                            ]),
                        ),
                        ("project", str_prop()),
                    ],
                    &[],
                ),
            ),
            ("annotations", writes_hints()),
        ]),
        // 10. project (keepUnknownKeys)
        JsonNode::obj(vec![
            ("name", JsonNode::s("project")),
            ("title", JsonNode::s("Manage projects")),
            (
                "description",
                JsonNode::s(
                    "list; create {id, name, width, height, duration}; open, archive to Trash {id}; duplicate {id, name}; import {file} (absolute path or openverse:<id>); share {id, role} (person approves); record {options:{step}} the screen (library guide recording); manage {options} (library rules workspace).",
                ),
            ),
            (
                "inputSchema",
                obj_schema(
                    vec![
                        (
                            "action",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                (
                                    "enum",
                                    JsonNode::str_array(&[
                                        "list",
                                        "create",
                                        "open",
                                        "duplicate",
                                        "archive",
                                        "import",
                                        "share",
                                        "record",
                                        "manage",
                                    ]),
                                ),
                            ]),
                        ),
                        (
                            "role",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                ("enum", JsonNode::str_array(&["view", "comment", "edit"])),
                            ]),
                        ),
                        (
                            "options",
                            JsonNode::obj(vec![("type", JsonNode::s("object"))]),
                        ),
                        ("id", str_prop()),
                        (
                            "name",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                ("maxLength", JsonNode::Int(120)),
                            ]),
                        ),
                        (
                            "width",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("integer")),
                                ("minimum", JsonNode::Int(16)),
                                ("maximum", JsonNode::Int(8192)),
                            ]),
                        ),
                        (
                            "height",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("integer")),
                                ("minimum", JsonNode::Int(16)),
                                ("maximum", JsonNode::Int(8192)),
                            ]),
                        ),
                        (
                            "duration",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("number")),
                                ("minimum", JsonNode::Float(0.1)),
                                ("maximum", JsonNode::Int(600)),
                            ]),
                        ),
                        ("background", str_prop()),
                        ("file", str_prop()),
                    ],
                    &["action"],
                ),
            ),
            ("annotations", can_lose_data_hints()),
        ]),
    ];

    tools.into_iter().map(|t| compact_tool(&t)).collect()
}

/// Build the conditional app-only `render_preview` tool registered only when the client
/// advertises MCP Apps UI capability during `initialize` / `notifications/initialized`.
pub fn render_preview_tool() -> JsonNode {
    compact_tool(&JsonNode::obj(vec![
        ("name", JsonNode::s(PREVIEW_TOOL)),
        ("title", JsonNode::s("Preview video")),
        (
            "description",
            JsonNode::s("The kino preview page's video for a render, by preview id."),
        ),
        (
            "inputSchema",
            JsonNode::obj(vec![
                ("type", JsonNode::s("object")),
                (
                    "properties",
                    JsonNode::obj(vec![(
                        "id",
                        JsonNode::obj(vec![
                            ("type", JsonNode::s("string")),
                            ("maxLength", JsonNode::Int(32)),
                        ]),
                    )]),
                ),
                ("required", JsonNode::str_array(&["id"])),
            ]),
        ),
        ("annotations", reads_hints()),
        (
            "_meta",
            JsonNode::obj(vec![(
                "ui",
                JsonNode::obj(vec![
                    ("resourceUri", JsonNode::s(PREVIEW_URI)),
                    ("visibility", JsonNode::str_array(&["app"])),
                ]),
            )]),
        ),
    ]))
}

/// Return true if `tool_name` preserves unknown input keys (`keepUnknownKeys`).
pub fn tool_keeps_unknown_keys(tool_name: &str) -> bool {
    KEEP_UNKNOWN_KEYS_TOOLS.contains(&tool_name)
}

/// Compute the 16-character SHA-256 hash of a tool list (matches `toolsHash` in `tool-sync.mjs`).
pub fn tools_hash(tools: &[JsonNode]) -> String {
    let serialized = JsonNode::Array(tools.to_vec()).to_json_string();
    let digest = Sha256::digest(serialized.as_bytes());
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Snapshot of a tool list and its SHA-256 hash (used for `x-kino-tools` hot reload).
#[derive(Debug, Clone)]
pub struct ToolListSnapshot {
    pub hash: String,
    pub tools: Vec<JsonNode>,
}

impl ToolListSnapshot {
    pub fn from_tools(tools: Vec<JsonNode>) -> Self {
        let compacted: Vec<JsonNode> = tools.into_iter().map(|t| compact_tool(&t)).collect();
        let hash = tools_hash(&compacted);
        Self {
            hash,
            tools: compacted,
        }
    }

    pub fn default_catalog() -> Self {
        Self::from_tools(default_agent_tools())
    }
}

/// Size report for one tool in `tools/list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSizeRow {
    pub name: String,
    pub description_chars: usize,
    pub definition_chars: usize,
    pub definition_tokens: usize,
}

/// Token budget report for the entire MCP `tools/list` response (matches `scripts/mcp-budget.mjs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolBudgetReport {
    pub tools: usize,
    pub definition_chars: usize,
    pub definition_tokens: usize,
    pub instructions_chars: usize,
    pub instructions_tokens: usize,
    pub budget_tokens: usize,
    pub rows: Vec<ToolSizeRow>,
}

/// Measure tool definitions and server instructions against `TOOL_LIST_TOKEN_BUDGET`.
pub fn measure_tool_definitions(tools: &[JsonNode]) -> ToolBudgetReport {
    let mut rows = Vec::with_capacity(tools.len());
    let mut definition_chars = 0usize;
    for tool in tools {
        let json = tool.to_json_string();
        let chars = json.chars().count();
        let desc_chars = tool
            .get("description")
            .and_then(JsonNode::as_str)
            .map(|s| s.chars().count())
            .unwrap_or(0);
        let name = tool
            .get("name")
            .and_then(JsonNode::as_str)
            .unwrap_or("")
            .to_string();
        definition_chars += chars;
        rows.push(ToolSizeRow {
            name,
            description_chars: desc_chars,
            definition_chars: chars,
            definition_tokens: estimate_json_tokens(chars),
        });
    }
    let instructions_chars = AGENT_INSTRUCTIONS.chars().count();
    ToolBudgetReport {
        tools: rows.len(),
        definition_chars,
        definition_tokens: estimate_json_tokens(definition_chars),
        instructions_chars,
        instructions_tokens: estimate_text_tokens(AGENT_INSTRUCTIONS),
        budget_tokens: TOOL_LIST_TOKEN_BUDGET,
        rows,
    }
}

// ---- Input validation & schemaRefusal --------------------------------------------------------

/// Detailed input schema validation failure used to build kino's `schemaRefusal` response.
#[derive(Debug, Clone, PartialEq)]
pub enum SchemaValidationError {
    BadChoice {
        field: String,
        value: Value,
        choices: Vec<String>,
    },
    MissingRequired {
        field: String,
    },
    InvalidField {
        field: String,
        message: String,
    },
}

impl SchemaValidationError {
    pub fn reason(&self) -> String {
        match self {
            SchemaValidationError::BadChoice { field, choices, .. } => {
                let quoted: Vec<String> = choices.iter().map(|c| format!("\"{c}\"")).collect();
                format!(
                    "Invalid option: expected one of {} at {field}",
                    quoted.join("|")
                )
            }
            SchemaValidationError::MissingRequired { field } => {
                format!("Required field missing at {field}")
            }
            SchemaValidationError::InvalidField { field, message } => {
                if field.is_empty() {
                    message.clone()
                } else {
                    format!("{message} at {field}")
                }
            }
        }
    }
}

/// Validate `raw_input` against the schema for `tool_name` and return the cleaned object.
///
/// For the 6 `keepUnknownKeys` tools (`edit`, `look`, `render`, `library`, `notes`, `project`),
/// unknown keys are preserved verbatim. For the 4 strict tools (`status`, `check`, `inspect`,
/// `history`), unknown keys are stripped to match Zod `z.object(...)` behavior.
pub fn validate_tool_input(
    tool_name: &str,
    schema: &JsonNode,
    raw_input: &Value,
) -> Result<Value, SchemaValidationError> {
    let map = match raw_input {
        Value::Null => Map::new(),
        Value::Object(m) => m.clone(),
        _ => {
            return Err(SchemaValidationError::InvalidField {
                field: String::new(),
                message: "Expected object arguments".to_string(),
            });
        }
    };

    validate_object_schema(schema, &map, "")?;

    if tool_keeps_unknown_keys(tool_name) {
        Ok(Value::Object(map))
    } else {
        let allowed: HashSet<&str> = schema
            .get("properties")
            .and_then(|p| match p {
                JsonNode::Object(entries) => {
                    Some(entries.iter().map(|(k, _)| k.as_str()).collect())
                }
                _ => None,
            })
            .unwrap_or_default();
        let filtered: Map<String, Value> = map
            .into_iter()
            .filter(|(k, _)| allowed.contains(k.as_str()))
            .collect();
        Ok(Value::Object(filtered))
    }
}

fn join_path(prefix: &str, segment: &str) -> String {
    if prefix.is_empty() {
        segment.to_string()
    } else {
        format!("{prefix}.{segment}")
    }
}

fn validate_object_schema(
    schema: &JsonNode,
    map: &Map<String, Value>,
    path: &str,
) -> Result<(), SchemaValidationError> {
    if let Some(JsonNode::Array(required)) = schema.get("required") {
        for req in required {
            if let Some(name) = req.as_str()
                && !map.contains_key(name)
            {
                return Err(SchemaValidationError::MissingRequired {
                    field: join_path(path, name),
                });
            }
        }
    }

    if let Some(JsonNode::Object(props)) = schema.get("properties") {
        for (prop_name, prop_schema) in props {
            if let Some(val) = map.get(prop_name) {
                let field_path = join_path(path, prop_name);
                validate_node_value(prop_schema, val, &field_path)?;
            }
        }
    }
    Ok(())
}

fn validate_node_value(
    schema: &JsonNode,
    value: &Value,
    path: &str,
) -> Result<(), SchemaValidationError> {
    // Empty schema `{}` accepts any JSON value (e.g. `library.explore`, `notes.log[]`).
    if matches!(schema, JsonNode::Object(entries) if entries.is_empty()) {
        return Ok(());
    }

    if let Some(JsonNode::Array(variants)) = schema.get("anyOf") {
        let mut last_err = None;
        for variant in variants {
            match validate_node_value(variant, value, path) {
                Ok(()) => return Ok(()),
                Err(e) => last_err = Some(e),
            }
        }
        return Err(
            last_err.unwrap_or_else(|| SchemaValidationError::InvalidField {
                field: path.to_string(),
                message: "Invalid input".to_string(),
            }),
        );
    }

    if let Some(const_node) = schema.get("const") {
        match const_node {
            JsonNode::Str(expected) => {
                if value.as_str() != Some(expected.as_str()) {
                    return Err(SchemaValidationError::BadChoice {
                        field: path.to_string(),
                        value: value.clone(),
                        choices: vec![expected.clone()],
                    });
                }
                return Ok(());
            }
            JsonNode::Bool(expected) => {
                if value.as_bool() != Some(*expected) {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: format!("Expected {expected}"),
                    });
                }
                return Ok(());
            }
            _ => {}
        }
    }

    if let Some(JsonNode::Array(enum_nodes)) = schema.get("enum") {
        let choices: Vec<String> = enum_nodes
            .iter()
            .filter_map(|n| n.as_str().map(ToString::to_string))
            .collect();
        let matched = value
            .as_str()
            .is_some_and(|s| choices.iter().any(|c| c == s));
        if !matched {
            return Err(SchemaValidationError::BadChoice {
                field: path.to_string(),
                value: value.clone(),
                choices,
            });
        }
        return Ok(());
    }

    if let Some(expected_type) = schema.get("type").and_then(JsonNode::as_str) {
        match expected_type {
            "string" => {
                let Some(s) = value.as_str() else {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: "Expected string".to_string(),
                    });
                };
                if let Some(JsonNode::Int(max_len)) = schema.get("maxLength")
                    && (s.chars().count() as i64) > *max_len
                {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: format!("Too long: expected at most {max_len} characters"),
                    });
                }
            }
            "boolean" => {
                if !value.is_boolean() {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: "Expected boolean".to_string(),
                    });
                }
            }
            "integer" => {
                let Some(n) = value.as_f64() else {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: "Expected integer".to_string(),
                    });
                };
                if !n.is_finite() || n.fract() != 0.0 {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: "Expected integer".to_string(),
                    });
                }
                check_numeric_bounds(schema, n, path)?;
            }
            "number" => {
                let Some(n) = value.as_f64() else {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: "Expected number".to_string(),
                    });
                };
                if !n.is_finite() {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: "Expected finite number".to_string(),
                    });
                }
                check_numeric_bounds(schema, n, path)?;
            }
            "array" => {
                let Some(arr) = value.as_array() else {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: "Expected array".to_string(),
                    });
                };
                if let Some(JsonNode::Int(min_items)) = schema.get("minItems")
                    && (arr.len() as i64) < *min_items
                {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: format!("Too small: expected array to have >={min_items} items"),
                    });
                }
                if let Some(JsonNode::Int(max_items)) = schema.get("maxItems")
                    && (arr.len() as i64) > *max_items
                {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: format!("Too big: expected array to have <={max_items} items"),
                    });
                }
                if let Some(item_schema) = schema.get("items") {
                    for (idx, item) in arr.iter().enumerate() {
                        validate_node_value(item_schema, item, &format!("{path}[{idx}]"))?;
                    }
                }
            }
            "object" => {
                let Some(obj) = value.as_object() else {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: "Expected object".to_string(),
                    });
                };
                validate_object_schema(schema, obj, path)?;
            }
            _ => {}
        }
    }

    Ok(())
}

fn check_numeric_bounds(
    schema: &JsonNode,
    n: f64,
    path: &str,
) -> Result<(), SchemaValidationError> {
    if let Some(min) = schema.get("minimum").and_then(node_as_f64)
        && n < min
    {
        return Err(SchemaValidationError::InvalidField {
            field: path.to_string(),
            message: format!("Too small: expected >= {min}"),
        });
    }
    if let Some(ex_min) = schema.get("exclusiveMinimum").and_then(node_as_f64)
        && n <= ex_min
    {
        return Err(SchemaValidationError::InvalidField {
            field: path.to_string(),
            message: format!("Too small: expected > {ex_min}"),
        });
    }
    if let Some(max) = schema.get("maximum").and_then(node_as_f64)
        && n > max
    {
        return Err(SchemaValidationError::InvalidField {
            field: path.to_string(),
            message: format!("Too big: expected <= {max}"),
        });
    }
    if let Some(ex_max) = schema.get("exclusiveMaximum").and_then(node_as_f64)
        && n >= ex_max
    {
        return Err(SchemaValidationError::InvalidField {
            field: path.to_string(),
            message: format!("Too big: expected < {ex_max}"),
        });
    }
    Ok(())
}

fn node_as_f64(node: &JsonNode) -> Option<f64> {
    match node {
        JsonNode::Int(i) => Some(*i as f64),
        JsonNode::Float(f) => Some(*f),
        _ => None,
    }
}

/// Format a schema validation failure in kino's refusal shape: `{error:"bad_input", reason, next?}`.
/// Matches `schemaRefusal` in `backend/agent/tools.mjs`.
pub fn schema_refusal(tool_name: &str, input: &Value, err: &SchemaValidationError) -> Value {
    let mut reply = Map::new();
    reply.insert("error".to_string(), json!("bad_input"));

    match err {
        SchemaValidationError::BadChoice {
            field,
            value,
            choices,
        } => {
            let value_str = match value {
                Value::String(s) => s.as_str(),
                _ => "",
            };
            let best = closest_choice(value_str, choices);
            let val_json = serde_json::to_string(value).unwrap_or_else(|_| "null".to_string());
            let suggestion = best
                .as_deref()
                .map(|b| format!(" Did you mean {b}?"))
                .unwrap_or_default();
            reply.insert(
                "reason".to_string(),
                json!(format!(
                    "{field} {val_json} is not one of {}.{suggestion}",
                    choices.join(", ")
                )),
            );
            if let Some(best_choice) = best
                && !field.contains('.')
                && !field.contains('[')
            {
                let mut next_input = input.as_object().cloned().unwrap_or_default();
                next_input.insert(field.clone(), json!(best_choice));
                let encoded = serde_json::to_string(&Value::Object(next_input))
                    .unwrap_or_else(|_| "{}".to_string());
                reply.insert("next".to_string(), json!(format!("{tool_name} {encoded}")));
            }
        }
        _ => {
            let reason = err.reason();
            reply.insert("reason".to_string(), json!(reason));
            if let Some(next_call) = missing_field_call(tool_name, input) {
                reply.insert("next".to_string(), json!(next_call));
            } else if tool_name == "edit"
                && matches!(
                    err,
                    SchemaValidationError::InvalidField { field, .. }
                        | SchemaValidationError::MissingRequired { field }
                        if field == "ops"
                )
            {
                reply.insert(
                    "next".to_string(),
                    json!(
                        "library {\"topic\":\"op\",\"name\":\"<the op's name, such as add_layer>\"}"
                    ),
                );
            }
        }
    }

    let text = serde_json::to_string(&Value::Object(reply)).unwrap_or_else(|_| "{}".to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": true
    })
}

fn closest_choice(value: &str, choices: &[String]) -> Option<String> {
    if choices.is_empty() {
        return None;
    }
    let word = value.trim().to_ascii_lowercase();
    let alias = match word.as_str() {
        "recipes" | "recipe" => Some("blocks"),
        "docs" | "help" => Some("guide"),
        "fields" => Some("op"),
        _ => None,
    };
    if let Some(mapped) = alias
        && choices.iter().any(|c| c == mapped)
    {
        return Some(mapped.to_string());
    }

    let part_matches: Vec<&String> = choices
        .iter()
        .filter(|choice| choice.split('_').any(|part| part == word))
        .collect();
    if part_matches.len() == 1 {
        return Some(part_matches[0].clone());
    }

    let mut unique: Vec<&String> = Vec::new();
    for c in choices {
        if !unique.contains(&c) {
            unique.push(c);
        }
    }
    unique.sort_by(|a, b| {
        let da = damerau_levenshtein(&word, &a.to_ascii_lowercase());
        let db = damerau_levenshtein(&word, &b.to_ascii_lowercase());
        da.cmp(&db).then_with(|| a.cmp(b))
    });
    unique.first().map(|s| (*s).clone())
}

/// Optimal string alignment (Damerau-Levenshtein) distance matching `refs.mjs`.
fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();
    let mut table = vec![vec![0usize; n + 1]; m + 1];
    for (i, row) in table.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in table[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=m {
        for j in 1..=n {
            let cost = usize::from(a_chars[i - 1] != b_chars[j - 1]);
            let mut val = (table[i - 1][j] + 1)
                .min(table[i][j - 1] + 1)
                .min(table[i - 1][j - 1] + cost);
            if i > 1
                && j > 1
                && a_chars[i - 1] == b_chars[j - 2]
                && a_chars[i - 2] == b_chars[j - 1]
            {
                val = val.min(table[i - 2][j - 2] + 1);
            }
            table[i][j] = val;
        }
    }
    table[m][n]
}

fn missing_field_call(tool: &str, input: &Value) -> Option<String> {
    let mut asked = Map::new();
    if let Some(obj) = input.as_object() {
        for (k, v) in obj {
            if !matches!(k.as_str(), "why" | "next" | "client") && !v.is_null() {
                asked.insert(k.clone(), v.clone());
            }
        }
    }
    let sub = asked
        .get("action")
        .or_else(|| asked.get("topic"))
        .and_then(Value::as_str);
    let key = match sub {
        Some(s) => format!("{tool}.{s}"),
        None => tool.to_string(),
    };

    let needed: Vec<(&str, Value)> = match key.as_str() {
        "notes.reply" => vec![
            ("id", json!("<the note's id, such as N2>")),
            ("text", json!("<what you changed>")),
        ],
        "notes.resolve" => vec![("id", json!("<the note's id, such as N2>"))],
        "notes.keep" => vec![
            ("id", json!("<the note's id, such as N2>")),
            ("layers", json!(["<the layer it is about>"])),
        ],
        "notes.add" => vec![("text", json!("<the note>"))],
        "notes.checkpoint" => vec![(
            "id",
            json!("<the stop status step: names: board, rough, color, sound or critique>"),
        )],
        "notes.answer" => vec![
            ("id", json!("<the stop's id, such as C1>")),
            ("words", json!("<their words, whole>")),
            ("read_as", json!("<what you take them to mean>")),
        ],
        "notes.set_plan" => vec![("steps", json!(["<step 1>", "<step 2>", "<step 3>"]))],
        "notes.helper" => vec![(
            "text",
            json!("<the task, such as: find 3 fast-cut edits like this one>"),
        )],
        "library.op" => vec![("name", json!("<the op's name, such as add_layer>"))],
        "library.search" => vec![("search", json!("<a word, such as move>"))],
        _ if tool == "inspect" => {
            vec![("targets", json!(["<a layer's name or code, such as L1>"]))]
        }
        _ => return None,
    };

    let mut any_missing = false;
    for (field, placeholder) in needed {
        let missing = match asked.get(field) {
            None => true,
            Some(Value::String(s)) => s.is_empty(),
            Some(Value::Array(a)) => a.is_empty(),
            _ => false,
        };
        if missing {
            any_missing = true;
            asked.insert(field.to_string(), placeholder);
        }
    }

    if !any_missing {
        return None;
    }
    let encoded = serde_json::to_string(&Value::Object(asked)).unwrap_or_else(|_| "{}".to_string());
    Some(format!("{tool} {encoded}"))
}

// ---- Home-folder expansion and ToolResponse formatting ---------------------------------------

/// Expand a leading `~` or `~/` to `home` without altering `~other/...` paths.
pub fn expand_home_folder(folder: &str, home: &str) -> String {
    if folder == "~" {
        home.to_string()
    } else if let Some(rest) = folder.strip_prefix("~/") {
        format!("{home}/{rest}")
    } else {
        folder.to_string()
    }
}

/// Apply `~` expansion to `render.out` and `project.options.out` (when `resource == "exports"`).
pub fn with_home_folders(tool_name: &str, input: Value, home_override: Option<&str>) -> Value {
    let home = home_override
        .map(ToString::to_string)
        .or_else(|| std::env::var("HOME").ok());
    let Some(home) = home else {
        return input;
    };

    let mut obj = match input {
        Value::Object(map) => map,
        other => return other,
    };

    if tool_name == "render"
        && let Some(Value::String(out)) = obj.get("out")
    {
        let expanded = expand_home_folder(out, &home);
        obj.insert("out".to_string(), Value::String(expanded));
    } else if tool_name == "project"
        && let Some(Value::Object(opts)) = obj.get_mut("options")
        && opts.get("resource").and_then(Value::as_str) == Some("exports")
        && let Some(Value::String(out)) = opts.get("out")
    {
        let expanded = expand_home_folder(out, &home);
        opts.insert("out".to_string(), Value::String(expanded));
    }

    Value::Object(obj)
}

/// Format an `AgentService` [`ToolResponse`] as an MCP `tools/call` result object.
pub fn tool_result_from_response(response: &ToolResponse) -> Value {
    let mut content = vec![json!({
        "type": "text",
        "text": response.text,
    })];

    if let Some(images) = response.data.get("images").and_then(Value::as_array) {
        for image in images {
            if let Some(data) = image.get("data").and_then(Value::as_str)
                && !data.is_empty()
            {
                let mime = image
                    .get("mime")
                    .or_else(|| image.get("mimeType"))
                    .and_then(Value::as_str)
                    .unwrap_or("image/png");
                content.push(json!({
                    "type": "image",
                    "data": data,
                    "mimeType": mime,
                }));
            }
        }
    }

    if response.ok {
        json!({ "content": content })
    } else {
        json!({ "content": content, "isError": true })
    }
}

/// Format an error message as an MCP `tools/call` error result.
pub fn tool_result_error(message: impl AsRef<str>) -> Value {
    json!({
        "content": [{ "type": "text", "text": message.as_ref() }],
        "isError": true
    })
}

/// Append a trailing text line to an MCP `tools/call` result.
pub fn append_result_line(mut result: Value, line: &str) -> Value {
    if let Some(content) = result.get_mut("content").and_then(Value::as_array_mut) {
        content.push(json!({ "type": "text", "text": line }));
    }
    result
}

/// Parse a `ToolVerb` from a tool name string.
pub fn parse_verb(name: &str) -> Option<ToolVerb> {
    ToolVerb::parse(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_ten_tools_match_exact_catalog_and_token_budget() {
        let tools = default_agent_tools();
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|t| t.get("name").and_then(JsonNode::as_str))
            .collect();
        assert_eq!(
            names,
            vec![
                "status", "edit", "check", "look", "inspect", "render", "library", "history",
                "notes", "project"
            ]
        );

        let report = measure_tool_definitions(&tools);
        assert_eq!(report.tools, 10);
        assert!(
            report.definition_tokens <= TOOL_LIST_TOKEN_BUDGET,
            "tool list is {} tokens ({} chars), over budget {}",
            report.definition_tokens,
            report.definition_chars,
            TOOL_LIST_TOKEN_BUDGET
        );
        assert!(
            report.instructions_chars <= INSTRUCTIONS_CHAR_LIMIT,
            "instructions are {} chars, over limit {}",
            report.instructions_chars,
            INSTRUCTIONS_CHAR_LIMIT
        );
        // Exact hash parity with kino's JS `agentToolList()` (`backend/agent/tool-sync.mjs`).
        assert_eq!(tools_hash(&tools), "b552bd9d41318fdc");
        assert_eq!(report.definition_chars, 12_162);
        assert_eq!(report.definition_tokens, 5_792);

        // No em dashes (U+2014) anywhere in instructions or tool definitions.
        assert!(!AGENT_INSTRUCTIONS.contains('\u{2014}'));
        assert!(!CHANNEL_INSTRUCTIONS.contains('\u{2014}'));
        for tool in &tools {
            assert!(!tool.to_json_string().contains('\u{2014}'));
        }
    }

    #[test]
    fn compact_schema_strips_redundant_keywords_and_orders_deterministically() {
        let noisy = JsonNode::obj(vec![
            (
                "$schema",
                JsonNode::s("https://json-schema.org/draft/2020-12/schema"),
            ),
            ("additionalProperties", JsonNode::obj(vec![])),
            (
                "propertyNames",
                JsonNode::obj(vec![("type", JsonNode::s("string"))]),
            ),
            ("maximum", JsonNode::Int(MAX_SAFE_INTEGER)),
            ("minimum", JsonNode::Int(MIN_SAFE_INTEGER)),
            (
                "properties",
                JsonNode::obj(vec![("z_first", str_prop()), ("a_second", int_min(1))]),
            ),
            ("type", JsonNode::s("object")),
        ]);
        let compacted = compact_schema(&noisy);
        assert_eq!(
            compacted.to_json_string(),
            r#"{"type":"object","properties":{"z_first":{"type":"string"},"a_second":{"type":"integer","minimum":1}}}"#
        );
    }

    #[test]
    fn schema_refusal_suggests_closest_choice_and_missing_fields() {
        let tools = default_agent_tools();
        let look_schema = tools[3].get("inputSchema").unwrap();
        let bad_look = json!({"mode": "shet", "t": 2});
        let err = validate_tool_input("look", look_schema, &bad_look).unwrap_err();
        let refusal = schema_refusal("look", &bad_look, &err);
        assert_eq!(refusal["isError"], true);
        let parsed: Value =
            serde_json::from_str(refusal["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(parsed["error"], "bad_input");
        assert!(
            parsed["reason"]
                .as_str()
                .unwrap()
                .contains("Did you mean sheet?")
        );
        assert_eq!(parsed["next"], r#"look {"mode":"sheet","t":2}"#);

        // notes action:"plan" -> set_plan via underscore part match
        let notes_schema = tools[8].get("inputSchema").unwrap();
        let bad_notes = json!({"action": "plan", "steps": ["a"]});
        let err = validate_tool_input("notes", notes_schema, &bad_notes).unwrap_err();
        let refusal = schema_refusal("notes", &bad_notes, &err);
        let parsed: Value =
            serde_json::from_str(refusal["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            parsed["next"],
            r#"notes {"action":"set_plan","steps":["a"]}"#
        );

        // library topic:"recipes" -> blocks via CHOICE_WORDS
        let library_schema = tools[6].get("inputSchema").unwrap();
        let bad_lib = json!({"topic": "recipes"});
        let err = validate_tool_input("library", library_schema, &bad_lib).unwrap_err();
        let refusal = schema_refusal("library", &bad_lib, &err);
        let parsed: Value =
            serde_json::from_str(refusal["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(parsed["next"], r#"library {"topic":"blocks"}"#);

        // inspect {} -> fills targets placeholder
        let inspect_schema = tools[4].get("inputSchema").unwrap();
        let err = validate_tool_input("inspect", inspect_schema, &json!({})).unwrap_err();
        let refusal = schema_refusal("inspect", &json!({}), &err);
        let parsed: Value =
            serde_json::from_str(refusal["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            parsed["next"],
            r#"inspect {"targets":["<a layer's name or code, such as L1>"]}"#
        );

        // edit {ops:[]} -> library topic:"op"
        let edit_schema = tools[1].get("inputSchema").unwrap();
        let err = validate_tool_input("edit", edit_schema, &json!({"ops": []})).unwrap_err();
        let refusal = schema_refusal("edit", &json!({"ops": []}), &err);
        let parsed: Value =
            serde_json::from_str(refusal["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(
            parsed["next"]
                .as_str()
                .unwrap()
                .starts_with(r#"library {"topic":"op""#)
        );
    }

    #[test]
    fn keep_unknown_keys_applies_to_exact_six_tools() {
        let tools = default_agent_tools();
        for tool in &tools {
            let name = tool.get("name").and_then(JsonNode::as_str).unwrap();
            let schema = tool.get("inputSchema").unwrap();
            let mut input = Map::new();
            input.insert("extra_field".to_string(), json!("kept"));
            if name == "inspect" {
                input.insert("targets".to_string(), json!(["L1"]));
            } else if name == "library" {
                input.insert("topic".to_string(), json!("topics"));
            } else if name == "project" {
                input.insert("action".to_string(), json!("list"));
            }
            let validated = validate_tool_input(name, schema, &Value::Object(input)).unwrap();
            let kept = validated.get("extra_field").is_some();
            assert_eq!(
                kept,
                KEEP_UNKNOWN_KEYS_TOOLS.contains(&name),
                "unexpected keepUnknownKeys behavior for {name}"
            );
        }
    }
}
