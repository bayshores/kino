//! The order and board gates, as the original's (brief-direction.mjs orderSteps and
//! service-versus-gates.mjs boardGate, refuseUnbuilt, refuseOutOfOrder, refuseBeforeBoard and
//! refuseDraftBeforeBoard). A briefed video finds its idea before the template: its first build
//! waits for 2 saved references, each studied (`order_needed`). The storyboard comes before the
//! cut: the first build or the first cut of a briefed video whose board stop is open waits for
//! the board (`board_needed`), and so do its draft renders. The person's own calls pass.
//!
//! After the references: 5 treatments, their pick (treatments.rs) and the signature and spine
//! the pick drafts. Not ported yet: the compare and label parts (no reference searches or seen
//! labels are kept), the song in a search and in the drafted payoff, the sketch round's app
//! branches and the project's own picture as a words-only signature's source.
//! Plain functions over the document and the agent state; no file is read or written here.

use kino_schema::{Animation, ApprovalPolicy, DashboardSettings, Document, LayerType};
use kino_store::AgentState;
use serde_json::{Value, json};
use std::collections::BTreeSet;

use crate::types::{CallerContext, ToolResponse};

const REFERENCES_WANTED: usize = 2;
const REFERENCE_SKIP_UNDER: f64 = crate::references::REFERENCE_SKIP_UNDER;
/// The brief lines whose quoted names fill the first reference search.
const NAMED_LINES: [&str; 3] = ["message", "made_from", "look_sound"];
const MAX_NAMED: usize = 3;
const SEARCH_LIMIT: usize = 100;
const NAME_LIMIT: usize = 40;
const ASK_STEP: &str = "save their message (ask)";

/// One open part of the order: its words, its exact call (tool and input), the same search
/// without the song (`alt`) and the saved references still to study (`refs`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Step {
    pub step: String,
    pub tool: &'static str,
    pub input: Value,
    pub alt: Option<Value>,
    pub refs: Vec<String>,
}

impl Step {
    fn new(step: impl Into<String>, tool: &'static str, input: Value) -> Self {
        Self {
            step: step.into(),
            tool,
            input,
            alt: None,
            refs: Vec::new(),
        }
    }

    /// The call as the agent types it: `look {"mode":"reference"}`.
    pub fn call_text(&self) -> String {
        call_text(self.tool, &self.input)
    }

    fn next_call(&self) -> Value {
        json!({ "tool": self.tool, "input": self.input })
    }
}

fn call_text(tool: &str, input: &Value) -> String {
    format!("{tool} {input}")
}

/// A brief was saved: a revision, a reply or no_playback (the original's hasBrief). Stricter than
/// any field being set: a stored ask alone makes no brief.
pub(crate) fn brief_saved(state: &AgentState) -> bool {
    let Some(brief) = state.brief.as_ref() else {
        return false;
    };
    brief["rev"].as_f64().is_some_and(|rev| rev != 0.0)
        || brief["log"].as_array().is_some_and(|log| !log.is_empty())
        || truthy(&brief["noPlayback"])
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// The person's message is stored, or ask:"none" says there is none on purpose.
fn ask_given(state: &AgentState) -> bool {
    let brief = crate::brief::load_brief(state);
    brief.ask_none || brief.asks.iter().any(|ask| !ask.text.trim().is_empty())
}

/// What the order reads from a video: its length (the longest scene's) and its layers.
fn seconds_of(doc: &Document) -> f64 {
    doc.scenes
        .iter()
        .map(|scene| scene.duration)
        .fold(0.0, f64::max)
}

fn layers_of(doc: &Document) -> usize {
    doc.scenes.iter().map(|scene| scene.layers.len()).sum()
}

/// Built, checked and looked at: the original's isBuilt.
pub(crate) fn is_built(state: &AgentState, doc: &Document) -> bool {
    layers_of(doc) > 0
        && state.checked.as_ref().is_some_and(|c| truthy(&c["rev"]))
        && state.extra.get("lastLook").is_some_and(truthy)
}

fn waived(doc: &Document, code: &str) -> bool {
    doc.check_waivers
        .iter()
        .flatten()
        .any(|waiver| waiver.code == code && waiver.target == "*")
}

/// The things a brief names in quotes ("...", curly double quotes, '...' or curly single
/// quotes), 2 to 40 characters each, in order and without repeats.
pub(crate) fn named_things(state: &AgentState) -> Vec<String> {
    let brief = crate::brief::load_brief(state);
    let mut names: Vec<String> = Vec::new();
    for field in NAMED_LINES {
        let Some(line) = brief.fields.get(field) else {
            continue;
        };
        if line.text.trim().is_empty() {
            continue;
        }
        for found in quoted(&line.text) {
            let name: String = found
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(NAME_LIMIT)
                .collect();
            let lower = name.to_lowercase();
            if name.chars().count() >= 2 && !names.iter().any(|have| have.to_lowercase() == lower) {
                names.push(name);
            }
        }
    }
    names
}

/// The quoted runs of a line, as the original's pattern finds them: a quote at the start or after
/// a space or "(", closed by its pair within 2 to 40 characters; a straight single quote also
/// needs the end, a space or punctuation after it (so "it's" is no quote).
fn quoted(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let opens = i == 0 || chars[i - 1].is_whitespace() || chars[i - 1] == '(';
        let close = match chars[i] {
            '"' => Some('"'),
            '\u{201C}' => Some('\u{201D}'),
            '\'' => Some('\''),
            '\u{2018}' => Some('\u{2019}'),
            _ => None,
        };
        if let (true, Some(close)) = (opens, close)
            && let Some(end) = chars[i + 1..].iter().position(|c| *c == close)
        {
            let inside = &chars[i + 1..i + 1 + end];
            let after = chars.get(i + 2 + end);
            let ends_well =
                close != '\'' || after.is_none_or(|c| c.is_whitespace() || ".,;:!?)".contains(*c));
            if (2..=NAME_LIMIT).contains(&inside.len()) && ends_well {
                found.push(inside.iter().collect());
                i += end + 2;
                continue;
            }
        }
        i += 1;
    }
    found
}

