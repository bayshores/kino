//! `library {topic:"inspire", name:"<verb> ..."}` verbs beyond save/unsave: `seen` (label what a
//! reference's moment shows on
//! screen), `measure`, `copy` (another project's saved references), `cancel`, `forget`, `use`
//! and `no`.
//!
//! `seen` labels are stored beside the project's saved list (`references::SavedRefs::seen`),
//! `{at, kinds, words}` per reference, and feed `check`'s
//! type rules (check_facts.rs) and the order's label step (order.rs). What this app cannot do is
//! refused with the reason: it measures a reference inside the call that saves or measures it (so
//! nothing runs in the background to cancel). `forget <n>` takes a search off the project's
//! numbered list (`refSearches` and `soundSearches`). `use` and `no` keep a found sound effect as the person's sound taste (sound_rank.rs).

use std::sync::LazyLock;

use regex_lite::Regex;
use serde_json::{Value, json};

use crate::AgentService;
use crate::inspire::extract_ref_id;
use crate::references::{
    RefRecord, SEEN_KEPT, SavedRefs, SeenLabel, keep_moments, local_path, moments_left,
    numbers_line, onscreen_moments, put_saved, read_record, saved_refs, study_reference, with_call,
    write_record,
};
use crate::types::{AgentError, CallerContext, ToolResponse};

/// The kinds a moment is labeled with (what the picture shows that numbers cannot see).
pub(crate) const ONSCREEN_KINDS: [&str; 8] = [
    "type",
    "overlay",
    "composite",
    "color",
    "made",
    "frame",
    "spoken",
    "plain",
];
const WORDS_MAX: usize = 120;

static VERB: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)^(cancel|measure|forget|use|no|seen|copy)\b\s*(.*)$").expect("verb pattern")
});
/// "seen <id> @<s> <kinds>: <words>"; a comma or "s" after the time is accepted, and commas,
/// "+", "&" and "/" separate kinds.
static SEEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?is)^(\S+)\s+@(\d+(?:\.\d+)?)s?(?:\s*[,;]\s*|\s+)([a-z][a-z ,;+&/]*?)\s*:\s*(.+)$",
    )
    .expect("seen pattern")
});
static SEEN_TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)^@(\d+(?:\.\d+)?)s?(?:\s*[,;]\s*|\s+)(.*)$").expect("seen time pattern")
});
static FILE_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^file:[0-9a-f]{16}$").expect("file id pattern"));

/// The verb and what follows it, when `name` starts with one of these verbs.
pub(crate) fn verb_of(name: &str) -> Option<(String, String)> {
    let caps = VERB.captures(name.trim())?;
    Some((caps[1].to_ascii_lowercase(), caps[2].trim().to_string()))
}

/// Answers one verb (see [`verb_of`]).
pub(crate) async fn handle_verb(
    svc: &AgentService,
    caller: &CallerContext,
    input: &Value,
    verb: &str,
    rest: &str,
) -> Result<ToolResponse, AgentError> {
    match verb {
        "seen" => Box::pin(seen(svc, caller, input, rest)).await,
        "measure" => Box::pin(measure(svc, caller, input, rest)).await,
        "cancel" => cancel(rest),
        "forget" => forget(svc, caller, input, rest).await,
        "copy" => copy(svc, caller, input, rest).await,
        _ => sound_taste(svc, caller, input, verb, rest).await,
    }
}

