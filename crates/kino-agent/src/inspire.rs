//! Reference inspiration (`inspire`) and license-vetted footage search (`footage-finder`).
//!
//! Strictly respects `svc.config().no_outside` (`KINO_NO_OUTSIDE=1`): when offline mode is
//! enabled, zero external network requests or remote `yt-dlp` probes are executed; instead,
//! local cached references under `<data_dir>/inspire/` are returned with a clear offline note.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::AgentService;
use crate::types::{AgentError, CallerContext, ToolResponse};

const ALLOWED_LICENSES: [&str; 12] = [
    "cc0",
    "cc0 1.0",
    "public domain",
    "pd",
    "cc-by",
    "cc by",
    "cc-by 4.0",
    "cc-by-sa",
    "cc by-sa",
    "pexels",
    "pixabay",
    "unsplash",
];

const ATTRIBUTION_LICENSES: [&str; 4] = ["cc-by", "cc by", "cc-by 4.0", "cc-by-sa"];

const REJECTED_MARKERS: [&str; 6] = [
    "all rights reserved",
    "non-commercial",
    "cc-by-nc",
    "no-derivatives",
    "cc-by-nd",
    "editorial only",
];

/// Outcome of license vetting for candidate stock or archive footage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LicenseVerdict {
    pub allowed: bool,
    pub normalized: String,
    pub attribution_required: bool,
    pub reason: String,
}

/// Vet a license string for safe commercial and derivative use in kino videos.
pub fn vet_license(license: &str) -> LicenseVerdict {
    let trimmed = license.trim();
    if trimmed.is_empty() {
        return LicenseVerdict {
            allowed: false,
            normalized: "unknown".to_string(),
            attribution_required: true,
            reason: "Missing license metadata; only vetted CC0, Public Domain, CC-BY, or stock-free licenses are accepted.".to_string(),
        };
    }

    let lower = trimmed.to_ascii_lowercase();
    for bad in REJECTED_MARKERS {
        if lower.contains(bad) {
            return LicenseVerdict {
                allowed: false,
                normalized: lower,
                attribution_required: true,
                reason: format!("Rejected license \"{trimmed}\" ({bad} restricts reuse)."),
            };
        }
    }

    for ok in ALLOWED_LICENSES {
        if lower == ok || lower.starts_with(ok) || lower.contains(ok) {
            let attribution_required = ATTRIBUTION_LICENSES.iter().any(|a| lower.contains(a));
            return LicenseVerdict {
                allowed: true,
                normalized: ok.to_string(),
                attribution_required,
                reason: if attribution_required {
                    format!("Allowed with attribution ({trimmed}).")
                } else {
                    format!("Allowed without attribution ({trimmed}).")
                },
            };
        }
    }

    LicenseVerdict {
        allowed: false,
        normalized: lower,
        attribution_required: true,
        reason: format!("Unrecognized license \"{trimmed}\"; refusing unverified media."),
    }
}

/// Extract a canonical `yt:<11-char>` reference ID from a raw ID or YouTube URL.
pub fn extract_ref_id(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if let Some(rest) = trimmed.strip_prefix("yt:")
        && is_yt_id(rest)
    {
        return Some(format!("yt:{rest}"));
    }
    if is_yt_id(trimmed) {
        return Some(format!("yt:{trimmed}"));
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
        if host.contains("youtu.be") {
            if let Some(seg) = parsed.path_segments().and_then(|mut s| s.next())
                && is_yt_id(seg)
            {
                return Some(format!("yt:{seg}"));
            }
        } else if host.contains("youtube.com") {
            for (k, v) in parsed.query_pairs() {
                if k == "v" && is_yt_id(&v) {
                    return Some(format!("yt:{v}"));
                }
            }
            let segs: Vec<&str> = parsed
                .path_segments()
                .map(|s| s.collect())
                .unwrap_or_default();
            if segs.len() >= 2 && matches!(segs[0], "shorts" | "embed") && is_yt_id(segs[1]) {
                return Some(format!("yt:{}", segs[1]));
            }
        }
    }
    None
}

fn is_yt_id(s: &str) -> bool {
    s.len() == 11
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn inspire_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("inspire")
}