/// The brief's `about` quote cut to whole words within 40 characters; "" when there is none.
fn about_words(state: &AgentState) -> String {
    let brief = crate::brief::load_brief(state);
    let quote = brief
        .about
        .as_ref()
        .or_else(|| brief.fields.get("about"))
        .and_then(|line| line.quote.clone())
        .unwrap_or_default();
    let mut text = String::new();
    for word in quote.split_whitespace() {
        let longer = if text.is_empty() {
            word.to_string()
        } else {
            format!("{text} {word}")
        };
        if longer.chars().count() > NAME_LIMIT {
            break;
        }
        text = longer;
    }
    text
}

/// The first reference search: the brief's quoted names (at most 3), else the person's subject
/// words, and "edit". None when it names nothing (the step keeps its open placeholder). The app
/// keeps no song title, so there is no search without the song.
pub(crate) fn reference_search(state: &AgentState) -> Option<String> {
    let mut named = named_things(state);
    if named.is_empty() {
        let subject = about_words(state);
        if !subject.is_empty() {
            named.push(subject);
        }
    }
    named.truncate(MAX_NAMED);
    if named.is_empty() {
        return None;
    }
    let words = |kept: &[String]| {
        let mut all = kept.to_vec();
        all.push("edit".to_string());
        all.join(" ")
    };
    let mut kept = named;
    while words(&kept).chars().count() > SEARCH_LIMIT && kept.len() > 1 {
        kept.pop();
    }
    Some(words(&kept).chars().take(SEARCH_LIMIT).collect())
}

/// The parts of the order still open, without the person's message: find 2 references, then
/// study each of the first 2 saved. None for a video without a saved brief, under 5 s, or whose
/// references are waived.
fn open_parts(state: &AgentState, doc: &Document) -> Vec<Step> {
    if !brief_saved(state) || seconds_of(doc) < REFERENCE_SKIP_UNDER {
        return Vec::new();
    }
    let mut open = if waived(doc, "reference") {
        Vec::new()
    } else {
        reference_parts(state)
    };
    if !waived(doc, "treatments") {
        open.extend(treatment_part(state, doc));
    }
    open
}

/// The `notes {action:"brief", fields}` call.
fn brief_call(fields: Value) -> Value {
    json!({ "action": "brief", "fields": fields })
}

/// One empty treatment, each placeholder naming its length limit.
fn treatment_placeholder() -> Value {
    use crate::treatments::limit;
    let most = |key: &str| format!("; {} characters at most>", limit(key));
    json!({
        "idea": format!("<the story in one line, from this material; {} characters at most>", limit("idea")),
        "who": format!("<whose want or fear drives it: a person, a crew, a viewer, a thing{}", most("who")),
        "tension": format!("<what they want, fear or wonder before the turn{}", most("tension")),
        "turn": format!("<the on-screen moment it flips{}", most("turn")),
        "move": format!("<the signature move{}", most("move")),
        "ending": format!("<the last image, from this material{}", most("ending")),
        "type": format!("<the type and how it appears, from the references you studied{}", most("type")),
        "p": "<0 to 1: how typical the story is>",
        "source": format!("<the file or screen the move uses, and the moment{}", most("source")),
    })
}

