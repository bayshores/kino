//! Multi-agent crew registry, soft & exclusive scene/layer locks with stale TTL expiry,
//! live presence snapshots (using kino's 10 non-purple palette colors), and resume state recovery.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use chrono::{DateTime, Utc};
use kino_store::{ensure_private_dir, write_atomic};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::AgentService;
use crate::types::AgentError;

/// Default quiet window (ms) after which an inactive agent's locks automatically expire.
pub const LOCK_QUIET_MS: i64 = 90_000;

/// Maximum number of active locks kept in memory.
const MAX_HELD_LOCKS: usize = 500;

/// Maximum number of crew activity log entries kept.
const MAX_ACTIVITY_KEPT: usize = 400;

/// Maximum number of live presence entries retained per server run.
const MAX_PRESENCE_KEPT: usize = 64;

/// Maximum number of building marks retained per project.
const MAX_BUILDING_MARKS: usize = 200;

/// Recent calls kept in memory for the app's crew view, across all agents (oldest dropped first).
const MAX_RECENT_CALLS: usize = 48;

/// Longest `why` kept for a call, in letters.
const WHY_LIMIT: usize = 80;
/// Longest result line kept for a finished call, in letters.
const RESULT_LIMIT: usize = 40;

/// Kino's 10 non-purple palette colors.
pub const CREW_PALETTE: [&str; 10] = [
    "#0E7490", "#1D4ED8", "#0F766E", "#15803D", "#B45309", "#C2410C", "#BE123C", "#4D7C0F",
    "#475569", "#854D0E",
];

/// Canonical fallback agent name following kino's person-facing naming rule:
/// `"Agent"`, `"Agent 1"`, `"Agent 2"`, ...
pub fn fallback_agent_name(index: usize) -> String {
    if index == 0 {
        "Agent".to_string()
    } else {
        format!("Agent {index}")
    }
}

/// Return the palette color hex for `color_index` modulo 10.
pub const fn palette_color(color_index: usize) -> &'static str {
    CREW_PALETTE[color_index % CREW_PALETTE.len()]
}

/// Lock strength for a claimed scene or layer part.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockMode {
    /// Advisory lock: warns other callers without blocking soft readers, blocks exclusive writers.
    Soft,
    /// Exclusive lock: blocks any other agent attempting to save the same part.
    #[default]
    Exclusive,
}

/// One top-level part of a project that can be held (`"music"`, `"render"`, `"scene:<id>"`, `"layer:<scene>/<top>"`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockPart {
    pub key: String,
    pub label: String,
}

impl LockPart {
    pub fn music() -> Self {
        Self {
            key: "music".to_string(),
            label: "music".to_string(),
        }
    }

    pub fn render() -> Self {
        Self {
            key: "render".to_string(),
            label: "render".to_string(),
        }
    }

    pub fn scene(scene_id: &str, scene_name: Option<&str>) -> Self {
        let name = scene_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(scene_id);
        let label = if name.to_ascii_lowercase().starts_with("scene") {
            name.to_string()
        } else {
            format!("scene {name}")
        };
        Self {
            key: format!("scene:{scene_id}"),
            label,
        }
    }

    pub fn layer(scene_id: &str, top_layer_id: &str, layer_name: Option<&str>) -> Self {
        let label = layer_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(top_layer_id)
            .to_string();
        Self {
            key: format!("layer:{scene_id}/{top_layer_id}"),
            label,
        }
    }
}

fn scene_without_layers(scene: &Value) -> String {
    let Some(obj) = scene.as_object() else {
        return String::new();
    };
    let mut copy = serde_json::Map::new();
    for (k, v) in obj {
        if k != "layers" {
            copy.insert(k.clone(), v.clone());
        }
    }
    Value::Object(copy).to_string()
}

fn top_layer<'a>(layer_id: &str, by_id: &HashMap<&str, &'a Value>) -> Option<&'a Value> {
    let mut current = *by_id.get(layer_id)?;
    for _ in 0..64 {
        let Some(parent_id) = current.get("parentId").and_then(Value::as_str) else {
            break;
        };
        if let Some(parent) = by_id.get(parent_id) {
            current = *parent;
        } else {
            break;
        }
    }
    Some(current)
}

fn is_audio_layer(layer: Option<&Value>) -> bool {
    layer.and_then(|l| l.get("type")).and_then(Value::as_str) == Some("audio")
}