/// Read locally cached reference items under `<data_dir>/inspire/refs.json`.
pub fn list_cached_refs(data_dir: &Path) -> Vec<Value> {
    let path = inspire_dir(data_dir).join("refs.json");
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<Value>>(&text).unwrap_or_default()
}

/// One writer of refs.json at a time (a call and a background replay ask).
fn cache_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Changes one cached reference in place; nothing when it is not cached.
pub(crate) fn update_cached_ref(
    data_dir: &Path,
    id: &str,
    change: impl FnOnce(&mut serde_json::Map<String, Value>),
) {
    let _lock = cache_lock();
    let mut items = list_cached_refs(data_dir);
    let Some(entry) = items
        .iter_mut()
        .find(|i| i.get("id").and_then(Value::as_str) == Some(id))
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    change(entry);
    if let Ok(bytes) = serde_json::to_vec_pretty(&items) {
        let _ = fs::write(inspire_dir(data_dir).join("refs.json"), bytes);
    }
}

fn save_cached_ref(data_dir: &Path, entry: Value) {
    let dir = inspire_dir(data_dir);
    if fs::create_dir_all(&dir).is_err() {
        return;
    }
    let _lock = cache_lock();
    let path = dir.join("refs.json");
    let mut items = list_cached_refs(data_dir);
    let new_id = entry.get("id").and_then(Value::as_str).unwrap_or("");
    items.retain(|i| i.get("id").and_then(Value::as_str) != Some(new_id));
    items.push(entry);
    if items.len() > 64 {
        let drop_n = items.len() - 64;
        items.drain(0..drop_n);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(&items) {
        let _ = fs::write(path, bytes);
    }
}

/// Probe whether `yt-dlp` is installed locally (never touches network).
pub fn probe_ytdlp_available() -> Option<String> {
    let bin = std::env::var("KINO_YTDLP").unwrap_or_else(|_| "yt-dlp".to_string());
    let output = Command::new(bin).arg("--version").output().ok()?;
    if output.status.success() {
        let ver = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !ver.is_empty() {
            return Some(ver);
        }
    }
    None
}

/// Parse newline-delimited JSON rows printed by `yt-dlp --dump-json --flat-playlist`.
pub fn parse_ytdlp_search_lines(stdout: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(row) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(raw_id) = row.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !is_yt_id(raw_id) {
            continue;
        }
        let title = row
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Untitled");
        let channel = row
            .get("channel")
            .or_else(|| row.get("uploader"))
            .and_then(Value::as_str)
            .unwrap_or("Unknown");
        let duration = row.get("duration").and_then(Value::as_f64);
        let mut found = json!({
            "id": format!("yt:{raw_id}"),
            "title": title,
            "maker": channel,
            "duration": duration,
            "url": format!("https://www.youtube.com/watch?v={raw_id}"),
            "source": "youtube",
        });
        // A page read carries the most replayed graph (`parseVideoInfo`); a search row has none.
        if let Some(replay) = crate::ref_replay::read_replay(row.get("heatmap")) {
            found["replay"] = serde_json::to_value(replay).unwrap_or(Value::Null);
        }
        out.push(found);
    }
    out
}

/// Where a turn keeps the references its inspire calls found (`AgentTurn.extra`).
pub const TURN_FOUND_KEY: &str = "inspire";
/// Searches kept on one turn, and references kept per search.
const TURN_SEARCHES_KEPT: usize = 4;
const FOUND_REFS_KEPT: usize = 6;

