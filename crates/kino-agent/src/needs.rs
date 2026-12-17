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
    let Some(list) = items.as_array() else {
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