/// Compute the top-level lock parts changed between two JSON document snapshots.
pub fn changed_parts(before: &Value, after: &Value) -> Vec<LockPart> {
    let mut seen = HashSet::new();
    let mut parts = Vec::new();
    let mut push_unique = |part: LockPart| {
        if seen.insert(part.key.clone()) {
            parts.push(part);
        }
    };

    let mut old_scenes: HashMap<&str, &Value> = HashMap::new();
    if let Some(arr) = before.get("scenes").and_then(Value::as_array) {
        for scene in arr {
            if let Some(id) = scene.get("id").and_then(Value::as_str) {
                old_scenes.insert(id, scene);
            }
        }
    }
    let mut new_scenes: HashMap<&str, &Value> = HashMap::new();
    if let Some(arr) = after.get("scenes").and_then(Value::as_array) {
        for scene in arr {
            if let Some(id) = scene.get("id").and_then(Value::as_str) {
                new_scenes.insert(id, scene);
            }
        }
    }

    let mut all_scene_ids: Vec<&str> = old_scenes
        .keys()
        .chain(new_scenes.keys())
        .copied()
        .collect();
    all_scene_ids.sort_unstable();
    all_scene_ids.dedup();

    for scene_id in all_scene_ids {
        let old_scene = old_scenes.get(scene_id).copied();
        let new_scene = new_scenes.get(scene_id).copied();
        let scene_name = new_scene
            .or(old_scene)
            .and_then(|s| s.get("name"))
            .and_then(Value::as_str);

        if old_scene.is_none()
            || new_scene.is_none()
            || old_scene.map(scene_without_layers) != new_scene.map(scene_without_layers)
        {
            push_unique(LockPart::scene(scene_id, scene_name));
        }

        let (Some(old_scene), Some(new_scene)) = (old_scene, new_scene) else {
            continue;
        };

        let mut old_layers: HashMap<&str, &Value> = HashMap::new();
        if let Some(arr) = old_scene.get("layers").and_then(Value::as_array) {
            for layer in arr {
                if let Some(id) = layer.get("id").and_then(Value::as_str) {
                    old_layers.insert(id, layer);
                }
            }
        }
        let mut new_layers: HashMap<&str, &Value> = HashMap::new();
        if let Some(arr) = new_scene.get("layers").and_then(Value::as_array) {
            for layer in arr {
                if let Some(id) = layer.get("id").and_then(Value::as_str) {
                    new_layers.insert(id, layer);
                }
            }
        }

        let mut all_layer_ids: Vec<&str> = old_layers
            .keys()
            .chain(new_layers.keys())
            .copied()
            .collect();
        all_layer_ids.sort_unstable();
        all_layer_ids.dedup();

        for layer_id in all_layer_ids {
            let a = old_layers.get(layer_id).copied();
            let b = new_layers.get(layer_id).copied();
            if a.is_some() && a == b {
                continue;
            }
            let tree = if b.is_some() {
                &new_layers
            } else {
                &old_layers
            };
            let top = top_layer(layer_id, tree);
            if is_audio_layer(a) || is_audio_layer(b) || is_audio_layer(top) {
                push_unique(LockPart::music());
            } else if let Some(top_val) = top {
                let top_id = top_val
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or(layer_id);
                let top_name = top_val.get("name").and_then(Value::as_str);
                push_unique(LockPart::layer(scene_id, top_id, top_name));
            }
        }
    }

    parts
}