/// What one inspire call found, to keep on the turn: `{query, refs:[{id,title,maker,duration}]}`.
/// `None` for anything else (saving, a plain list of the cache, other topics, errors).
pub fn found_entry(input: &Value, data: &Value) -> Option<Value> {
    if data.get("topic").and_then(Value::as_str) != Some("inspire") {
        return None;
    }
    let text = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let query = text("search")
        .or_else(|| text("query"))
        .or_else(|| text("name"))
        .or_else(|| text("ref"))
        .or_else(|| text("url"))?;
    if query.starts_with("save ") || query.starts_with("unsave ") {
        return None;
    }
    // A sounds search lists its sound effects under `results`.
    let refs: Vec<Value> = match (data.get("refs"), data.get("ref"), data.get("results")) {
        (Some(Value::Array(list)), _, _) => list.clone(),
        (_, Some(one), _) if one.is_object() => vec![one.clone()],
        (_, _, Some(Value::Array(list))) => list.clone(),
        _ => Vec::new(),
    };
    let refs: Vec<Value> = refs
        .iter()
        .filter_map(|r| {
            let id = r.get("id").and_then(Value::as_str)?;
            let mut kept = json!({
                "id": id,
                "title": r.get("title").and_then(Value::as_str).unwrap_or(id),
                "maker": r.get("maker").or_else(|| r.get("channel")).and_then(Value::as_str),
                "duration": r.get("duration").and_then(Value::as_f64),
            });
            if r.get("kind").and_then(Value::as_str) == Some("sound") {
                kept["sound"] = json!(true);
            }
            Some(kept)
        })
        .take(FOUND_REFS_KEPT)
        .collect();
    if refs.is_empty() {
        return None;
    }
    let query: String = query.chars().take(80).collect();
    Some(json!({ "query": query, "refs": refs }))
}

/// For found sound effects (the app's Studying chips): per id, whether it is measured (so the
/// person can mark it use or no) and their mark on it (`Some(true)` use, `Some(false)` no).
/// Reads the taste file and one record per id. Blocking.
pub fn sound_marks(data_dir: &std::path::Path, ids: &[String]) -> Vec<(bool, Option<bool>)> {
    if ids.is_empty() {
        return Vec::new();
    }
    let taste = crate::sound_rank::read_taste(data_dir);
    let marked = |list: &[Value], id: &str| list.iter().any(|e| e["id"].as_str() == Some(id));
    ids.iter()
        .map(|id| {
            let measured = crate::inspire_sounds::read_sound(data_dir, id)
                .is_some_and(|record| record.sound.is_some());
            let mark = if marked(&taste.liked, id) {
                Some(true)
            } else if marked(&taste.rejected, id) {
                Some(false)
            } else {
                None
            };
            (measured, mark)
        })
        .collect()
}

