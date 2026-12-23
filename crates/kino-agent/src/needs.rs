//! What the material cannot give the video (`notes {action:"needs"}`), as the original does.
//!
//! A need is a question to the person with ready answers: the agent asks "Do you have ...?" and
//! offers 1 to 3 things it can do without it, exactly one recommended. The person answers in the
//! app: "have" (they send it: `waiting`), "option N" (the agent makes it: `planned`) or "drop"
//! (do without: `dropped`). "your call" takes the recommended option. The agent alone never
//! answers. Saved in the agent state as `needs = { checked, items, next }`.

use serde_json::{Value, json};

use kino_store::AgentState;

/// At most this many needs wait at once.
pub const NEEDS_OPEN_LIMIT: usize = 8;
const UNFINISHED: [&str; 3] = ["open", "waiting", "planned"];

fn words(value: Option<&Value>, name: &str, least: usize, most: usize) -> Result<String, String> {
    let text = value
        .and_then(Value::as_str)
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let n = text.chars().count();
    if n < least || n > most {
        let has = if text.is_empty() {
            String::new()
        } else {
            format!(" (it has {n})")
        };
        return Err(format!("{name} is {least} to {most} characters{has}."));
    }
    Ok(text)
}

/// The items of a needs call, checked: `[{what, why, ask, options:[{do, cost, recommended?}]}]`.
pub fn parse_need_items(items: &Value) -> Result<Vec<Value>, String> {
    // A small model may send the list as text; it reads the same.
    let read: Option<Value> = items.as_str().and_then(|t| serde_json::from_str(t).ok());
    let Some(list) = read.as_ref().unwrap_or(items).as_array() else {
        return Err("items lists what is missing: [{what, why, ask:\"Do you have ...?\", options:[{do, cost, recommended:true}]}], or [] when the material is enough.".to_string());
    };
    let mut out = Vec::with_capacity(list.len());
    for (index, item) in list.iter().enumerate() {
        let at = format!("items[{index}]");
        let ask = words(item.get("ask"), &format!("{at}.ask"), 8, 160)?;
        let first = ask
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if [
            "get", "shoot", "film", "record", "take", "find", "send", "go",
        ]
        .contains(&first.as_str())
        {
            return Err(format!(
                "{at}.ask is a question the person can say no to (\"Do you have ...?\"), not an order: they may not be able to get it."
            ));
        }
        let options = item
            .get("options")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if options.is_empty() || options.len() > 3 {
            return Err(format!(
                "{at}.options lists 1 to 3 things you can do without it: [{{do, cost, recommended:true}}]."
            ));
        }
        let mut parsed = Vec::with_capacity(options.len());
        for (number, option) in options.iter().enumerate() {
            let mut entry = json!({
                "do": words(option.get("do"), &format!("{at}.options[{number}].do"), 8, 160)?,
                "cost": words(option.get("cost"), &format!("{at}.options[{number}].cost"), 4, 100)?,
            });
            if option.get("recommended").and_then(Value::as_bool) == Some(true) {
                entry["recommended"] = json!(true);
            }
            parsed.push(entry);
        }
        if parsed
            .iter()
            .filter(|o| o.get("recommended").is_some())
            .count()
            != 1
        {
            return Err(format!(
                "{at}.options marks exactly one recommended:true: the one you would pick."
            ));
        }
        out.push(json!({
            "what": words(item.get("what"), &format!("{at}.what"), 8, 120)?,
            "why": words(item.get("why"), &format!("{at}.why"), 8, 160)?,
            "ask": ask,
            "options": parsed,
        }));
    }
    Ok(out)
}

/// The needs record in the agent state, made when missing.
fn needs_mut(state: &mut AgentState) -> &mut Value {
    let entry = state
        .extra
        .entry("needs".to_string())
        .or_insert_with(|| json!({ "checked": null, "items": [], "next": 1 }));
    if !entry.is_object() {
        *entry = json!({ "checked": null, "items": [], "next": 1 });
    }
    entry
}

fn is_unfinished(item: &Value) -> bool {
    item.get("status")
        .and_then(Value::as_str)
        .is_some_and(|s| UNFINISHED.contains(&s))
}

