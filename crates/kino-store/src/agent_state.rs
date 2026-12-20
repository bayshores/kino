//! Agent project state (`agent/projects/<encoded-id>.json`), append-only auto-rotating event
//! logs (`<encoded-id>.events.jsonl`), `agent/current.json`, `agent/recent-decks.json`,
//! `house/<projectId>.json`, and `taste/choices.jsonl`.
//!
//! Ported 1:1 from `backend/agent/state.mjs`, `backend/agent/service.mjs`,
//! `backend/house-memory.mjs`, and `backend/agent/taste-log.mjs`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::atomic::{
    FILE_MODE, FileStamp, LruMap, append_private, ensure_private_dir, file_stamp,
    percent_decode_component, percent_encode_component, write_atomic_fast,
};
use crate::error::{StoreError, StoreResult};
use crate::lock::KeyedSerialQueue;
use crate::perf::global_perf_counters;

pub const TURN_GAP_MS: u64 = 2 * 60 * 1000;
pub const MAX_TURNS: usize = 200;
pub const MAX_NOTES: usize = 500;
pub const MAX_STOPS: usize = 100;
pub const MAX_BOARDS: usize = 20;
pub const MAX_EVENTS_KEPT_IN_MEMORY: usize = 500;
pub const MAX_EVENT_LINES: usize = 4_000;
pub const MAX_CACHE_PROJECTS: usize = 64;
pub const MAX_EVENT_PROJECTS: usize = 64;
pub const MAX_BOOKKEEPING_PROJECTS: usize = 256;
pub const RECENT_DECKS_KEPT: usize = 16;

pub const HOUSE_MAX: usize = 40;
pub const HOUSE_FINGERPRINT_VERSION: u32 = 1;
pub const HOUSE_VISUAL_VEC_MAX_CHARS: usize = 4096;
pub const HOUSE_PACING_CURVE_MAX: usize = 16;
pub const TASTE_LOG_BYTES: u64 = 4 * 1024 * 1024;
pub const TASTE_LOG_KEEP: f64 = 0.75;
pub const TASTE_LOG_FILE: &str = "choices.jsonl";

/// Short-code counters and ID map (`backend/agent/refs.mjs emptyCodes`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCodes {
    pub next: BTreeMap<String, u64>,
    pub by_id: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gone: Option<BTreeMap<String, String>>,
}

impl Default for AgentCodes {
    fn default() -> Self {
        let mut next = BTreeMap::new();
        next.insert("s".to_string(), 1);
        next.insert("L".to_string(), 1);
        next.insert("A".to_string(), 1);
        Self {
            next,
            by_id: BTreeMap::new(),
            gone: None,
        }
    }
}

/// Agent plan checklist stored per project.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPlan {
    #[serde(default)]
    pub steps: Vec<Value>,
    pub updated_at: Option<String>,
    /// When the person approved this draft plan (either directly in the app or via a passing
    /// board stop). Cleared when an agent writes a new draft plan on a gated project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_at: Option<String>,
}