/// The beats the build waits for, the drafted spine's roles and their shares of the runtime.
const STORY_ROLES: [&str; 3] = ["problem", "turn", "payoff"];
const IDEA_SPINE: [&str; 6] = ["hook", "problem", "turn", "signature", "payoff", "end"];
const SPINE_SHARES: [(f64, f64); 6] = [
    (0.0, 0.1),
    (0.1, 0.3),
    (0.3, 0.45),
    (0.45, 0.7),
    (0.7, 0.9),
    (0.9, 1.0),
];

fn has_purpose(spine: &[Value], role: &str) -> bool {
    spine.iter().any(|beat| {
        beat["role"] == role
            && beat["purpose"]
                .as_str()
                .is_some_and(|p| !p.trim().is_empty())
    })
}

/// A number as the original prints it: whole numbers without ".0".
fn plain_number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

/// The spine drafted from the pick (the original's draftSpine, without a measured song): with
/// none saved, the 6 idea beats over the video's seconds (30 when unknown), told by the pick's
/// who, tension, turn and ending; a saved spine kept, each missing story beat put after the last
/// saved beat before it. Also where each saved beat moved to.
fn draft_spine(
    saved: &[Value],
    entry: &Value,
    seconds: Option<f64>,
    subject: bool,
) -> (Vec<Value>, Vec<usize>) {
    let total = seconds
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(30.0);
    let at = |share: f64| plain_number((share * total * 10.0).round() / 10.0);
    let text = |key: &str| entry[key].as_str().filter(|t| !t.is_empty());
    let drafted = |role: &str| {
        let index = IDEA_SPINE.iter().position(|r| *r == role).unwrap_or(0);
        let (from, to) = SPINE_SHARES[index];
        let purpose = match role {
            "hook" => text("who").map(|who| {
                if !subject {
                    format!("<the first image of {who}'s story>")
                } else if crate::order::viewer_who(who) {
                    "<the first shot of the subject's story>".to_string()
                } else {
                    format!("<the first shot of {who}'s story>")
                }
            }),
            "problem" => text("tension").map(String::from),
            "turn" => text("turn").map(String::from),
            "payoff" => Some("<what the turn pays off>".to_string()),
            "end" => text("ending").map(String::from),
            _ => None,
        }
        .unwrap_or_else(|| format!("<what the {role} does>"));
        json!({ "role": role, "from": at(from), "to": at(to), "purpose": purpose })
    };
    if saved.is_empty() {
        return (
            IDEA_SPINE.iter().map(|role| drafted(role)).collect(),
            Vec::new(),
        );
    }
    let rank_of = |role: &Value| {
        role.as_str()
            .and_then(|r| IDEA_SPINE.iter().position(|i| *i == r))
    };
    // Each beat with the saved index it came from (None for a drafted one).
    let mut spine: Vec<(Value, Option<usize>)> = saved
        .iter()
        .cloned()
        .enumerate()
        .map(|(i, b)| (b, Some(i)))
        .collect();
    for role in STORY_ROLES {
        let beats: Vec<Value> = spine.iter().map(|(b, _)| b.clone()).collect();
        if has_purpose(&beats, role) {
            continue;
        }
        let rank = IDEA_SPINE.iter().position(|r| *r == role).unwrap_or(0);
        let before = spine
            .iter()
            .rposition(|(beat, _)| rank_of(&beat["role"]).is_some_and(|r| r < rank));
        spine.insert(before.map_or(0, |b| b + 1), (drafted(role), None));
    }
    let mut moved = vec![0; saved.len()];
    for (at, (_, from)) in spine.iter().enumerate() {
        if let Some(from) = from {
            moved[*from] = at;
        }
    }
    (spine.into_iter().map(|(b, _)| b).collect(), moved)
}

/// A who that is the viewer, never on camera in found footage.
pub(crate) fn viewer_who(who: &str) -> bool {
    static VIEWER: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| {
        regex_lite::Regex::new(r"(?i)\b(you|viewers?|audience|watchers?|fans?)\b").unwrap()
    });
    VIEWER.is_match(who)
}

