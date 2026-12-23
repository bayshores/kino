//! Multi-agent swarm manager supporting concurrent mixed-provider workers per project.
//!
//! Persists the latest session per project atomically under `<data_dir>/agent/swarms/<id>.json`,
//! bounded to `MAX_SWARM_FILES` files with oldest-first eviction.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::SystemTime;

use chrono::Utc;
use kino_store::{ensure_private_dir, write_atomic};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use uuid::Uuid;

use crate::crew::fallback_agent_name;
use crate::providers::ProviderKind;
use crate::types::AgentError;

/// Maximum number of project swarm JSON files retained on disk (oldest deleted first).
pub const MAX_SWARM_FILES: usize = 50;

/// Byte caps for persisted worker text fields so session files stay bounded.
const MAX_SUMMARY_BYTES: usize = 512;
const MAX_OUTPUT_BYTES: usize = 16 * 1024;
const MAX_ERROR_BYTES: usize = 2 * 1024;
const MAX_GOAL_BYTES: usize = 8 * 1024;

/// Built-in worker role presets for a swarm roster.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmRolePreset {
    Director,
    Motion,
    Sound,
    Critic,
    Research,
}

impl SwarmRolePreset {
    /// All role presets in starter display order.
    pub const ALL: [SwarmRolePreset; 5] = [
        Self::Director,
        Self::Motion,
        Self::Sound,
        Self::Critic,
        Self::Research,
    ];

    /// Canonical wire identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Director => "director",
            Self::Motion => "motion",
            Self::Sound => "sound",
            Self::Critic => "critic",
            Self::Research => "research",
        }
    }

    /// Short human-readable role label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Director => "Director",
            Self::Motion => "Motion",
            Self::Sound => "Sound",
            Self::Critic => "Critic",
            Self::Research => "Research",
        }
    }

    /// Parse a role preset from a wire id or label (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "director" => Some(Self::Director),
            "motion" => Some(Self::Motion),
            "sound" => Some(Self::Sound),
            "critic" => Some(Self::Critic),
            "research" => Some(Self::Research),
            _ => None,
        }
    }

    /// Short plain ownership phrase used in starter rosters and worker prompts.
    pub const fn ownership_hint(self) -> &'static str {
        match self {
            Self::Director => "overall pacing, scene flow, and story continuity",
            Self::Motion => "visual layout, typography, animation, and transitions",
            Self::Sound => "music bed, beat sync, sound effects, and loudness",
            Self::Critic => "frame checks, defect review, and notes on weak spots",
            Self::Research => "references, media options, and brief grounding",
        }
    }
}

/// Requested configuration for one worker slot in a swarm session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmWorkerSpec {
    pub id: String,
    pub role: String,
    pub provider: ProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub focus: String,
}

/// Lifecycle state for one worker in a swarm session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmWorkerStatus {
    #[default]
    Queued,
    Running,
    Paused,
    Done,
    Failed,
    Stopped,
}

impl SwarmWorkerStatus {
    /// True while the worker has not yet reached a terminal state.
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Paused)
    }

    const fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Stopped)
    }
}

/// Runtime state and latest output for one swarm worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmWorkerState {
    pub spec: SwarmWorkerSpec,
    pub agent_name: String,
    pub status: SwarmWorkerStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

/// Persisted snapshot of one project's latest swarm session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwarmSession {
    pub id: String,
    pub project_id: String,
    pub goal: String,
    pub created_at: String,
    pub workers: Vec<SwarmWorkerState>,
}

fn sanitize_no_em_dash(text: &str) -> String {
    text.replace('\u{2014}', ", ")
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let cut = text.floor_char_boundary(max_bytes);
    text[..cut].to_string()
}