/// Convenience wrapper over `kino_schema::Document` for `changed_parts`.
pub fn changed_parts_documents(
    before: &kino_schema::Document,
    after: &kino_schema::Document,
) -> Vec<LockPart> {
    let a = serde_json::to_value(before).unwrap_or(Value::Null);
    let b = serde_json::to_value(after).unwrap_or(Value::Null);
    changed_parts(&a, &b)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitingAgent {
    pub agent_id: String,
    pub since: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeldLock {
    pub project_id: String,
    pub key: String,
    pub label: String,
    pub holder: String,
    pub mode: LockMode,
    pub since: String,
    pub until: String,
    pub waiting: Vec<WaitingAgent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockConflict {
    pub key: String,
    pub label: String,
    pub holder: String,
    pub mode: LockMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimResult {
    Claimed {
        taken: Vec<String>,
    },
    Waiting {
        conflicts: Vec<LockConflict>,
        message: String,
    },
}

#[derive(Debug, Clone)]
struct LockEntry {
    project_id: String,
    key: String,
    label: String,
    holder: String,
    mode: LockMode,
    since_ms: i64,
    touched_ms: i64,
    waiting: BTreeMap<String, i64>,
}

/// In-memory per-scene and per-layer lock table with stale TTL expiry.
#[derive(Debug)]
pub struct CrewLocks {
    quiet_ms: i64,
    held: BTreeMap<String, LockEntry>,
    last_call_ms: HashMap<String, i64>,
}

impl Default for CrewLocks {
    fn default() -> Self {
        Self::new(LOCK_QUIET_MS)
    }
}

impl CrewLocks {
    pub fn new(quiet_ms: i64) -> Self {
        Self {
            quiet_ms: quiet_ms.max(1_000),
            held: BTreeMap::new(),
            last_call_ms: HashMap::new(),
        }
    }

    fn composite_key(project_id: &str, key: &str) -> String {
        format!("{project_id}\n{key}")
    }

    fn iso_from_ms(ms: i64) -> String {
        DateTime::<Utc>::from_timestamp_millis(ms)
            .unwrap_or_else(Utc::now)
            .to_rfc3339()
    }

    /// Format a clear, plain-English conflict message for blocked edits.
    pub fn conflict_message(conflicts: &[LockConflict]) -> String {
        if conflicts.is_empty() {
            return String::new();
        }
        if conflicts.len() == 1 {
            let c = &conflicts[0];
            return format!(
                "{} is currently held by {} ({} lock). Wait for them to finish or release the part before editing.",
                c.label,
                c.holder,
                match c.mode {
                    LockMode::Soft => "soft",
                    LockMode::Exclusive => "exclusive",
                }
            );
        }
        let summary: Vec<String> = conflicts
            .iter()
            .map(|c| format!("{} (held by {})", c.label, c.holder))
            .collect();
        format!(
            "Cannot save because another agent holds {}. Wait for them to finish or release those parts.",
            summary.join(", ")
        )
    }

    /// Expire locks and waiters whose holder has been quiet for `quiet_ms` or longer.
    pub fn expire_at(&mut self, now_ms: i64) -> bool {
        let mut changed = false;
        let quiet = self.quiet_ms;
        let last_call = &self.last_call_ms;
        self.held.retain(|_, entry| {
            let last = entry
                .touched_ms
                .max(*last_call.get(&entry.holder).unwrap_or(&0));
            if now_ms.saturating_sub(last) >= quiet {
                changed = true;
                return false;
            }
            entry.waiting.retain(|waiter, since| {
                let w_last = (*since).max(*last_call.get(waiter).unwrap_or(&0));
                now_ms.saturating_sub(w_last) < quiet
            });
            true
        });
        changed
    }

    /// Attempt to claim `parts` for `holder` at `now_ms`.
    pub fn claim_at(
        &mut self,
        project_id: &str,
        holder: &str,
        parts: &[LockPart],
        mode: LockMode,
        now_ms: i64,
    ) -> ClaimResult {
        self.expire_at(now_ms);
        let mut conflicts = Vec::new();
        for part in parts {
            let id = Self::composite_key(project_id, &part.key);
            if let Some(entry) = self.held.get(&id)
                && entry.holder != holder
            {
                let blocks = entry.mode == LockMode::Exclusive || mode == LockMode::Exclusive;
                if blocks {
                    conflicts.push(LockConflict {
                        key: entry.key.clone(),
                        label: entry.label.clone(),
                        holder: entry.holder.clone(),
                        mode: entry.mode,
                    });
                }
            }
        }
        if !conflicts.is_empty() {
            for conflict in &conflicts {
                let id = Self::composite_key(project_id, &conflict.key);
                if let Some(entry) = self.held.get_mut(&id) {
                    entry.waiting.entry(holder.to_string()).or_insert(now_ms);
                }
            }
            let message = Self::conflict_message(&conflicts);
            return ClaimResult::Waiting { conflicts, message };
        }

        let mut taken = Vec::new();
        for part in parts {
            let id = Self::composite_key(project_id, &part.key);
            if let Some(entry) = self.held.get_mut(&id)
                && entry.holder == holder
            {
                entry.touched_ms = now_ms;
                entry.label = part.label.clone();
                if mode == LockMode::Exclusive {
                    entry.mode = LockMode::Exclusive;
                }
                continue;
            }
            self.held.insert(
                id,
                LockEntry {
                    project_id: project_id.to_string(),
                    key: part.key.clone(),
                    label: part.label.clone(),
                    holder: holder.to_string(),
                    mode,
                    since_ms: now_ms,
                    touched_ms: now_ms,
                    waiting: BTreeMap::new(),
                },
            );
            taken.push(part.key.clone());
        }
        for entry in self.held.values_mut() {
            entry.waiting.remove(holder);
        }
        while self.held.len() > MAX_HELD_LOCKS {
            if let Some(oldest_key) = self
                .held
                .iter()
                .min_by_key(|(_, e)| e.since_ms)
                .map(|(k, _)| k.clone())
            {
                self.held.remove(&oldest_key);
            } else {
                break;
            }
        }
        ClaimResult::Claimed { taken }
    }

    pub fn claim(
        &mut self,
        project_id: &str,
        holder: &str,
        parts: &[LockPart],
        mode: LockMode,
    ) -> ClaimResult {
        self.claim_at(
            project_id,
            holder,
            parts,
            mode,
            Utc::now().timestamp_millis(),
        )
    }

    /// Renew `holder`'s active lease timestamp.
    pub fn touch_at(&mut self, holder: &str, now_ms: i64) {
        self.last_call_ms.insert(holder.to_string(), now_ms);
        if self.last_call_ms.len() > MAX_HELD_LOCKS
            && let Some(oldest) = self
                .last_call_ms
                .iter()
                .min_by_key(|(_, ts)| **ts)
                .map(|(k, _)| k.clone())
        {
            self.last_call_ms.remove(&oldest);
        }
    }

    pub fn touch(&mut self, holder: &str) {
        self.touch_at(holder, Utc::now().timestamp_millis());
    }

    /// Release all locks held by `holder` (optionally scoped to `project_id`).
    pub fn release(&mut self, holder: &str, project_id: Option<&str>) -> Vec<String> {
        let mut freed = Vec::new();
        self.held.retain(|_, entry| {
            let matches =
                entry.holder == holder && project_id.is_none_or(|pid| entry.project_id == pid);
            if matches {
                freed.push(entry.label.clone());
                false
            } else {
                true
            }
        });
        for entry in self.held.values_mut() {
            entry.waiting.remove(holder);
        }
        if project_id.is_none() {
            self.last_call_ms.remove(holder);
        }
        freed
    }

    /// Force-free one specific lock part (for example from the dashboard).
    pub fn free(&mut self, project_id: &str, key: &str) -> Option<HeldLock> {
        let id = Self::composite_key(project_id, key);
        self.held.remove(&id).map(|entry| self.to_held_lock(&entry))
    }

    /// List all currently active locks, oldest first.
    pub fn list_at(&mut self, now_ms: i64) -> Vec<HeldLock> {
        self.expire_at(now_ms);
        let mut entries: Vec<&LockEntry> = self.held.values().collect();
        entries.sort_by_key(|e| e.since_ms);
        entries.into_iter().map(|e| self.to_held_lock(e)).collect()
    }

    pub fn list(&mut self) -> Vec<HeldLock> {
        self.list_at(Utc::now().timestamp_millis())
    }

    fn to_held_lock(&self, entry: &LockEntry) -> HeldLock {
        let last = entry
            .touched_ms
            .max(*self.last_call_ms.get(&entry.holder).unwrap_or(&0));
        HeldLock {
            project_id: entry.project_id.clone(),
            key: entry.key.clone(),
            label: entry.label.clone(),
            holder: entry.holder.clone(),
            mode: entry.mode,
            since: Self::iso_from_ms(entry.since_ms),
            until: Self::iso_from_ms(last + self.quiet_ms),
            waiting: entry
                .waiting
                .iter()
                .map(|(agent_id, since)| WaitingAgent {
                    agent_id: agent_id.clone(),
                    since: Self::iso_from_ms(*since),
                })
                .collect(),
        }
    }
}

/// Crew budget settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewBudget {
    pub calls: u32,
    pub minutes: u32,
}

impl Default for CrewBudget {
    fn default() -> Self {
        Self {
            calls: 60,
            minutes: 15,
        }
    }
}

/// Lead helper start rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewLeadRules {
    pub on: bool,
    pub helpers: u32,
}

impl Default for CrewLeadRules {
    fn default() -> Self {
        Self {
            on: true,
            helpers: 3,
        }
    }
}

/// Start and budget rules persisted in `agent/crew.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewRules {
    pub notes: bool,
    pub leads: CrewLeadRules,
    pub timers: bool,
    pub at_once: u32,
    pub budget: CrewBudget,
    pub kind: String,
}

impl Default for CrewRules {
    fn default() -> Self {
        Self {
            notes: false,
            leads: CrewLeadRules::default(),
            timers: false,
            at_once: 4,
            budget: CrewBudget::default(),
            kind: "claude-code".to_string(),
        }
    }
}

/// Activity state of a crew member.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CrewMemberState {
    Working,
    Looking,
    NeedsYou,
    Held,
    Asleep,
    Stopped,
    Done,
    #[default]
    Idle,
}