/// Agent turn record grouped by activity gap (`backend/agent/state.mjs currentTurn`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTurn {
    pub id: String,
    pub started_at: String,
    pub last_call_at: String,
    #[serde(default)]
    pub calls: u64,
    #[serde(default)]
    pub edits: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverted: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Persisted agent state for one project (`<dataRoot>/agent/projects/<encoded-id>.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentState {
    pub version: u32,
    #[serde(default)]
    pub codes: AgentCodes,
    #[serde(default)]
    pub plan: AgentPlan,
    pub brief: Option<Value>,
    pub deck: Option<Value>,
    pub default_length: Option<f64>,
    #[serde(default)]
    pub stops: Vec<Value>,
    #[serde(default = "default_one")]
    pub next_stop: u64,
    pub checked: Option<Value>,
    pub stop_asking: Option<Value>,
    #[serde(default)]
    pub boards: Vec<Value>,
    pub left_to_agent: Option<Value>,
    #[serde(default)]
    pub notes: Vec<Value>,
    #[serde(default)]
    pub stopped: Vec<Value>,
    #[serde(default = "default_one")]
    pub next_stopped: u64,
    #[serde(default)]
    pub turns: Vec<AgentTurn>,
    #[serde(default = "default_one")]
    pub next_turn: u64,
    pub step_log: Option<Value>,
    #[serde(default = "default_one")]
    pub next_note: u64,
    #[serde(default)]
    pub looks: BTreeMap<String, Value>,
    #[serde(default)]
    pub inbox: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_break: Option<bool>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn default_one() -> u64 {
    1
}

impl Default for AgentState {
    fn default() -> Self {
        Self {
            version: 1,
            codes: AgentCodes::default(),
            plan: AgentPlan::default(),
            brief: None,
            deck: None,
            default_length: None,
            stops: Vec::new(),
            next_stop: 1,
            checked: None,
            stop_asking: None,
            boards: Vec::new(),
            left_to_agent: None,
            notes: Vec::new(),
            stopped: Vec::new(),
            next_stopped: 1,
            turns: Vec::new(),
            next_turn: 1,
            step_log: None,
            next_note: 1,
            looks: BTreeMap::new(),
            inbox: Vec::new(),
            turn_break: None,
            extra: BTreeMap::new(),
        }
    }
}

/// Summary row persisted in `<dataRoot>/agent/recent-decks.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentDeckEntry {
    pub project_id: String,
    pub cards: Vec<String>,
    pub used: Vec<Value>,
    pub dealt_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub story: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RecentDecksFile {
    version: u32,
    decks: Vec<RecentDeckEntry>,
}

fn deck_summary(project_id: &str, deck: Option<&Value>) -> Option<RecentDeckEntry> {
    let obj = deck?.as_object()?;
    let dealt_at = obj.get("dealtAt")?.as_str()?.to_string();
    let mut cards = Vec::new();
    if let Some(arr) = obj.get("cards").and_then(Value::as_array) {
        for c in arr {
            if let Some(tag) = c.get("tag").and_then(Value::as_str) {
                cards.push(tag.to_string());
            }
        }
    }
    if let Some(sp_name) = obj
        .get("setPiece")
        .and_then(|v| v.get("name"))
        .and_then(Value::as_str)
    {
        cards.push(sp_name.to_string());
    }
    let used = obj
        .get("used")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Some(RecentDeckEntry {
        project_id: project_id.to_string(),
        cards,
        used,
        dealt_at,
        media: obj.get("media").cloned(),
        story: obj.get("story").cloned(),
    })
}

/// True when the agent's current turn has ended (quiet gap, turn break, or reverted).
pub fn turn_over(state: &AgentState, now_ms: i64) -> bool {
    let Some(last) = state.turns.last() else {
        return true;
    };
    let last_ms = chrono::DateTime::parse_from_rfc3339(&last.last_call_at)
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0);
    (now_ms - last_ms) > (TURN_GAP_MS as i64)
        || state.turn_break == Some(true)
        || last.reverted == Some(true)
}

/// Return the open turn or create a new one (`backend/agent/state.mjs currentTurn`).
pub fn current_turn(state: &mut AgentState, now_ms: i64) -> &mut AgentTurn {
    let iso = chrono::DateTime::from_timestamp_millis(now_ms)
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    if turn_over(state, now_ms) {
        let id = format!("T{}", state.next_turn);
        state.next_turn += 1;
        state.turn_break = None;
        state.turns.push(AgentTurn {
            id,
            started_at: iso.clone(),
            last_call_at: iso,
            calls: 0,
            edits: Vec::new(),
            reverted: None,
            extra: BTreeMap::new(),
        });
    } else if let Some(last) = state.turns.last_mut() {
        last.last_call_at = iso;
    }
    state.turns.last_mut().expect("turn exists")
}

/// A cached agent state, its JSON text and the stamp of the file it came from. Other kino
/// processes (each `kino mcp` and the app) write the same file, so a hit counts only while the
/// file's stamp is unchanged.
type CachedState = (AgentState, String, Option<FileStamp>);

struct AgentStateInner {
    cache: LruMap<String, CachedState>,
    recent_events: LruMap<String, Vec<Value>>,
    event_line_counts: LruMap<String, usize>,
    removals: LruMap<String, u64>,
    recent_decks_cache: Option<(FileStamp, Vec<RecentDeckEntry>)>,
}

/// Per-project agent state and event log store (`<dataRoot>/agent/projects/`).
#[derive(Clone)]
pub struct AgentStateStore {
    agent_root: PathBuf,
    projects_dir: PathBuf,
    recent_decks_file: PathBuf,
    max_event_lines: usize,
    half_event_lines: usize,
    inner: Arc<StdMutex<AgentStateInner>>,
    state_queues: Arc<KeyedSerialQueue>,
    event_queues: Arc<KeyedSerialQueue>,
    decks_queue: Arc<KeyedSerialQueue>,
}

impl AgentStateStore {
    pub fn new(data_root: impl AsRef<Path>) -> Self {
        Self::with_max_event_lines(data_root, MAX_EVENT_LINES)
    }

    pub fn with_max_event_lines(data_root: impl AsRef<Path>, max_event_lines: usize) -> Self {
        let agent_root = data_root.as_ref().join("agent");
        let projects_dir = agent_root.join("projects");
        let recent_decks_file = agent_root.join("recent-decks.json");
        let max_lines = max_event_lines.max(2);
        let half_lines = (max_lines / 2).max(1);
        Self {
            agent_root,
            projects_dir,
            recent_decks_file,
            max_event_lines: max_lines,
            half_event_lines: half_lines,
            inner: Arc::new(StdMutex::new(AgentStateInner {
                cache: LruMap::new(MAX_CACHE_PROJECTS),
                recent_events: LruMap::new(MAX_EVENT_PROJECTS),
                event_line_counts: LruMap::new(MAX_BOOKKEEPING_PROJECTS),
                removals: LruMap::new(MAX_BOOKKEEPING_PROJECTS),
                recent_decks_cache: None,
            })),
            state_queues: Arc::new(KeyedSerialQueue::new()),
            event_queues: Arc::new(KeyedSerialQueue::new()),
            decks_queue: Arc::new(KeyedSerialQueue::new()),
        }
    }

    pub fn projects_dir(&self) -> &Path {
        &self.projects_dir
    }

    pub fn state_file_path(&self, project_id: &str) -> PathBuf {
        self.projects_dir
            .join(format!("{}.json", percent_encode_component(project_id)))
    }

    pub fn events_file_path(&self, project_id: &str) -> PathBuf {
        self.projects_dir.join(format!(
            "{}.events.jsonl",
            percent_encode_component(project_id)
        ))
    }

    /// The cached state when the file still has the stamp it was read or written with.
    fn cached_if_fresh(
        inner: &mut AgentStateInner,
        project_id: &str,
        stamp: Option<FileStamp>,
    ) -> Option<(AgentState, String)> {
        let (state, text, cached) = inner.cache.get(&project_id.to_string())?;
        (*cached == stamp).then(|| (state.clone(), text.clone()))
    }

    fn load_state_sync(&self, project_id: &str) -> StoreResult<(AgentState, String)> {
        let path = self.state_file_path(project_id);
        // Stamp first: a write by another process after this point changes the stamp, so the
        // next call reads the file again.
        let stamp = file_stamp(&path)?;
        let removal_gen = {
            let mut inner = self.inner.lock().expect("agent state lock poisoned");
            if let Some(hit) = Self::cached_if_fresh(&mut inner, project_id, stamp) {
                return Ok(hit);
            }
            inner
                .removals
                .peek(&project_id.to_string())
                .copied()
                .unwrap_or(0)
        };

        let state = match fs::read_to_string(&path) {
            Ok(text) => {
                // Merge stored JSON over default emptyAgentState() so new fields get defaults.
                let mut merged = serde_json::to_value(AgentState::default())?;
                let stored: Value = serde_json::from_str(&text).map_err(|err| {
                    StoreError::store_io(format!(
                        "Could not read the agent state of project {project_id}: {err}"
                    ))
                })?;
                if let (Some(base), Some(patch)) = (merged.as_object_mut(), stored.as_object()) {
                    for (k, v) in patch {
                        base.insert(k.clone(), v.clone());
                    }
                }
                serde_json::from_value::<AgentState>(merged).map_err(|err| {
                    StoreError::store_io(format!(
                        "Could not read the agent state of project {project_id}: {err}"
                    ))
                })?
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => AgentState::default(),
            Err(err) => {
                return Err(StoreError::store_io(format!(
                    "Could not read the agent state of project {project_id}: {err}"
                )));
            }
        };
        let serialized = serde_json::to_string(&state)?;

        let mut inner = self.inner.lock().expect("agent state lock poisoned");
        if let Some(hit) = Self::cached_if_fresh(&mut inner, project_id, stamp) {
            return Ok(hit);
        }
        let current_gen = inner
            .removals
            .peek(&project_id.to_string())
            .copied()
            .unwrap_or(0);
        if current_gen == removal_gen {
            inner.cache.insert(
                project_id.to_string(),
                (state.clone(), serialized.clone(), stamp),
            );
        }
        Ok((state, serialized))
    }

    /// Holds `<encoded-id>.lock` for one read-change-write, so two kino processes never save
    /// from the same old copy (the later one would undo the earlier one's change).
    fn lock_state_file(&self, project_id: &str) -> StoreResult<fs::File> {
        ensure_private_dir(&self.projects_dir)?;
        let path = self
            .projects_dir
            .join(format!("{}.lock", percent_encode_component(project_id)));
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)?;
        file.lock()?;
        Ok(file)
    }

    /// Read a project's agent state (from 64-entry LRU cache or disk). Never writes to disk.
    pub async fn read(&self, project_id: &str) -> StoreResult<AgentState> {
        let (state, _) = self.load_state_sync(project_id)?;
        Ok(state)
    }

    /// Run `change(&mut state)` serialized per project. Skips disk write if serialized JSON
    /// did not change (dirty-check keeping `stateWrites` within perf budget).
    pub async fn update<F, T>(&self, project_id: &str, change: F) -> StoreResult<T>
    where
        F: FnOnce(&mut AgentState) -> T,
    {
        let pid = project_id.to_string();
        self.state_queues
            .run(&pid, || async {
                // Unlocked when `_held` drops, after the write and the cache update.
                let _held = self.lock_state_file(&pid)?;
                let (state, prev_text) = self.load_state_sync(&pid)?;
                let mut draft = state.clone();
                let result = change(&mut draft);

                // Enforce bounded history arrays matching state.mjs.
                if draft.turns.len() > MAX_TURNS {
                    let drop_n = draft.turns.len() - MAX_TURNS;
                    draft.turns.drain(0..drop_n);
                }
                if draft.notes.len() > MAX_NOTES {
                    let drop_n = draft.notes.len() - MAX_NOTES;
                    draft.notes.drain(0..drop_n);
                }
                if draft.stopped.len() > MAX_STOPS {
                    let drop_n = draft.stopped.len() - MAX_STOPS;
                    draft.stopped.drain(0..drop_n);
                }
                if draft.stops.len() > MAX_STOPS {
                    let drop_n = draft.stops.len() - MAX_STOPS;
                    draft.stops.drain(0..drop_n);
                }
                if draft.boards.len() > MAX_BOARDS {
                    let drop_n = draft.boards.len() - MAX_BOARDS;
                    draft.boards.drain(0..drop_n);
                }

                let next_text = serde_json::to_string(&draft)?;
                let target = self.state_file_path(&pid);
                if next_text != prev_text {
                    global_perf_counters().inc_state_writes();
                    write_atomic_fast(&target, next_text.as_bytes(), FILE_MODE)?;

                    if draft.deck != state.deck {
                        self.update_recent_decks_index(&pid, draft.deck.as_ref())
                            .await?;
                    }
                }

                let stamp = file_stamp(&target)?;
                {
                    let mut inner = self.inner.lock().expect("agent state lock poisoned");
                    inner.cache.insert(pid.clone(), (draft, next_text, stamp));
                }

                Ok(result)
            })
            .await
    }

    fn write_recent_decks_sync(
        &self,
        mut decks: Vec<RecentDeckEntry>,
    ) -> StoreResult<Vec<RecentDeckEntry>> {
        decks.sort_by(|a, b| b.dealt_at.cmp(&a.dealt_at));
        decks.truncate(RECENT_DECKS_KEPT);
        ensure_private_dir(&self.agent_root)?;
        let file = RecentDecksFile {
            version: 1,
            decks: decks.clone(),
        };
        let bytes = serde_json::to_vec(&file)?;
        let stamp = write_atomic_fast(&self.recent_decks_file, &bytes, FILE_MODE)?;
        let mut inner = self.inner.lock().expect("agent state lock poisoned");
        inner.recent_decks_cache = Some((stamp, decks.clone()));
        Ok(decks)
    }

    fn seed_recent_decks_sync(&self) -> StoreResult<Vec<RecentDeckEntry>> {
        let entries = match fs::read_dir(&self.projects_dir) {
            Ok(rd) => rd,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        let mut decks = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            let Some(encoded) = name_str.strip_suffix(".json") else {
                continue;
            };
            let Some(pid) = percent_decode_component(encoded) else {
                continue;
            };
            let cached_deck = {
                let inner = self.inner.lock().expect("agent state lock poisoned");
                inner.cache.peek(&pid).and_then(|(s, _, _)| s.deck.clone())
            };
            let deck = match cached_deck {
                Some(d) => Some(d),
                None => fs::read_to_string(entry.path())
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                    .and_then(|v| v.get("deck").cloned()),
            };
            if let Some(summary) = deck_summary(&pid, deck.as_ref()) {
                decks.push(summary);
            }
        }
        self.write_recent_decks_sync(decks)
    }

    fn read_recent_decks_sync(&self) -> StoreResult<Vec<RecentDeckEntry>> {
        let stamp = match file_stamp(&self.recent_decks_file)? {
            Some(s) => s,
            None => return self.seed_recent_decks_sync(),
        };
        {
            let inner = self.inner.lock().expect("agent state lock poisoned");
            if let Some((cached_stamp, ref decks)) = inner.recent_decks_cache
                && cached_stamp == stamp
            {
                return Ok(decks.clone());
            }
        }
        if let Ok(text) = fs::read_to_string(&self.recent_decks_file)
            && let Ok(parsed) = serde_json::from_str::<RecentDecksFile>(&text)
            && parsed.version == 1
        {
            let mut decks = parsed.decks;
            decks.truncate(RECENT_DECKS_KEPT);
            let mut inner = self.inner.lock().expect("agent state lock poisoned");
            inner.recent_decks_cache = Some((stamp, decks.clone()));
            return Ok(decks);
        }
        self.seed_recent_decks_sync()
    }

    async fn update_recent_decks_index(
        &self,
        project_id: &str,
        deck: Option<&Value>,
    ) -> StoreResult<()> {
        let entry = deck_summary(project_id, deck);
        let pid = project_id.to_string();
        self.decks_queue
            .run("recent-decks", || async move {
                let mut current = self.read_recent_decks_sync()?;
                current.retain(|item| item.project_id != pid);
                if let Some(e) = entry {
                    current.push(e);
                }
                self.write_recent_decks_sync(current)?;
                Ok(())
            })
            .await
    }

    /// Return recent decks dealt to other projects, newest first (backed by `recent-decks.json`).
    pub async fn recent_decks(
        &self,
        except_project_id: &str,
        count: usize,
    ) -> StoreResult<Vec<RecentDeckEntry>> {
        let except = except_project_id.to_string();
        self.decks_queue
            .run("recent-decks", || async move {
                let decks = self.read_recent_decks_sync()?;
                Ok(decks
                    .into_iter()
                    .filter(|d| d.project_id != except)
                    .take(count)
                    .collect())
            })
            .await
    }

    fn load_events_sync(&self, project_id: &str) -> StoreResult<Vec<Value>> {
        let removal_gen = {
            let mut inner = self.inner.lock().expect("agent state lock poisoned");
            if let Some(hit) = inner.recent_events.get(&project_id.to_string()) {
                return Ok(hit.clone());
            }
            inner
                .removals
                .peek(&project_id.to_string())
                .copied()
                .unwrap_or(0)
        };

        let file = self.events_file_path(project_id);
        let (list, line_count) = match fs::read_to_string(&file) {
            Ok(text) => {
                let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
                let final_count = if lines.len() > self.max_event_lines {
                    let kept = &lines[lines.len() - self.half_event_lines..];
                    let mut out = kept.join("\n");
                    out.push('\n');
                    write_atomic_fast(&file, out.as_bytes(), FILE_MODE)?;
                    kept.len()
                } else {
                    lines.len()
                };
                let slice_start = lines.len().saturating_sub(MAX_EVENTS_KEPT_IN_MEMORY);
                let mut parsed = Vec::with_capacity(lines.len() - slice_start);
                for line in &lines[slice_start..] {
                    if let Ok(v) = serde_json::from_str::<Value>(line) {
                        parsed.push(v);
                    }
                }
                (parsed, final_count)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (Vec::new(), 0),
            Err(err) => return Err(err.into()),
        };

        let mut inner = self.inner.lock().expect("agent state lock poisoned");
        let current_gen = inner
            .removals
            .peek(&project_id.to_string())
            .copied()
            .unwrap_or(0);
        if current_gen == removal_gen {
            inner
                .recent_events
                .insert(project_id.to_string(), list.clone());
            inner
                .event_line_counts
                .insert(project_id.to_string(), line_count);
        }
        Ok(list)
    }

    fn rotate_events_if_needed_sync(&self, project_id: &str, file: &Path) -> StoreResult<()> {
        let count = {
            let inner = self.inner.lock().expect("agent state lock poisoned");
            inner
                .event_line_counts
                .peek(&project_id.to_string())
                .copied()
                .unwrap_or(0)
        };
        if count <= self.max_event_lines {
            return Ok(());
        }
        let text = match fs::read_to_string(file) {
            Ok(t) => t,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let mut inner = self.inner.lock().expect("agent state lock poisoned");
                inner.event_line_counts.insert(project_id.to_string(), 0);
                return Ok(());
            }
            Err(err) => return Err(err.into()),
        };
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let kept_len = if lines.len() > self.max_event_lines {
            let kept = &lines[lines.len() - self.half_event_lines..];
            let mut out = kept.join("\n");
            out.push('\n');
            write_atomic_fast(file, out.as_bytes(), FILE_MODE)?;
            kept.len()
        } else {
            lines.len()
        };
        let mut inner = self.inner.lock().expect("agent state lock poisoned");
        inner
            .event_line_counts
            .insert(project_id.to_string(), kept_len);
        Ok(())
    }

    /// Append one event line to `<encoded-id>.events.jsonl`, rotating automatically past
    /// `max_event_lines` (default 4,000 -> newest 2,000) and keeping the last 500 in memory.
    pub async fn record_event(&self, project_id: &str, mut event: Value) -> StoreResult<Value> {
        let pid = project_id.to_string();
        self.event_queues
            .run(&pid, || async {
                let _ = self.load_events_sync(&pid)?;
                let mut entry = serde_json::Map::new();
                entry.insert(
                    "at".to_string(),
                    Value::String(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
                );
                entry.insert("projectId".to_string(), Value::String(pid.clone()));
                if let Some(obj) = event.as_object_mut() {
                    for (k, v) in obj.iter() {
                        entry.insert(k.clone(), v.clone());
                    }
                }
                let entry_val = Value::Object(entry);
                let mut line = serde_json::to_string(&entry_val)?;
                line.push('\n');

                ensure_private_dir(&self.projects_dir)?;
                let file = self.events_file_path(&pid);
                append_private(&file, line.as_bytes())?;

                {
                    let mut inner = self.inner.lock().expect("agent state lock poisoned");
                    let next_count = inner.event_line_counts.peek(&pid).copied().unwrap_or(0) + 1;
                    inner.event_line_counts.insert(pid.clone(), next_count);
                }

                self.rotate_events_if_needed_sync(&pid, &file)?;

                {
                    let mut inner = self.inner.lock().expect("agent state lock poisoned");
                    let mut list = inner.recent_events.get(&pid).cloned().unwrap_or_default();
                    list.push(entry_val.clone());
                    if list.len() > MAX_EVENTS_KEPT_IN_MEMORY {
                        let drop_n = list.len() - MAX_EVENTS_KEPT_IN_MEMORY;
                        list.drain(0..drop_n);
                    }
                    inner.recent_events.insert(pid.clone(), list);
                }

                Ok(entry_val)
            })
            .await
    }

    /// Return the newest `limit` events for `project_id` (capped at `MAX_EVENTS_KEPT_IN_MEMORY`).
    pub async fn events(&self, project_id: &str, limit: usize) -> StoreResult<Vec<Value>> {
        let list = self.load_events_sync(project_id)?;
        let start = list.len().saturating_sub(limit);
        Ok(list[start..].to_vec())
    }

    /// Permanently delete a project's agent state, event log, caches, and recent-decks entry.
    pub async fn remove(&self, project_id: &str) -> StoreResult<()> {
        let pid = project_id.to_string();
        self.state_queues
            .run(&pid, || async {
                self.event_queues
                    .run(&pid, || async {
                        let _ = fs::remove_file(self.state_file_path(&pid));
                        let _ = fs::remove_file(self.events_file_path(&pid));
                        let _ = fs::remove_file(
                            self.projects_dir
                                .join(format!("{}.lock", percent_encode_component(&pid))),
                        );
                        {
                            let mut inner = self.inner.lock().expect("agent state lock poisoned");
                            let next_gen = inner.removals.peek(&pid).copied().unwrap_or(0) + 1;
                            inner.removals.insert(pid.clone(), next_gen);
                            inner.cache.remove(&pid);
                            inner.recent_events.remove(&pid);
                            inner.event_line_counts.remove(&pid);
                        }
                    })
                    .await;
                let _ = self.update_recent_decks_index(&pid, None).await;
                Ok(())
            })
            .await
    }
}

// ---- agent/current.json --------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CurrentProjectFile {
    project: Option<String>,
}

/// Manages `<dataRoot>/agent/current.json`.
#[derive(Debug, Clone)]
pub struct CurrentProjectStore {
    file: PathBuf,
    cached: Arc<StdMutex<Option<Option<String>>>>,
}

impl CurrentProjectStore {
    pub fn new(agent_directory: impl AsRef<Path>) -> Self {
        Self {
            file: agent_directory.as_ref().join("current.json"),
            cached: Arc::new(StdMutex::new(None)),
        }
    }

    pub fn read(&self) -> Option<String> {
        let mut guard = self.cached.lock().expect("current project lock poisoned");
        if let Some(ref val) = *guard {
            return val.clone();
        }
        let loaded = fs::read_to_string(&self.file)
            .ok()
            .and_then(|t| serde_json::from_str::<CurrentProjectFile>(&t).ok())
            .and_then(|f| f.project);
        *guard = Some(loaded.clone());
        loaded
    }

    pub fn set(&self, project_id: Option<String>) -> StoreResult<()> {
        let payload = serde_json::to_vec(&CurrentProjectFile {
            project: project_id.clone(),
        })?;
        write_atomic_fast(&self.file, &payload, FILE_MODE)?;
        *self.cached.lock().expect("current project lock poisoned") = Some(project_id);
        Ok(())
    }

    pub fn clear_cache(&self) {
        *self.cached.lock().expect("current project lock poisoned") = None;
    }

    pub fn clear_if(&self, project_id: &str) -> StoreResult<()> {
        if self.read().as_deref() == Some(project_id) {
            self.set(None)?;
        }
        Ok(())
    }
}

// ---- house/<projectId>.json ----------------------------------------------------------------

/// Normalize a project's name into its family key (`backend/house-memory.mjs familyOf`).
/// Strips `[copy]` and trailing version numbers like ` 2`, ` v3`, `-v4`, `_v2a`.
pub fn family_of(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let without_copy = lower.replace("[copy]", "");
    let plain = without_copy
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let bytes = plain.as_bytes();
    // Strip trailing `[\s_-]+v?\d+[a-z]?$`
    let mut end = bytes.len();
    if end > 0 && bytes[end - 1].is_ascii_lowercase() {
        // Optional single trailing letter only if preceded by digit
        if end >= 2 && bytes[end - 2].is_ascii_digit() {
            end -= 1;
        }
    }
    let digit_end = end;
    while end > 0 && bytes[end - 1].is_ascii_digit() {
        end -= 1;
    }
    if end < digit_end {
        if end > 0 && bytes[end - 1] == b'v' {
            end -= 1;
        }
        let sep_end = end;
        while end > 0 && matches!(bytes[end - 1], b' ' | b'\t' | b'_' | b'-') {
            end -= 1;
        }
        if end < sep_end && end > 0 {
            let trimmed = plain[..end].trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    plain
}

/// Audio mix and rhythm profile captured on a rendered project's house fingerprint.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HouseAudioProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bpm: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrated_lufs: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beat_lock_ratio: Option<f32>,
    #[serde(default)]
    pub has_voice: bool,
    #[serde(default)]
    pub has_music: bool,
    #[serde(default)]
    pub sfx_density: f32,
}

/// Compact 6-axis fingerprint stored at top-level camelCase keys inside `HouseMemoryRecord`
/// (via `#[serde(flatten)] extra`) for Active Recall novelty repulsion and visual sameness checks:
///
/// 1. SigLIP visual vector (`visual_vec_version`, `visual_vec`, capped at 4096 chars)
/// 2. Palette & polarity (`world_polarity`, `primary_bg_hex`)
/// 3. Typography & reveal grammar (`display_fonts`, `body_fonts`, `dominant_reveal`)
/// 4. Narrative / opening / ending device class (`narrative_form`, `opening_device`, `ending_device`)
/// 5. Pacing & motion (`phrase_pacing_curve`, `shot_length_cv`, `motion_density`)
/// 6. Compact 24-dim `DnaStyleVector` + `HouseAudioProfile`
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HouseFingerprint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_vec_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_vec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world_polarity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary_bg_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub display_fonts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub body_fonts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dominant_reveal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub narrative_form: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ending_device: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phrase_pacing_curve: Vec<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shot_length_cv: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion_density: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dna_style_vec: Option<kino_schema::dna::DnaStyleVector>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_profile: Option<HouseAudioProfile>,
}

fn parse_hex_rgb(hex: &str) -> Option<(f32, f32, f32)> {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&clean[0..2], 16).ok()? as f32 / 255.0;
    let g = u8::from_str_radix(&clean[2..4], 16).ok()? as f32 / 255.0;
    let b = u8::from_str_radix(&clean[4..6], 16).ok()? as f32 / 255.0;
    Some((r, g, b))
}