/// An edit of a subject in footage with no product (the original's isSubjectEdit): the brief's
/// words ask for an edit of existing material and name no product, or the video has footage and
/// the words name no product's things.
fn is_subject_edit(state: &AgentState, doc: &Document) -> bool {
    use regex_lite::Regex;
    use std::sync::LazyLock;
    const FORM: &str = "edits?|montages?|compilations?|highlights?|tributes?|recaps?|supercuts?|mashups?|fan ?cams?";
    static NAMES_PRODUCT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(apps?|products?|startups?|saas|software|websites?|demo|promo|commercial|screenshots?|screen recordings?)\b").unwrap()
    });
    static PRODUCT_WORDS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(apps?|products?|launch(?:es|ing)?|features?|startups?|saas|software|websites?|brand|stores?|shop|platform|tool|service|demo|promo|ad|commercial|screenshots?|screen recordings?)\b").unwrap()
    });
    static FORM_WORD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"(?i)\b({FORM})\b")).unwrap());
    static SUBJECT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(anime|manga|cartoons?|movies?|films?|sports?|football|soccer|basketball|baseball|hockey|tennis|boxing|mma|wrestling|racing|skat(?:e|ing)|surf(?:ing)?|travel|vacation|gameplay)\b").unwrap()
    });
    static GAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"(?i)\b(games?|gaming)\s+({FORM})\b")).unwrap());
    static ALONE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(amvs?|scene ?packs?)\b").unwrap());
    let brief = crate::brief::load_brief(state);
    let mut parts: Vec<String> = Vec::new();
    for name in ["message", "made_from", "about"] {
        if let Some(line) = brief.fields.get(name) {
            parts.push(line.text.clone());
            parts.extend(line.quote.clone());
        }
    }
    parts.extend(brief.asks.iter().map(|ask| ask.text.clone()));
    let words = parts.join(" ");
    if words.trim().is_empty() || NAMES_PRODUCT.is_match(&words) {
        return false;
    }
    if ALONE.is_match(&words)
        || GAME.is_match(&words)
        || (FORM_WORD.is_match(&words) && SUBJECT.is_match(&words))
    {
        return true;
    }
    let footage = doc
        .scenes
        .iter()
        .flat_map(|scene| scene.layers.iter())
        .any(|layer| layer.layer_type == LayerType::Video);
    footage && !PRODUCT_WORDS.is_match(&words)
}