/// The needs not finished yet: open, waiting for the person's file, or planned.
pub fn open_needs(state: &AgentState) -> Vec<Value> {
    state
        .extra
        .get("needs")
        .and_then(|n| n.get("items"))
        .and_then(Value::as_array)
        .map(|items| items.iter().filter(|i| is_unfinished(i)).cloned().collect())
        .unwrap_or_default()
}

/// Adds the needs (or records "enough" for `[]`) in place; returns the new items.
pub fn add_needs(
    state: &mut AgentState,
    items: Vec<Value>,
    rev: u64,
    at: &str,
) -> Result<Vec<Value>, String> {
    let open: Vec<String> = open_needs(state)
        .iter()
        .filter_map(|i| i.get("id").and_then(Value::as_str).map(ToString::to_string))
        .collect();
    if items.is_empty() && !open.is_empty() {
        return Err(format!(
            "{} not finished: the material is not enough until each is answered and done.",
            open.join(", ")
        ));
    }
    if open.len() + items.len() > NEEDS_OPEN_LIMIT {
        return Err(format!(
            "At most {NEEDS_OPEN_LIMIT} needs open at once ({} open): ask about the ones that matter most.",
            open.len()
        ));
    }
    let needs = needs_mut(state);
    let mut next = needs.get("next").and_then(Value::as_u64).unwrap_or(1);
    let mut added = Vec::with_capacity(items.len());
    for mut item in items {
        item["id"] = json!(format!("M{next}"));
        item["status"] = json!("open");
        item["rev"] = json!(rev);
        item["at"] = json!(at);
        next += 1;
        added.push(item);
    }
    needs["next"] = json!(next);
    needs["checked"] = json!({ "rev": rev, "at": at, "enough": added.is_empty() });
    if let Some(list) = needs.get_mut("items").and_then(Value::as_array_mut) {
        list.extend(added.iter().cloned());
    } else {
        needs["items"] = Value::Array(added.clone());
    }
    Ok(added)
}

/// `have`, `drop`, `your call` or `option N` (or just `N`): `(kind, option)`.
fn read_answer(answer: &str, need: &Value) -> Result<(&'static str, Option<usize>), String> {
    let text = answer.trim().to_ascii_lowercase();
    let options = need
        .get("options")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    if ["have", "i have it", "sent"].contains(&text.as_str()) {
        return Ok(("have", None));
    }
    if ["drop", "do without", "dropped"].contains(&text.as_str()) {
        return Ok(("drop", None));
    }
    if ["your call", "you pick", "recommended"].contains(&text.as_str()) {
        let pick = options
            .iter()
            .position(|o| o.get("recommended").and_then(Value::as_bool) == Some(true))
            .unwrap_or(0);
        return Ok(("option", Some(pick + 1)));
    }
    let digits = text.trim_start_matches("option").trim();
    if let Ok(number) = digits.parse::<usize>()
        && (1..=options.len()).contains(&number)
    {
        return Ok(("option", Some(number)));
    }
    Err(format!(
        "answer is \"have\", \"option 1\"{}, \"drop\" or \"your call\".",
        if options.len() > 1 {
            format!(" to \"option {}\"", options.len())
        } else {
            String::new()
        }
    ))
}

/// The person's answer to a need, in place. Returns the answered need.
pub fn answer_need(
    state: &mut AgentState,
    id: &str,
    answer: &str,
    at: &str,
) -> Result<Value, String> {
    let needs = needs_mut(state);
    let Some(need) = needs
        .get_mut("items")
        .and_then(Value::as_array_mut)
        .and_then(|items| {
            items.iter_mut().find(|i| {
                i.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|nid| nid.eq_ignore_ascii_case(id.trim()))
            })
        })
    else {
        return Err(format!("No need {id}."));
    };
    let need_id = need
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or(id)
        .to_string();
    if !is_unfinished(need) {
        let status = need.get("status").and_then(Value::as_str).unwrap_or("done");
        return Err(format!("{need_id} is already {status}."));
    }
    let (kind, option) = read_answer(answer, need)?;
    need["status"] = json!(match kind {
        "have" => "waiting",
        "drop" => "dropped",
        _ => "planned",
    });
    let mut said = json!({ "kind": kind, "by": "you", "at": at });
    if let Some(n) = option {
        said["option"] = json!(n);
    }
    need["answer"] = said;
    Ok(need.clone())
}