/// Keeps `found` on the turn, newest last, at most `TURN_SEARCHES_KEPT` searches.
pub fn remember_found(turn: &mut kino_store::AgentTurn, found: Value) {
    let list = turn
        .extra
        .entry(TURN_FOUND_KEY.to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    if !list.is_array() {
        *list = Value::Array(Vec::new());
    }
    if let Some(items) = list.as_array_mut() {
        let query = found.get("query").cloned();
        items.retain(|item| item.get("query") != query.as_ref());
        items.push(found);
        if items.len() > TURN_SEARCHES_KEPT {
            let drop = items.len() - TURN_SEARCHES_KEPT;
            items.drain(..drop);
        }
    }
}

/// Searches and reads kept for the compare step (the original's refSearches and read).
const SEARCHES_KEPT: usize = 8;
const READS_KEPT: usize = 20;

/// What an agent's inspire call keeps for the compare step (order.rs compare_step), as the
/// original stores it: a search's `{n, query, kind, ids}` in `refSearches` (newest 8; a sounds
/// search goes to `soundSearches`, inspire_sounds.rs), or the one reference it read in `read` (newest 20). Saves, lists and
/// failed calls keep nothing. Runs inside the call's one bookkeeping write.
pub fn keep_for_compare(state: &mut kino_store::AgentState, input: &Value, data: &Value) {
    if data.get("topic").and_then(Value::as_str) != Some("inspire") {
        return;
    }
    let text = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    if let Some(target) = text("name").or_else(|| text("ref")).or_else(|| text("url")) {
        if target.starts_with("save ") || target.starts_with("unsave ") {
            return;
        }
        let id = data["ref"]["id"]
            .as_str()
            .map(String::from)
            .or_else(|| extract_ref_id(target));
        let Some(id) = id else { return };
        let read = state
            .extra
            .entry("read".to_string())
            .or_insert_with(|| json!([]));
        if !read.is_array() {
            *read = json!([]);
        }
        if let Some(list) = read.as_array_mut() {
            list.retain(|one| one.as_str() != Some(id.as_str()));
            list.push(json!(id));
            let over = list.len().saturating_sub(READS_KEPT);
            list.drain(..over);
        }
        return;
    }
    let Some(query) = text("search").or_else(|| text("query")) else {
        return;
    };
    let kind = text("kind").unwrap_or("videos");
    if kind == "sounds" {
        crate::inspire_sounds::keep_search(state, query, data);
        return;
    }
    let n = crate::inspire_sounds::next_search(state);
    let ids: Vec<Value> = data["refs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["id"].as_str().map(|id| json!(id)))
        .collect();
    let searches = state
        .extra
        .entry("refSearches".to_string())
        .or_insert_with(|| json!([]));
    if !searches.is_array() {
        *searches = json!([]);
    }
    if let Some(list) = searches.as_array_mut() {
        list.push(json!({ "n": n, "query": query, "kind": kind, "ids": ids }));
        let over = list.len().saturating_sub(SEARCHES_KEPT);
        list.drain(..over);
    }
}

pub(crate) fn is_offline(svc: &AgentService) -> bool {
    svc.config().no_outside || std::env::var("KINO_NO_OUTSIDE").ok().as_deref() == Some("1")
}

/// The most replayed lines of a cached reference (`replayLines`), beside what kino measured of it
/// (its kept record's cuts and heard sound), or none without a graph.
fn replay_lines_of(data_dir: &Path, entry: &Value) -> Vec<String> {
    let Some(replay) = crate::ref_replay::kept_replay(entry) else {
        return Vec::new();
    };
    let id = entry.get("id").and_then(Value::as_str).unwrap_or("");
    let record = crate::references::read_record(data_dir, id).filter(|r| r.duration > 0.0);
    let measured = record.as_ref().map(|record| crate::ref_replay::Measured {
        seconds: record.duration,
        cuts: record.cuts.as_deref().unwrap_or(&[]),
        heard: record.heard.as_ref(),
    });
    let duration = entry.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
    crate::ref_replay::replay_lines(Some(&replay), duration, measured.as_ref())
}

/// Handle `library { topic: "inspire", ... }` requests.
pub async fn handle_inspire(
    svc: &AgentService,
    caller: &CallerContext,
    input: &Value,
    search: &str,
) -> Result<ToolResponse, AgentError> {
    let data_dir = &svc.config().data_dir;
    let target = input
        .get("name")
        .or_else(|| input.get("ref"))
        .or_else(|| input.get("url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // Saving to a project (references.rs): `save <ref> [as <key>]` and `unsave <ref>`.
    if let Some(name) = target
        && (name.starts_with("save ") || name.starts_with("unsave "))
    {
        return Box::pin(crate::references::handle_save(svc, caller, input, name)).await;
    }
    // Sound effects found on YouTube (inspire_sounds.rs): `sounds <n>`, a found sound's id, and a
    // search with kind "sounds".
    if let Some(rest) = target.and_then(|name| name.strip_prefix("sounds"))
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return crate::inspire_sounds::ranked(svc, caller, input, rest).await;
    }
    if let Some(name) = target
        && crate::inspire_sounds::is_found_sound(data_dir, name)
    {
        return crate::inspire_sounds::read(svc, name).await;
    }
    let kind = input.get("kind").filter(|kind| !kind.is_null());
    if let Some(kind) = kind
        && !kind
            .as_str()
            .is_some_and(|kind| crate::inspire_sounds::KINDS.contains(&kind))
    {
        return Err(crate::inspire_sounds::bad_kind(kind));
    }
    if target.is_none()
        && !search.trim().is_empty()
        && kind.and_then(Value::as_str) == Some("sounds")
    {
        return crate::inspire_sounds::search(svc, caller, input, search).await;
    }
    // The other verbs (inspire_verbs.rs): seen, measure, cancel, forget, use, no.
    if let Some((verb, rest)) = target.and_then(crate::inspire_verbs::verb_of) {
        return Box::pin(crate::inspire_verbs::handle_verb(
            svc, caller, input, &verb, &rest,
        ))
        .await;
    }
    let cached = list_cached_refs(data_dir);

    // Listing cached references when no query/target is provided.
    if search.trim().is_empty() && target.is_none() {
        let ytdlp = probe_ytdlp_available();
        let offline = is_offline(svc);
        let text = if cached.is_empty() {
            format!(
                "No saved inspiration references yet (offline={}, yt-dlp={}).",
                offline,
                ytdlp.as_deref().unwrap_or("missing")
            )
        } else {
            let lines: Vec<String> = cached
                .iter()
                .take(15)
                .map(|r| {
                    let id = r.get("id").and_then(Value::as_str).unwrap_or("?");
                    let title = r.get("title").and_then(Value::as_str).unwrap_or("Untitled");
                    format!("- {id}: {title}")
                })
                .collect();
            format!("{} saved reference(s):\n{}", cached.len(), lines.join("\n"))
        };
        // The project's numbered searches first, for forget and sounds <n> (projectText).
        let mut searches = Vec::new();
        let mut text = text;
        if let Ok(project_id) = crate::look::resolve_project_id(svc, input, caller) {
            let state = svc.agent_state().read(&project_id).await?;
            let line = crate::inspire_verbs::searches_line(&state);
            if !line.is_empty() {
                text = format!("{line}\n{text}");
            }
            searches = crate::inspire_verbs::project_searches(&state);
        }
        return Ok(ToolResponse::ok(
            json!({
                "topic": "inspire",
                "offline": offline,
                "ytDlpVersion": ytdlp,
                "refs": cached,
                "searches": searches,
            }),
            text,
        ));
    }

    // Check cache first for a direct ref lookup.
    if let Some(raw_target) = target {
        let wanted_id = extract_ref_id(raw_target).unwrap_or_else(|| raw_target.to_string());
        if let Some(hit) = cached
            .iter()
            .find(|r| r.get("id").and_then(Value::as_str) == Some(wanted_id.as_str()))
        {
            // Its most replayed graph, asked once (`reference(id, {replay: true})`).
            let ytdlp = (!is_offline(svc))
                .then(|| crate::ref_fetch::ytdlp_command(svc.config().ytdlp.as_deref()));
            crate::ref_replay::fill_replay(data_dir, hit, ytdlp).await;
            let hit = list_cached_refs(data_dir)
                .into_iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(wanted_id.as_str()))
                .unwrap_or_else(|| hit.clone());
            let title = hit
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or(&wanted_id);
            let mut text = format!("Cached reference {wanted_id}: {title}");
            for line in replay_lines_of(data_dir, &hit) {
                text.push('\n');
                text.push_str(&line);
            }
            // The data keeps the reference, not the graph's 100 numbers.
            let mut short = hit.clone();
            if let Some(map) = short.as_object_mut() {
                map.remove("replay");
            }
            return Ok(ToolResponse::ok(
                json!({
                    "topic": "inspire",
                    "cached": true,
                    "ref": short,
                }),
                text,
            ));
        }
    }

    if is_offline(svc) {
        let q_lower = search.to_ascii_lowercase();
        let matches: Vec<Value> = cached
            .into_iter()
            .filter(|r| {
                q_lower.is_empty()
                    || r.get("title")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&q_lower))
            })
            .collect();
        let text = if matches.is_empty() {
            "Offline mode (no_outside=1): external reference lookup is disabled and no local cache entry matched."
                .to_string()
        } else {
            format!(
                "Offline mode (no_outside=1): returning {} cached reference match(es).",
                matches.len()
            )
        };
        return Ok(ToolResponse::ok(
            json!({
                "topic": "inspire",
                "offline": true,
                "cached": true,
                "refs": matches,
            }),
            text,
        ));
    }

    let Some(ytdlp_ver) = probe_ytdlp_available() else {
        return Ok(ToolResponse::error(
            "tool_missing",
            "yt-dlp is not installed on PATH; install yt-dlp to probe online references.",
        ));
    };

    let bin = std::env::var("KINO_YTDLP").unwrap_or_else(|_| "yt-dlp".to_string());
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .clamp(1, 10);

    let args: Vec<String> = if let Some(raw_target) = target {
        let ref_url = if let Some(id) = extract_ref_id(raw_target) {
            format!(
                "https://www.youtube.com/watch?v={}",
                id.trim_start_matches("yt:")
            )
        } else {
            raw_target.to_string()
        };
        vec![
            "--dump-json".to_string(),
            "--no-playlist".to_string(),
            "--skip-download".to_string(),
            ref_url,
        ]
    } else {
        let q = search.trim().chars().take(120).collect::<String>();
        vec![
            "--dump-json".to_string(),
            "--flat-playlist".to_string(),
            "--skip-download".to_string(),
            format!("ytsearch{limit}:{q}"),
        ]
    };

    let output = tokio::task::spawn_blocking(move || {
        Command::new(bin)
            .args(crate::ref_fetch::PRIVATE_ARGS)
            .args(&args)
            .output()
    })
    .await
    .map_err(|e| AgentError::Internal(format!("yt-dlp join error: {e}")))?
    .map_err(AgentError::Io)?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Ok(ToolResponse::error(
            "probe_failed",
            format!("yt-dlp probe failed: {}", stderr.trim()),
        ));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut results = parse_ytdlp_search_lines(&stdout);
    let mut replay = Vec::new();
    for item in &mut results {
        let mut with_ts = item.clone();
        if let Some(map) = with_ts.as_object_mut() {
            map.insert("cachedAt".to_string(), json!(Utc::now().to_rfc3339()));
            // A page read of one video asked for its graph too (`add` sets replayAt).
            if target.is_some() {
                map.insert("replayAt".to_string(), json!(Utc::now().to_rfc3339()));
                replay.extend(replay_lines_of(data_dir, &with_ts));
            }
        }
        save_cached_ref(data_dir, with_ts);
        if let Some(map) = item.as_object_mut() {
            map.remove("replay");
        }
    }

    let mut text = format!(
        "Found {} reference(s) via yt-dlp {ytdlp_ver}.",
        results.len()
    );
    for line in replay {
        text.push('\n');
        text.push_str(&line);
    }
    Ok(ToolResponse::ok(
        json!({
            "topic": "inspire",
            "offline": false,
            "ytDlpVersion": ytdlp_ver,
            "refs": results,
        }),
        text,
    ))
}