/// Registered agent in the multi-agent crew registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewMember {
    pub id: String,
    pub name: String,
    pub color_index: usize,
    pub color: String,
    pub kind: String,
    pub state: CrewMemberState,
    pub launched: bool,
    pub project_id: Option<String>,
    pub held_by: Option<String>,
    pub calls: u64,
    pub started_at: String,
    pub last_seen_at: String,
    pub ended_at: Option<String>,
}

/// Activity timeline entry for the crew screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewActivity {
    pub id: u64,
    pub at: String,
    pub kind: String,
    pub agent_id: Option<String>,
    pub name: Option<String>,
    pub color: Option<String>,
    pub text: String,
}

/// Live presence snapshot for one agent working on a project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LivePresence {
    pub agent_id: String,
    pub name: String,
    pub color_index: usize,
    pub color: String,
    pub kind: String,
    pub project_id: Option<String>,
    pub phase: String,
    pub active_tool: Option<String>,
    pub focused_scene: Option<String>,
    pub focused_layer: Option<String>,
    pub time_seconds: Option<f64>,
    pub running: usize,
    pub at: String,
    /// The agent's own few words on why it makes the current call (its `why` field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// Optional model identifier reported by the agent (`KINO_AGENT_MODEL`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional role label reported by the agent (`KINO_AGENT_ROLE`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

/// One finished call, kept in memory so the app can show each agent's recent calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewCall {
    pub agent_id: String,
    pub verb: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    pub ok: bool,
    pub project_id: Option<String>,
    pub at: String,
    /// What the call did, in a few plain words ("4 layers changed"); `None` when it says nothing new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
}

/// What a finished call did, in a few plain words for the app's step list, read from fields its
/// answer already has. `None` for calls that only read or whose answer says nothing short.
pub fn call_result_line(verb: &str, data: &Value) -> Option<String> {
    let count = |v: &Value| v.as_u64().or_else(|| v.as_array().map(|a| a.len() as u64));
    let plural = |n: u64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let line = match verb {
        "edit" => {
            let ops = data.get("opsApplied").and_then(count).unwrap_or(0);
            let made = data.get("created").and_then(count).unwrap_or(0);
            match (ops, made) {
                (0, 0) => return None,
                (_, 0) => plural(ops, "change", "changes"),
                _ => format!("{}, {} new", plural(ops, "change", "changes"), made),
            }
        }
        "check" => {
            let counts = data.get("counts")?;
            let errors = counts.get("error").and_then(Value::as_u64).unwrap_or(0);
            let warns = counts.get("warn").and_then(Value::as_u64).unwrap_or(0);
            match (errors, warns) {
                (0, 0) => "all clear".to_string(),
                (0, w) => plural(w, "warning", "warnings"),
                (e, 0) => plural(e, "error", "errors"),
                (e, w) => format!(
                    "{}, {}",
                    plural(e, "error", "errors"),
                    plural(w, "warning", "warnings")
                ),
            }
        }
        "project" => data
            .get("media")
            .and_then(|m| m.get("name").or_else(|| m.get("fileName")))
            .and_then(Value::as_str)?
            .to_string(),
        "render" => {
            let job = data.get("job").unwrap_or(data);
            let format = job.get("format").and_then(Value::as_str)?;
            format!("{format} queued")
        }
        _ => return None,
    };
    clean_result(&line)
}

/// A result line on one line, at most `RESULT_LIMIT` letters; `None` when empty.
fn clean_result(raw: &str) -> Option<String> {
    let flat = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return None;
    }
    Some(if flat.chars().count() > RESULT_LIMIT {
        let head: String = flat.chars().take(RESULT_LIMIT - 3).collect();
        format!("{}...", head.trim_end())
    } else {
        flat
    })
}

/// Read an optional trimmed env var for agent presence metadata, capped to 80 chars.
fn env_presence_field(name: &str) -> Option<String> {
    let raw = std::env::var(name).ok()?;
    let flat = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return None;
    }
    Some(flat.chars().take(80).collect())
}

/// The `why` of a call on one line, at most `WHY_LIMIT` letters; `None` when empty.
pub fn clean_why(raw: Option<&str>) -> Option<String> {
    let flat = raw?.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return None;
    }
    Some(if flat.chars().count() > WHY_LIMIT {
        let head: String = flat.chars().take(WHY_LIMIT - 3).collect();
        format!("{}...", head.trim_end())
    } else {
        flat
    })
}

/// Layer modified in the current turn that has not yet been inspected with `look`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildingMark {
    pub scene_id: String,
    pub layer_id: String,
    pub agent_id: String,
    pub at: String,
    pub rev: Option<u64>,
}

/// Saved external agent session for `resume` state recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSession {
    pub app: String,
    pub session: String,
    pub folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub at: String,
}

impl AppSession {
    /// Validate that `app`, `session`, and `folder` are safe and well-formed.
    pub fn is_valid(&self) -> bool {
        let known_app = matches!(self.app.as_str(), "claude-code" | "codex" | "agy");
        let valid_session = self.session.len() >= 8
            && self.session.len() <= 64
            && self
                .session
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        let valid_folder = Path::new(&self.folder).is_absolute()
            && self.folder.len() <= 1024
            && !self.folder.contains(['\0', '\n', '\r']);
        known_app && valid_session && valid_folder
    }
}

/// Resume run status snapshot for a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeRun {
    pub state: String,
    pub called: bool,
    pub stopped: bool,
    pub error: Option<String>,
    pub reply: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
}

/// Combined resume view for a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeView {
    pub possible: bool,
    pub session: Option<AppSession>,
    pub run: Option<ResumeRun>,
}

/// Snapshot returned to dashboard/API consumers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewSnapshot {
    pub rules: CrewRules,
    pub members: Vec<CrewMember>,
    pub locks: Vec<HeldLock>,
    pub live: Vec<LivePresence>,
    pub activity: Vec<CrewActivity>,
    /// Recent finished calls of every agent, oldest first (in memory only).
    #[serde(default)]
    pub calls: Vec<CrewCall>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CrewFile {
    version: u32,
    rules: CrewRules,
    next_member: u64,
    members: Vec<CrewMember>,
    activity: Vec<CrewActivity>,
}