/// What the person picked to be made: `option 2` or their own idea, `"mute only that word"`.
pub fn picked_text(need: &Value) -> String {
    match need["answer"]["plan"].as_str() {
        Some(plan) => format!("\"{plan}\""),
        None => format!("option {}", need["answer"]["option"].as_u64().unwrap_or(1)),
    }
}

/// What is left to do for an unfinished need, in a few words.
pub fn need_state(need: &Value) -> String {
    match need["status"].as_str() {
        Some("waiting") => "waiting for theirs".to_string(),
        Some("planned") => format!("make {}", picked_text(need)),
        _ => "unanswered".to_string(),
    }
}

/// The call that moves an unfinished need on: make it, send it, or save the person's answer.
pub fn need_next_call(need: &Value) -> String {
    let id = need["id"].as_str().unwrap_or("M1");
    match need["status"].as_str() {
        Some("planned") => format!(
            "notes {{action:\"needs\", id:\"{id}\", status:\"made\", layers:[\"<the layer that does it>\"]}}"
        ),
        Some("waiting") => format!(
            "notes {{action:\"needs\", id:\"{id}\", status:\"sent\", media:\"<its imported src, /api/media/...>\"}}"
        ),
        _ => format!(
            "notes {{action:\"needs\", id:\"{id}\", answer:\"<have|option 1|drop|your call>\"}}"
        ),
    }
}

/// Marks a need done, in place: "made" (a planned option, with the layers that do it) or "sent"
/// (what the person gave: media or layers). `layers` are resolved ids, `media` a checked src.
pub fn finish_need(
    state: &mut AgentState,
    id: &str,
    status: &str,
    layers: Vec<String>,
    media: Option<String>,
    at: &str,
) -> Result<Value, crate::AgentError> {
    use crate::AgentError;
    let needs = needs_mut(state);
    let Some(need) = needs
        .get_mut("items")
        .and_then(Value::as_array_mut)
        .and_then(|items| {
            items.iter_mut().find(|i| {
                i.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|nid| nid.eq_ignore_ascii_case(id.trim()))
            })
        })
    else {
        return Err(AgentError::NotFound(format!("No need {id}.")));
    };
    let need_id = need["id"].as_str().unwrap_or(id).to_string();
    let now = need["status"].as_str().unwrap_or("open").to_string();
    match status {
        "made" => {
            if now != "planned" {
                return Err(AgentError::InvalidInput(format!(
                    "{need_id} is {now}: made is for an option or other plan the person picked (answer first)."
                )));
            }
            if layers.is_empty() {
                return Err(AgentError::InvalidInput(format!(
                    "made needs layers: the layers that do {} (names or codes).",
                    picked_text(need)
                )));
            }
            need["layers"] = json!(layers);
        }
        "sent" => {
            if now != "open" && now != "waiting" {
                return Err(AgentError::InvalidInput(format!(
                    "{need_id} is {now}: sent is for what the person gave."
                )));
            }
            if layers.is_empty() && media.is_none() {
                return Err(AgentError::InvalidInput(
                    "sent needs media (the imported src, /api/media/...) or layers that use what the person gave.".to_string(),
                ));
            }
            if !layers.is_empty() {
                need["layers"] = json!(layers);
            }
            if let Some(src) = media {
                need["media"] = json!(src);
            }
        }
        _ => {
            return Err(AgentError::InvalidInput(
                "status is \"made\" (layers) or \"sent\" (media or layers); the person's choice is answer: \"have\", \"option N\", \"drop\" or \"your call\".".to_string(),
            ));
        }
    }
    need["status"] = json!(status);
    need["doneAt"] = json!(at);
    Ok(need.clone())
}

/// A final render of a whole video this long or longer, with footage, waits until its material
/// was checked (the viewer gate's length).
pub(crate) const NEEDS_UNCHECKED_UNDER: f64 = 15.0;
pub(crate) const NEEDS_WAIVER: &str = "needs";

