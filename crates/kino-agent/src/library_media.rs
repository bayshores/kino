//! `library {topic:"media", search?, page?}`: the workspace's imported files, found by part of
//! their name or id, 30 per page. One video matched alone lists all its shots.

use serde_json::{Value, json};

use crate::{AgentError, AgentService, ToolResponse};
use kino_store::MediaRecord;

/// Files listed a page.
const PAGE_SIZE: usize = 30;

/// Formats seconds to the hundredth without trailing zeroes (`4.5`, `4`).
fn sec(value: f64) -> String {
    format!("{}", (value * 100.0).round() / 100.0 + 0.0)
}

fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

fn src_of(record: &MediaRecord) -> String {
    record
        .src
        .clone()
        .unwrap_or_else(|| format!("/api/media/{}", record.id))
}

fn is_video(record: &MediaRecord) -> bool {
    record
        .mime
        .as_deref()
        .is_some_and(|mime| mime.starts_with("video/"))
}

fn number(record: &MediaRecord, key: &str) -> Option<f64> {
    record
        .extra
        .get(key)
        .and_then(Value::as_f64)
        .filter(|n| *n != 0.0)
}

/// Formats a JSON number as text (whole numbers without a decimal point).
fn js_number(value: &Value) -> String {
    match value {
        Value::Number(n) => n
            .as_f64()
            .map(|f| format!("{}", f + 0.0))
            .unwrap_or_else(|| n.to_string()),
        Value::String(s) => s.clone(),
        Value::Null => "undefined".into(),
        other => other.to_string(),
    }
}

/// One file's line: `src 'name' mime W×H Ds · N shots · credit: ... · carries N credits ...`.
fn media_line(record: &MediaRecord) -> String {
    let mut line = format!(
        "{} '{}' {}",
        src_of(record),
        record.name.as_deref().unwrap_or("undefined"),
        record.mime.as_deref().unwrap_or("undefined")
    );
    if number(record, "width").is_some() {
        let height = record.extra.get("height").cloned().unwrap_or(Value::Null);
        line.push_str(&format!(
            " {}×{}",
            js_number(&record.extra["width"]),
            js_number(&height)
        ));
    }
    if let Some(duration) = number(record, "duration") {
        line.push_str(&format!(" {}s", sec(duration)));
    }
    if let Some(model) = record.extra.get("model") {
        let facts = crate::mesh_files::facts_text(model);
        let megabytes = record.size.unwrap_or(0) as f64 / (1024.0 * 1024.0);
        line.push_str(&format!(" {megabytes:.1} MB {facts}"));
    }
    if is_video(record)
        && let Some(shots) = record.extra.get("shots").and_then(Value::as_array)
    {
        line.push_str(&format!(" · {}", plural(shots.len(), "shot")));
    }
    if let Some(credit) = record
        .extra
        .get("credit")
        .and_then(|c| c.get("line"))
        .and_then(Value::as_str)
        .filter(|l| !l.is_empty())
    {
        line.push_str(&format!(" · credit: {credit}"));
    }
    let carried = record
        .extra
        .get("renderCredits")
        .and_then(|c| c.get("sources"))
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if carried > 0 {
        line.push_str(&format!(" · carries {carried} credits from its render"));
    }
    line
}

fn span_of(value: &Value) -> Option<(f64, f64)> {
    Some((value.get("start")?.as_f64()?, value.get("end")?.as_f64()?))
}

/// The held-frame facts of drawn footage (holdsLine): "" for live footage.
fn holds_line(holds: Option<&Value>) -> String {
    let Some(holds) = holds else {
        return String::new();
    };
    let frames = holds.get("frames").and_then(Value::as_f64).unwrap_or(0.0);
    if frames < 2.0 {
        return String::new();
    }
    let stills: Vec<(f64, f64)> = holds
        .get("stills")
        .and_then(Value::as_array)
        .map(|all| all.iter().filter_map(span_of).collect())
        .unwrap_or_default();
    let listed: Vec<String> = stills
        .iter()
        .take(4)
        .map(|(start, end)| format!("{}–{} s", sec(*start), sec(*end)))
        .collect();
    let posed = if listed.is_empty() {
        String::new()
    } else {
        let more = if stills.len() > 4 {
            format!(" +{}", stills.len() - 4)
        } else {
            String::new()
        };
        format!("; still poses {}{more}", listed.join(" "))
    };
    let repeated = holds.get("repeated").and_then(Value::as_f64).unwrap_or(0.0);
    let fps = holds.get("fps").and_then(Value::as_f64).unwrap_or(0.0);
    let drawings = if fps > 0.0 {
        format!(", {} drawings a second", sec(fps / frames))
    } else {
        String::new()
    };
    format!(
        " · drawn on {}s ({}% repeated frames{drawings}; slowed, nearest keeps whole drawings, \
         blend overlays two{posed})",
        frames + 0.0,
        (repeated * 100.0).round() + 0.0
    )
}