/// Turn a free-form project goal and swarm roster into a focused, non-overlapping prompt
/// for `spec`. Lists teammates so workers coordinate via `status`/`notes` and respect locks.
pub fn build_worker_prompt(
    goal: &str,
    spec: &SwarmWorkerSpec,
    all_specs: &[SwarmWorkerSpec],
) -> String {
    let clean_goal = sanitize_no_em_dash(goal.trim());
    let role_label = SwarmRolePreset::parse(&spec.role)
        .map(SwarmRolePreset::label)
        .unwrap_or_else(|| spec.role.trim());
    let role_hint = SwarmRolePreset::parse(&spec.role).map(SwarmRolePreset::ownership_hint);
    let clean_focus = sanitize_no_em_dash(spec.focus.trim());

    let mut lines = Vec::new();
    lines.push(format!(
        "You are the {role_label} worker on a kino swarm ({}).",
        spec.provider.label()
    ));
    if let Some(model) = spec.model.as_deref().filter(|m| !m.trim().is_empty()) {
        lines.push(format!("Model: {}.", sanitize_no_em_dash(model.trim())));
    }
    if let Some(effort) = spec.effort.as_deref().filter(|e| !e.trim().is_empty()) {
        lines.push(format!("Effort: {}.", sanitize_no_em_dash(effort.trim())));
    }

    lines.push(String::new());
    lines.push(format!("Goal: {clean_goal}"));
    if !clean_focus.is_empty() {
        lines.push(format!("Your focus: {clean_focus}"));
    } else if let Some(hint) = role_hint {
        lines.push(format!("Your focus: {hint}."));
    }
    if let Some(hint) = role_hint
        && !clean_focus.is_empty()
    {
        lines.push(format!("Role boundary: {hint}."));
    }

    let peers: Vec<&SwarmWorkerSpec> = all_specs
        .iter()
        .filter(|other| other.id != spec.id)
        .collect();
    if !peers.is_empty() {
        lines.push(String::new());
        lines.push("Other workers on this swarm (do not overwrite their work):".to_string());
        for peer in peers {
            let peer_role = SwarmRolePreset::parse(&peer.role)
                .map(SwarmRolePreset::label)
                .unwrap_or_else(|| peer.role.trim());
            let model_tag = peer
                .model
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(|m| format!(" / {}", sanitize_no_em_dash(m)))
                .unwrap_or_default();
            let peer_focus = sanitize_no_em_dash(peer.focus.trim());
            lines.push(format!(
                "- {peer_role} ({}{model_tag}): {peer_focus}",
                peer.provider.label()
            ));
        }
    }

    lines.push(String::new());
    lines.push(
        "Coordination rules: call status first, leave handoffs and conflicts in notes, respect scene and layer locks, and keep edits strictly inside your focus.".to_string(),
    );
    lines.push(
        "When done, summarize what you changed and any open items for the rest of the swarm."
            .to_string(),
    );

    sanitize_no_em_dash(&lines.join("\n"))
}

/// Build a 3-slot starter roster (`Director`, `Motion`, `Sound`) cycling across `available`.
/// Returns an empty list when no providers are installed.
pub fn default_roster_for_providers(available: &[ProviderKind]) -> Vec<SwarmWorkerSpec> {
    if available.is_empty() {
        return Vec::new();
    }
    let presets = [
        SwarmRolePreset::Director,
        SwarmRolePreset::Motion,
        SwarmRolePreset::Sound,
    ];
    presets
        .iter()
        .enumerate()
        .map(|(idx, preset)| SwarmWorkerSpec {
            id: preset.as_str().to_string(),
            role: preset.as_str().to_string(),
            provider: available[idx % available.len()],
            model: None,
            effort: None,
            focus: preset.ownership_hint().to_string(),
        })
        .collect()
}

/// Sanitize a project ID into a safe single filename stem (no separators or traversal).
fn sanitize_project_filename(project_id: &str) -> String {
    let trimmed = project_id.trim();
    let mut safe = true;
    let cleaned: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                safe = false;
                '_'
            }
        })
        .collect();
    let stripped = cleaned.trim_matches('_');
    if safe && !stripped.is_empty() && stripped.len() <= 64 {
        return format!("{stripped}.json");
    }
    let digest = Sha256::digest(trimmed.as_bytes());
    let short_hash: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    let prefix: String = stripped.chars().take(48).collect();
    let stem = if prefix.is_empty() {
        format!("project-{short_hash}")
    } else {
        format!("{prefix}-{short_hash}")
    };
    format!("{stem}.json")
}

/// Pairs each worker id with its cancellation signal receiver.
pub type WorkerCancelReceivers = Vec<(String, watch::Receiver<bool>)>;