/// The material was checked against the story (notes needs, items or none).
pub(crate) fn needs_checked(state: &AgentState) -> bool {
    state
        .extra
        .get("needs")
        .is_some_and(|needs| !needs["checked"].is_null())
}

/// What a final render of one scene still waits for about its material.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NeedsWait {
    /// These needs are not answered, sent or made yet.
    Open(Vec<Value>),
    /// A briefed video of 15 s or more with footage or speech, never recorded as checked.
    Unchecked,
}

/// The one answer to what `scene` waits for: the render refuses by it (`needs_gate`), and what is
/// said to be missing is read from it (`final_gates`, `unchecked`). A `needs` waiver on the scene
/// or on everything lets it go. `has_speech` is asked only when the scene has no footage.
pub(crate) fn needs_wait(
    state: &AgentState,
    doc: &kino_schema::Document,
    scene: &kino_schema::Scene,
    has_speech: impl FnOnce() -> bool,
) -> Option<NeedsWait> {
    if crate::final_gates::waived(doc, NEEDS_WAIVER, scene) {
        return None;
    }
    let open = open_needs(state);
    if !open.is_empty() {
        return Some(NeedsWait::Open(open));
    }
    let unchecked = !needs_checked(state)
        && crate::viewer::has_brief(state)
        && scene.duration >= NEEDS_UNCHECKED_UNDER
        && (has_footage(scene) || has_speech());
    unchecked.then_some(NeedsWait::Unchecked)
}

/// A scene of this video still waits for its material to be checked.
pub(crate) fn unchecked(
    svc: &crate::AgentService,
    doc: &kino_schema::Document,
    state: &AgentState,
) -> bool {
    doc.scenes.iter().any(|scene| {
        let speech = || has_speech(svc, doc, state.brief.as_ref(), scene);
        !scene.is_component && needs_wait(state, doc, scene, speech) == Some(NeedsWait::Unchecked)
    })
}

/// A scene shows footage: a visible, enabled video layer with a file.
pub(crate) fn has_footage(scene: &kino_schema::Scene) -> bool {
    scene.layers.iter().any(|layer| {
        layer.visible
            && kino_audio_plan::common::layer_enabled(layer)
            && !layer.src.is_empty()
            && layer.layer_type == kino_schema::LayerType::Video
    })
}

/// Minimum saved transcript words on a non-music audio layer to count as speech.
const SPEECH_MIN_WORDS: usize = 3;

/// A scene has a spoken voice track (without needing video footage): an enabled non-music audio
/// layer whose saved transcript has at least 3 words. Strictly read-only, never transcribes.
pub(crate) fn has_speech(
    svc: &crate::AgentService,
    doc: &kino_schema::Document,
    brief: Option<&Value>,
    scene: &kino_schema::Scene,
) -> bool {
    for layer in &scene.layers {
        if layer.layer_type != kino_schema::LayerType::Audio
            || layer.src.is_empty()
            || !kino_audio_plan::common::layer_enabled(layer)
        {
            continue;
        }
        let Some(file) = crate::audio_measure::library_file(svc, layer) else {
            continue;
        };
        if crate::timeline_ops::music_beats(&file).is_some() {
            continue;
        }
        if let Some(transcript) = crate::transcripts::saved(&file, doc, brief, &layer.src, true)
            && transcript.words.len() >= SPEECH_MIN_WORDS
        {
            return true;
        }
    }
    false
}