/// The treatments part of the order: write 5, then the pick, then the signature and the spine
/// the pick drafts. None once all are saved.
fn treatment_part(state: &AgentState, doc: &Document) -> Option<Step> {
    let brief = state.brief.as_ref()?;
    let write = brief_call(json!({ "treatments": vec![treatment_placeholder(); 5] }));
    let treatments = &brief["treatments"];
    if treatments["list"].is_null() {
        return Some(Step::new("write 5 treatments", "notes", write));
    }
    let picked = &treatments["picked"];
    if picked.is_null() {
        let left = crate::treatments::pick_left_to_agent(brief);
        let just_start = regex_lite::Regex::new(r"(?i)just start")
            .is_ok_and(|re| re.is_match(brief["noPlayback"]["reason"].as_str().unwrap_or("")));
        let step = crate::treatments::pick_step(
            state.extra.get("tries"),
            brief,
            treatments,
            left || just_start,
            &write,
        );
        return Some(match step {
            Some((words, input)) => Step::new(words, "notes", input),
            None => Step::new(
                "ask their treatment pick",
                "notes",
                brief_call(
                    json!({ "treatments": { "pick": "<A, B or C>", "quote": "<their words>" } }),
                ),
            ),
        });
    }
    let entry = crate::treatments::picked_entry(treatments)?;
    let style = &brief["style"];
    let saved_spine: Vec<Value> = style["spine"].as_array().cloned().unwrap_or_default();
    let signatures = style["signatures"].as_array().filter(|s| !s.is_empty());
    let need_signature = !truthy(&style["idea"]) || signatures.is_none();
    let missing: Vec<&str> = if truthy(&entry["tension"]) && truthy(&entry["turn"]) {
        STORY_ROLES
            .into_iter()
            .filter(|role| !has_purpose(&saved_spine, role))
            .collect()
    } else {
        Vec::new()
    };
    if !need_signature && missing.is_empty() {
        return None;
    }
    // Beats are timed over the brief's length; else the scene's, unless it is create's default.
    let scene_seconds = Some(seconds_of(doc)).filter(|s| Some(*s) != state.default_length);
    let length = brief["length"]["seconds"].as_f64().filter(|s| *s > 0.0);
    let subject = is_subject_edit(state, doc);
    let spine = (!missing.is_empty())
        .then(|| draft_spine(&saved_spine, entry, length.or(scene_seconds), subject));
    let beat_in = |index: Option<usize>| -> Option<usize> {
        if let (Some((_, moved)), Some(index)) = (&spine, index)
            && let Some(at) = moved.get(index)
        {
            return Some(*at);
        }
        let beats = spine.as_ref().map_or(&saved_spine, |(beats, _)| beats);
        beats.iter().position(|beat| beat["role"] == "signature")
    };
    let mut fields = serde_json::Map::new();
    if brief["style"].is_null() {
        fields.insert("by".into(), json!("guessed"));
    }
    if need_signature {
        let source = entry["source"].as_str();
        let (only, material) = if subject {
            (
                "only this subject and its footage",
                "the shot of the subject",
            )
        } else {
            ("only this product", "a screenshot or clip of the product")
        };
        let source = if crate::treatments::words_only(source) {
            format!("<{material}, and the moment>")
        } else {
            source.unwrap_or_default().to_string()
        };
        if !truthy(&style["idea"]) {
            fields.insert("idea".into(), entry["idea"].clone());
        }
        let beat = beat_in(None).map_or_else(|| json!("<index of its spine beat>"), |b| json!(b));
        fields.insert(
            "signatures".into(),
            json!([{ "beat": beat, "what": entry["move"], "source": source, "why": format!("<why {only}>") }]),
        );
    } else if spine.is_some()
        && let Some(saved) = signatures
    {
        let moved: Vec<Value> = saved
            .iter()
            .map(|signature| {
                let index = signature["beat"].as_u64().map(|b| b as usize);
                let mut next = signature.clone();
                next["beat"] = json!(beat_in(index).unwrap_or(0));
                next
            })
            .collect();
        if moved.iter().zip(saved).any(|(a, b)| a["beat"] != b["beat"]) {
            fields.insert("signatures".into(), json!(moved));
        }
    }
    let has_spine = spine.is_some();
    if let Some((beats, _)) = spine {
        fields.insert("spine".into(), json!(beats));
    }
    let words = if !need_signature {
        let list = match missing.as_slice() {
            [one] => (*one).to_string(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
            [] => String::new(),
        };
        format!("add the spine's {list} (notes brief style.spine)")
    } else if has_spine {
        "save the signature and spine".to_string()
    } else {
        "save the signature".to_string()
    };
    Some(Step::new(
        words,
        "notes",
        brief_call(json!({ "style": Value::Object(fields) })),
    ))
}

/// The reference parts: find 2 references, then study each of the first 2 saved.
fn reference_parts(state: &AgentState) -> Vec<Step> {
    let mut open = Vec::new();
    let refs = crate::references::saved_refs(state);
    let count = refs.saved.len();
    if count < REFERENCES_WANTED {
        let left = REFERENCES_WANTED - count;
        let search = reference_search(state).unwrap_or_else(|| "<an edit like yours>".to_string());
        let words = if count > 0 {
            format!("find {left} more reference (inspire)")
        } else {
            format!("find {REFERENCES_WANTED} references (inspire)")
        };
        open.push(Step::new(
            words,
            "library",
            json!({ "topic": "inspire", "search": search }),
        ));
    }
    let unstudied: Vec<&String> = refs
        .saved
        .iter()
        .filter(|id| !refs.studied.contains(id))
        .collect();
    let needed = REFERENCES_WANTED.saturating_sub(count - unstudied.len());
    let still: Vec<String> = unstudied.into_iter().take(needed).cloned().collect();
    if count == 0 {
        open.push(Step::new(
            "study a reference (look)",
            "look",
            json!({ "mode": "reference", "ref": "<a saved reference>" }),
        ));
    } else if let Some(first) = still.first() {
        let more = if still.len() > 1 {
            format!(" +{}", still.len() - 1)
        } else {
            String::new()
        };
        let mut step = Step::new(
            format!("study {first}{more} (look)"),
            "look",
            json!({ "mode": "reference", "ref": first }),
        );
        step.refs = still.clone();
        open.push(step);
    }
    open
}

/// Every part of the order still open, in order. With `ask`, the person's message comes first
/// while a part is open, the message is not stored and the video is not built (status names it;
/// the build refusal does not).
pub(crate) fn order_steps(state: &AgentState, doc: &Document, ask: bool) -> Vec<Step> {
    let parts = open_parts(state, doc);
    if ask && !parts.is_empty() && !ask_given(state) && !is_built(state, doc) {
        let first = Step::new(
            ASK_STEP,
            "notes",
            json!({ "action": "brief", "fields": { "ask": "<their message, pasted whole>" } }),
        );
        return std::iter::once(first).chain(parts).collect();
    }
    parts
}

/// The designed layers (not video or audio) and every animation of a document, by id.
fn built_ids(doc: &Document) -> BTreeSet<String> {
    fn walk(list: &[Animation], found: &mut BTreeSet<String>) {
        for animation in list {
            found.insert(animation.id().to_string());
            if let Animation::Composed(composed) = animation {
                walk(&composed.animations, found);
            }
        }
    }
    let mut found = BTreeSet::new();
    for layer in doc.scenes.iter().flat_map(|scene| &scene.layers) {
        if layer.layer_type == LayerType::Audio {
            continue;
        }
        if layer.layer_type != LayerType::Video {
            found.insert(layer.id.clone());
        }
        walk(&layer.animations, &mut found);
    }
    found
}

/// "first" when an edit adds a designed layer or an animation to a video that had none, "more"
/// when it had some, else None (footage and sound placed as they are are material).
pub(crate) fn builds_something(before: &Document, after: &Document) -> Option<&'static str> {
    let old = built_ids(before);
    if built_ids(after).iter().all(|id| old.contains(id)) {
        return None;
    }
    Some(if old.is_empty() { "first" } else { "more" })
}