#[derive(Debug)]
struct CrewInner {
    file_path: PathBuf,
    rules: CrewRules,
    next_member: u64,
    next_activity: u64,
    members: Vec<CrewMember>,
    session_map: HashMap<String, String>,
    activity: Vec<CrewActivity>,
    locks: CrewLocks,
    live: HashMap<String, LivePresence>,
    running_calls: HashMap<String, usize>,
    building: HashMap<String, Vec<BuildingMark>>,
    resume_runs: HashMap<String, ResumeRun>,
    recent: std::collections::VecDeque<CrewCall>,
}

/// Thread-safe multi-agent crew registry, lock manager, live presence tracker, and resume store.
pub struct CrewRegistry {
    inner: RwLock<CrewInner>,
}

impl CrewRegistry {
    /// Open or initialize the crew registry under `<agent_dir>/crew.json`.
    pub fn open(agent_dir: impl AsRef<Path>) -> Self {
        let file_path = agent_dir.as_ref().join("crew.json");
        let mut rules = CrewRules::default();
        let mut next_member = 1u64;
        let mut members = Vec::new();
        let mut activity = Vec::new();
        let mut next_activity = 1u64;

        if let Ok(bytes) = std::fs::read(&file_path)
            && let Ok(saved) = serde_json::from_slice::<CrewFile>(&bytes)
        {
            rules = saved.rules;
            next_member = saved.next_member.max(1);
            members = saved.members.into_iter().filter(|m| m.launched).collect();
            let take_from = saved.activity.len().saturating_sub(MAX_ACTIVITY_KEPT);
            activity = saved.activity.into_iter().skip(take_from).collect();
            next_activity = activity.last().map_or(1, |a| a.id + 1);
        }

        Self {
            inner: RwLock::new(CrewInner {
                file_path,
                rules,
                next_member,
                next_activity,
                members,
                session_map: HashMap::new(),
                activity,
                locks: CrewLocks::default(),
                live: HashMap::new(),
                running_calls: HashMap::new(),
                building: HashMap::new(),
                resume_runs: HashMap::new(),
                recent: std::collections::VecDeque::new(),
            }),
        }
    }

