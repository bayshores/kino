//! Exact ten-tool MCP catalog, `compactTool` / `compactSchema` byte ordering, token budget
//! measurement, `keepUnknownKeys` handling, `schemaRefusal` formatting, and `x-kino-tools`
//! hot-reload helpers.

use kino_agent::{ToolResponse, ToolVerb};
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Serialize, Serializer};
use serde_json::value::RawValue;
use serde_json::{Value, json};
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

/// The 23 `notes` actions an agent may send.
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
    "wait",
    "release",
    "judge",
    "try",
    "tries",
    "ask",
    "withdraw",
    "intents",
    "viewer",
    "critique",
    "verdict",
    "needs",
    "publish",
];

/// The 20 `library` topics.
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

/// The `library` search kinds: 3 for `inspire`, and `model` for `footage`.
pub const SEARCH_KINDS: &[&str] = &["videos", "shorts", "sounds", "model"];

/// The `look` modes an agent may ask for.
pub const LOOK_MODES: &[&str] = &[
    "sheet",
    "review",
    "frame",
    "frames",
    "motion",
    "audio",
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
    "video",
];

/// The 7 tools that preserve unknown input keys instead of stripping them. `inspect` does so to
/// name them in its answer.
pub const KEEP_UNKNOWN_KEYS_TOOLS: &[&str] = &[
    "edit", "look", "inspect", "render", "library", "notes", "project",
];

/// The 4 tools that load up front in Claude Code (`_meta["anthropic/alwaysLoad"] = true`).
pub const ALWAYS_LOAD_TOOLS: &[&str] = &["status", "edit", "check", "look"];

