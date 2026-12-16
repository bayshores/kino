//! `kino watch`: streams live activity from a running kino server's SSE endpoint
//! (`/api/dashboard/stream`), or tails `.events.jsonl` files in the data directory when running
//! standalone, printing crisp live activity lines until Ctrl-C.
//!
//! Also supports `kino watch pending`, which lists unread notes and exits with code 2 when any
//! exist (for agent stop hooks).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use kino_store::{AgentStateStore, CurrentProjectStore, percent_encode_component};
use serde_json::Value;
use tokio::sync::watch;

use crate::CliError;
use crate::client::{
    LiveConnection, apply_auth_headers, probe_server_health, resolve_live_connection,
};

/// Options for `kino watch`.
#[derive(Debug, Clone)]
pub struct WatchOptions {
    pub project: Option<String>,
    pub data_dir: PathBuf,
    pub settle_secs: f64,
    pub pending_only: bool,
    pub json: bool,
}

/// Clips long text to at most `max_chars` characters, ending with `...` when truncated.
fn clip_text(text: &str, max_chars: usize) -> String {
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = collapsed.chars().count();
    if count <= max_chars {
        collapsed
    } else {
        let kept: String = collapsed
            .chars()
            .take(max_chars.saturating_sub(3))
            .collect();
        format!("{kept}...")
    }
}

/// Formats one note as a short line: `N5 @12.3s "text"`.
pub fn note_text(note: &Value) -> String {
    let id = note.get("id").and_then(Value::as_str).unwrap_or("N?");
    let urgent = note.get("urgent").and_then(Value::as_bool).unwrap_or(false);
    let urgent_part = if urgent { " (urgent)" } else { "" };
    let at_part = match note.get("time").and_then(Value::as_f64) {
        Some(t) => {
            let rounded = (t * 10.0).round() / 10.0;
            format!(" @{rounded}s")
        }
        None => String::new(),
    };
    let body = note.get("text").and_then(Value::as_str).unwrap_or("");
    format!("{id}{urgent_part}{at_part} \"{}\"", clip_text(body, 200))
}

/// Formats a batch of unread notes for one project into a single actionable line.
pub fn batch_line(project_id: &str, notes: &[Value]) -> String {
    let count = if notes.len() == 1 {
        "1 new note".to_string()
    } else {
        format!("{} new notes", notes.len())
    };
    let joined = notes.iter().map(note_text).collect::<Vec<_>>().join(" | ");
    format!(
        "kino: {count} on {project_id}: {joined} | read them with notes {{action:\"list\", project:\"{project_id}\"}}, act, then reply to each"
    )
}

/// Formats any dashboard SSE event or `.events.jsonl` entry into a crisp single-line log string.
pub fn format_activity_line(event: &Value, json_mode: bool) -> String {
    if json_mode {
        return serde_json::to_string(event).unwrap_or_default();
    }

    let kind = event
        .get("type")
        .or_else(|| event.get("kind"))
        .or_else(|| event.get("verb"))
        .or_else(|| event.get("tool"))
        .and_then(Value::as_str)
        .unwrap_or("event");

    let project = event
        .get("projectId")
        .or_else(|| event.get("project"))
        .and_then(Value::as_str);

    let ts = event
        .get("at")
        .or_else(|| event.get("timestamp"))
        .or_else(|| event.get("ts"))
        .and_then(Value::as_str)
        .map(|s| {
            // Keep HH:MM:SS from ISO timestamps when present for compact display.
            if let Some(t_pos) = s.find('T') {
                s[t_pos + 1..].chars().take(8).collect::<String>()
            } else {
                s.to_string()
            }
        });

    if kind == "note"
        && let Some(note) = event.get("note")
    {
        let proj = project.unwrap_or("project");
        return batch_line(proj, std::slice::from_ref(note));
    }

    let summary = event
        .get("summary")
        .or_else(|| event.get("text"))
        .or_else(|| event.get("why"))
        .or_else(|| event.get("message"))
        .and_then(Value::as_str)
        .map(|s| clip_text(s, 140));

    let rev = event.get("rev").and_then(Value::as_u64);

    let mut parts = Vec::new();
    if let Some(t) = ts {
        parts.push(format!("[{t}]"));
    }
    if let Some(p) = project {
        parts.push(p.to_string());
    }
    parts.push(kind.to_string());
    if let Some(r) = rev {
        parts.push(format!("rev {r}"));
    }
    if let Some(s) = summary
        && !s.is_empty()
    {
        parts.push(format!(": {s}"));
    }
    parts.join(" ")
}