/// Final-render needs gate: an unanswered need, a
/// "have" not sent or a picked option not made refuses `needs_open`; a brief-led video of 15 s
/// or more with footage or speech whose material was never checked refuses `needs_unchecked`. The
/// person's own calls, stills, cut-short renders and a `needs` waiver go ahead. `has_speech` is
/// evaluated lazily only when the scene has no footage.
pub(crate) fn needs_gate(
    state: &AgentState,
    caller: &crate::CallerContext,
    doc: &kino_schema::Document,
    scene: &kino_schema::Scene,
    still: bool,
    duration: Option<f64>,
    has_speech: impl FnOnce() -> bool,
) -> Option<crate::ToolResponse> {
    if caller.channel == "desktop" || caller.person_approved() || still {
        return None;
    }
    if duration.is_some_and(|d| d < scene.duration - 0.01) {
        return None;
    }
    let skip = "A draft render is allowed now.";
    if let NeedsWait::Open(open) = needs_wait(state, doc, scene, has_speech)? {
        let listed: Vec<String> = open
            .iter()
            .map(|need| {
                format!(
                    "{} {} ({})",
                    need["id"].as_str().unwrap_or("M?"),
                    need_state(need),
                    need["what"].as_str().unwrap_or("")
                )
            })
            .collect();
        return Some(
            crate::ToolResponse::error("needs_open", format!("Not finished: {}.", listed.join("; ")))
                .with_next(format!(
                    "Unanswered: ask the person its question and options, then save their answer (answer, by:\"you\", quote). Waiting: status \"sent\" with media once they give it. Planned: make the option, then status \"made\" with layers. {skip}"
                )),
        );
    }
    Some(
        crate::ToolResponse::error(
            "needs_unchecked",
            "The material was never checked against the story: look for what it cannot give the video, search it for substitutes, then ask the person (notes needs), or items:[] when it is enough.",
        )
        .with_next(format!(
            "notes {{action:\"needs\", items:[{{what, why, ask, options}}]}}. {skip}"
        )),
    )
}

/// What the agent hears about an answered need.
pub fn answer_words(need: &Value) -> String {
    let id = need.get("id").and_then(Value::as_str).unwrap_or("M?");
    let answer = need.get("answer").cloned().unwrap_or(Value::Null);
    match answer.get("kind").and_then(Value::as_str) {
        Some("have") => format!("{id}: the person has it and will send it"),
        Some("drop") => format!("{id}: the person said do without it"),
        _ => {
            let n = answer.get("option").and_then(Value::as_u64).unwrap_or(1);
            let what = need
                .get("options")
                .and_then(Value::as_array)
                .and_then(|o| o.get(n.saturating_sub(1) as usize))
                .and_then(|o| o.get("do"))
                .and_then(Value::as_str)
                .unwrap_or("");
            format!("{id}: the person picked option {n}, make it: {what}")
        }
    }
}

/// A need's why must have this many characters; a shorter tension keeps the placeholder.
const WHY_LEAST: usize = 8;
const BLANK_WHY: &str = "<what the video loses>";

fn trimmed<'a>(entry: Option<&'a Value>, key: &str) -> &'a str {
    entry.and_then(|e| e[key].as_str()).map_or("", str::trim)
}

/// The needs call the check-material step drafts from the picked treatment (the original's
/// needsCall without its footage-search option, which the native app does not offer): footage of
/// the pick's who, for its tension; a subject edit asks which clip shows its turn; with no pick
/// or no who, every field is a placeholder.
pub(crate) fn needs_call(treatments: Option<&Value>, subject: bool) -> Value {
    let entry = treatments.and_then(crate::treatments::picked_entry);
    let who = trimmed(entry, "who");
    let tension = trimmed(entry, "tension");
    let why = if tension.chars().count() >= WHY_LEAST {
        tension
    } else {
        BLANK_WHY
    };
    let item = if who.is_empty() {
        json!({
            "what": "<missing piece>", "why": BLANK_WHY, "ask": "Do you have <it>?",
            "options": [{ "do": "<what you can do with what exists>", "cost": "<what is lost>", "recommended": true }],
        })
    } else if subject {
        let on_camera = if crate::order::viewer_who(who) {
            "the subject"
        } else {
            who
        };
        let turn = trimmed(entry, "turn");
        let cost = if turn.is_empty() {
            format!("{on_camera} is never on screen")
        } else {
            "the turn is told, not shown".to_string()
        };
        let (what, ask) = if turn.is_empty() {
            (
                format!("footage of {on_camera}"),
                format!("Which clip shows {on_camera}?"),
            )
        } else {
            (
                format!("a shot of {on_camera}: {turn}"),
                format!("Which clip shows it: \"{}\"?", turn.replace('"', "'")),
            )
        };
        json!({
            "what": what, "why": why, "ask": ask,
            "options": [
                { "do": "<make it now from the clips you have: the shot that shows it, a freeze or push in on it, or the line it says>", "cost": cost, "recommended": true },
                { "do": "tell it with what exists, no new footage", "cost": format!("{cost}; the clips you have carry the story") },
            ],
        })
    } else {
        json!({
            "what": format!("footage of {who}"), "why": why,
            "ask": format!("Do you have footage of {who}, even from a phone?"),
            "options": [
                { "do": "<make it now from the files you found: a screen recording (project record), type, or cut-outs of them>", "cost": format!("{who} is never on camera"), "recommended": true },
                { "do": "tell it with what exists, no new footage", "cost": format!("{who} is never on camera; type and the files carry the story") },
            ],
        })
    };
    json!({ "tool": "notes", "input": { "action": "needs", "items": [item] } })
}