fn norm_opt_str(s: &Option<String>) -> Option<String> {
    s.as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|v| v.to_ascii_lowercase())
}

impl HouseFingerprint {
    /// Sanitize bounds (vector length, curve length, finite floats) before persisting.
    pub fn sanitized(&self) -> Self {
        let mut out = self.clone();
        out.fingerprint_version = Some(HOUSE_FINGERPRINT_VERSION);
        if out
            .visual_vec
            .as_deref()
            .is_some_and(|v| v.is_empty() || v.len() > HOUSE_VISUAL_VEC_MAX_CHARS)
        {
            out.visual_vec = None;
            out.visual_vec_version = None;
        } else if out.visual_vec.is_some() && out.visual_vec_version.is_none() {
            out.visual_vec_version = Some(1);
        }
        out.phrase_pacing_curve.retain(|v| v.is_finite());
        out.phrase_pacing_curve.truncate(HOUSE_PACING_CURVE_MAX);
        if out.shot_length_cv.is_some_and(|v| !v.is_finite()) {
            out.shot_length_cv = None;
        }
        if out.motion_density.is_some_and(|v| !v.is_finite()) {
            out.motion_density = None;
        }
        if let Some(ref mut audio) = out.audio_profile {
            if audio.bpm.is_some_and(|v| !v.is_finite() || v <= 0.0) {
                audio.bpm = None;
            }
            if audio.integrated_lufs.is_some_and(|v| !v.is_finite()) {
                audio.integrated_lufs = None;
            }
            if audio.beat_lock_ratio.is_some_and(|v| !v.is_finite()) {
                audio.beat_lock_ratio = None;
            }
            if !audio.sfx_density.is_finite() {
                audio.sfx_density = 0.0;
            }
        }
        out
    }