/// `copy <project>`: the source project's saved references (and their takes) saved in this one,
/// in one bookkeeping write (the original's copyReferences, word for word).
async fn copy(
    svc: &AgentService,
    caller: &CallerContext,
    input: &Value,
    from: &str,
) -> Result<ToolResponse, AgentError> {
    let project_id = crate::call_target::need_project(svc, input, caller)?;
    let projects = svc.store().list_projects().await?;
    let source = projects
        .iter()
        .find(|project| project.id == from)
        .or_else(|| projects.iter().find(|project| project.name == from));
    let Some(source) = source.filter(|_| !from.is_empty()) else {
        let there = if from.is_empty() {
            String::new()
        } else {
            format!("; there is no project \"{from}\"")
        };
        let mut refused = ToolResponse::error(
            "unknown_project",
            format!(
                "copy names the project to copy saved references from: library {{topic:\"inspire\", name:\"copy <project>\"}}{there}."
            ),
        );
        let names: Vec<String> = projects
            .iter()
            .flat_map(|project| [project.id.clone(), project.name.clone()])
            .collect();
        refused.data["didYouMean"] = json!(crate::refs::closest(from, &names, 3));
        return Ok(refused);
    };
    let source_id = source.id.clone();
    let from_saved = saved_refs(&svc.agent_state().read(&source_id).await?);
    let data_dir = svc.config().data_dir.clone();
    let mut copied: Vec<(String, RefRecord)> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for id in &from_saved.saved {
        match read_record(&data_dir, id) {
            Some(record) => copied.push((id.clone(), record)),
            None => missing.push(id.clone()),
        }
    }
    let count = svc
        .agent_state()
        .update(&project_id, |draft| {
            let mut kept = saved_refs(draft);
            for (id, record) in &copied {
                if !kept.saved.contains(id) {
                    kept.saved.push(id.clone());
                }
                if let Some(take) = from_saved.takes.get(id) {
                    kept.takes.insert(id.clone(), take.clone());
                }
                keep_moments(&mut kept, id, record);
            }
            if !copied.is_empty() {
                kept.labels_rev += 1;
            }
            put_saved(draft, &kept);
            kept.saved.len()
        })
        .await?;
    let ids: Vec<String> = copied.into_iter().map(|(id, _)| id).collect();
    let untaken: Vec<&String> = ids
        .iter()
        .filter(|id| !from_saved.takes.contains_key(*id))
        .collect();
    let take_call = match untaken.first() {
        Some(first) => {
            let more = if untaken.len() > 1 {
                format!(" (and {} more)", untaken.len() - 1)
            } else {
                String::new()
            };
            format!(
                " Say what this edit takes from {first}{more}: library {{topic:\"inspire\", name:\"save {first}\", take:\"<structure, pacing, type, color, transitions or sound: what this edit takes>\"}}."
            )
        }
        None => String::new(),
    };
    let listed = if ids.is_empty() {
        String::new()
    } else {
        format!(": {}", ids.join(", "))
    };
    let skipped = if missing.is_empty() {
        String::new()
    } else {
        format!(
            " Skipped {}: kino no longer keeps {}.",
            missing.join(", "),
            if missing.len() == 1 { "it" } else { "them" }
        )
    };
    let text = format!(
        "Copied {} saved reference{} from {source_id} to {project_id} ({count} saved){listed}.{skipped}{take_call}",
        ids.len(),
        if ids.len() == 1 { "" } else { "s" }
    );
    let mut data = json!({ "copied": ids, "saved": count });
    if !missing.is_empty() {
        data["missing"] = json!(missing);
    }
    if !untaken.is_empty() {
        data["noTake"] = json!(untaken);
    }
    Ok(ToolResponse::ok(data, text))
}

/// A reference id from a seen line or a verb: `file:<16 hex>`, a saved key, a YouTube id or link.
fn ref_id(saved: &SavedRefs, text: &str) -> Option<String> {
    let text = text.trim();
    if FILE_ID.is_match(text) {
        return Some(text.to_ascii_lowercase());
    }
    saved
        .keys
        .get(&text.to_ascii_lowercase())
        .cloned()
        .or_else(|| extract_ref_id(text))
}

fn round_to(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}