/// Server instructions returned during `initialize` (stays under 4,096 characters).
pub const AGENT_INSTRUCTIONS: &str = concat!(
    "kino makes motion videos: footage-led films, promos, social clips, explainers, kinetic typography and music cut to the beat, rendered to MP4, GIF, WebM, MOV, PNG or Lottie. Use kino's tools whenever the person wants a video or animation made, changed, checked or exported. The loop: mcp__kino__status (project + Pre-Action Cheat Sheet) -> mcp__kino__edit (all changes for a step in one call) -> mcp__kino__check (objective defects) -> mcp__kino__look (real rendered frames) -> mcp__kino__render (export).\n\n",
    "Load the other tools by searching for them when needed: mcp__kino__project (create, open, import media and fonts, share), mcp__kino__library (inspire RefDna, op fields, fonts, moves, blocks), mcp__kino__inspect (exact layer details), mcp__kino__history (undo a turn, restore a version) and mcp__kino__notes (brief, try sketches/sound auditions, plan, notes). Installed as a plugin, the names start with mcp__plugin_kino_kino__ instead.\n\n",
    "Studio Directing Laws (Every Agent):\n",
    "- What people remember is made for this video, from its own subject: a picture that moves by a GPU program you write, with a sound you write. If the same plan would fit another subject, look for a better idea.\n",
    "- The idea decides the shape. No standard order (logo, three features, end card) and no tour of devices: one shot that changes for 20 s, a loop, a story told backward are all films. Plain cuts and long holds carry the rest.\n",
    "- A product film makes clear early what the product does, in its real screens. A footage-led cut starts from compose {from:\"dna\", ref, footage:[...]} + color_match {to:\"dna\", optics:true} + place_sounds {from:\"dna\"}.\n",
    "- scale/rotation already pivot at layer center (width/2, height/2): never shift x/y to compensate for a zoom.\n",
    "- check finds the same slow zoom shot after shot (repetitive_motion) and 4+ titles in one spot (monotone_caption_layout).\n",
    "- Never wildcard-waive (target:\"*\") off_beat or craft errors: fix the edit instead.\n\n",
    "5-Step Cinema Workflow (First-Try Right):\n",
    "- Start with status and answer inbox notes first. A person may be watching in the kino app and can leave notes, approve or undo.\n",
    "- 1) Import footage and audio (project import), then run status, notes brief {ask}, and look mode:\"source\" (usable clip spans, safe zones, speech boundaries, contrast tokens).\n",
    "- 2) Study 2 vetted references into RefDna: library {topic:\"inspire\", search} -> skip doubt:/same frames slop -> save 2 high-richnessScore refs before the first build (name:\"save yt:<a> yt:<b>\", take).\n",
    "- 3) Before any plan, list 12 ideas in a line each: look {mode:\"variants\", obvious:\"<the film most agents would make: use none of it>\", ideas:[{name, on}]}. kino draws 4 by chance; sketch those on real frames (the same call with ops), each moved by a GPU program you write (library {topic:\"effects\", name:\"program\"}). Build the one a viewer would describe to a friend; notes {action:\"tries\", ideas:[\"V1\",\"V3\"]} shows some to the person.\n",
    "- 4) Build that idea (edit pick_variant), then the cut around it: compose {from:\"dna\"} for footage, J/L-cuts (audioLead/audioTrail), sounds you write (make_sound).\n",
    "- 5) Inspect look mode:\"review\" and mode:\"versus\", fix objective defects with check fix:\"auto\", then render quality:\"final\".\n",
    "- Every answer ends with next:. Read each edit's receipt instead of calling status again; refer to items by name or code (L1, s1, A1). A refused edit saves nothing: resend via retry and fix.\n",
    "- Ask stops when status next: names them (notes checkpoint). A waiting_for_you stop or 2-to-4-option choice (notes {action:\"ask\", question, options, recommend:\"A\"}) is answered in the kino app: tell them in one line, then notes wait (chat replies go in notes answer).\n",
    "- Prefer the person's files and CC/Commons sources, keep credits, and never decode 4K or run FFmpeg grabs (use look mode:\"source\" and mark_subject). Unsure of op fields: library topic:\"op\". Without the kino skill: library topic:\"guide\". If kino is not running, ask them to open the kino app.\n",
    "- Every tool takes why and next; project defaults to the open one and scene is a name or code (s1)."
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

pub(crate) const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
pub(crate) const MIN_SAFE_INTEGER: i64 = -9_007_199_254_740_991;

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
/// declared property order under `properties`).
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
                    "Outline of the open project: layers (code, type, box, anims; read ones counted), direction, step, deck, plan, check counts, inbox notes. No project open: lists projects.",
                ),
            ),
            (
                "inputSchema",
                obj_schema(
                    vec![
                        ("project", str_prop()),
                        ("scene", str_prop()),
                        ("page", int_min(1)),
                        ("full", bool_prop_desc("Repeat unchanged layers")),
                        ("fresh", bool_prop_desc("Skip delta")),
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
                    "Apply ops in one revision; returns receipt (codes, changes, check counts). Each op: {op, ...fields}; refs use name, code (L3, s1, A2) or layer.kind.\n",
                    "DNA transfer: compose {from:\"dna\", ref?, footage:[...]}, color_match {to:\"dna\"|\"yt:<id>\", optics:true}, set_font {from:\"dna\"}, place_sounds {from:\"dna\"}. Core: add_layer (audioLead/audioTrail/audioFx), update_layer, add_animation. Refused: {retry:\"E1\", fix:{\"3\":{fields}}}."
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
                                        "Footage-led compose {from:\"dna\", footage:[...]} or {footage, music}; color_match/set_font/place_sounds transfer RefDna; optical moves/transitions; library op for fields. at: seconds, after:x, with:x, cue:x, auto.",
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
                                ("description", JsonNode::s("Refused edit code to resend")),
                                ("maxLength", JsonNode::Int(16)),
                            ]),
                        ),
                        (
                            "fix",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("object")),
                                (
                                    "description",
                                    JsonNode::s("Op index -> patch (null drops field or op)"),
                                ),
                            ]),
                        ),
                        (
                            "rev",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("integer")),
                                (
                                    "description",
                                    JsonNode::s("Expected rev (rebased or refused)"),
                                ),
                                ("minimum", JsonNode::Int(1)),
                            ]),
                        ),
                        ("project", str_prop()),
                        ("dry_run", bool_prop_desc("Preview receipt only")),
                        (
                            "request_id",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                ("description", JsonNode::s("Idempotency key")),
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
                JsonNode::s(
                    "Top findings with measured values and fix ops. fix:\"auto\" applies safe fixes. rules: codes (or true to repeat Rules). pixels:false skips renders; listen:false reads saved audio. Waive: edit waive_check.",
                ),
            ),
            (
                "inputSchema",
                obj_schema(
                    vec![
                        ("project", str_prop()),
                        ("scene", str_prop()),
                        (
                            "scope",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                (
                                    "enum",
                                    JsonNode::str_array(&["scene", "all", "document", "project"]),
                                ),
                            ]),
                        ),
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
                        ("listen", bool_prop()),
                        ("deep", bool_prop()),
                        (
                            "limit",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("integer")),
                                ("minimum", JsonNode::Int(1)),
                                ("maximum", JsonNode::Int(100)),
                            ]),
                        ),
                        (
                            "fps",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("number")),
                                ("description", JsonNode::s("Judder fps (default 30)")),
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
                JsonNode::s(
                    "See frames. sheet (default): 12 by shot; from/to. video: watch mp4. review: moments/seams (final needs). frame: at t or times. frames: from/to, every:n, times. motion: graph+trace. audio: the sound as a picture. zoom: layer. strip: anim (every:true). compare: rev. changed: since last. variants. try: sketch clip. source: clips/layer; crop:[x,y,w,h]% close. board: storyboard. reference: ref at t. versus: vs refs; from/to runs both. viewer: fresh viewer. critique: P0s block final.",
                ),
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
                    "Exact non-default props and anims for up to 10 targets (names, codes, selectors like text[fontSize>40], cues, speech:<layer>, cuts). fields limits keys; at samples time.",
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
                        ("at", num_min(0)),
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
                    "Export: start (begin), queue (list jobs), status, wait, cancel. draft (half-size <=30fps preview) or preview:fast (640px/15fps); from/to excerpt; final gated. More: library rules render.",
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
                                        "mp4", "webm", "mov", "gif", "png", "jpeg", "apng",
                                        "png-zip", "lottie", "still",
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
                        ("wait", bool_prop_desc("Wait for checked files")),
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
                    "Docs: op {name}, rules {name}, search/fonts/sounds/music {search}, media {page}, blocks, inspire {search|name|ideas}, guide, techniques.",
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
                    "list; revert, or undo: {turn} (one turn) or {rev} (only that edit); restore {rev} (reverts to rev) or {scene} (a deleted scene).",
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
                        ("scene", str_prop()),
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
                    "brief {ask|fields?}; try {auto:true | kind:\"sound\"} (3 rendered sketches or sound auditions); set_plan {steps|done}; add/reply/resolve/keep; deck {reroll|swap}; checkpoint {id}; answer {id, rev, words, read_as}; ask {question, options}; release; judge; intents; viewer/critique; verdict; needs; publish.",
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
                    "list; create {id, name, width, height, duration}; open/archive {id}; duplicate {id, name}; import {file, credit?: {title, maker, license, link}}; share {id, role}; record {options}; mods {install|remove: name}: kino's extras; manage {options}.",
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
                                        "settings",
                                        "share",
                                        "record",
                                        "mods",
                                        "manage",
                                    ]),
                                ),
                            ]),
                        ),
                        (
                            "role",
                            JsonNode::obj(vec![
                                ("type", JsonNode::s("string")),
                                ("enum", JsonNode::str_array(&["view", "comment"])),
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
                        ("install", str_prop()),
                        ("remove", str_prop()),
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

/// Compute the 16-character SHA-256 hash of a tool list.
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

/// Token budget report for the entire MCP `tools/list` response.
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

/// Build the effective reply text for an MCP `tools/call` result, appending `next: <call>` when
/// `response.next` is set and not already reflected in `response.text` (matching
/// `kino-cli`'s `effective_reply_text`).
fn effective_response_text(response: &ToolResponse) -> String {
    let base = response.text.as_str();
    let Some(next) = response
        .next
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return base.to_string();
    };
    let last_line_is_next = base
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .is_some_and(|l| l.trim_start().starts_with("next: "));
    let trimmed = base.trim_start();
    if last_line_is_next || trimmed.starts_with('{') || trimmed.starts_with('[') {
        return base.to_string();
    }
    if base.is_empty() {
        format!("next: {next}")
    } else if base.ends_with('\n') {
        format!("{base}next: {next}")
    } else {
        format!("{base}\nnext: {next}")
    }
}

/// Format an `AgentService` [`ToolResponse`] as an MCP `tools/call` result object.
pub fn tool_result_from_response(response: &ToolResponse) -> Value {
    let mut content = vec![json!({
        "type": "text",
        "text": effective_response_text(response),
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
        // Catalog hash after history learned to undo one edit by its rev.
        assert_eq!(tools_hash(&tools), "1362604329bd7ca1");
        assert!(
            report.definition_tokens <= 5_400,
            "tool list is {} tokens ({} chars), over 5,400 target",
            report.definition_tokens,
            report.definition_chars
        );
        assert_eq!(report.definition_chars, 10_613);
        assert_eq!(report.definition_tokens, 5_054);

        // No em dashes (U+2014) anywhere in instructions or tool definitions.
        assert!(!AGENT_INSTRUCTIONS.contains('\u{2014}'));
        assert!(!CHANNEL_INSTRUCTIONS.contains('\u{2014}'));
        for tool in &tools {
            assert!(!tool.to_json_string().contains('\u{2014}'));
        }
    }

    #[test]
    fn tool_result_from_response_appends_next_without_duplicating() {
        let ok_resp = ToolResponse::ok(json!({}), "saved rev 2").with_next("check {}");
        let ok_res = tool_result_from_response(&ok_resp);
        assert!(ok_res.get("isError").is_none());
        assert_eq!(ok_res["content"][0]["text"], "saved rev 2\nnext: check {}");

        let err_resp = ToolResponse::error("no_project", "No open project.")
            .with_next("project {action:\"create\"}");
        let err_res = tool_result_from_response(&err_resp);
        assert_eq!(err_res["isError"], true);
        assert_eq!(
            err_res["content"][0]["text"],
            "No open project.\nnext: project {action:\"create\"}"
        );

        let already_end = ToolResponse::ok(json!({}), "ok\nnext: look {mode:\"review\"}")
            .with_next("look {mode:\"review\"}");
        assert_eq!(
            tool_result_from_response(&already_end)["content"][0]["text"],
            "ok\nnext: look {mode:\"review\"}"
        );

        // Early `next:` line does not suppress the canonical trailing `next:` line (matches kino-cli).
        let already_inline =
            ToolResponse::ok(json!({}), "next: check {}\nlong body").with_next("check {}");
        assert_eq!(
            tool_result_from_response(&already_inline)["content"][0]["text"],
            "next: check {}\nlong body\nnext: check {}"
        );

        let other_final_next =
            ToolResponse::ok(json!({}), "ok\nnext: status {}").with_next("check {}");
        assert_eq!(
            tool_result_from_response(&other_final_next)["content"][0]["text"],
            "ok\nnext: status {}"
        );

        let empty_text = ToolResponse::ok(json!({}), "").with_next("status {}");
        assert_eq!(
            tool_result_from_response(&empty_text)["content"][0]["text"],
            "next: status {}"
        );

        let trailing_nl = ToolResponse::ok(json!({}), "done\n").with_next("status {}");
        assert_eq!(
            tool_result_from_response(&trailing_nl)["content"][0]["text"],
            "done\nnext: status {}"
        );

        let blank_next = ToolResponse::ok(json!({}), "done").with_next("   ");
        assert_eq!(
            tool_result_from_response(&blank_next)["content"][0]["text"],
            "done"
        );

        let json_text = ToolResponse::ok(json!({}), r#"{"ok":true}"#).with_next("status {}");
        assert_eq!(
            tool_result_from_response(&json_text)["content"][0]["text"],
            r#"{"ok":true}"#
        );

        let array_text = ToolResponse::ok(json!({}), r#"[1,2,3]"#).with_next("status {}");
        assert_eq!(
            tool_result_from_response(&array_text)["content"][0]["text"],
            r#"[1,2,3]"#
        );

        // Mentioning "next: <call>" inside prose body must not suppress the trailing next line.
        let quoted = ToolResponse::ok(
            json!({}),
            "Note said: next: status {} yesterday.\nStill needs review.",
        )
        .with_next("status {}");
        assert_eq!(
            tool_result_from_response(&quoted)["content"][0]["text"],
            "Note said: next: status {} yesterday.\nStill needs review.\nnext: status {}"
        );

        // Existing trailing next line is not duplicated.
        let trailing = ToolResponse::ok(json!({}), "done\nnext: look {\"mode\":\"sheet\"}")
            .with_next("status {}");
        assert_eq!(
            tool_result_from_response(&trailing)["content"][0]["text"],
            "done\nnext: look {\"mode\":\"sheet\"}"
        );
    }

    #[test]
    fn mcp_library_topics_match_agent_library_topics() {
        assert_eq!(
            LIBRARY_TOPICS,
            kino_agent::library::MCP_LIBRARY_TOPICS.as_slice()
        );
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
}