    /// Lowercased deduplicated union of display and body font families.
    pub fn all_fonts_lower(&self) -> Vec<String> {
        let mut out = Vec::new();
        for f in self.display_fonts.iter().chain(self.body_fonts.iter()) {
            let lower = f.trim().to_ascii_lowercase();
            if !lower.is_empty() && lower != "unknown" && !out.contains(&lower) {
                out.push(lower);
            }
        }
        out
    }

    /// Pure 6-axis non-ML scalar distance in `[0.0, 1.0]` between two fingerprints (`0.0` = identical,
    /// `1.0` = maximally contrasting across polarity/palette, typography, narrative/opening/ending
    /// devices, pacing curve, `DnaStyleVector`, and audio profile). Returns `None` if no axis overlaps.
    pub fn six_axis_distance(&self, other: &Self) -> Option<f32> {
        let mut weighted_sum = 0.0_f32;
        let mut total_weight = 0.0_f32;

        // Axis 2: Palette & polarity
        let pol_a = norm_opt_str(&self.world_polarity);
        let pol_b = norm_opt_str(&other.world_polarity);
        if let (Some(a), Some(b)) = (pol_a, pol_b) {
            let pol_d = if a == b { 0.0 } else { 1.0 };
            let hex_d = match (
                self.primary_bg_hex.as_deref().and_then(parse_hex_rgb),
                other.primary_bg_hex.as_deref().and_then(parse_hex_rgb),
            ) {
                (Some((r1, g1, b1)), Some((r2, g2, b2))) => {
                    let dr = r1 - r2;
                    let dg = g1 - g2;
                    let db = b1 - b2;
                    ((dr * dr + dg * dg + db * db) / 3.0).sqrt().clamp(0.0, 1.0)
                }
                _ => pol_d,
            };
            weighted_sum += 0.20 * (0.65 * pol_d + 0.35 * hex_d);
            total_weight += 0.20;
        }

        // Axis 3: Typography + dominant reveal grammar
        let fa = self.all_fonts_lower();
        let fb = other.all_fonts_lower();
        if !fa.is_empty() && !fb.is_empty() {
            let shared = fa.iter().filter(|f| fb.contains(f)).count() as f32;
            let union = (fa.len() + fb.len()) as f32 - shared;
            let font_d = if union > 0.0 {
                1.0 - (shared / union)
            } else {
                0.0
            };
            let rev_d = match (
                norm_opt_str(&self.dominant_reveal),
                norm_opt_str(&other.dominant_reveal),
            ) {
                (Some(ra), Some(rb)) => {
                    if ra == rb {
                        0.0
                    } else {
                        1.0
                    }
                }
                _ => font_d,
            };
            weighted_sum += 0.18 * (0.7 * font_d + 0.3 * rev_d);
            total_weight += 0.18;
        }

        // Axis 4: Narrative form + opening/ending devices
        let mut dev_sum = 0.0_f32;
        let mut dev_n = 0.0_f32;
        for (a, b) in [
            (
                norm_opt_str(&self.narrative_form),
                norm_opt_str(&other.narrative_form),
            ),
            (
                norm_opt_str(&self.opening_device),
                norm_opt_str(&other.opening_device),
            ),
            (
                norm_opt_str(&self.ending_device),
                norm_opt_str(&other.ending_device),
            ),
        ] {
            if let (Some(va), Some(vb)) = (a, b) {
                dev_sum += if va == vb { 0.0 } else { 1.0 };
                dev_n += 1.0;
            }
        }
        if dev_n > 0.0 {
            weighted_sum += 0.20 * (dev_sum / dev_n);
            total_weight += 0.20;
        }

        // Axis 5: Phrase pacing curve + shot-length CV + motion density
        let mut pace_sum = 0.0_f32;
        let mut pace_n = 0.0_f32;
        if !self.phrase_pacing_curve.is_empty() && !other.phrase_pacing_curve.is_empty() {
            let n = self
                .phrase_pacing_curve
                .len()
                .min(other.phrase_pacing_curve.len());
            let mut sq = 0.0_f32;
            for i in 0..n {
                let d = (self.phrase_pacing_curve[i] - other.phrase_pacing_curve[i]) / 12.0;
                sq += d * d;
            }
            pace_sum += (sq / n as f32).sqrt().clamp(0.0, 1.0);
            pace_n += 1.0;
        }
        if let (Some(a), Some(b)) = (self.shot_length_cv, other.shot_length_cv) {
            pace_sum += ((a - b).abs() / 0.8).clamp(0.0, 1.0);
            pace_n += 1.0;
        }
        if let (Some(a), Some(b)) = (self.motion_density, other.motion_density) {
            pace_sum += (a - b).abs().clamp(0.0, 1.0);
            pace_n += 1.0;
        }
        if pace_n > 0.0 {
            weighted_sum += 0.14 * (pace_sum / pace_n);
            total_weight += 0.14;
        }

        // Axis 6: DnaStyleVector + audio profile
        if let (Some(da), Some(db)) = (&self.dna_style_vec, &other.dna_style_vec) {
            let d = (da.distance(db) / 0.70).clamp(0.0, 1.0);
            weighted_sum += 0.22 * d;
            total_weight += 0.22;
        }
        if let (Some(aa), Some(ab)) = (&self.audio_profile, &other.audio_profile) {
            let mut a_sum = 0.0_f32;
            let mut a_n = 0.0_f32;
            if let (Some(ba), Some(bb)) = (aa.bpm, ab.bpm) {
                a_sum += ((ba - bb).abs() / 50.0).clamp(0.0, 1.0);
                a_n += 1.0;
            }
            a_sum += if aa.has_voice == ab.has_voice {
                0.0
            } else {
                1.0
            };
            a_n += 1.0;
            a_sum += ((aa.sfx_density - ab.sfx_density).abs() / 0.6).clamp(0.0, 1.0);
            a_n += 1.0;
            weighted_sum += 0.06 * (a_sum / a_n);
            total_weight += 0.06;
        }

        if total_weight <= 0.0 {
            None
        } else {
            let d = (weighted_sum / total_weight).clamp(0.0, 1.0);
            Some(if d < 1e-6 { 0.0 } else { d })
        }
    }
}