/// What is wrong with a file's picture.
fn damage_text(damage: &Value) -> String {
    let where_ = damage
        .get("spans")
        .and_then(Value::as_array)
        .map(|spans| {
            spans
                .iter()
                .filter_map(span_of)
                .take(4)
                .map(|(start, end)| format!("{}-{} s", sec(start), sec(end)))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let count = damage.get("errors").cloned().unwrap_or(Value::Null);
    let mut errors = format!(
        "{} decode error{}",
        js_number(&count),
        if count.as_f64() == Some(1.0) { "" } else { "s" }
    );
    if !where_.is_empty() {
        errors.push_str(&format!(" around {where_} of the file"));
    }
    if let Some(first) = damage
        .get("first")
        .and_then(Value::as_str)
        .filter(|f| !f.is_empty())
    {
        errors.push_str(&format!(" (first: {first})"));
    }
    match damage.get("endsAt").and_then(Value::as_f64) {
        Some(ends_at) => {
            let stated = damage.get("stated").and_then(Value::as_f64).unwrap_or(0.0);
            format!(
                "{errors}; the picture stops at {} s of the {} s the file states",
                sec(ends_at),
                sec(stated)
            )
        }
        None => errors,
    }
}

/// All of one video's shots (shotsLine with all): at most 200 listed.
fn shots_line(record: &MediaRecord) -> String {
    let crop = " · crop with look {mode:\"source\", layer}";
    let Some(shots) = record.extra.get("shots").and_then(Value::as_array) else {
        return match record.extra.get("shotsError").and_then(Value::as_str) {
            Some(reason) if !reason.is_empty() => format!("shots: not found ({reason})"),
            _ => "shots: not found yet (look sheet or library media finds them)".to_string(),
        };
    };
    let mut held = holds_line(record.extra.get("holds"));
    if let Some(damage) = record.extra.get("damage").filter(|d| !d.is_null()) {
        held.push_str(&format!(
            "\ndamaged: {}. Look at the file (look {{mode:\"source\"}}), keep to its clean parts \
             and tell the person; a clean copy of the file fixes it",
            damage_text(damage)
        ));
    }
    if shots.len() <= 1 {
        return format!("shots: 1 (no cuts found){crop}{held}");
    }
    let limit = 200;
    let listed: Vec<String> = shots
        .iter()
        .take(limit)
        .enumerate()
        .map(|(i, shot)| {
            let (start, end) = span_of(shot).unwrap_or((0.0, 0.0));
            format!("{}) {}–{} s", i + 1, sec(start), sec(end))
        })
        .collect();
    let more = if shots.len() > limit {
        format!(" … ({} in all)", shots.len())
    } else {
        String::new()
    };
    format!(
        "shots: {}: {}{more}{crop}{held}",
        shots.len(),
        listed.join(" ")
    )
}

/// One shot search at a time, so library media never runs two FFmpeg jobs at once (the
/// original's createShotFinder shares one run per file).
pub(crate) static SHOT_JOB: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// The start of the error a video too long to search gives.
pub(crate) const TOO_LONG: &str = "too long to look for shots in";

/// What kino keeps of a failed search (firstErrorLine): the first line, 200 characters at most.
fn first_error_line(error: &str) -> String {
    error
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(200)
        .collect()
}

/// Why a video has no shots (shotsErrorReason).
fn shots_error_reason(line: &str) -> String {
    if line.starts_with(TOO_LONG) {
        line.to_string()
    } else {
        format!("FFmpeg could not read its frames: {line}")
    }
}

/// Whether a failed search fails again: not when FFmpeg did not even start.
pub(crate) fn fails_again(error: &str) -> bool {
    !error.starts_with("failed to spawn ffmpeg")
}

/// Shots found with held frames by the current finder (SHOTS_VERSION) stay the answer.
fn current(record: &MediaRecord) -> bool {
    let held = record
        .extra
        .get("holds")
        .is_some_and(|holds| !holds.is_null() && *holds != Value::Bool(false));
    let version = record
        .extra
        .get("shotsFound")
        .and_then(|found| found.get("version"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    held && version >= u64::from(kino_render_gpu::shot_detect::SHOTS_VERSION)
}

/// `fileShots` for a video of the library: the shots kept with its
/// record, or, for a video imported before kino found shots (or by an older finder), the shots
/// found now and kept in its record, so this runs once a file. A failure is kept too
/// (`shotsError`), so later calls do not run FFmpeg on that file again. Err: why there are none.
pub(crate) async fn file_shots(svc: &AgentService, record: &MediaRecord) -> Result<Value, String> {
    if let Some(kept) = kept_shots(record) {
        return kept;
    }
    let _job = SHOT_JOB.lock().await;
    // Another call may have looked while this one waited: its answer holds, also when it failed.
    let now = svc.media().read_record(&record.id).ok().flatten();
    if let Some(kept) = now.as_ref().and_then(kept_shots) {
        return kept;
    }
    match scan(svc, record).await {
        Ok(found) => Ok(found["shots"].clone()),
        Err(line) => shots_in(record).ok_or_else(|| shots_error_reason(&line)),
    }
}

fn shots_in(record: &MediaRecord) -> Option<Value> {
    (record.extra.get("shots"))
        .filter(|shots| shots.is_array())
        .cloned()
}

/// What a record says of its shots: them, or why there are none. `None`: nobody looked with the
/// current finder.
fn kept_shots(record: &MediaRecord) -> Option<Result<Value, String>> {
    let failed = (record.extra.get("shotsError"))
        .and_then(Value::as_str)
        .filter(|line| !line.is_empty());
    match (shots_in(record), failed) {
        (Some(shots), failed) if failed.is_some() || current(record) => Some(Ok(shots)),
        (_, Some(line)) => Some(Err(shots_error_reason(line))),
        _ => None,
    }
}

/// Looks through all pictures of a video and keeps what it finds in its record, or why it failed.
/// The caller holds [`SHOT_JOB`].
pub(crate) async fn scan(
    svc: &AgentService,
    record: &MediaRecord,
) -> Result<serde_json::Map<String, Value>, String> {
    let path = svc.media().media_path(&record.id);
    let duration = record.extra.get("duration").and_then(Value::as_f64);
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("kino-shots".into())
        .spawn(move || {
            crate::background::lower_thread_priority();
            let options = kino_render_gpu::shot_detect::ShotDetectionOptions {
                duration,
                ..Default::default()
            };
            let found = kino_render_gpu::shot_detect::find_shots_ffmpeg(
                &kino_render_gpu::FfmpegPipeConfig::default(),
                &path,
                options,
            );
            let _ = tx.send(found.map_err(|error| error.to_string()));
        })
        .map_err(|error| error.to_string())?;
    let found = rx.await.map_err(|error| error.to_string())?;
    let answer = found
        .map(|found| crate::media_import::shot_facts(&found))
        .map_err(|error| first_error_line(&error));
    let fields = match &answer {
        Ok(found) => found.clone(),
        Err(line) if fails_again(line) => {
            serde_json::Map::from_iter([("shotsError".to_string(), json!(line))])
        }
        Err(_) => return answer,
    };
    // Not kept (a record that cannot be written): this answer still says them, the next call
    // looks again.
    let _ = svc
        .media()
        .update_record(&record.id, |now| {
            let mut next = now.clone();
            next.extra.remove("shotsError");
            next.extra.extend(fields);
            Some(next)
        })
        .await;
    answer
}

/// `library {topic:"media", search?, page?}`.
pub(crate) async fn topic_media(
    svc: &AgentService,
    input: &Value,
    search: &str,
) -> Result<ToolResponse, AgentError> {
    let records = svc.media().read_all_records()?;
    // The search matches a file's name or its id (in its src), as uploads of one file share a name.
    let wanted = search.to_lowercase();
    let found: Vec<&MediaRecord> = records
        .iter()
        .filter(|record| {
            wanted.is_empty()
                || record
                    .name
                    .as_deref()
                    .is_some_and(|name| name.to_lowercase().contains(&wanted))
                || src_of(record).to_lowercase().contains(&wanted)
        })
        .collect();
    let pages = found.len().div_ceil(PAGE_SIZE).max(1);
    let asked = input
        .get("page")
        .and_then(|p| p.as_f64().or_else(|| p.as_str()?.trim().parse().ok()))
        .filter(|p| p.is_finite() && *p >= 1.0)
        .map_or(1, |p| p.floor() as usize);
    let page = asked.clamp(1, pages);
    let shown =
        &found[((page - 1) * PAGE_SIZE).min(found.len())..(page * PAGE_SIZE).min(found.len())];
    let left = found.len().saturating_sub(page * PAGE_SIZE);
    let mut lines: Vec<String> = shown.iter().map(|record| media_line(record)).collect();
    // One video: all of its shots (found now when it was imported before kino found shots).
    if shown.len() == 1 && is_video(shown[0]) {
        let mut seen = shown[0].clone();
        match file_shots(svc, shown[0]).await {
            Ok(shots) => {
                seen.extra.insert("shots".into(), shots);
            }
            Err(reason) => {
                seen.extra.remove("shots");
                seen.extra.insert("shotsError".into(), json!(reason));
            }
        }
        lines.push(shots_line(&seen));
    } else if !search.is_empty() && shown.iter().filter(|r| is_video(r)).count() > 1 {
        lines.push("search a video's id (after /api/media/) to list all its shots".to_string());
    }
    if left > 0 {
        let again = if search.is_empty() {
            String::new()
        } else {
            format!(", search:{}", Value::from(search))
        };
        lines.push(format!(
            "{left} more: library {{topic:\"media\", page:{}{again}}}",
            page + 1
        ));
    }
    let text = if shown.is_empty() {
        "No media matches. project {action:\"import\", file} adds a local file.".to_string()
    } else {
        lines.join("\n")
    };
    let media: Vec<Value> = shown
        .iter()
        .filter_map(|record| serde_json::to_value(record).ok())
        .collect();
    Ok(ToolResponse::ok(
        json!({ "topic": "media", "media": media, "page": page, "pages": pages,
            "total": found.len() }),
        text,
    ))
}