/// Video layers that play one after another: two in a scene (not a component) whose playback
/// ranges differ.
pub(crate) fn cuts_video(doc: &Document) -> bool {
    doc.scenes.iter().any(|scene| {
        if scene.is_component {
            return false;
        }
        let ranges: Vec<_> = scene
            .layers
            .iter()
            .filter(|layer| layer.layer_type == LayerType::Video)
            .filter_map(|layer| kino_anim::playback::media_playback_range(layer, scene.duration))
            .collect();
        ranges.iter().any(|one| {
            ranges.iter().any(|other| {
                (one.start - other.start).abs() > 0.01 || (one.end - other.end).abs() > 0.01
            })
        })
    })
}

fn by_person(caller: &CallerContext) -> bool {
    caller.channel == "desktop" || caller.approved.is_some()
}

/// The board stop as the board gate reads it: open on a briefed video at least as long as the
/// board's skip length (the brief's controls, else settings), unless the controls say "go" or
/// the settings allow it; held until a board round was approved once. `document` is the video
/// the stop is judged on; `saved` whether the board counts as saved. Some(step) while it holds.
pub(crate) fn board_gate(
    state: &AgentState,
    settings: &DashboardSettings,
    caller: &CallerContext,
    document: &Document,
    saved: bool,
) -> Option<Step> {
    if by_person(caller) || !brief_saved(state) {
        return None;
    }
    let controls = state.brief.as_ref().map(|b| &b["controls"]);
    let skip_under = controls
        .and_then(|c| c["skipUnder"]["board"].as_u64())
        .unwrap_or(settings.limits.skip_board_under) as f64;
    if seconds_of(document) < skip_under {
        return None;
    }
    let released = match controls.and_then(|c| c["stops"]["board"].as_str()) {
        Some(value) => value == "go",
        None => settings.approvals.get("checkpoint-board") == Some(&ApprovalPolicy::Allow),
    };
    if released {
        return None;
    }
    let passed_once = crate::stops::parse_stops(state)
        .iter()
        .any(|round| round.kind == crate::stops::StopKind::Board && round.status.is_passing());
    if passed_once {
        return None;
    }
    Some(if saved {
        Step::new(
            "ask board",
            "notes",
            json!({ "action": "checkpoint", "id": "board" }),
        )
    } else {
        Step::new(
            "save the storyboard",
            "edit",
            json!({ "ops": [{ "op": "board", "music": "<song layer or file>", "shots": [{ "<library {topic:\"op\", name:\"board\"}>": "" }] }] }),
        )
    })
}

fn refusal(code: &str, message: String, next: String, call: &Step) -> ToolResponse {
    let mut response = ToolResponse::error(code, message).with_next(next);
    response.data["nextCall"] = call.next_call();
    response
}

/// Building before the order is done: `order_needed`, naming every open part with its call.
pub(crate) fn refuse_out_of_order(
    state: &AgentState,
    caller: &CallerContext,
    document: &Document,
) -> Option<ToolResponse> {
    if by_person(caller) || !brief_saved(state) {
        return None;
    }
    let steps = order_steps(state, document, false);
    let (order, later) = steps.split_first()?;
    let skip = if order.tool == "notes" {
        "edit waive_check {code:\"treatments\", target:\"*\", reason}"
    } else {
        "edit waive_check {code:\"reference\", target:\"*\", reason}"
    };
    let then = if later.is_empty() {
        String::new()
    } else {
        let words: Vec<&str> = later.iter().map(|entry| entry.step.as_str()).collect();
        format!(" Then: {}.", words.join("; "))
    };
    let also = order
        .alt
        .as_ref()
        .map(|alt| format!(" Or without the song: {}.", call_text("library", alt)))
        .unwrap_or_default();
    let study = if order.refs.is_empty() {
        String::new()
    } else {
        let calls: Vec<String> = order
            .refs
            .iter()
            .map(|r| call_text("look", &json!({ "mode": "reference", "ref": r })))
            .collect();
        format!(
            " {REFERENCES_WANTED} saved references must each be studied; still to study: {}.",
            calls.join(", ")
        )
    };
    Some(refusal(
        "order_needed",
        format!(
            "Nothing was built: this briefed video finds its idea before the template. Next: {}.{then}",
            order.step
        ),
        format!(
            "Send the call below, then build.{also}{study} Importing media, set_brand, notes, library, look and inspect work now. A deliberate skip the person sees: {skip}."
        ),
        order,
    ))
}