/// Persisted house memory record (`<dataRoot>/house/<encoded-projectId>.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HouseMemoryRecord {
    pub project_id: String,
    pub name: String,
    pub family: String,
    pub rev: u64,
    pub sig_version: u32,
    pub saved_at: String,
    pub moments: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub struct_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structure: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_version: Option<u32>,
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub type_sig: Option<Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl HouseMemoryRecord {
    /// Read the typed 6-axis fingerprint from this record's persisted top-level fields,
    /// falling back cleanly to legacy `type_sig` / `extra.fonts` on older records.
    pub fn fingerprint(&self) -> HouseFingerprint {
        let obj: serde_json::Map<String, Value> = self
            .extra
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut fp: HouseFingerprint =
            serde_json::from_value(Value::Object(obj)).unwrap_or_default();
        if fp.display_fonts.is_empty() {
            if let Some(fam) = self
                .type_sig
                .as_ref()
                .and_then(|t| t.get("family"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|f| !f.is_empty() && *f != "unknown")
            {
                fp.display_fonts.push(fam.to_string());
            } else if let Some(first) = self
                .extra
                .get("fonts")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|f| !f.is_empty() && *f != "unknown")
            {
                fp.display_fonts.push(first.to_string());
            }
        }
        if fp.body_fonts.is_empty()
            && let Some(arr) = self.extra.get("fonts").and_then(Value::as_array)
        {
            for item in arr.iter().skip(1).filter_map(Value::as_str) {
                let clean = item.trim();
                if !clean.is_empty()
                    && clean != "unknown"
                    && !fp
                        .display_fonts
                        .iter()
                        .any(|d| d.eq_ignore_ascii_case(clean))
                {
                    fp.body_fonts.push(clean.to_string());
                }
            }
        }
        fp
    }

    /// Persist a sanitized 6-axis fingerprint into `self.extra` at top-level camelCase keys
    /// (serialized flat alongside `projectId`, `moments`, etc.) while preserving legacy `fonts`.
    pub fn set_fingerprint(&mut self, fp: &HouseFingerprint) {
        let clean = fp.sanitized();
        if let Ok(Value::Object(map)) = serde_json::to_value(&clean) {
            for key in [
                "fingerprintVersion",
                "visualVecVersion",
                "visualVec",
                "worldPolarity",
                "primaryBgHex",
                "displayFonts",
                "bodyFonts",
                "dominantReveal",
                "narrativeForm",
                "openingDevice",
                "endingDevice",
                "phrasePacingCurve",
                "shotLengthCv",
                "motionDensity",
                "dnaStyleVec",
                "audioProfile",
            ] {
                if let Some(val) = map.get(key) {
                    self.extra.insert(key.to_string(), val.clone());
                } else {
                    self.extra.remove(key);
                }
            }
        }
        // Keep legacy `fonts` union populated so older readers stay in sync.
        let mut merged_fonts: Vec<String> = self
            .extra
            .get("fonts")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty() && s != "unknown")
                    .collect()
            })
            .unwrap_or_default();
        for f in clean.all_fonts_lower() {
            if !merged_fonts.contains(&f) {
                merged_fonts.push(f);
            }
        }
        if !merged_fonts.is_empty() {
            self.extra.insert(
                "fonts".to_string(),
                Value::Array(merged_fonts.into_iter().map(Value::String).collect()),
            );
        }
    }
}