    /// Identify or register an agent session, assigning a stable fallback name and palette color.
    pub fn register_or_touch(
        &self,
        session_id: Option<&str>,
        requested_id: Option<&str>,
        requested_name: Option<&str>,
        client: Option<&str>,
        project_id: Option<&str>,
    ) -> CrewMember {
        let mut guard = self.inner.write().expect("crew lock poisoned");
        let now = Utc::now().to_rfc3339();
        let kind = client
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("agent")
            .to_string();

        let existing_id = session_id
            .and_then(|s| guard.session_map.get(s).cloned())
            .or_else(|| {
                requested_id.and_then(|id| {
                    guard
                        .members
                        .iter()
                        .find(|m| m.id == id)
                        .map(|m| m.id.clone())
                })
            });

        if let Some(id) = existing_id
            && let Some(member) = guard.members.iter_mut().find(|m| m.id == id)
        {
            member.last_seen_at = now;
            member.calls += 1;
            if let Some(pid) = project_id {
                member.project_id = Some(pid.to_string());
            }
            let cloned = member.clone();
            guard.locks.touch(&cloned.id);
            return cloned;
        }

        let seq = guard.next_member;
        guard.next_member += 1;
        let index = guard.members.len();
        let id = requested_id
            .filter(|s| !s.trim().is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("a{seq}"));
        let name = requested_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| fallback_agent_name(index));
        let color_index = index % CREW_PALETTE.len();
        let member = CrewMember {
            id: id.clone(),
            name,
            color_index,
            color: palette_color(color_index).to_string(),
            kind,
            state: CrewMemberState::Working,
            launched: false,
            project_id: project_id.map(ToOwned::to_owned),
            held_by: None,
            calls: 1,
            started_at: now.clone(),
            last_seen_at: now,
            ended_at: None,
        };
        if let Some(sess) = session_id {
            guard.session_map.insert(sess.to_string(), id.clone());
        }
        guard.locks.touch(&id);
        guard.members.push(member.clone());
        Self::push_activity(
            &mut guard,
            "joined",
            Some(&member),
            format!("{} joined", member.name),
        );
        member
    }

    /// Record the start of a live tool call and emit a presence event via `svc`.
    #[allow(clippy::too_many_arguments)]
    pub fn presence_start(
        &self,
        svc: &AgentService,
        member: &CrewMember,
        project_id: Option<&str>,
        active_tool: &str,
        focused_scene: Option<&str>,
        focused_layer: Option<&str>,
        time_seconds: Option<f64>,
        why: Option<&str>,
    ) -> LivePresence {
        let presence = {
            let mut guard = self.inner.write().expect("crew lock poisoned");
            let running = {
                let count = guard.running_calls.entry(member.id.clone()).or_insert(0);
                *count += 1;
                *count
            };
            guard.locks.touch(&member.id);
            let p = LivePresence {
                agent_id: member.id.clone(),
                name: member.name.clone(),
                color_index: member.color_index,
                color: member.color.clone(),
                kind: member.kind.clone(),
                project_id: project_id.map(ToOwned::to_owned),
                phase: "start".to_string(),
                active_tool: Some(active_tool.to_string()),
                focused_scene: focused_scene.map(ToOwned::to_owned),
                focused_layer: focused_layer.map(ToOwned::to_owned),
                time_seconds,
                running,
                at: Utc::now().to_rfc3339(),
                why: clean_why(why),
                model: env_presence_field("KINO_AGENT_MODEL"),
                role: env_presence_field("KINO_AGENT_ROLE"),
            };
            guard.live.insert(member.id.clone(), p.clone());
            if guard.live.len() > MAX_PRESENCE_KEPT
                && let Some(drop_key) = guard.live.keys().next().cloned()
            {
                guard.live.remove(&drop_key);
            }
            p
        };
        svc.emit_event(json!({
            "type": "presence",
            "projectId": project_id,
            "presence": presence,
        }));
        presence
    }

    /// Record completion of a live tool call and emit a presence event via `svc`.
    #[allow(clippy::too_many_arguments)]
    pub fn presence_done(
        &self,
        svc: &AgentService,
        member: &CrewMember,
        project_id: Option<&str>,
        active_tool: &str,
        focused_scene: Option<&str>,
        focused_layer: Option<&str>,
        time_seconds: Option<f64>,
    ) -> LivePresence {
        let presence = {
            let mut guard = self.inner.write().expect("crew lock poisoned");
            let running = {
                let count = guard.running_calls.entry(member.id.clone()).or_insert(0);
                *count = count.saturating_sub(1);
                *count
            };
            let (why, model, role) = guard
                .live
                .get(&member.id)
                .map(|p| (p.why.clone(), p.model.clone(), p.role.clone()))
                .unwrap_or_else(|| {
                    (
                        None,
                        env_presence_field("KINO_AGENT_MODEL"),
                        env_presence_field("KINO_AGENT_ROLE"),
                    )
                });
            let p = LivePresence {
                agent_id: member.id.clone(),
                name: member.name.clone(),
                color_index: member.color_index,
                color: member.color.clone(),
                kind: member.kind.clone(),
                project_id: project_id.map(ToOwned::to_owned),
                phase: "done".to_string(),
                active_tool: Some(active_tool.to_string()),
                focused_scene: focused_scene.map(ToOwned::to_owned),
                focused_layer: focused_layer.map(ToOwned::to_owned),
                time_seconds,
                running,
                at: Utc::now().to_rfc3339(),
                why,
                model,
                role,
            };
            guard.live.insert(member.id.clone(), p.clone());
            p
        };
        svc.emit_event(json!({
            "type": "presence",
            "projectId": project_id,
            "presence": presence,
        }));
        presence
    }

    /// Keep one finished call for the app's crew view: at most `MAX_RECENT_CALLS` across all
    /// agents, in memory only, the oldest dropped first.
    pub fn record_call(
        &self,
        member: &CrewMember,
        project_id: Option<&str>,
        verb: &str,
        why: Option<&str>,
        ok: bool,
        result: Option<String>,
    ) {
        let mut guard = self.inner.write().expect("crew lock poisoned");
        guard.recent.push_back(CrewCall {
            agent_id: member.id.clone(),
            verb: verb.to_string(),
            why: clean_why(why),
            ok,
            project_id: project_id.map(ToOwned::to_owned),
            at: Utc::now().to_rfc3339(),
            result: result.as_deref().and_then(clean_result),
        });
        while guard.recent.len() > MAX_RECENT_CALLS {
            guard.recent.pop_front();
        }
    }

    /// Return the latest live presence snapshots for `project_id` (newest first).
    pub fn live_in_project(&self, project_id: &str) -> Vec<LivePresence> {
        let guard = self.inner.read().expect("crew lock poisoned");
        let mut list: Vec<LivePresence> = guard
            .live
            .values()
            .filter(|p| p.project_id.as_deref() == Some(project_id))
            .cloned()
            .collect();
        list.sort_by(|a, b| b.at.cmp(&a.at));
        list.truncate(12);
        list
    }

    /// Mark layers as modified ("building") in the current turn until covered by `look`.
    pub fn mark_building(
        &self,
        project_id: &str,
        agent_id: &str,
        layers: &[(String, String)],
        rev: Option<u64>,
    ) {
        let mut guard = self.inner.write().expect("crew lock poisoned");
        let list = guard.building.entry(project_id.to_string()).or_default();
        let now = Utc::now().to_rfc3339();
        for (scene_id, layer_id) in layers {
            list.retain(|m| !(m.scene_id == *scene_id && m.layer_id == *layer_id));
            list.push(BuildingMark {
                scene_id: scene_id.clone(),
                layer_id: layer_id.clone(),
                agent_id: agent_id.to_string(),
                at: now.clone(),
                rev,
            });
        }
        if list.len() > MAX_BUILDING_MARKS {
            let drain_count = list.len() - MAX_BUILDING_MARKS;
            list.drain(..drain_count);
        }
    }

    /// Clear building marks for layers covered by a `look` at revision `rev`.
    pub fn clear_building_covered(
        &self,
        project_id: &str,
        scene_id: &str,
        covered_layer_ids: &HashSet<String>,
        rev: Option<u64>,
    ) {
        let mut guard = self.inner.write().expect("crew lock poisoned");
        if let Some(list) = guard.building.get_mut(project_id) {
            list.retain(|m| {
                if m.scene_id != scene_id || !covered_layer_ids.contains(&m.layer_id) {
                    return true;
                }
                match (m.rev, rev) {
                    (Some(m_rev), Some(look_rev)) => m_rev > look_rev,
                    _ => false,
                }
            });
        }
    }

    /// Return current building marks for `project_id`.
    pub fn building_marks(&self, project_id: &str) -> Vec<BuildingMark> {
        let guard = self.inner.read().expect("crew lock poisoned");
        guard.building.get(project_id).cloned().unwrap_or_default()
    }

    /// Claim scene/layer locks on behalf of an agent.
    pub fn claim_locks(
        &self,
        project_id: &str,
        holder: &str,
        parts: &[LockPart],
        mode: LockMode,
    ) -> ClaimResult {
        let mut guard = self.inner.write().expect("crew lock poisoned");
        guard.locks.claim(project_id, holder, parts, mode)
    }

    /// Release all locks held by `holder`.
    pub fn release_locks(&self, holder: &str, project_id: Option<&str>) -> Vec<String> {
        let mut guard = self.inner.write().expect("crew lock poisoned");
        guard.locks.release(holder, project_id)
    }

    /// Free one lock part explicitly.
    pub fn free_lock(&self, project_id: &str, key: &str) -> Option<HeldLock> {
        let mut guard = self.inner.write().expect("crew lock poisoned");
        guard.locks.free(project_id, key)
    }

    /// Update crew start/budget rules and persist `crew.json`.
    pub fn set_rules(&self, rules: CrewRules) -> Result<(), AgentError> {
        {
            let mut guard = self.inner.write().expect("crew lock poisoned");
            guard.rules = rules;
        }
        self.save()
    }

    /// Return a full crew snapshot (rules, members, locks, live presence, recent activity).
    pub fn snapshot(&self) -> CrewSnapshot {
        let mut guard = self.inner.write().expect("crew lock poisoned");
        let locks = guard.locks.list();
        let mut live: Vec<LivePresence> = guard.live.values().cloned().collect();
        live.sort_by(|a, b| b.at.cmp(&a.at));
        CrewSnapshot {
            rules: guard.rules.clone(),
            members: guard.members.clone(),
            locks,
            live,
            activity: guard.activity.clone(),
            calls: guard.recent.iter().cloned().collect(),
        }
    }

    /// Atomically persist `crew.json`.
    pub fn save(&self) -> Result<(), AgentError> {
        let (path, payload) = {
            let guard = self.inner.read().expect("crew lock poisoned");
            let file = CrewFile {
                version: 1,
                rules: guard.rules.clone(),
                next_member: guard.next_member,
                members: guard
                    .members
                    .iter()
                    .filter(|m| m.launched)
                    .cloned()
                    .collect(),
                activity: guard.activity.clone(),
            };
            let bytes = serde_json::to_vec_pretty(&file)
                .map_err(|e| AgentError::Internal(format!("failed to serialize crew.json: {e}")))?;
            (guard.file_path.clone(), bytes)
        };
        if let Some(parent) = path.parent() {
            ensure_private_dir(parent)?;
        }
        write_atomic(&path, &payload)?;
        Ok(())
    }

    /// Persist or clear the resumable external session (`appSession`) in a project's `AgentState`.
    pub async fn remember_resume_session(
        &self,
        svc: &AgentService,
        project_id: &str,
        session: Option<AppSession>,
    ) -> Result<ResumeView, AgentError> {
        let valid_session = session.filter(AppSession::is_valid);
        let serialized = valid_session
            .as_ref()
            .map(|s| serde_json::to_value(s).unwrap_or(Value::Null));
        svc.agent_state()
            .update(project_id, |state| {
                if let Some(val) = serialized {
                    state.extra.insert("appSession".to_string(), val);
                } else {
                    state.extra.remove("appSession");
                }
            })
            .await?;
        let view = self.resume_view(svc, project_id).await?;
        svc.emit_event(json!({
            "type": "resume",
            "projectId": project_id,
            "resume": view,
        }));
        Ok(view)
    }

    /// Record the latest resume run state in memory and emit a `resume` event.
    pub async fn record_resume_run(
        &self,
        svc: &AgentService,
        project_id: &str,
        run: ResumeRun,
    ) -> Result<ResumeView, AgentError> {
        {
            let mut guard = self.inner.write().expect("crew lock poisoned");
            guard.resume_runs.insert(project_id.to_string(), run);
        }
        let view = self.resume_view(svc, project_id).await?;
        svc.emit_event(json!({
            "type": "resume",
            "projectId": project_id,
            "resume": view,
        }));
        Ok(view)
    }

    /// Recover the persisted resume state for `project_id`.
    pub async fn resume_view(
        &self,
        svc: &AgentService,
        project_id: &str,
    ) -> Result<ResumeView, AgentError> {
        let state = svc.agent_state().read(project_id).await?;
        let session = state
            .extra
            .get("appSession")
            .and_then(|v| serde_json::from_value::<AppSession>(v.clone()).ok())
            .filter(AppSession::is_valid);
        let possible = session
            .as_ref()
            .is_some_and(|s| Path::new(&s.folder).is_dir());
        let run = {
            let guard = self.inner.read().expect("crew lock poisoned");
            guard.resume_runs.get(project_id).cloned()
        };
        Ok(ResumeView {
            possible,
            session,
            run,
        })
    }

    fn push_activity(guard: &mut CrewInner, kind: &str, member: Option<&CrewMember>, text: String) {
        let id = guard.next_activity;
        guard.next_activity += 1;
        guard.activity.push(CrewActivity {
            id,
            at: Utc::now().to_rfc3339(),
            kind: kind.to_string(),
            agent_id: member.map(|m| m.id.clone()),
            name: member.map(|m| m.name.clone()),
            color: member.map(|m| m.color.clone()),
            text,
        });
        if guard.activity.len() > MAX_ACTIVITY_KEPT {
            let excess = guard.activity.len() - MAX_ACTIVITY_KEPT;
            guard.activity.drain(..excess);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ServiceConfig;

    #[test]
    fn fallback_names_and_non_purple_palette() {
        assert_eq!(fallback_agent_name(0), "Agent");
        assert_eq!(fallback_agent_name(1), "Agent 1");
        assert_eq!(fallback_agent_name(2), "Agent 2");
        assert_eq!(CREW_PALETTE.len(), 10);
        for color in CREW_PALETTE {
            assert!(color.starts_with('#'));
            assert_eq!(color.len(), 7);
        }
        assert_eq!(palette_color(10), CREW_PALETTE[0]);
    }

    #[test]
    fn changed_parts_tracks_scene_top_layer_and_music() {
        let before = json!({
            "scenes": [{
                "id": "s1",
                "name": "Intro",
                "duration": 5.0,
                "layers": [
                    { "id": "grp1", "name": "Hero Card", "type": "group" },
                    { "id": "child1", "parentId": "grp1", "name": "Title", "type": "text", "text": "Hi" },
                    { "id": "aud1", "name": "Beat", "type": "audio", "volume": 0.8 }
                ]
            }]
        });
        let after = json!({
            "scenes": [{
                "id": "s1",
                "name": "Intro",
                "duration": 5.0,
                "layers": [
                    { "id": "grp1", "name": "Hero Card", "type": "group" },
                    { "id": "child1", "parentId": "grp1", "name": "Title", "type": "text", "text": "Hello" },
                    { "id": "aud1", "name": "Beat", "type": "audio", "volume": 1.0 }
                ]
            }]
        });
        let parts = changed_parts(&before, &after);
        assert!(
            parts
                .iter()
                .any(|p| p.key == "layer:s1/grp1" && p.label == "Hero Card")
        );
        assert!(parts.iter().any(|p| p.key == "music"));
    }

    #[test]
    fn crew_locks_exclusive_soft_and_ttl_expiry() {
        let mut locks = CrewLocks::new(10_000);
        let part = LockPart::layer("s1", "L1", Some("Headline"));

        // Exclusive lock blocks second agent
        let c1 = locks.claim_at(
            "p1",
            "Agent",
            std::slice::from_ref(&part),
            LockMode::Exclusive,
            1_000,
        );
        assert!(matches!(c1, ClaimResult::Claimed { .. }));

        let c2 = locks.claim_at(
            "p1",
            "Agent 1",
            std::slice::from_ref(&part),
            LockMode::Exclusive,
            2_000,
        );
        match c2 {
            ClaimResult::Waiting { conflicts, message } => {
                assert_eq!(conflicts.len(), 1);
                assert!(message.contains("Headline"));
                assert!(message.contains("Agent"));
            }
            ClaimResult::Claimed { .. } => panic!("expected lock conflict"),
        }

        // After quiet_ms (10s), stale lock expires and Agent 1 can claim
        let c3 = locks.claim_at(
            "p1",
            "Agent 1",
            std::slice::from_ref(&part),
            LockMode::Soft,
            12_000,
        );
        assert!(matches!(c3, ClaimResult::Claimed { .. }));

        // Soft lock allows another soft claim, but blocks an exclusive claim
        let c4 = locks.claim_at(
            "p1",
            "Agent 2",
            std::slice::from_ref(&part),
            LockMode::Soft,
            13_000,
        );
        assert!(matches!(c4, ClaimResult::Claimed { .. }));
        let c5 = locks.claim_at("p1", "Agent", &[part], LockMode::Exclusive, 14_000);
        assert!(matches!(c5, ClaimResult::Waiting { .. }));
    }

    #[tokio::test]
    async fn crew_registry_presence_and_resume_roundtrip() {
        let _perf = crate::tests::perf_gate().read().await;
        let dir = std::env::temp_dir().join(format!("kino-crew-test-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(ServiceConfig::new(&dir)).expect("open service");
        let crew = CrewRegistry::open(dir.join("agent"));
        let mut rx = svc.subscribe_events();

        let m1 =
            crew.register_or_touch(Some("sess-a"), None, None, Some("claude-code"), Some("p1"));
        let m2 = crew.register_or_touch(Some("sess-b"), None, None, Some("codex"), Some("p1"));
        assert_eq!(m1.name, "Agent");
        assert_eq!(m2.name, "Agent 1");
        assert_ne!(m1.color_index, m2.color_index);

        let p = crew.presence_start(
            &svc,
            &m1,
            Some("p1"),
            "edit",
            Some("s1"),
            Some("L1"),
            Some(1.5),
            Some("  fade the   title in "),
        );
        assert_eq!(p.running, 1);
        assert_eq!(p.why.as_deref(), Some("fade the title in"));
        let ev = rx.try_recv().expect("presence event emitted");
        assert_eq!(ev["type"], "presence");
        assert_eq!(ev["presence"]["activeTool"], "edit");

        // Finished calls are kept for the crew view, newest last, at most MAX_RECENT_CALLS.
        for n in 0..(MAX_RECENT_CALLS + 3) {
            crew.record_call(
                &m1,
                Some("p1"),
                "look",
                Some(&format!("pass {n}")),
                n % 2 == 0,
                None,
            );
        }
        let edit_data = json!({ "opsApplied": 4, "created": ["L1", "L2"] });
        crew.record_call(
            &m2,
            Some("p1"),
            "edit",
            None,
            false,
            call_result_line("edit", &edit_data),
        );
        let snap = crew.snapshot();
        assert_eq!(snap.calls.len(), MAX_RECENT_CALLS);
        let last = snap.calls.last().expect("a call");
        assert_eq!(
            (last.agent_id.as_str(), last.verb.as_str()),
            (m2.id.as_str(), "edit")
        );
        assert!(!last.ok && last.why.is_none());
        assert_eq!(last.result.as_deref(), Some("4 changes, 2 new"));
        let check_data = json!({ "counts": { "error": 1, "warn": 2 } });
        assert_eq!(
            call_result_line("check", &check_data).as_deref(),
            Some("1 error, 2 warnings")
        );
        assert_eq!(call_result_line("status", &check_data), None);
        assert_eq!(snap.live[0].why.as_deref(), Some("fade the title in"));

        // Legacy LivePresence JSON without model/role deserializes with None defaults.
        let mut legacy_json = serde_json::to_value(&snap.live[0]).expect("serialize presence");
        let obj = legacy_json.as_object_mut().expect("object");
        obj.remove("model");
        obj.remove("role");
        let legacy: LivePresence =
            serde_json::from_value(legacy_json).expect("deserialize legacy presence");
        assert_eq!(legacy.model, None);
        assert_eq!(legacy.role, None);
        let re_encoded = serde_json::to_value(&legacy).expect("re-encode legacy presence");
        assert!(re_encoded.get("model").is_none());
        assert!(re_encoded.get("role").is_none());

        let work_dir = dir.join("work");
        std::fs::create_dir_all(&work_dir).unwrap();
        let sess = AppSession {
            app: "claude-code".to_string(),
            session: "session-12345678".to_string(),
            folder: work_dir.to_string_lossy().into_owned(),
            pid: None,
            agent: Some("sess-a".to_string()),
            at: Utc::now().to_rfc3339(),
        };
        let resume = crew
            .remember_resume_session(&svc, "p1", Some(sess))
            .await
            .expect("remember resume");
        assert!(resume.possible);
        assert_eq!(resume.session.as_ref().unwrap().app, "claude-code");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