/// Persistent manager for per-project multi-agent swarm sessions and cancel handles.
pub struct SwarmManager {
    swarms_dir: PathBuf,
    sessions: RwLock<HashMap<String, SwarmSession>>,
    cancels: RwLock<HashMap<(String, String), watch::Sender<bool>>>,
}

impl SwarmManager {
    /// Create a swarm manager persisting files under `<data_dir>/agent/swarms`.
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            swarms_dir: data_dir.join("agent").join("swarms"),
            sessions: RwLock::new(HashMap::new()),
            cancels: RwLock::new(HashMap::new()),
        }
    }

    fn session_path(&self, project_id: &str) -> PathBuf {
        self.swarms_dir.join(sanitize_project_filename(project_id))
    }

    /// Create and persist a new swarm session for `project_id`, returning the session
    /// alongside one `(worker_id, cancel_rx)` pair per worker slot.
    pub fn create_session(
        &self,
        project_id: &str,
        goal: &str,
        specs: Vec<SwarmWorkerSpec>,
    ) -> Result<(SwarmSession, WorkerCancelReceivers), AgentError> {
        let project_id = project_id.trim();
        if project_id.is_empty() {
            return Err(AgentError::InvalidInput(
                "Swarm project id cannot be empty.".to_string(),
            ));
        }
        let goal = truncate_utf8(&sanitize_no_em_dash(goal.trim()), MAX_GOAL_BYTES);
        if goal.is_empty() {
            return Err(AgentError::InvalidInput(
                "Swarm goal cannot be empty.".to_string(),
            ));
        }
        if specs.is_empty() {
            return Err(AgentError::InvalidInput(
                "Swarm session requires at least one worker.".to_string(),
            ));
        }

        let mut seen_ids = HashSet::new();
        for spec in &specs {
            let wid = spec.id.trim();
            if wid.is_empty() {
                return Err(AgentError::InvalidInput(
                    "Swarm worker id cannot be empty.".to_string(),
                ));
            }
            if !seen_ids.insert(wid.to_string()) {
                return Err(AgentError::InvalidInput(format!(
                    "Duplicate swarm worker id \"{wid}\"."
                )));
            }
        }

        // Cancel any lingering handles from an earlier session on this project.
        {
            let mut cancels = self.cancels.write().expect("swarm cancels lock poisoned");
            let old_keys: Vec<(String, String)> = cancels
                .keys()
                .filter(|(pid, _)| pid == project_id)
                .cloned()
                .collect();
            for key in old_keys {
                if let Some(tx) = cancels.remove(&key) {
                    let _ = tx.send(true);
                }
            }
        }

        let mut workers = Vec::with_capacity(specs.len());
        let mut receivers = Vec::with_capacity(specs.len());
        {
            let mut cancels = self.cancels.write().expect("swarm cancels lock poisoned");
            for (idx, mut spec) in specs.into_iter().enumerate() {
                spec.id = spec.id.trim().to_string();
                spec.role = spec.role.trim().to_string();
                spec.focus = sanitize_no_em_dash(spec.focus.trim());
                let (tx, rx) = watch::channel(false);
                cancels.insert((project_id.to_string(), spec.id.clone()), tx);
                receivers.push((spec.id.clone(), rx));
                workers.push(SwarmWorkerState {
                    spec,
                    agent_name: fallback_agent_name(idx),
                    status: SwarmWorkerStatus::Queued,
                    summary: None,
                    output: None,
                    error: None,
                    started_at: None,
                    finished_at: None,
                });
            }
        }

        let session = SwarmSession {
            id: Uuid::new_v4().simple().to_string()[..12].to_string(),
            project_id: project_id.to_string(),
            goal,
            created_at: Utc::now().to_rfc3339(),
            workers,
        };

        self.save_session(&session)?;
        self.prune_old_files();
        self.cache_session(session.clone());
        Ok((session, receivers))
    }

    /// Update one worker's status and optional summary/output/error text, then persist atomically.
    pub fn update_worker_status(
        &self,
        project_id: &str,
        worker_id: &str,
        status: SwarmWorkerStatus,
        summary: Option<&str>,
        output: Option<&str>,
        error: Option<&str>,
    ) -> Option<SwarmSession> {
        let mut session = self.load_session(project_id)?;
        let now = Utc::now().to_rfc3339();
        let worker = session
            .workers
            .iter_mut()
            .find(|w| w.spec.id == worker_id)?;

        worker.status = status;
        if status == SwarmWorkerStatus::Running && worker.started_at.is_none() {
            worker.started_at = Some(now.clone());
        }
        if status.is_terminal() {
            if worker.finished_at.is_none() {
                worker.finished_at = Some(now);
            }
            let mut cancels = self.cancels.write().expect("swarm cancels lock poisoned");
            cancels.remove(&(project_id.to_string(), worker_id.to_string()));
        }
        if let Some(s) = summary {
            worker.summary = Some(truncate_utf8(
                &sanitize_no_em_dash(s.trim()),
                MAX_SUMMARY_BYTES,
            ));
        }
        if let Some(o) = output {
            worker.output = Some(truncate_utf8(o, MAX_OUTPUT_BYTES));
        }
        if let Some(e) = error {
            worker.error = Some(truncate_utf8(
                &sanitize_no_em_dash(e.trim()),
                MAX_ERROR_BYTES,
            ));
        }

        let _ = self.save_session(&session);
        self.cache_session(session.clone());
        Some(session)
    }

    /// Cancel one worker by id, signaling its watch handle and marking it `Stopped`.
    pub fn cancel_worker(&self, project_id: &str, worker_id: &str) -> bool {
        let signaled = {
            let mut cancels = self.cancels.write().expect("swarm cancels lock poisoned");
            if let Some(tx) = cancels.remove(&(project_id.to_string(), worker_id.to_string())) {
                let _ = tx.send(true);
                true
            } else {
                false
            }
        };

        let mut marked_stopped = false;
        if let Some(mut session) = self.load_session(project_id)
            && let Some(worker) = session.workers.iter_mut().find(|w| w.spec.id == worker_id)
            && worker.status.is_active()
        {
            worker.status = SwarmWorkerStatus::Stopped;
            worker.finished_at = Some(Utc::now().to_rfc3339());
            marked_stopped = true;
            let _ = self.save_session(&session);
            self.cache_session(session);
        }

        signaled || marked_stopped
    }

    /// Cancel every active worker on `project_id`, returning how many workers were cancelled.
    pub fn cancel_all(&self, project_id: &str) -> usize {
        let mut cancelled_ids = HashSet::new();
        {
            let mut cancels = self.cancels.write().expect("swarm cancels lock poisoned");
            let keys: Vec<(String, String)> = cancels
                .keys()
                .filter(|(pid, _)| pid == project_id)
                .cloned()
                .collect();
            for key in keys {
                if let Some(tx) = cancels.remove(&key) {
                    let _ = tx.send(true);
                    cancelled_ids.insert(key.1);
                }
            }
        }

        if let Some(mut session) = self.load_session(project_id) {
            let now = Utc::now().to_rfc3339();
            let mut changed = false;
            for worker in &mut session.workers {
                if worker.status.is_active() {
                    worker.status = SwarmWorkerStatus::Stopped;
                    worker.finished_at = Some(now.clone());
                    cancelled_ids.insert(worker.spec.id.clone());
                    changed = true;
                }
            }
            if changed {
                let _ = self.save_session(&session);
                self.cache_session(session);
            }
        }

        cancelled_ids.len()
    }

    /// Return the project's latest session only if at least one worker is still active.
    pub fn active_session(&self, project_id: &str) -> Option<SwarmSession> {
        let session = self.load_session(project_id)?;
        session
            .workers
            .iter()
            .any(|w| w.status.is_active())
            .then_some(session)
    }

    /// Return the latest persisted swarm session for `project_id` (active or finished).
    pub fn list_recent_summaries(&self, project_id: &str) -> Option<SwarmSession> {
        self.load_session(project_id)
    }

    fn load_session(&self, project_id: &str) -> Option<SwarmSession> {
        {
            let guard = self.sessions.read().expect("swarm sessions lock poisoned");
            if let Some(existing) = guard.get(project_id) {
                return Some(existing.clone());
            }
        }
        let path = self.session_path(project_id);
        let bytes = std::fs::read(path).ok()?;
        let parsed: SwarmSession = serde_json::from_slice(&bytes).ok()?;
        self.cache_session(parsed.clone());
        Some(parsed)
    }

    fn save_session(&self, session: &SwarmSession) -> Result<(), AgentError> {
        ensure_private_dir(&self.swarms_dir)?;
        let bytes = serde_json::to_vec_pretty(session)
            .map_err(|e| AgentError::Internal(format!("failed to serialize swarm session: {e}")))?;
        write_atomic(&self.session_path(&session.project_id), &bytes)?;
        Ok(())
    }

    fn cache_session(&self, session: SwarmSession) {
        let mut guard = self.sessions.write().expect("swarm sessions lock poisoned");
        guard.insert(session.project_id.clone(), session);
        if guard.len() > MAX_SWARM_FILES {
            let oldest = guard
                .iter()
                .min_by(|a, b| a.1.created_at.cmp(&b.1.created_at))
                .map(|(k, _)| k.clone());
            if let Some(key) = oldest {
                guard.remove(&key);
            }
        }
    }

    fn prune_old_files(&self) {
        prune_swarm_dir(&self.swarms_dir, MAX_SWARM_FILES);
    }
}