pub const HOUSE_MAX_FILES: usize = 64;
pub const HOUSE_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// House memory store (`<dataRoot>/house/`) with bounded LRU mtime-keyed cache and disk retention.
#[derive(Debug, Clone)]
pub struct HouseMemory {
    directory: PathBuf,
    cache: Arc<StdMutex<LruMap<PathBuf, (FileStamp, HouseMemoryRecord)>>>,
}

impl HouseMemory {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            cache: Arc::new(StdMutex::new(LruMap::new(HOUSE_MAX_FILES))),
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn file_of(&self, project_id: &str) -> PathBuf {
        self.directory
            .join(format!("{}.json", percent_encode_component(project_id)))
    }

    fn prune_disk(&self, keep_path: &Path, max_files: usize, max_bytes: u64) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(&self.directory) else {
            return Vec::new();
        };
        let mut files: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(meta) = entry.metadata()
                && meta.is_file()
            {
                let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                files.push((path, meta.len(), mtime));
            }
        }
        files.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
        let mut total_bytes: u64 = files.iter().map(|(_, len, _)| *len).sum();
        let mut remaining = files.len();
        let mut removed = Vec::new();
        for (path, len, _) in files {
            if remaining <= max_files && total_bytes <= max_bytes {
                break;
            }
            if path == keep_path {
                continue;
            }
            if fs::remove_file(&path).is_ok() {
                total_bytes = total_bytes.saturating_sub(len);
                remaining = remaining.saturating_sub(1);
                removed.push(path);
            }
        }
        removed
    }

    /// Save a project's house memory record atomically (`0o600`), capping moments at `HOUSE_MAX`
    /// and pruning oldest house files beyond `HOUSE_MAX_FILES` / `HOUSE_MAX_BYTES`.
    pub fn record(&self, mut entry: HouseMemoryRecord) -> StoreResult<()> {
        if entry.moments.len() > HOUSE_MAX {
            entry.moments.truncate(HOUSE_MAX);
        }
        if entry.family.is_empty() {
            entry.family = family_of(&entry.name);
        }
        if entry.saved_at.is_empty() {
            entry.saved_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        }
        ensure_private_dir(&self.directory)?;
        let target = self.file_of(&entry.project_id);
        let bytes = serde_json::to_vec(&entry)?;
        let stamp = write_atomic_fast(&target, &bytes, FILE_MODE)?;
        let removed = self.prune_disk(&target, HOUSE_MAX_FILES, HOUSE_MAX_BYTES);
        let mut cache = self.cache.lock().expect("house cache poisoned");
        for path in removed {
            cache.remove(&path);
        }
        cache.insert(target, (stamp, entry));
        Ok(())
    }

    /// Return every other project's house memory excluding `project_id` and `family_of(name)`.
    pub fn others(&self, project_id: &str, name: Option<&str>) -> Vec<HouseMemoryRecord> {
        let excluded_family = name.map(family_of);
        let Ok(entries) = fs::read_dir(&self.directory) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(Some(stamp)) = file_stamp(&path) else {
                continue;
            };
            let record = {
                let cached = self
                    .cache
                    .lock()
                    .expect("house cache poisoned")
                    .get(&path)
                    .and_then(|(s, r)| if *s == stamp { Some(r.clone()) } else { None });
                match cached {
                    Some(r) => r,
                    None => {
                        let Ok(text) = fs::read_to_string(&path) else {
                            continue;
                        };
                        let Ok(parsed) = serde_json::from_str::<HouseMemoryRecord>(&text) else {
                            continue;
                        };
                        self.cache
                            .lock()
                            .expect("house cache poisoned")
                            .insert(path, (stamp, parsed.clone()));
                        parsed
                    }
                }
            };
            if record.project_id == project_id {
                continue;
            }
            if let Some(ref fam) = excluded_family
                && family_of(&record.name) == *fam
            {
                continue;
            }
            found.push(record);
        }
        found
    }
}