/// The first build or the first cut before the storyboard: `board_needed`. The saved board is
/// read from the document the edit started from, so an edit that saves the board and cuts in one
/// call is refused whole.
pub(crate) fn refuse_before_board(
    state: &AgentState,
    settings: &DashboardSettings,
    caller: &CallerContext,
    before: &Document,
    after: &Document,
) -> Option<ToolResponse> {
    if !(builds_something(before, after) == Some("first")
        || (!cuts_video(before) && cuts_video(after)))
    {
        return None;
    }
    let gate = board_gate(state, settings, caller, after, before.board.is_some())?;
    let placed: BTreeSet<&str> = before
        .scenes
        .iter()
        .flat_map(|scene| scene.layers.iter().map(|layer| layer.id.as_str()))
        .collect();
    let clips = after.scenes.iter().any(|scene| {
        scene.layers.iter().any(|layer| {
            layer.layer_type == LayerType::Video && !placed.contains(layer.id.as_str())
        })
    });
    let hear = if clips {
        " To see a clip with its sound before the board, no layer needed: look {mode:\"source\", layer:\"<clip code>\"}."
    } else {
        ""
    };
    Some(refusal(
        "board_needed",
        format!(
            "Nothing was built: the storyboard comes before the cut, so the person can still change it. Next: {}.",
            gate.step
        ),
        format!("Importing media, the board op, library, look, notes and inspect work now.{hear}"),
        &gate,
    ))
}

/// The order gate (on the first build) and the board gate, on the edit as built.
pub(crate) fn refuse_unbuilt(
    state: &AgentState,
    settings: &DashboardSettings,
    caller: &CallerContext,
    before: &Document,
    after: &Document,
) -> Option<ToolResponse> {
    if builds_something(before, after) == Some("first")
        && let Some(refused) = refuse_out_of_order(state, caller, after)
    {
        return Some(refused);
    }
    refuse_before_board(state, settings, caller, before, after)
}