fn joined(times: &[f64]) -> String {
    times
        .iter()
        .map(f64::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Why a seen line did not parse: the first part that is wrong (the original's seenFault).
fn seen_fault(rest: &str) -> String {
    let text = rest.trim();
    let Some((id, after)) = text
        .split_once(char::is_whitespace)
        .map(|(id, after)| (id, after.trim_start()))
        .or_else(|| (!text.is_empty()).then_some((text, "")))
    else {
        return "nothing follows seen: send the reference id, @<seconds>, the kinds, a colon and the words".to_string();
    };
    let Some(caps) = SEEN_TIME.captures(after) else {
        let head: String = after.chars().take(20).collect();
        return format!(
            "\"{head}\" is not @<seconds>: the reference id {id} is followed by @ and the second of the moment, such as @1.8"
        );
    };
    let tail = &caps[2];
    let Some(colon) = tail.find(':') else {
        return "no \":\" after the kinds: write the kinds, a colon, then the words, such as \"overlay, made: green outline\"".to_string();
    };
    let kinds = &tail[..colon];
    if let Some((index, odd)) = kinds
        .chars()
        .enumerate()
        .find(|(_, c)| !(c.is_ascii_alphabetic() || " ,;+&/".contains(*c)))
    {
        let shown: String = kinds.trim().chars().take(30).collect();
        return format!(
            "\"{odd}\" at {} in the kinds \"{shown}\": kinds are words separated by commas or spaces",
            index + 1
        );
    }
    if !kinds.chars().any(|c| c.is_ascii_alphabetic()) {
        return format!("no kinds before the \":\": {}", ONSCREEN_KINDS.join(", "));
    }
    if tail[colon + 1..].trim().is_empty() {
        return "no words after the \":\": write what you see".to_string();
    }
    format!("write it as seen {id} @1.8 overlay, made: green outline")
}

fn seen_refusal(why: &str) -> String {
    let why = if why.is_empty() {
        String::new()
    } else {
        format!(" ({why})")
    };
    format!(
        "seen needs a saved reference, a time from its on-screen list and kinds: library {{topic:\"inspire\", name:\"seen yt:X @1.8 overlay, made: green outline traced on the figure\"}}.{why}"
    )
}

/// The length labels may fall in: the record's, else its last strip.
fn seconds_of(record: Option<&RefRecord>) -> f64 {
    match record {
        Some(r) if r.duration.is_finite() && r.duration > 0.0 => r.duration,
        Some(r) => r
            .strips
            .iter()
            .map(|s| s.at)
            .filter(|at| at.is_finite())
            .fold(0.0, f64::max),
        None => 0.0,
    }
}

/// `seen <ref> @<seconds> <kinds>: <words>`: labels what one moment of a saved reference shows.
/// A moment is labeled after a look showed it; kind type may sit at any time inside the
/// reference, and any kind at a strip time a look printed (kept beside the moments' labels).
async fn seen(
    svc: &AgentService,
    caller: &CallerContext,
    input: &Value,
    rest: &str,
) -> Result<ToolResponse, AgentError> {
    let project_id = crate::call_target::need_project(svc, input, caller)?;
    Box::pin(label_seen(svc, caller, &project_id, rest)).await
}

/// The label of [`seen`] in a known project (look {mode:"reference", seen} saves it too).
pub(crate) async fn label_seen(
    svc: &AgentService,
    caller: &CallerContext,
    project_id: &str,
    rest: &str,
) -> Result<ToolResponse, AgentError> {
    let project_id = project_id.to_string();
    let state = svc.agent_state().read(&project_id).await?;
    let saved = saved_refs(&state);
    let refuse = |why: &str| AgentError::InvalidInput(seen_refusal(why));
    let parts = SEEN.captures(rest.trim());
    let Some(parts) = parts else {
        return Err(refuse(&seen_fault(rest)));
    };
    let Some(id) = ref_id(&saved, &parts[1]) else {
        return Err(refuse(&format!("{} is not a YouTube id", &parts[1])));
    };
    let at: f64 = parts[2].parse().unwrap_or(f64::NAN);
    let data_dir = svc.config().data_dir.clone();
    let record = read_record(&data_dir, &id);
    let is_saved = saved.saved.contains(&id);
    let moments = match (&record, is_saved) {
        (Some(record), true) => onscreen_moments(record),
        _ => Vec::new(),
    };
    let shown: &[f64] = saved.shown.get(&id).map(Vec::as_slice).unwrap_or_default();
    let mut moment = moments
        .iter()
        .copied()
        .find(|candidate| (candidate - at).abs() <= 0.5);
    if let Some(moment) = moment
        && !shown.iter().any(|s| (s - moment).abs() < 0.01)
    {
        let why = format!(
            "you have not looked at {moment} s yet: look {{mode:\"reference\", ref:\"{id}\", t:{moment}}} shows it, then label it"
        );
        let call =
            json!({ "tool": "look", "input": { "mode": "reference", "ref": id, "t": moment } });
        return Ok(with_call(
            ToolResponse::error("bad_input", seen_refusal(&why)),
            call,
        ));
    }
    // A time a look printed on its strips is a frame the agent saw: kept as its own label.
    let strip =
        moment.is_none() && !moments.is_empty() && shown.iter().any(|s| (s - at).abs() < 0.01);
    if !is_saved {
        return Err(refuse(&format!("{id} is not saved in this project")));
    }
    let mut kinds: Vec<String> = Vec::new();
    for kind in parts[3]
        .to_lowercase()
        .split(|c: char| c.is_whitespace() || ",;+&/".contains(c))
        .filter(|k| !k.is_empty())
    {
        if !kinds.iter().any(|k| k == kind) {
            kinds.push(kind.to_string());
        }
    }
    let seconds = seconds_of(record.as_ref());
    let mut off_list = false;
    if moment.is_none()
        && !moments.is_empty()
        && (strip || kinds.iter().any(|k| k == "type"))
        && at.is_finite()
        && at >= 0.0
        && at <= seconds
    {
        moment = Some(if strip {
            round_to(at, 2)
        } else {
            round_to(at, 1)
        });
        off_list = true;
    }
    let Some(moment) = moment else {
        let why = if moments.is_empty() {
            format!("{id} has no frame strips to label")
        } else {
            let printed = if shown.is_empty() {
                format!("none yet, look {{mode:\"reference\", ref:\"{id}\"}} prints them")
            } else {
                joined(shown)
            };
            format!(
                "{at} s is not one of its moments ({}); kind type may be at any time from 0 to {} s, and any kind at a strip time a look of this reference printed; strip times a look of {id} printed: {printed}",
                joined(&moments),
                round_to(seconds, 1)
            )
        };
        return Err(refuse(&why));
    };
    if kinds.is_empty() || kinds.iter().any(|k| !ONSCREEN_KINDS.contains(&k.as_str())) {
        return Err(refuse(&format!("kinds are {}", ONSCREEN_KINDS.join(", "))));
    }
    let words = parts[4].split_whitespace().collect::<Vec<_>>().join(" ");
    if words.is_empty() || words.chars().count() > WORDS_MAX {
        return Err(refuse("the words you see are 1 to 120 characters"));
    }
    let label = SeenLabel {
        at: moment,
        kinds,
        words,
    };
    let after = svc
        .agent_state()
        .update(&project_id, |draft| {
            let mut kept = saved_refs(draft);
            let list = kept.seen.entry(id.clone()).or_default();
            list.retain(|entry| entry.at != moment);
            list.push(label);
            list.sort_by(|a, b| a.at.total_cmp(&b.at));
            let over = list.len().saturating_sub(SEEN_KEPT);
            list.drain(..over);
            if let Some(record) = &record {
                keep_moments(&mut kept, &id, record);
            }
            kept.labels_rev += 1;
            put_saved(draft, &kept);
            draft.clone()
        })
        .await?;
    let kept = saved_refs(&after);
    let done = kept.seen.get(&id).cloned().unwrap_or_default();
    let mut counts: Vec<(String, usize)> = Vec::new();
    for kind in done.iter().flat_map(|entry| &entry.kinds) {
        match counts.iter_mut().find(|(k, _)| k == kind) {
            Some((_, n)) => *n += 1,
            None => counts.push((kind.clone(), 1)),
        }
    }
    let tally = counts
        .iter()
        .map(|(kind, n)| format!("{kind} {n}"))
        .collect::<Vec<_>>()
        .join(", ");
    let left = moments_left(&kept, &id);
    let on_list = moments.len() - left.len();
    let others = done.len().saturating_sub(on_list);
    let plural = if others == 1 { "" } else { "s" };
    let extra = if strip {
        let still = if left.is_empty() {
            String::new()
        } else {
            format!(", still open: {}", joined(&left))
        };
        format!(
            " and {others} label{plural} at other strips you looked at (saved at {moment} s; it does not stand for a moment{still})"
        )
    } else if others > 0 || off_list {
        let saved_at = if off_list {
            let frame_at = record
                .as_ref()
                .and_then(|r| {
                    r.strips.iter().map(|s| s.at).reduce(|best, at| {
                        if (at - moment).abs() < (best - moment).abs() {
                            at
                        } else {
                            best
                        }
                    })
                })
                .unwrap_or(moment);
            format!(
                " (saved at {moment} s; library fonts like reads the nearest kept frame, {frame_at} s)"
            )
        } else {
            String::new()
        };
        format!(" and {others} type label{plural} at other times{saved_at}")
    } else {
        String::new()
    };
    // Look at the next moment first (that look ends with the ready seen call), else where the
    // order goes next.
    let call = match left.first() {
        Some(&open) => {
            json!({ "tool": "look", "input": { "mode": "reference", "ref": id, "t": open } })
        }
        None => build_next(svc, caller, &project_id, &after).await?,
    };
    let answer = ToolResponse::ok(
        json!({ "ref": id, "labeled": on_list, "of": moments.len(), "seen": done }),
        format!(
            "seen {id}: {on_list} of {} moments labeled{extra} ({tally}).",
            moments.len()
        ),
    );
    Ok(with_call(answer, call))
}

/// Where status goes next for this project (the original's buildNext): its step's call, else status.
pub(crate) async fn build_next(
    svc: &AgentService,
    caller: &CallerContext,
    project_id: &str,
    state: &kino_store::AgentState,
) -> Result<Value, AgentError> {
    let fallback = json!({ "tool": "status", "input": {} });
    let Some(entry) = svc.store().get_project_readonly(project_id).await? else {
        return Ok(fallback);
    };
    let doc = &entry.document;
    let settings = svc.dashboard_state().settings();
    let stop = if crate::order::by_person(caller) {
        None
    } else {
        crate::order::open_stops(state, &settings, doc)
            .into_iter()
            .next()
            .map(|(kind, _)| kind)
    };
    let picture = crate::order::ProjectFiles { svc, project_id };
    let video = crate::brief_save::Video {
        doc: Some(doc),
        picture: &picture,
    };
    let (_, _, call) = crate::status::status_move(state, &video, stop);
    Ok(call.unwrap_or(fallback))
}

/// `measure <ref>`: measures a reference again. A video on this Mac (its full path, or a saved
/// reference made from one) is scanned again for its cuts and strips; a YouTube reference is
/// studied again from its kept copy, downloaded again when the copy was deleted.
async fn measure(
    svc: &AgentService,
    caller: &CallerContext,
    input: &Value,
    rest: &str,
) -> Result<ToolResponse, AgentError> {
    let project_id = crate::call_target::need_project(svc, input, caller)?;
    let state = svc.agent_state().read(&project_id).await?;
    let saved = saved_refs(&state);
    let data_dir = svc.config().data_dir.clone();
    let local = local_path(rest);
    let id = match &local {
        Some(path) => crate::references::file_ref_id(path)?,
        None => ref_id(&saved, rest).ok_or_else(|| {
            AgentError::InvalidInput(format!(
                "\"{rest}\" is not a reference: use an id from the search, such as yt:sample00001, a youtube.com link, an absolute path to a video file, or an imported video's src (/api/media/<id>.mp4)."
            ))
        })?,
    };
    let record = read_record(&data_dir, &id);
    // A YouTube reference's kept copy is studied again; with none it is downloaded again.
    let file = local.or_else(|| {
        record
            .as_ref()
            .and_then(|r| r.file.as_deref())
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_file() && !id.starts_with("yt:"))
    });
    let fresh = match study_reference(svc, &id, file, true).await {
        Ok(fresh) => fresh,
        Err(why) => {
            return Err(AgentError::InvalidInput(format!(
                "kino could not measure {id} again: {why}. library {{topic:\"inspire\", name:\"save <full path to a copy on this Mac>\", take:\"<what this edit takes>\"}} saves a local copy with its frames."
            )));
        }
    };
    write_record(&data_dir, &fresh)?;
    if saved.saved.contains(&id) {
        svc.agent_state()
            .update(&project_id, |draft| {
                let mut kept = saved_refs(draft);
                keep_moments(&mut kept, &id, &fresh);
                put_saved(draft, &kept);
            })
            .await?;
    }
    let answer = ToolResponse::ok(
        json!({ "measured": { "id": id, "duration": fresh.duration, "shots": fresh.shots, "strips": fresh.strips.len() } }),
        format!("Measured {id} again: {}.", numbers_line(Some(&fresh))),
    );
    if fresh.strips.is_empty() {
        return Ok(answer);
    }
    Ok(with_call(
        answer,
        json!({ "tool": "look", "input": { "mode": "reference", "ref": id } }),
    ))
}

/// `cancel [<ref>]`: this app measures a reference inside the call that asks for it, so nothing
/// is ever being measured in the background.
fn cancel(rest: &str) -> Result<ToolResponse, AgentError> {
    if !rest.is_empty() && !FILE_ID.is_match(rest) && extract_ref_id(rest).is_none() {
        return Err(AgentError::InvalidInput(format!(
            "\"{rest}\" is not a YouTube reference (yt:<id> or a youtube.com link)."
        )));
    }
    Ok(ToolResponse::ok(
        json!({ "stopped": 0 }),
        "Nothing was being measured.",
    ))
}

/// The project's numbered searches, oldest first: its video and shorts searches
/// (`refSearches`) and its sounds searches (`soundSearches`), as `{n, query, kind, ids}`.
pub(crate) fn project_searches(state: &kino_store::AgentState) -> Vec<Value> {
    let mut all: Vec<Value> = ["refSearches", crate::inspire_sounds::STATE_KEY]
        .iter()
        .filter_map(|key| state.extra.get(*key).and_then(Value::as_array))
        .flatten()
        .filter(|one| one["n"].as_u64().is_some())
        .cloned()
        .collect();
    all.sort_by_key(|one| one["n"].as_u64());
    all
}

/// The list line of the project's searches (the original's projectText): the newest 8 as
/// `n) "query" k found`, a sounds or shorts search with its kind first; "" with none.
pub(crate) fn searches_line(state: &kino_store::AgentState) -> String {
    let all = project_searches(state);
    if all.is_empty() {
        return String::new();
    }
    let shown: Vec<String> = all[all.len().saturating_sub(8)..]
        .iter()
        .map(|one| {
            let kind = match one["kind"].as_str() {
                Some(kind @ ("sounds" | "shorts")) => format!("{kind} "),
                _ => String::new(),
            };
            let found = one["ids"].as_array().map_or(0, Vec::len);
            format!(
                "{}) {kind}\"{}\" {found} found",
                one["n"],
                one["query"].as_str().unwrap_or("")
            )
        })
        .collect();
    format!(
        "inspire searches (name:\"forget <n>\" removes one): {}",
        shown.join(" · ")
    )
}

/// `forget <n>`: takes search n off the project's numbered list (the original's inspire
/// forget); its number is not given to a later search.
async fn forget(
    svc: &AgentService,
    caller: &CallerContext,
    input: &Value,
    rest: &str,
) -> Result<ToolResponse, AgentError> {
    let n = rest
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && rest.trim().chars().all(|c| c.is_ascii_digit()));
    let Some(n) = n else {
        return Err(AgentError::InvalidInput(
            "forget names a search by its number: library {topic:\"inspire\", name:\"forget 2\"} (library {topic:\"inspire\"} lists them).".to_string(),
        ));
    };
    let project_id = crate::call_target::need_project(svc, input, caller)?;
    let state = svc.agent_state().read(&project_id).await?;
    let all = project_searches(&state);
    let Some(found) = all.iter().find(|one| one["n"].as_u64() == Some(n)).cloned() else {
        let numbers: Vec<String> = all.iter().map(|one| one["n"].to_string()).collect();
        let they = if numbers.is_empty() {
            String::new()
        } else {
            format!(": they are {}", numbers.join(", "))
        };
        return Err(AgentError::NotFound(format!(
            "There is no search {n} in this project{they}."
        )));
    };
    svc.agent_state()
        .update(&project_id, |draft| {
            let next = crate::inspire_sounds::next_search(draft);
            for key in ["refSearches", crate::inspire_sounds::STATE_KEY] {
                if let Some(list) = draft.extra.get_mut(key).and_then(Value::as_array_mut) {
                    list.retain(|one| one["n"].as_u64() != Some(n));
                }
            }
            draft.extra.insert(
                crate::inspire_sounds::NEXT_SEARCH_KEY.to_string(),
                json!(next),
            );
        })
        .await?;
    let query = found["query"].as_str().unwrap_or("");
    Ok(ToolResponse::ok(
        json!({ "forgot": n }),
        format!("Forgot search {n} (\"{query}\")."),
    ))
}

/// `use <sound>` and `no <sound>`, the person only: a measured sound effect from a sounds search
/// is kept as their sound taste (sound_rank.rs, `<data>/sound-taste.json`), which ranks later
/// `sounds <n>` answers: a use in every project, a no in this one only. The agent hears it in its
/// inbox (the original's use and no verbs).
async fn sound_taste(
    svc: &AgentService,
    caller: &CallerContext,
    input: &Value,
    verb: &str,
    rest: &str,
) -> Result<ToolResponse, AgentError> {
    let project_id = crate::call_target::need_project(svc, input, caller)?;
    let data_dir = &svc.config().data_dir;
    let id = extract_ref_id(rest);
    let record = id
        .as_deref()
        .and_then(|id| crate::inspire_sounds::read_sound(data_dir, id))
        .filter(|record| record.sound.is_some());
    let (Some(id), Some(record)) = (id, record) else {
        return Err(AgentError::InvalidInput(format!(
            "{verb} names a measured sound effect: library {{topic:\"inspire\", name:\"{verb} yt:<id>\"}}."
        )));
    };
    let used = verb == "use";
    if caller.channel != "desktop" {
        return Ok(ToolResponse::error(
            "chat_only",
            format!(
                "Only the person marks a sound {}, on the inspire screen.",
                if used { "to use" } else { "as no" }
            ),
        ));
    }
    crate::sound_rank::mark_taste(data_dir, &project_id, used, &record)?;
    let said = format!(
        "{} sound {id} \"{}\"",
        if used { "use" } else { "no" },
        record.title
    );
    svc.agent_state()
        .update(&project_id, |state| {
            state
                .inbox
                .push(crate::notes::inbox_entry("note", said.clone()));
        })
        .await?;
    Ok(ToolResponse::ok(
        json!({ "id": id, "taste": verb }),
        format!(
            "{}: {}. {}; the agent hears it on its next call.",
            if used { "Use" } else { "No" },
            record.title,
            if used {
                "Kept as your sound taste"
            } else {
                "Counts in this video only"
            }
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_seen_line_that_does_not_parse_says_which_part_is_wrong() {
        assert!(seen_fault("").starts_with("nothing follows seen"));
        assert!(seen_fault("yt:abc 1.8 type: big").contains("is not @<seconds>"));
        assert!(seen_fault("yt:abc @1.8 type big").starts_with("no \":\" after the kinds"));
        assert_eq!(
            seen_fault("yt:abc @1.8 type2: big"),
            "\"2\" at 5 in the kinds \"type2\": kinds are words separated by commas or spaces"
        );
        assert!(SEEN.is_match("yt:abc @1.8s, overlay+made: green outline"));
        assert_eq!(
            verb_of("Seen yt:abc @1 type: x"),
            Some(("seen".into(), "yt:abc @1 type: x".into()))
        );
        assert_eq!(verb_of("nothing"), None);
    }
}