// ---- taste/choices.jsonl -------------------------------------------------------------------

/// Bounded append-only taste log (`<dataRoot>/taste/choices.jsonl`, default cap 4 MiB).
#[derive(Debug, Clone)]
pub struct TasteLog {
    directory: PathBuf,
    file: PathBuf,
    max_bytes: u64,
    queue: Arc<KeyedSerialQueue>,
}

impl TasteLog {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self::with_max_bytes(directory, TASTE_LOG_BYTES)
    }

    pub fn with_max_bytes(directory: impl Into<PathBuf>, max_bytes: u64) -> Self {
        let dir = directory.into();
        let file = dir.join(TASTE_LOG_FILE);
        Self {
            directory: dir,
            file,
            max_bytes,
            queue: Arc::new(KeyedSerialQueue::new()),
        }
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    /// Append one JSON choice line. Drops oldest lines down to 75% of `max_bytes` when needed.
    /// Returns `Ok(false)` when the single line alone exceeds `max_bytes`.
    pub async fn append(&self, line: &Value) -> StoreResult<bool> {
        let mut text = serde_json::to_string(line)?;
        text.push('\n');
        let bytes = text.len() as u64;
        if bytes > self.max_bytes {
            return Ok(false);
        }

        let key = self.file.to_string_lossy().into_owned();
        self.queue
            .run(&key, || async {
                ensure_private_dir(&self.directory)?;
                let current_size = fs::metadata(&self.file).map(|m| m.len()).unwrap_or(0);
                if current_size.saturating_add(bytes) > self.max_bytes {
                    self.trim_sync(bytes)?;
                }
                append_private(&self.file, text.as_bytes())?;
                Ok(true)
            })
            .await
    }

    fn trim_sync(&self, adding: u64) -> StoreResult<()> {
        let text = fs::read_to_string(&self.file).unwrap_or_default();
        let lines: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
        let mut size = text.len() as u64;
        let target_keep = ((self.max_bytes as f64) * TASTE_LOG_KEEP).floor() as u64;
        let room = target_keep.saturating_sub(adding);
        let mut drop_idx = 0;
        while drop_idx < lines.len() && size > room {
            size = size.saturating_sub(lines[drop_idx].len() as u64 + 1);
            drop_idx += 1;
        }
        let kept = &lines[drop_idx..];
        let mut next = String::new();
        if !kept.is_empty() {
            next = kept.join("\n");
            next.push('\n');
        }
        write_atomic_fast(&self.file, next.as_bytes(), FILE_MODE)?;
        Ok(())
    }
}

/// Explicit user rejections extracted from `taste/choices.jsonl`.
///
/// Contains only explicit rejections (never past winners), so recall avoids rejected choices
/// without locking future videos to one look.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TasteRejections {
    pub fonts: Vec<String>,
    pub moves: Vec<String>,
    pub tags: Vec<String>,
}

fn push_unique_lower(out: &mut Vec<String>, raw: &str) {
    let norm = raw.trim().to_ascii_lowercase();
    if !norm.is_empty() && !out.iter().any(|s| s == &norm) {
        out.push(norm);
    }
}

fn push_value_strings(out: &mut Vec<String>, value: &Value) {
    match value {
        Value::String(s) => push_unique_lower(out, s),
        Value::Array(items) => {
            for item in items {
                if let Some(s) = item.as_str() {
                    push_unique_lower(out, s);
                }
            }
        }
        _ => {}
    }
}