/// Parses complete SSE `data:` events from an incremental UTF-8 buffer, draining consumed blocks.
pub fn parse_sse_buffer(buffer: &mut String) -> Vec<Value> {
    let mut events = Vec::new();
    // Normalize CRLF line endings to LF for uniform delimiter scanning.
    if buffer.contains("\r\n") {
        *buffer = buffer.replace("\r\n", "\n");
    }
    while let Some(end) = buffer.find("\n\n") {
        let block = buffer[..end].to_string();
        buffer.drain(..end + 2);
        let data_lines: Vec<&str> = block
            .lines()
            .filter_map(|line| line.strip_prefix("data:").map(str::trim_start))
            .collect();
        if data_lines.is_empty() {
            continue;
        }
        let payload = data_lines.join("\n");
        if let Ok(val) = serde_json::from_str::<Value>(&payload) {
            events.push(val);
        }
    }
    events
}

/// Collects incoming new notes per project and flushes them in batches once quiet for `settle`
/// (or at most `max_wait` after the first note in the batch).
pub struct NoteBatcher {
    settle: Duration,
    max_wait: Duration,
    seen: HashSet<String>,
    pending: HashMap<String, PendingBatch>,
}

struct PendingBatch {
    notes: Vec<Value>,
    first_at: Instant,
    last_at: Instant,
}

impl NoteBatcher {
    pub fn new(settle: Duration, max_wait: Duration) -> Self {
        Self {
            settle,
            max_wait,
            seen: HashSet::new(),
            pending: HashMap::new(),
        }
    }

    /// Adds a note to its project batch. Returns false if the note was already seen.
    pub fn add(&mut self, project_id: &str, note: Value, now: Instant) -> bool {
        let note_id = note.get("id").and_then(Value::as_str).unwrap_or("");
        let key = format!("{project_id}/{note_id}");
        if !self.seen.insert(key) {
            return false;
        }
        let entry = self
            .pending
            .entry(project_id.to_string())
            .or_insert_with(|| PendingBatch {
                notes: Vec::new(),
                first_at: now,
                last_at: now,
            });
        entry.notes.push(note);
        entry.last_at = now;
        true
    }

    /// Flushes any project batches whose settle timer or max wait has elapsed.
    pub fn flush_ready(&mut self, now: Instant) -> Vec<(String, Vec<Value>)> {
        let ready_keys: Vec<String> = self
            .pending
            .iter()
            .filter_map(|(proj, batch)| {
                let quiet_enough = now.saturating_duration_since(batch.last_at) >= self.settle;
                let max_elapsed = now.saturating_duration_since(batch.first_at) >= self.max_wait;
                if quiet_enough || max_elapsed {
                    Some(proj.clone())
                } else {
                    None
                }
            })
            .collect();

        let mut out = Vec::new();
        for key in ready_keys {
            if let Some(batch) = self.pending.remove(&key) {
                out.push((key, batch.notes));
            }
        }
        out
    }

    /// Flushes all remaining pending batches immediately.
    pub fn flush_all(&mut self) -> Vec<(String, Vec<Value>)> {
        self.pending
            .drain()
            .map(|(proj, batch)| (proj, batch.notes))
            .collect()
    }
}

/// Discovers `.events.jsonl` files under `<data_dir>/agent/projects/` and `<data_dir>`.
pub fn discover_event_files(data_dir: &Path, project: Option<&str>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let projects_dir = data_dir.join("agent").join("projects");

    if let Some(proj) = project {
        let encoded = percent_encode_component(proj);
        let candidate = projects_dir.join(format!("{encoded}.events.jsonl"));
        if candidate.is_file() {
            files.push(candidate);
        }
        let root_candidate = data_dir.join(format!("{encoded}.events.jsonl"));
        if root_candidate.is_file() {
            files.push(root_candidate);
        }
        let bare = data_dir.join(".events.jsonl");
        if bare.is_file() {
            files.push(bare);
        }
        return files;
    }

    for dir in [&projects_dir, data_dir] {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file()
                    && let Some(name) = path.file_name().and_then(|n| n.to_str())
                    && (name.ends_with(".events.jsonl") || name == ".events.jsonl")
                {
                    files.push(path);
                }
            }
        }
    }
    files.sort();
    files.dedup();
    files
}