/// Handle `library { topic: "footage", ... }` license-vetted stock/archive search.
pub async fn handle_footage_search(
    svc: &AgentService,
    input: &Value,
    query: &str,
) -> Result<ToolResponse, AgentError> {
    let q = query.trim();
    if q.is_empty() {
        return Err(AgentError::InvalidInput(
            "footage search requires a query string (for example: search=\"ocean waves\")."
                .to_string(),
        ));
    }

    let cache_path = inspire_dir(&svc.config().data_dir).join("footage-cache.json");
    let cached: Vec<Value> = fs::read_to_string(&cache_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    if is_offline(svc) {
        let q_lower = q.to_ascii_lowercase();
        let hits: Vec<Value> = cached
            .into_iter()
            .filter(|item| {
                let title = item.get("title").and_then(Value::as_str).unwrap_or("");
                let license = item.get("license").and_then(Value::as_str).unwrap_or("");
                title.to_ascii_lowercase().contains(&q_lower) && vet_license(license).allowed
            })
            .collect();
        let text = if hits.is_empty() {
            format!(
                "Offline mode (no_outside=1): refusing external footage search for \"{q}\" (0 cached CC0/CC-BY hits)."
            )
        } else {
            format!(
                "Offline mode (no_outside=1): returning {} cached license-vetted clip(s) for \"{q}\".",
                hits.len()
            )
        };
        return Ok(ToolResponse::ok(
            json!({
                "topic": "footage",
                "query": q,
                "offline": true,
                "results": hits,
            }),
            text,
        ));
    }

    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(6)
        .clamp(1, 15);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .user_agent("kino/0.1 (open-source motion design engine)")
        .build()
        .map_err(|e| AgentError::Internal(format!("HTTP client init failed: {e}")))?;

    let mut url = url::Url::parse("https://commons.wikimedia.org/w/api.php")
        .map_err(|e| AgentError::Internal(e.to_string()))?;
    url.query_pairs_mut()
        .append_pair("action", "query")
        .append_pair("format", "json")
        .append_pair("generator", "search")
        .append_pair("gsrnamespace", "6")
        .append_pair("gsrlimit", &limit.to_string())
        .append_pair("gsrsearch", &format!("filetype:video {q}"))
        .append_pair("prop", "imageinfo")
        .append_pair("iiprop", "url|extmetadata|mime|size");

    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| AgentError::Internal(format!("Wikimedia search failed: {e}")))?;
    let payload: Value = resp
        .json()
        .await
        .map_err(|e| AgentError::Internal(format!("Wikimedia response parse failed: {e}")))?;

    let mut vetted = Vec::new();
    if let Some(pages) = payload
        .get("query")
        .and_then(|q| q.get("pages"))
        .and_then(Value::as_object)
    {
        for page in pages.values() {
            let title = page.get("title").and_then(Value::as_str).unwrap_or("");
            let Some(info) = page
                .get("imageinfo")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
            else {
                continue;
            };
            let license_raw = info
                .get("extmetadata")
                .and_then(|m| m.get("LicenseShortName"))
                .and_then(|v| v.get("value"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let verdict = vet_license(license_raw);
            if !verdict.allowed {
                continue;
            }
            let author = info
                .get("extmetadata")
                .and_then(|m| m.get("Artist"))
                .and_then(|v| v.get("value"))
                .and_then(Value::as_str)
                .unwrap_or("Wikimedia Commons contributor");
            vetted.push(json!({
                "source": "wikimedia-commons",
                "title": title,
                "url": info.get("url").cloned().unwrap_or(Value::Null),
                "pageUrl": info.get("descriptionurl").cloned().unwrap_or(Value::Null),
                "mime": info.get("mime").cloned().unwrap_or(Value::Null),
                "size": info.get("size").cloned().unwrap_or(Value::Null),
                "license": license_raw,
                "licenseVerdict": verdict,
                "credit": author,
            }));
        }
    }

    let text = format!(
        "Found {} license-vetted Wikimedia Commons clip(s) for \"{q}\".",
        vetted.len()
    );
    Ok(ToolResponse::ok(
        json!({
            "topic": "footage",
            "query": q,
            "offline": false,
            "results": vetted,
        }),
        text,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_keep_what_inspire_searches_found() {
        let data = json!({ "topic": "inspire", "refs": [
            { "id": "yt:aaaaaaaaaaa", "title": "Phone launch", "maker": "Studio", "duration": 31.0 },
            { "title": "no id" },
        ]});
        let found = found_entry(&json!({ "search": "phone ad" }), &data).expect("found");
        assert_eq!(found["query"], "phone ad");
        assert_eq!(found["refs"].as_array().map(Vec::len), Some(1));
        assert_eq!(found["refs"][0]["maker"], "Studio");
        assert!(found["refs"][0].get("sound").is_none());
        // Saving, plain cache lists and other topics are not searches.
        let save = json!({ "name": "save yt:aaaaaaaaaaa", "take": "cuts" });
        assert!(found_entry(&save, &data).is_none());
        assert!(found_entry(&json!({}), &data).is_none());
        assert!(found_entry(&json!({ "search": "x" }), &json!({ "topic": "footage" })).is_none());
        // A sounds search keeps its sound effects, marked as sounds.
        let sounds = json!({ "topic": "inspire", "search": 1, "kind": "sounds", "results": [
            { "id": "yt:bbbbbbbbbbb", "title": "Whoosh", "channel": "SFX", "duration": 2.0, "kind": "sound" },
        ]});
        let found = found_entry(&json!({ "search": "whoosh", "kind": "sounds" }), &sounds);
        let found = found.expect("found sounds");
        assert_eq!(found["refs"][0]["sound"], true);
        assert_eq!(found["refs"][0]["maker"], "SFX");

        let mut turn: kino_store::AgentTurn = serde_json::from_value(json!({
            "id": "T1", "startedAt": "2026-01-01T00:00:00Z", "lastCallAt": "2026-01-01T00:00:00Z",
        }))
        .expect("turn");
        for n in 0..6 {
            let mut each = found.clone();
            each["query"] = json!(format!("q{n}"));
            remember_found(&mut turn, each);
        }
        remember_found(&mut turn, json!({ "query": "q3", "refs": [] }));
        let kept = turn.extra[TURN_FOUND_KEY].as_array().expect("kept");
        let queries: Vec<&str> = kept.iter().filter_map(|k| k["query"].as_str()).collect();
        assert_eq!(queries, ["q2", "q4", "q5", "q3"]);
    }
}