/// A draft render waits for the storyboard too, for the agent's calls only.
pub(crate) fn refuse_draft_before_board(
    state: &AgentState,
    settings: &DashboardSettings,
    caller: &CallerContext,
    document: &Document,
) -> Option<ToolResponse> {
    let gate = board_gate(state, settings, caller, document, document.board.is_some())?;
    Some(refusal(
        "board_needed",
        format!(
            "A draft waits for the storyboard (never asked): ask board first; look shows frames now. Next: {}.",
            gate.step
        ),
        "Importing media, the board op, library, look, notes and inspect work now.".to_string(),
        &gate,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn briefed(seconds: f64) -> (AgentState, Document) {
        let state = AgentState {
            brief: Some(
                json!({ "rev": 1, "fields": { "message": { "text": "A \"Night Bus\" and 'Kai' story", "by": "you" } } }),
            ),
            ..AgentState::default()
        };
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = seconds;
        doc.scenes[0].layers.clear();
        (state, doc)
    }

    #[test]
    fn quoted_names_fill_the_first_search_and_skip_apostrophes() {
        assert_eq!(
            quoted("it's \"Neon Rain\" (‘Kai’) and 'x' 'Sora'."),
            vec!["Neon Rain", "Kai", "Sora"]
        );
        let (state, _) = briefed(10.0);
        assert_eq!(
            reference_search(&state).as_deref(),
            Some("Night Bus Kai edit")
        );
    }

    #[test]
    fn the_order_asks_for_references_then_their_study_and_names_the_message_first() {
        let (mut state, doc) = briefed(10.0);
        let steps = order_steps(&state, &doc, true);
        let words: Vec<&str> = steps.iter().map(|s| s.step.as_str()).collect();
        assert_eq!(
            words,
            vec![
                "save their message (ask)",
                "find 2 references (inspire)",
                "study a reference (look)",
                "write 5 treatments"
            ]
        );
        state.extra.insert(
            "references".into(),
            json!({ "saved": ["r1", "r2"], "studied": ["r2"] }),
        );
        let steps = order_steps(&state, &doc, false);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].step, "study r1 (look)");
        assert_eq!(steps[0].refs, vec!["r1"]);
        // Under 5 s, or without a saved brief, nothing is ordered.
        let (short_state, short) = briefed(4.0);
        assert!(order_steps(&short_state, &short, true).is_empty());
        state.brief = Some(json!({ "fields": {} }));
        assert!(order_steps(&state, &doc, true).is_empty());
    }

    #[test]
    fn treatments_then_their_pick_then_the_signature_and_spine_it_drafts() {
        let (mut state, mut doc) = briefed(10.0);
        doc.check_waivers = Some(vec![kino_schema::CheckWaiver {
            code: "reference".into(),
            target: "*".into(),
            reason: "test".into(),
            detail: None,
            extra: Default::default(),
        }]);
        let first = order_steps(&state, &doc, false);
        assert_eq!(first[0].step, "write 5 treatments");
        let list = first[0].input["fields"]["treatments"].clone();
        assert_eq!(list.as_array().map(Vec::len), Some(5));
        assert_eq!(
            list[0]["who"],
            "<whose want or fear drives it: a person, a crew, a viewer, a thing; 40 characters at most>"
        );
        let entry = |idea: &str, who: &str, p: f64| json!({ "idea": idea, "who": who, "tension": "will it rain?", "turn": "the bus stops", "move": "whip-pan", "ending": "the last stop", "type": format!("{who} serif"), "p": p, "source": "bus.mp4" });
        let five = json!([
            entry("a", "Kai", 0.2),
            entry("b", "the bus", 0.4),
            entry("c", "a dog", 0.9),
            entry("d", "the city", 0.1),
            entry("e", "rain", 0.3)
        ]);
        let brief = state.brief.as_mut().unwrap();
        crate::brief::save_treatments(brief, &json!({ "treatments": five })).unwrap();
        assert_eq!(brief["rev"], 2);
        assert_eq!(
            order_steps(&state, &doc, false)[0].step,
            "ask their treatment pick"
        );
        // A pick left to the agent ("your call") is its own, with why.
        let brief = state.brief.as_mut().unwrap();
        brief["log"] = json!([{ "q": crate::treatments::PICK_QUESTION, "a": "your call" }]);
        assert_eq!(
            order_steps(&state, &doc, false)[0].step,
            "pick a treatment, with why"
        );
        let pick = json!({ "treatments": { "pick": "A", "why": "everyone rode that bus" } });
        crate::brief::save_treatments(state.brief.as_mut().unwrap(), &pick).unwrap();
        let brief = state.brief.as_ref().unwrap();
        assert_eq!(brief["fields"]["idea"]["text"], "d");
        assert_eq!(brief["style"]["type"], "the city serif");
        let step = &order_steps(&state, &doc, false)[0];
        assert_eq!(step.step, "save the signature and spine");
        let style = &step.input["fields"]["style"];
        assert_eq!(style["signatures"][0]["beat"], 3);
        assert_eq!(
            style["spine"][1],
            json!({ "role": "problem", "from": 1, "to": 3, "purpose": "will it rain?" })
        );
        let saved = &mut state.brief.as_mut().unwrap()["style"];
        saved["signatures"] = style["signatures"].clone();
        saved["spine"] = style["spine"].clone();
        assert!(order_steps(&state, &doc, false).is_empty());
    }

    #[test]
    fn a_build_is_first_more_or_nothing_and_a_cut_needs_two_ranges() {
        let (_, before) = briefed(10.0);
        let mut after = before.clone();
        let clip = kino_schema::create_layer_with_id(LayerType::Video, "v1");
        after.scenes[0].layers.push(clip.clone());
        assert_eq!(builds_something(&before, &after), None);
        assert!(!cuts_video(&after));
        let mut second = kino_schema::create_layer_with_id(LayerType::Video, "v2");
        second.media_start = 4.0;
        after.scenes[0].layers.push(second);
        assert!(cuts_video(&after));
        let title = kino_schema::create_layer_with_id(LayerType::Text, "t1");
        after.scenes[0].layers.push(title);
        assert_eq!(builds_something(&before, &after), Some("first"));
        assert_eq!(builds_something(&after, &after), None);
    }

    #[test]
    fn the_board_gate_holds_until_a_board_round_passes_and_skips_short_videos() {
        let (mut state, doc) = briefed(10.0);
        let settings = DashboardSettings::default();
        let caller = CallerContext::default();
        let gate = board_gate(&state, &settings, &caller, &doc, false).unwrap();
        assert_eq!(gate.step, "save the storyboard");
        let gate = board_gate(&state, &settings, &caller, &doc, true).unwrap();
        assert_eq!(
            gate.call_text(),
            "notes {\"action\":\"checkpoint\",\"id\":\"board\"}"
        );
        let (_, short) = briefed(7.0);
        assert!(board_gate(&state, &settings, &caller, &short, false).is_none());
        let person = CallerContext {
            channel: "desktop".into(),
            ..CallerContext::default()
        };
        assert!(board_gate(&state, &settings, &person, &doc, false).is_none());
        state.stops.push(json!({ "id": "C1", "kind": "board", "status": "approved", "question": "", "askedAt": "", "rev": 1 }));
        assert!(board_gate(&state, &settings, &caller, &doc, false).is_none());
    }
}