/// Reads newly appended lines from tracked `.events.jsonl` files since their last byte offsets.
pub fn poll_event_files(
    data_dir: &Path,
    project: Option<&str>,
    offsets: &mut HashMap<PathBuf, u64>,
) -> Vec<Value> {
    let mut events = Vec::new();
    for path in discover_event_files(data_dir, project) {
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let len = meta.len();
        let prev = offsets.get(&path).copied().unwrap_or(0);
        // Handle log rotation / truncation cleanly.
        let start = if len < prev { 0 } else { prev };
        if len == start {
            offsets.entry(path).or_insert(len);
            continue;
        }
        let Ok(mut file) = File::open(&path) else {
            continue;
        };
        if file.seek(SeekFrom::Start(start)).is_err() {
            continue;
        }
        let mut chunk = String::new();
        if file.read_to_string(&mut chunk).is_err() {
            continue;
        }
        // Only consume up to the last complete newline so partial writes are never dropped.
        let Some(last_nl) = chunk.rfind('\n') else {
            continue;
        };
        let complete = &chunk[..=last_nl];
        offsets.insert(path, start + complete.len() as u64);
        for line in complete.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                events.push(val);
            }
        }
    }
    events
}

/// Tails `.events.jsonl` files in `data_dir` until `shutdown_rx` signals `true`, invoking
/// `on_line` for each formatted activity line.
pub async fn tail_events_jsonl<F>(
    data_dir: &Path,
    project: Option<&str>,
    json_mode: bool,
    from_start: bool,
    mut shutdown_rx: watch::Receiver<bool>,
    mut on_line: F,
) where
    F: FnMut(String),
{
    let mut offsets: HashMap<PathBuf, u64> = HashMap::new();
    if !from_start {
        for path in discover_event_files(data_dir, project) {
            if let Ok(meta) = fs::metadata(&path) {
                offsets.insert(path, meta.len());
            }
        }
    }

    let mut tick = tokio::time::interval(Duration::from_millis(200));
    loop {
        tokio::select! {
            _ = tick.tick() => {
                for event in poll_event_files(data_dir, project, &mut offsets) {
                    on_line(format_activity_line(&event, json_mode));
                }
            }
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
        }
    }
}

/// Checks unread notes from the live server (if reachable) or local store (`kino watch pending`).
pub async fn check_pending_notes(
    opts: &WatchOptions,
) -> Result<Option<(String, Vec<Value>)>, CliError> {
    if let Some(conn) = resolve_live_connection(Some(&opts.data_dir))?
        && probe_server_health(&conn).await
    {
        return fetch_pending_from_server(&conn, opts.project.as_deref()).await;
    }

    let agent_dir = opts.data_dir.join("agent");
    let current = CurrentProjectStore::new(&agent_dir);
    let project_id = match opts.project.clone().or_else(|| current.read()) {
        Some(id) => id,
        None => return Ok(None),
    };

    let state_store = AgentStateStore::new(&opts.data_dir);
    let state = state_store
        .read(&project_id)
        .await
        .map_err(|e| CliError::Usage(format!("Failed reading agent state: {e}")))?;

    let unread: Vec<Value> = state
        .notes
        .into_iter()
        .filter(|n| n.get("status").and_then(Value::as_str) == Some("new"))
        .collect();
    if unread.is_empty() {
        Ok(None)
    } else {
        Ok(Some((project_id, unread)))
    }
}