fn prune_swarm_dir(dir: &Path, max_files: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, SystemTime)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let meta = entry.metadata().ok()?;
            if !meta.is_file() || path.extension().and_then(|e| e.to_str()) != Some("json") {
                return None;
            }
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            Some((path, mtime))
        })
        .collect();
    if files.len() <= max_files {
        return;
    }
    files.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let remove_count = files.len() - max_files;
    for (path, _) in files.into_iter().take(remove_count) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("kino-swarm-test-{tag}-{}", Uuid::new_v4()))
    }

    #[test]
    fn role_presets_and_default_roster_cycle_cleanly() {
        for preset in SwarmRolePreset::ALL {
            assert_eq!(SwarmRolePreset::parse(preset.as_str()), Some(preset));
            assert_eq!(SwarmRolePreset::parse(preset.label()), Some(preset));
            assert!(!preset.ownership_hint().contains('\u{2014}'));
        }
        assert_eq!(SwarmRolePreset::parse("unknown"), None);

        assert!(default_roster_for_providers(&[]).is_empty());

        let one = default_roster_for_providers(&[ProviderKind::Codex]);
        assert_eq!(one.len(), 3);
        assert!(one.iter().all(|s| s.provider == ProviderKind::Codex));
        assert_eq!(one[0].role, "director");
        assert_eq!(one[1].role, "motion");
        assert_eq!(one[2].role, "sound");

        let mixed = default_roster_for_providers(&[
            ProviderKind::ClaudeCode,
            ProviderKind::Codex,
            ProviderKind::Agy,
        ]);
        assert_eq!(mixed[0].provider, ProviderKind::ClaudeCode);
        assert_eq!(mixed[1].provider, ProviderKind::Codex);
        assert_eq!(mixed[2].provider, ProviderKind::Agy);
    }

    #[test]
    fn build_worker_prompt_coordinates_and_avoids_em_dashes() {
        let specs = vec![
            SwarmWorkerSpec {
                id: "w1".to_string(),
                role: "director".to_string(),
                provider: ProviderKind::ClaudeCode,
                model: Some("opus".to_string()),
                effort: Some("high".to_string()),
                focus: "Pace the 30s intro".to_string(),
            },
            SwarmWorkerSpec {
                id: "w2".to_string(),
                role: "sound".to_string(),
                provider: ProviderKind::Codex,
                model: None,
                effort: None,
                focus: "Sync hits to the beat".to_string(),
            },
        ];
        let prompt =
            build_worker_prompt("Launch teaser \u{2014} crisp and bold", &specs[0], &specs);
        assert!(!prompt.contains('\u{2014}'));
        assert!(prompt.contains("Director"));
        assert!(prompt.contains("Claude Code"));
        assert!(prompt.contains("Model: opus."));
        assert!(prompt.contains("Effort: high."));
        assert!(prompt.contains("Pace the 30s intro"));
        assert!(prompt.contains("Sound (Codex): Sync hits to the beat"));
        assert!(prompt.contains("status"));
        assert!(prompt.contains("notes"));
        assert!(prompt.contains("locks"));
    }

    #[test]
    fn swarm_session_persistence_cancel_worker_and_cancel_all() {
        let dir = temp_dir("lifecycle");
        let mgr = SwarmManager::new(dir.clone());
        let specs = vec![
            SwarmWorkerSpec {
                id: "director".to_string(),
                role: "director".to_string(),
                provider: ProviderKind::ClaudeCode,
                model: Some("sonnet".to_string()),
                effort: None,
                focus: "Story flow".to_string(),
            },
            SwarmWorkerSpec {
                id: "motion".to_string(),
                role: "motion".to_string(),
                provider: ProviderKind::Codex,
                model: None,
                effort: Some("medium".to_string()),
                focus: "Type and transitions".to_string(),
            },
            SwarmWorkerSpec {
                id: "sound".to_string(),
                role: "sound".to_string(),
                provider: ProviderKind::Agy,
                model: None,
                effort: None,
                focus: "Beat sync and SFX".to_string(),
            },
        ];

        let (session, rxs) = mgr
            .create_session("proj-alpha", "Build a 30s launch cut", specs)
            .expect("create session");
        assert_eq!(session.workers.len(), 3);
        assert_eq!(rxs.len(), 3);
        assert!(mgr.active_session("proj-alpha").is_some());

        let updated = mgr
            .update_worker_status(
                "proj-alpha",
                "director",
                SwarmWorkerStatus::Running,
                Some("Reviewing storyboard"),
                None,
                None,
            )
            .expect("update director");
        assert!(updated.workers[0].started_at.is_some());
        assert_eq!(updated.workers[0].status, SwarmWorkerStatus::Running);

        // Cancel one worker: only its watch receiver fires and its status becomes Stopped.
        assert!(mgr.cancel_worker("proj-alpha", "motion"));
        assert!(*rxs[1].1.borrow());
        assert!(!*rxs[0].1.borrow());
        assert!(!*rxs[2].1.borrow());
        assert!(!mgr.cancel_worker("proj-alpha", "missing"));

        // Mark director done, leaving only sound active.
        mgr.update_worker_status(
            "proj-alpha",
            "director",
            SwarmWorkerStatus::Done,
            Some("Storyboard locked"),
            Some("3 scenes planned"),
            None,
        )
        .expect("finish director");

        // Cancel all stops remaining active worker (sound).
        assert_eq!(mgr.cancel_all("proj-alpha"), 1);
        assert!(*rxs[2].1.borrow());
        assert!(mgr.active_session("proj-alpha").is_none());

        // Reload from disk in a fresh SwarmManager and verify persistence round-trip.
        let reloaded = SwarmManager::new(dir.clone())
            .list_recent_summaries("proj-alpha")
            .expect("reloaded summary");
        assert_eq!(reloaded.id, session.id);
        assert_eq!(reloaded.workers[0].status, SwarmWorkerStatus::Done);
        assert_eq!(reloaded.workers[1].status, SwarmWorkerStatus::Stopped);
        assert_eq!(reloaded.workers[2].status, SwarmWorkerStatus::Stopped);
        assert_eq!(
            reloaded.workers[0].summary.as_deref(),
            Some("Storyboard locked")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_project_filename_blocks_path_traversal() {
        let safe_name = sanitize_project_filename("../../etc/passwd");
        assert!(!safe_name.contains('/'));
        assert!(!safe_name.contains('\\'));
        assert!(!safe_name.contains(".."));
        assert!(safe_name.ends_with(".json"));
        assert_eq!(sanitize_project_filename("proj-42"), "proj-42.json");
        assert_ne!(
            sanitize_project_filename("a/b"),
            sanitize_project_filename("a_b")
        );
    }

    #[test]
    fn prune_swarm_dir_evicts_oldest_first() {
        let dir = temp_dir("prune");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        for name in ["a.json", "b.json", "c.json"] {
            std::fs::write(dir.join(name), b"{}").expect("write file");
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        prune_swarm_dir(&dir, 2);
        let mut kept: Vec<String> = std::fs::read_dir(&dir)
            .expect("read dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        kept.sort();
        assert_eq!(kept, vec!["b.json", "c.json"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