/// The check-material step of a briefed video (the original's "check material: notes needs"): the
/// video has footage or speech in a shown scene no `needs` waiver skips, and its material was
/// never checked. The step that asks for a software video's real screen is not ported.
pub(crate) fn material_step(
    state: &AgentState,
    doc: &kino_schema::Document,
    has_speech: impl Fn(&kino_schema::Scene) -> bool,
) -> Option<(String, Value)> {
    let checked = state
        .extra
        .get("needs")
        .is_some_and(|needs| crate::brief_save::truthy(&needs["checked"]));
    if checked {
        return None;
    }
    let asked = |scene: &&kino_schema::Scene| {
        !scene.is_component && !crate::final_gates::waived(doc, NEEDS_WAIVER, scene)
    };
    let storied = doc.scenes.iter().filter(asked).any(|scene| {
        scene
            .layers
            .iter()
            .any(|layer| layer.layer_type == kino_schema::LayerType::Video)
            || has_speech(scene)
    });
    if !storied {
        return None;
    }
    let subject = crate::order::is_subject_edit(state, doc);
    let treatments = state.brief.as_ref().and_then(|b| b.get("treatments"));
    Some((
        "check material: notes needs".into(),
        needs_call(treatments, subject),
    ))
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_waiver_on_one_scene_leaves_the_material_of_the_others_to_check() {
        let mut doc = kino_schema::create_document();
        let clip = kino_schema::create_layer(kino_schema::LayerType::Video);
        doc.scenes[0].layers.push(clip);
        let mut other = doc.scenes[0].clone();
        other.id = "s-other".to_string();
        doc.scenes.push(other);
        let first = doc.scenes[0].id.clone();
        let mut asked = |target: &str| {
            let waiver = json!([{ "code": NEEDS_WAIVER, "target": target, "reason": "fine" }]);
            doc.check_waivers = serde_json::from_value(waiver).expect("waiver");
            material_step(&AgentState::default(), &doc, |_| false).is_some()
        };
        assert!(asked(&first), "the other scene's material is still open");
        assert!(!asked("*"));
    }

    #[test]
    fn the_material_call_asks_for_the_picks_who_or_which_clip_shows_its_turn() {
        let treatments = json!({
            "picked": { "index": 0 },
            "list": [{ "who": "Mia", "tension": "she never finishes a race", "turn": "she crosses the line" }],
        });
        // A list sent as text reads the same.
        assert_eq!(parse_need_items(&json!("[]")), Ok(Vec::new()));
        assert!(parse_need_items(&json!("none")).is_err());
        let call = needs_call(Some(&treatments), false);
        let item = &call["input"]["items"][0];
        assert_eq!(item["what"], "footage of Mia");
        assert_eq!(item["why"], "she never finishes a race");
        assert_eq!(
            item["options"][1]["cost"],
            "Mia is never on camera; type and the files carry the story"
        );
        let item = &needs_call(Some(&treatments), true)["input"]["items"][0];
        assert_eq!(item["what"], "a shot of Mia: she crosses the line");
        assert_eq!(
            item["ask"],
            "Which clip shows it: \"she crosses the line\"?"
        );
        assert_eq!(item["options"][0]["cost"], "the turn is told, not shown");
        assert_eq!(
            needs_call(None, false)["input"]["items"][0]["what"],
            "<missing piece>"
        );
    }
}