async fn fetch_pending_from_server(
    conn: &LiveConnection,
    project: Option<&str>,
) -> Result<Option<(String, Vec<Value>)>, CliError> {
    let client = reqwest::Client::new();
    let mut url = format!("{}/api/dashboard/snapshot", conn.base_url);
    if let Some(proj) = project {
        url.push_str("?project=");
        url.push_str(&percent_encode_component(proj));
    }
    let resp = apply_auth_headers(client.get(&url), conn)
        .send()
        .await
        .map_err(|e| CliError::Usage(format!("Failed querying dashboard snapshot: {e}")))?;
    if !resp.status().is_success() {
        return Err(CliError::Usage(format!(
            "kino snapshot answered {}",
            resp.status().as_u16()
        )));
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| CliError::Usage(format!("Invalid snapshot JSON: {e}")))?;
    let project_id = body
        .get("projectId")
        .and_then(Value::as_str)
        .or(project)
        .unwrap_or("project")
        .to_string();
    let unread: Vec<Value> = body
        .pointer("/agent/notes")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|n| n.get("status").and_then(Value::as_str) == Some("new"))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if unread.is_empty() {
        Ok(None)
    } else {
        Ok(Some((project_id, unread)))
    }
}

/// Runs `kino watch` until Ctrl-C, connecting to the live SSE stream if a server is running or
/// tailing `.events.jsonl` files in `opts.data_dir` otherwise.
pub async fn run_watch(opts: WatchOptions) -> Result<i32, CliError> {
    if opts.pending_only {
        if let Some((proj, notes)) = check_pending_notes(&opts).await? {
            eprintln!("{}", batch_line(&proj, &notes));
            return Ok(2);
        }
        return Ok(0);
    }

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = shutdown_tx.send(true);
    });

    if let Some(conn) = resolve_live_connection(Some(&opts.data_dir))?
        && probe_server_health(&conn).await
    {
        stream_from_sse(&conn, &opts, shutdown_rx).await?;
        return Ok(0);
    }

    tail_events_jsonl(
        &opts.data_dir,
        opts.project.as_deref(),
        opts.json,
        false,
        shutdown_rx,
        |line| println!("{line}"),
    )
    .await;
    Ok(0)
}

async fn stream_from_sse(
    conn: &LiveConnection,
    opts: &WatchOptions,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), CliError> {
    let client = reqwest::Client::new();
    let url = format!("{}/api/dashboard/stream", conn.base_url);
    let settle = Duration::from_secs_f64(opts.settle_secs.max(0.0));
    let mut batcher = NoteBatcher::new(settle, Duration::from_secs(30));

    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        let req = apply_auth_headers(client.get(&url).header("accept", "text/event-stream"), conn);
        let resp = tokio::select! {
            r = req.send() => r,
            _ = shutdown_rx.changed() => break,
        };

        let Ok(resp) = resp else {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
                _ = shutdown_rx.changed() => break,
            }
        };
        if !resp.status().is_success() {
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
                _ = shutdown_rx.changed() => break,
            }
        }

        let mut stream = resp.bytes_stream();
        let mut buffer = String::new();
        let mut flush_tick = tokio::time::interval(Duration::from_millis(250));

        loop {
            tokio::select! {
                chunk = stream.next() => {
                    match chunk {
                        Some(Ok(bytes)) => {
                            buffer.push_str(&String::from_utf8_lossy(&bytes));
                            for event in parse_sse_buffer(&mut buffer) {
                                if let Some(ref filter_proj) = opts.project
                                    && let Some(ev_proj) = event.get("projectId").and_then(Value::as_str)
                                    && ev_proj != filter_proj
                                {
                                    continue;
                                }
                                let is_user_note = event.get("type").and_then(Value::as_str) == Some("note")
                                    && event.pointer("/note/status").and_then(Value::as_str) == Some("new")
                                    && event.pointer("/note/from").and_then(Value::as_str).is_none_or(|f| f == "you");
                                if is_user_note && !opts.json {
                                    let proj = event.get("projectId").and_then(Value::as_str).unwrap_or("project");
                                    if let Some(note) = event.get("note").cloned() {
                                        batcher.add(proj, note, Instant::now());
                                    }
                                } else {
                                    println!("{}", format_activity_line(&event, opts.json));
                                }
                            }
                        }
                        Some(Err(_)) | None => break,
                    }
                }
                _ = flush_tick.tick() => {
                    for (proj, notes) in batcher.flush_ready(Instant::now()) {
                        println!("{}", batch_line(&proj, &notes));
                    }
                }
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        for (proj, notes) in batcher.flush_all() {
                            println!("{}", batch_line(&proj, &notes));
                        }
                        return Ok(());
                    }
                }
            }
        }
    }

    for (proj, notes) in batcher.flush_all() {
        println!("{}", batch_line(&proj, &notes));
    }
    Ok(())
}