impl TasteLog {
    /// Read all choice entries currently in `choices.jsonl`.
    pub fn read_all(&self) -> StoreResult<Vec<Value>> {
        let text = match fs::read_to_string(&self.file) {
            Ok(t) => t,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        let mut entries = Vec::new();
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                entries.push(v);
            }
        }
        Ok(entries)
    }

    /// Extract explicit user rejections (`rejectedFonts`, `rejectedMoves`, `rejectedTags`,
    /// `rejected`, and `kind: "reject"|"rejected"|"rejection"|"style.rejected"` entries).
    /// Positive picks and winners are ignored.
    pub fn read_rejections(&self) -> StoreResult<TasteRejections> {
        let entries = self.read_all()?;
        let mut rej = TasteRejections::default();
        for entry in entries {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            if let Some(v) = obj.get("rejectedFonts") {
                push_value_strings(&mut rej.fonts, v);
            }
            if let Some(v) = obj.get("rejectedMoves") {
                push_value_strings(&mut rej.moves, v);
            }
            if let Some(v) = obj.get("rejectedTags") {
                push_value_strings(&mut rej.tags, v);
            }
            if let Some(rejected) = obj.get("rejected") {
                match rejected {
                    Value::Array(_) | Value::String(_) => {
                        push_value_strings(&mut rej.tags, rejected)
                    }
                    Value::Object(map) => {
                        if let Some(v) = map.get("fonts") {
                            push_value_strings(&mut rej.fonts, v);
                        }
                        if let Some(v) = map.get("moves") {
                            push_value_strings(&mut rej.moves, v);
                        }
                        if let Some(v) = map.get("tags") {
                            push_value_strings(&mut rej.tags, v);
                        }
                    }
                    _ => {}
                }
            }
            let kind = obj
                .get("kind")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .unwrap_or_default();
            let is_rejection_record = matches!(
                kind.as_str(),
                "reject" | "rejected" | "rejection" | "style.rejected"
            ) || obj.get("rejected").and_then(Value::as_bool)
                == Some(true);
            if is_rejection_record {
                for key in ["font", "fonts"] {
                    if let Some(v) = obj.get(key) {
                        push_value_strings(&mut rej.fonts, v);
                    }
                }
                for key in ["move", "moves"] {
                    if let Some(v) = obj.get(key) {
                        push_value_strings(&mut rej.moves, v);
                    }
                }
                for key in ["tag", "tags", "value", "name"] {
                    if let Some(v) = obj.get(key) {
                        push_value_strings(&mut rej.tags, v);
                    }
                }
            }
        }
        Ok(rej)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn house_memory_bounds_disk_files_and_cache_oldest_first() {
        let dir = std::env::temp_dir().join(format!("kino-house-cap-{}", uuid::Uuid::new_v4()));
        let house = HouseMemory::new(&dir);
        for i in 0..(HOUSE_MAX_FILES + 4) {
            house
                .record(HouseMemoryRecord {
                    project_id: format!("p-{i:03}"),
                    name: format!("Proj {i}"),
                    family: String::new(),
                    rev: 1,
                    sig_version: 2,
                    saved_at: String::new(),
                    moments: Vec::new(),
                    struct_version: None,
                    structure: None,
                    type_version: None,
                    type_sig: None,
                    extra: BTreeMap::new(),
                })
                .expect("record");
        }
        let disk_count = fs::read_dir(&dir)
            .expect("read house dir")
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("json"))
            .count();
        assert_eq!(disk_count, HOUSE_MAX_FILES);
        let evicted_count = 4;
        for i in 0..evicted_count {
            assert!(
                !house.file_of(&format!("p-{i:03}")).exists(),
                "oldest house file p-{i:03} should have been evicted"
            );
        }
        for i in evicted_count..(HOUSE_MAX_FILES + evicted_count) {
            assert!(
                house.file_of(&format!("p-{i:03}")).exists(),
                "recent house file p-{i:03} should have been retained"
            );
        }
        let cache_len = house.cache.lock().expect("lock").len();
        assert!(cache_len <= HOUSE_MAX_FILES, "cache_len={cache_len}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn taste_log_read_rejections_extracts_only_explicit_rejections() {
        let dir = std::env::temp_dir().join(format!("kino-taste-rej-{}", uuid::Uuid::new_v4()));
        let log = TasteLog::new(&dir);
        log.append(&serde_json::json!({
            "kind": "try_pick",
            "pick": "A",
            "pickedName": "Editorial Paper",
            "fonts": ["Bodoni Moda"],
            "tags": ["paper"]
        }))
        .await
        .expect("append pick");
        log.append(&serde_json::json!({
            "kind": "judge",
            "winner": "B",
            "tags": ["cobalt"]
        }))
        .await
        .expect("append judge");
        log.append(&serde_json::json!({
            "kind": "style.rejected",
            "font": "Anybody",
            "move": "Whip",
            "rejectedTags": ["neon", "Neon"],
            "rejected": ["Poster"]
        }))
        .await
        .expect("append rejection");
        let rej = log.read_rejections().expect("read_rejections");
        assert_eq!(rej.fonts, vec!["anybody"]);
        assert_eq!(rej.moves, vec!["whip"]);
        assert_eq!(rej.tags, vec!["neon", "poster"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn six_axis_house_fingerprint_roundtrips_and_computes_distance() {
        let dir = std::env::temp_dir().join(format!("kino-house-6axis-{}", uuid::Uuid::new_v4()));
        let house = HouseMemory::new(&dir);

        let style_light = kino_schema::dna::DnaStyleVector {
            cuts_per_10s: 10.0,
            grade_l: 0.86,
            bpm: 132.0,
            ..Default::default()
        };

        let fp_light = HouseFingerprint {
            fingerprint_version: Some(HOUSE_FINGERPRINT_VERSION),
            visual_vec_version: Some(1),
            visual_vec: Some("AAAA".to_string()),
            world_polarity: Some("light".to_string()),
            primary_bg_hex: Some("#F6F2EA".to_string()),
            display_fonts: vec!["Sporting Grotesque".to_string()],
            body_fonts: vec!["Absans".to_string()],
            dominant_reveal: Some("letters".to_string()),
            narrative_form: Some("swiss-kinetic-print".to_string()),
            opening_device: Some("cold-open-footage".to_string()),
            ending_device: Some("statement-card".to_string()),
            phrase_pacing_curve: vec![4.0, 8.0, 12.0, 6.0],
            shot_length_cv: Some(0.58),
            motion_density: Some(0.72),
            dna_style_vec: Some(style_light),
            audio_profile: Some(HouseAudioProfile {
                bpm: Some(132.0),
                integrated_lufs: Some(-12.5),
                beat_lock_ratio: Some(0.84),
                has_voice: false,
                has_music: true,
                sfx_density: 0.45,
            }),
        };

        let mut rec = HouseMemoryRecord {
            project_id: "p-light".to_string(),
            name: "Light Editorial".to_string(),
            family: String::new(),
            rev: 2,
            sig_version: 2,
            saved_at: "2026-12-19T12:00:00Z".to_string(),
            moments: Vec::new(),
            struct_version: None,
            structure: None,
            type_version: None,
            type_sig: None,
            extra: BTreeMap::new(),
        };
        rec.set_fingerprint(&fp_light);
        house.record(rec).expect("record 6-axis house entry");

        // Verify persisted top-level camelCase keys and exact round-trip via HouseMemory::others.
        let raw: Value =
            serde_json::from_str(&fs::read_to_string(house.file_of("p-light")).expect("read json"))
                .expect("parse json");
        assert_eq!(raw["worldPolarity"], serde_json::json!("light"));
        assert_eq!(raw["primaryBgHex"], serde_json::json!("#F6F2EA"));
        assert_eq!(
            raw["narrativeForm"],
            serde_json::json!("swiss-kinetic-print")
        );
        assert_eq!(raw["openingDevice"], serde_json::json!("cold-open-footage"));
        assert_eq!(raw["endingDevice"], serde_json::json!("statement-card"));
        assert_eq!(raw["dominantReveal"], serde_json::json!("letters"));
        assert!(raw["dnaStyleVec"].is_object());
        assert!(raw["audioProfile"].is_object());

        let others = house.others("p-other", None);
        assert_eq!(others.len(), 1);
        let loaded_fp = others[0].fingerprint();
        assert_eq!(loaded_fp, fp_light);

        // Legacy record with zero 6-axis keys deserializes cleanly and falls back to type_sig.
        let legacy: HouseMemoryRecord = serde_json::from_value(serde_json::json!({
            "projectId": "p-legacy",
            "name": "Legacy",
            "family": "legacy",
            "rev": 1,
            "sigVersion": 2,
            "savedAt": "2026-01-01T00:00:00Z",
            "moments": [],
            "type": { "family": "Syne" }
        }))
        .expect("legacy deserialize");
        let legacy_fp = legacy.fingerprint();
        assert_eq!(legacy_fp.display_fonts, vec!["Syne"]);
        assert!(legacy_fp.world_polarity.is_none());

        // Oversized visual_vec is stripped cleanly by set_fingerprint.
        let mut bad = fp_light.clone();
        bad.visual_vec = Some("x".repeat(HOUSE_VISUAL_VEC_MAX_CHARS + 10));
        let mut rec_bad = others[0].clone();
        rec_bad.set_fingerprint(&bad);
        assert!(rec_bad.fingerprint().visual_vec.is_none());

        // Distance: identical -> 0.0; contrasting dark/slow -> high distance (> 0.6).
        assert_eq!(loaded_fp.six_axis_distance(&loaded_fp), Some(0.0));
        let style_dark = kino_schema::dna::DnaStyleVector {
            cuts_per_10s: 3.0,
            grade_l: 0.14,
            bpm: 84.0,
            ..Default::default()
        };
        let fp_dark = HouseFingerprint {
            world_polarity: Some("dark".to_string()),
            primary_bg_hex: Some("#0A0A0C".to_string()),
            display_fonts: vec!["Ortica".to_string()],
            body_fonts: vec!["Commit Mono".to_string()],
            dominant_reveal: Some("clip".to_string()),
            narrative_form: Some("cold-open-doc".to_string()),
            opening_device: Some("voice-lead".to_string()),
            ending_device: Some("footage-hold".to_string()),
            phrase_pacing_curve: vec![2.0, 2.0, 3.0, 1.0],
            shot_length_cv: Some(0.18),
            motion_density: Some(0.20),
            dna_style_vec: Some(style_dark),
            audio_profile: Some(HouseAudioProfile {
                bpm: Some(84.0),
                integrated_lufs: Some(-16.0),
                beat_lock_ratio: Some(0.3),
                has_voice: true,
                has_music: true,
                sfx_density: 0.05,
            }),
            ..HouseFingerprint::default()
        };
        let dist = loaded_fp
            .six_axis_distance(&fp_dark)
            .expect("six_axis_distance");
        assert!(
            dist > 0.65,
            "expected contrasting distance > 0.65, got {dist}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
