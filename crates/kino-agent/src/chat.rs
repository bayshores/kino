//! Per-project chat thread persistence, streaming chunks, tool-call summaries,
//! mention/routing state, permission approval records, active run cancellation handles,
//! and SSE/WS-ready event emission via `AgentService::emit_event()`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use chrono::{DateTime, Local, Utc};
use kino_store::{ensure_private_dir, write_atomic};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use crate::AgentService;
use crate::crew::fallback_agent_name;
use crate::providers::{ChatStreamEvent, NoteReceiver, ProviderKind};
use crate::types::AgentError;

/// Maximum messages persisted per chat thread.
pub const MAX_MESSAGES_KEPT: usize = 200;

/// Maximum cumulative message bytes kept per chat thread (256 KB).
pub const MAX_CHAT_TEXT_BYTES: usize = 256 * 1024;

/// Maximum single message byte length (8 KB).
pub const MAX_MESSAGE_BYTES: usize = 8_000;

/// Maximum number of chat folders retained on disk.
pub const MAX_CHAT_FOLDERS: usize = 100;

/// Maximum number of idle chat threads cached in memory.
const MAX_IDLE_CHATS_IN_MEMORY: usize = 20;

/// Maximum queued follow-up prompts kept per chat thread.
pub const MAX_QUEUED_MESSAGES: usize = 20;

/// Maximum messages included in a dashboard snapshot.
const SNAPSHOT_MESSAGES_SHOWN: usize = 50;

/// Author role of a persisted chat message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    User,
    Agent,
    System,
}

/// Compact summary of one tool call executed during an agent message/turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallSummary {
    pub name: String,
    pub status: String,
    /// The agent's own one-line reason for the call, when it gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// What the call touches: a command, path, pattern, query or URL (secrets masked).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

/// The turn's calls that reached a macOS-guarded place (Downloads, Music, Google Drive...).
fn calls_reaching_protected_places(calls: &[ToolCallSummary]) -> Vec<ToolCallSummary> {
    calls
        .iter()
        .filter(|call| {
            call.target
                .as_deref()
                .is_some_and(|target| !crate::tool_target::protected_places(target).is_empty())
        })
        .cloned()
        .collect()
}

/// Keeps a finished turn's guarded-place calls on its last agent message, so the chat can still
/// say which places the agent opened after the live step list is gone.
fn keep_reached_calls(messages: &mut [ChatMessage], reached: Vec<ToolCallSummary>) {
    if reached.is_empty() {
        return;
    }
    let turn = messages
        .iter()
        .rposition(|m| m.role == ChatRole::User)
        .map_or(0, |i| i + 1);
    if let Some(last) = messages[turn..]
        .iter_mut()
        .rev()
        .find(|m| m.role == ChatRole::Agent && m.tool_calls.is_empty())
    {
        last.tool_calls = reached;
    }
}

/// Resolution status of a chat permission request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionStatus {
    Pending,
    Approved,
    Denied,
    Cancelled,
}

/// Persisted permission request/approval record attached to a chat thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRecord {
    pub id: String,
    pub tool_name: String,
    pub kind: String,
    pub summary: String,
    pub status: PermissionStatus,
    pub always: bool,
    pub requested_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Routing target parsed from `@mentions` and short-code references in a user message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MentionRoute {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_provider: Option<ProviderKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
}

/// Lifecycle state of a chat's active provider turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRunState {
    #[default]
    Idle,
    Starting,
    Running,
    Ended,
    Failed,
    Cancelled,
}

impl ChatRunState {
    pub const fn is_alive(self) -> bool {
        matches!(self, Self::Starting | Self::Running)
    }
}

/// Single persisted message in a chat thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    pub role: ChatRole,
    pub text: String,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallSummary>,
    /// Project revision saved when the user sent this message, for rewind checkpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_rev: Option<u64>,
}

/// A prompt queued by the user to run automatically after the active agent turn ends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessage {
    pub id: String,
    pub text: String,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_time_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_ms: Option<(i64, i64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spot: Option<(i64, i64)>,
}

impl QueuedMessage {
    pub fn frame_time_secs(&self) -> Option<f64> {
        self.frame_time_ms.map(|ms| ms as f64 / 1000.0)
    }

    pub fn range_secs(&self) -> Option<(f64, f64)> {
        self.range_ms
            .map(|(a, b)| (a as f64 / 1000.0, b as f64 / 1000.0))
    }
}

/// Full persisted chat thread stored at `<data_dir>/agent/chat/<id>/chat.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatThread {
    pub version: u32,
    pub id: String,
    pub app: ProviderKind,
    #[serde(default)]
    pub session: Option<String>,
    pub agent_session: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub messages: Vec<ChatMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued: Vec<QueuedMessage>,
    #[serde(default)]
    pub permissions: Vec<PermissionRecord>,
    #[serde(default)]
    pub routing: MentionRoute,
    #[serde(default)]
    pub state: ChatRunState,
    #[serde(default)]
    pub active_tool: Option<String>,
    #[serde(default)]
    pub streaming_words: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub last_reply: Option<String>,
    #[serde(default)]
    pub waiting: usize,
    #[serde(default = "default_one")]
    pub next_message: u64,
    #[serde(default = "default_one")]
    pub next_permission: u64,
    #[serde(default = "default_one")]
    pub next_queued: u64,
    /// In-memory tool calls observed during the active turn (never persisted to disk).
    #[serde(skip)]
    pub live_tools: Vec<ToolCallSummary>,
    /// Unix timestamp (ms) when the current turn started (in-memory only).
    #[serde(skip)]
    pub run_started_at_ms: Option<i64>,
}

/// Formats an RFC 3339 timestamp string in the user's local clock (e.g. `10:43 PM`).
/// Falls back to the raw `HH:MM` slice if parsing fails.
pub fn format_local_time(iso: &str) -> String {
    if let Ok(dt) = DateTime::parse_from_rfc3339(iso.trim()) {
        return dt.with_timezone(&Local).format("%-I:%M %p").to_string();
    }
    if let Some(t_pos) = iso.find('T') {
        let after_t = &iso[t_pos + 1..];
        if after_t.len() >= 5 {
            return after_t[..5].to_string();
        }
    }
    iso.chars().take(16).collect()
}

fn default_one() -> u64 {
    1
}

/// Compact snapshot emitted on SSE/WS events and returned by dashboard state endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSnapshot {
    pub id: String,
    pub app: ProviderKind,
    pub label: String,
    pub project_id: Option<String>,
    pub state: ChatRunState,
    pub active_tool: Option<String>,
    pub streaming_words: String,
    pub error: Option<String>,
    pub waiting: usize,
    pub routing: MentionRoute,
    pub pending_permissions: Vec<PermissionRecord>,
    pub messages: Vec<ChatMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued: Vec<QueuedMessage>,
    pub updated_at: String,
}

impl ChatThread {
    /// Build a compact dashboard-ready snapshot of this thread.
    pub fn snapshot(&self) -> ChatSnapshot {
        let start = self.messages.len().saturating_sub(SNAPSHOT_MESSAGES_SHOWN);
        let pending_permissions = self
            .permissions
            .iter()
            .filter(|p| p.status == PermissionStatus::Pending)
            .cloned()
            .collect();
        ChatSnapshot {
            id: self.id.clone(),
            app: self.app,
            label: self.app.label().to_string(),
            project_id: self.project_id.clone(),
            state: self.state,
            active_tool: if self.state.is_alive() {
                self.active_tool.clone()
            } else {
                None
            },
            streaming_words: if self.state.is_alive() {
                self.streaming_words.clone()
            } else {
                String::new()
            },
            error: self.error.clone(),
            waiting: self.waiting,
            routing: self.routing.clone(),
            pending_permissions,
            messages: self.messages[start..].to_vec(),
            queued: self.queued.clone(),
            updated_at: self.updated_at.clone(),
        }
    }

    fn enforce_bounds(&mut self) {
        if self.messages.len() > MAX_MESSAGES_KEPT {
            let drop_n = self.messages.len() - MAX_MESSAGES_KEPT;
            self.messages.drain(..drop_n);
        }
        if self.queued.len() > MAX_QUEUED_MESSAGES {
            let drop_n = self.queued.len() - MAX_QUEUED_MESSAGES;
            self.queued.drain(..drop_n);
        }
        let mut total_bytes: usize = self.messages.iter().map(|m| m.text.len()).sum();
        while total_bytes > MAX_CHAT_TEXT_BYTES && self.messages.len() > 1 {
            let removed = self.messages.remove(0);
            total_bytes = total_bytes.saturating_sub(removed.text.len());
        }
    }
}

/// Extract `@mentions` (such as `@claude`, `@codex`, `@agy`, `@agent`) from message text.
pub fn parse_mentions(text: &str) -> Vec<String> {
    let re = Regex::new(r"(?:^|\s)@([A-Za-z0-9_-]{1,32})").expect("valid mention regex");
    let mut out = Vec::new();
    for caps in re.captures_iter(text) {
        if let Some(m) = caps.get(1) {
            let token = m.as_str().to_string();
            if !out.contains(&token) {
                out.push(token);
            }
        }
    }
    out
}

/// Parse routing hints (`@provider`, `@agent`, `s1`, `L1`) from a user message.
pub fn resolve_routing(text: &str, default_provider: ProviderKind) -> MentionRoute {
    let mentions = parse_mentions(text);
    let mut target_provider = Some(default_provider);
    let mut target_agent = None;

    for mention in &mentions {
        if let Some(kind) = ProviderKind::parse(mention) {
            target_provider = Some(kind);
        } else if mention.to_ascii_lowercase().starts_with("agent") {
            target_agent = Some(mention.clone());
        }
    }

    let scene_ref = Regex::new(r"\b(s\d+)\b")
        .ok()
        .and_then(|re| re.captures(text))
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string());
    let layer_ref = Regex::new(r"\b(L\d+)\b")
        .ok()
        .and_then(|re| re.captures(text))
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string());

    MentionRoute {
        target_agent,
        target_provider,
        scene_ref,
        layer_ref,
        mentions,
    }
}

/// Active Tokio cancellation handle pair for a running chat turn.
#[derive(Debug, Clone)]
pub struct RunCancelHandle {
    tx: watch::Sender<bool>,
    /// The running app and its ear for live notes, when it can hear the person mid-turn.
    notes: Option<(ProviderKind, mpsc::UnboundedSender<String>)>,
}

impl RunCancelHandle {
    pub fn new() -> (Self, watch::Receiver<bool>) {
        let (tx, rx) = watch::channel(false);
        (Self { tx, notes: None }, rx)
    }

    /// Signal cancellation to any active provider turn listening on the receiver.
    pub fn cancel(&self) {
        let _ = self.tx.send(true);
    }

    /// Return true once cancellation has been signaled.
    pub fn is_cancelled(&self) -> bool {
        *self.tx.borrow()
    }
}

fn validate_chat_id(chat_id: &str) -> Result<(), AgentError> {
    let valid = !chat_id.is_empty()
        && chat_id.len() <= 32
        && chat_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if !valid {
        return Err(AgentError::InvalidInput(format!(
            "Invalid chat id \"{chat_id}\"."
        )));
    }
    Ok(())
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let cut = text.floor_char_boundary(max_bytes);
    text[..cut].to_string()
}

/// Persistent manager for per-project chat threads, streaming chunks, permissions,
/// and active Tokio run cancellation handles.
#[derive(Clone)]
pub struct ChatManager {
    chat_dir: PathBuf,
    threads: Arc<RwLock<HashMap<String, ChatThread>>>,
    active_cancels: Arc<RwLock<HashMap<String, (u64, RunCancelHandle)>>>,
    next_run_id: Arc<AtomicU64>,
}

impl ChatManager {
    /// Create a chat manager rooted at `<data_dir>/agent/chat`.
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        Self {
            chat_dir: data_dir.as_ref().join("agent").join("chat"),
            threads: Arc::new(RwLock::new(HashMap::new())),
            active_cancels: Arc::new(RwLock::new(HashMap::new())),
            next_run_id: Arc::new(AtomicU64::new(1)),
        }
    }

    fn thread_folder(&self, chat_id: &str) -> PathBuf {
        self.chat_dir.join(chat_id)
    }

    fn thread_file(&self, chat_id: &str) -> PathBuf {
        self.thread_folder(chat_id).join("chat.json")
    }

    /// Create a new persisted chat thread, optionally attached to `project_id`.
    pub async fn create_thread(
        &self,
        svc: &AgentService,
        app: ProviderKind,
        project_id: Option<&str>,
    ) -> Result<ChatThread, AgentError> {
        let raw = Uuid::new_v4().simple().to_string();
        let id = raw[..12].to_string();
        let now = Utc::now().to_rfc3339();
        let folder = self.thread_folder(&id);
        ensure_private_dir(&folder.join("work"))?;

        let thread = ChatThread {
            version: 1,
            id: id.clone(),
            app,
            session: None,
            agent_session: Uuid::new_v4().simple().to_string(),
            project_id: project_id.map(ToOwned::to_owned),
            created_at: now.clone(),
            updated_at: now,
            messages: Vec::new(),
            queued: Vec::new(),
            permissions: Vec::new(),
            routing: MentionRoute {
                target_provider: Some(app),
                ..MentionRoute::default()
            },
            state: ChatRunState::Idle,
            active_tool: None,
            streaming_words: String::new(),
            error: None,
            last_reply: None,
            waiting: 0,
            next_message: 1,
            next_permission: 1,
            next_queued: 1,
            live_tools: Vec::new(),
            run_started_at_ms: None,
        };

        self.save_thread(&thread)?;
        self.cache_thread(thread.clone());
        self.trim_disk_folders();

        if let Some(pid) = project_id {
            self.link_project_state(svc, pid, &thread.id).await?;
        }
        self.emit_chat_event(svc, &thread, None);
        Ok(thread)
    }

    /// Load a chat thread from memory or disk.
    pub fn load_thread(&self, chat_id: &str) -> Result<Option<ChatThread>, AgentError> {
        validate_chat_id(chat_id)?;
        {
            let guard = self.threads.read().expect("chat threads lock poisoned");
            if let Some(existing) = guard.get(chat_id) {
                return Ok(Some(existing.clone()));
            }
        }
        let path = self.thread_file(chat_id);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(AgentError::Io(err)),
        };
        let mut parsed: ChatThread = serde_json::from_slice(&bytes)
            .map_err(|e| AgentError::Internal(format!("corrupt chat thread {chat_id}: {e}")))?;
        parsed.enforce_bounds();
        self.cache_thread(parsed.clone());
        Ok(Some(parsed))
    }

    /// Look up the chat thread linked to `project_id` in its persisted `AgentState`.
    pub async fn thread_for_project(
        &self,
        svc: &AgentService,
        project_id: &str,
    ) -> Result<Option<ChatThread>, AgentError> {
        let state = svc.agent_state().read(project_id).await?;
        let chat_id = state
            .extra
            .get("chat")
            .and_then(|c| c.get("id"))
            .and_then(Value::as_str);
        match chat_id {
            Some(id) => self.load_thread(id),
            None => Ok(None),
        }
    }

    /// Attach an existing chat thread to `project_id` and persist the link.
    pub async fn attach_project(
        &self,
        svc: &AgentService,
        chat_id: &str,
        project_id: &str,
    ) -> Result<ChatThread, AgentError> {
        let mut thread = self.require_thread(chat_id)?;
        thread.project_id = Some(project_id.to_string());
        thread.updated_at = Utc::now().to_rfc3339();
        self.save_thread(&thread)?;
        self.cache_thread(thread.clone());
        self.link_project_state(svc, project_id, &thread.id).await?;
        self.emit_chat_event(svc, &thread, None);
        Ok(thread)
    }

    /// Switch a thread's provider and/or reset its CLI session id safely.
    /// Always clears `thread.session` when switching providers (to prevent cross-provider
    /// `--resume` errors) or when `reset_session` is true (for fresh-session token savings).
    pub fn switch_thread_provider_or_session(
        &self,
        svc: &AgentService,
        thread_id: &str,
        new_provider: ProviderKind,
        reset_session: bool,
        system_note: Option<&str>,
    ) -> Result<ChatThread, AgentError> {
        let mut thread = self.require_thread(thread_id)?;
        let old_app = thread.app;
        thread.app = new_provider;
        thread.routing.target_provider = None;
        if reset_session || old_app != new_provider {
            thread.session = None;
        }
        let now = Utc::now().to_rfc3339();
        let mut appended: Option<ChatMessage> = None;
        if let Some(note) = system_note {
            let trimmed = note.trim();
            if !trimmed.is_empty() {
                let clean = trimmed.replace('\u{2014}', ", ");
                let msg = ChatMessage {
                    id: format!("m{}", thread.next_message),
                    role: ChatRole::System,
                    text: truncate_utf8(&clean, MAX_MESSAGE_BYTES),
                    at: now.clone(),
                    agent_id: None,
                    agent_name: None,
                    mentions: Vec::new(),
                    tool_calls: Vec::new(),
                    project_rev: None,
                };
                thread.next_message += 1;
                thread.messages.push(msg.clone());
                appended = Some(msg);
            }
        }
        thread.updated_at = now;
        thread.enforce_bounds();
        self.save_thread(&thread)?;
        self.cache_thread(thread.clone());
        self.emit_chat_event(svc, &thread, appended.as_ref());
        Ok(thread)
    }

    /// Append a user message without a project revision checkpoint.
    pub fn append_user_message(
        &self,
        svc: &AgentService,
        chat_id: &str,
        text: &str,
    ) -> Result<ChatMessage, AgentError> {
        self.append_user_message_at_rev(svc, chat_id, text, None)
    }

    /// Append a user message with an optional project revision checkpoint, update mention routing,
    /// persist, and emit a live event.
    pub fn append_user_message_at_rev(
        &self,
        svc: &AgentService,
        chat_id: &str,
        text: &str,
        project_rev: Option<u64>,
    ) -> Result<ChatMessage, AgentError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(AgentError::InvalidInput(
                "Chat message text cannot be empty.".to_string(),
            ));
        }
        let mut thread = self.require_thread(chat_id)?;
        let routing = resolve_routing(trimmed, thread.app);
        let msg = ChatMessage {
            id: format!("m{}", thread.next_message),
            role: ChatRole::User,
            text: truncate_utf8(trimmed, MAX_MESSAGE_BYTES),
            at: Utc::now().to_rfc3339(),
            agent_id: None,
            agent_name: None,
            mentions: routing.mentions.clone(),
            tool_calls: Vec::new(),
            project_rev,
        };
        thread.next_message += 1;
        thread.routing = routing;
        thread.messages.push(msg.clone());
        thread.updated_at = msg.at.clone();
        thread.enforce_bounds();
        self.save_thread(&thread)?;
        self.cache_thread(thread.clone());
        self.emit_chat_event(svc, &thread, Some(&msg));
        Ok(msg)
    }

    /// Rewind a chat thread back to right before `message_id`, removing that user message and
    /// every later message. Cancels any active run, clears the provider session so the next turn
    /// starts fresh, and returns the removed user message so its text can be restored into the box.
    pub fn rewind_to_message(
        &self,
        svc: &AgentService,
        chat_id: &str,
        message_id: &str,
    ) -> Result<ChatMessage, AgentError> {
        let _ = self.cancel_run(svc, chat_id);
        let mut thread = self.require_thread(chat_id)?;
        let Some(idx) = thread.messages.iter().position(|m| m.id == message_id) else {
            return Err(AgentError::InvalidInput(format!(
                "Message \"{message_id}\" was not found in this chat."
            )));
        };
        if thread.messages[idx].role != ChatRole::User {
            return Err(AgentError::InvalidInput(
                "Can only rewind to one of your own notes.".to_string(),
            ));
        }
        let removed = thread.messages[idx].clone();
        thread.messages.truncate(idx);
        thread.queued.clear();
        thread.session = None;
        thread.state = ChatRunState::Idle;
        thread.active_tool = None;
        thread.live_tools.clear();
        thread.run_started_at_ms = None;
        thread.streaming_words.clear();
        thread.error = None;
        thread.last_reply = None;
        thread.updated_at = Utc::now().to_rfc3339();
        self.save_thread(&thread)?;
        self.cache_thread(thread.clone());
        self.emit_chat_event(svc, &thread, None);
        Ok(removed)
    }

    /// Append a completed agent message with optional tool-call summaries.
    pub fn append_agent_message(
        &self,
        svc: &AgentService,
        chat_id: &str,
        text: &str,
        agent_id: Option<&str>,
        agent_name: Option<&str>,
        tool_calls: Vec<ToolCallSummary>,
    ) -> Result<ChatMessage, AgentError> {
        let mut thread = self.require_thread(chat_id)?;
        let resolved_name = agent_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| fallback_agent_name(0));
        let msg = ChatMessage {
            id: format!("m{}", thread.next_message),
            role: ChatRole::Agent,
            text: truncate_utf8(text, MAX_MESSAGE_BYTES),
            at: Utc::now().to_rfc3339(),
            agent_id: agent_id.map(ToOwned::to_owned),
            agent_name: Some(resolved_name),
            mentions: Vec::new(),
            tool_calls,
            project_rev: None,
        };
        thread.next_message += 1;
        thread.streaming_words.clear();
        thread.messages.push(msg.clone());
        thread.updated_at = msg.at.clone();
        thread.enforce_bounds();
        self.save_thread(&thread)?;
        self.cache_thread(thread.clone());
        self.emit_chat_event(svc, &thread, Some(&msg));
        Ok(msg)
    }

    /// Enqueue a prompt to run automatically after the current agent turn finishes.
    pub fn enqueue_message(
        &self,
        svc: &AgentService,
        chat_id: &str,
        text: &str,
        frame_time: Option<f64>,
        range: Option<(f64, f64)>,
        spot: Option<(i64, i64)>,
    ) -> Result<QueuedMessage, AgentError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(AgentError::InvalidInput(
                "Queued message cannot be empty.".to_string(),
            ));
        }
        let mut thread = self.require_thread(chat_id)?;
        let item = QueuedMessage {
            id: format!("q{}", thread.next_queued),
            text: truncate_utf8(trimmed, MAX_MESSAGE_BYTES),
            at: Utc::now().to_rfc3339(),
            frame_time_ms: frame_time.map(|t| (t * 1000.0).round() as i64),
            range_ms: range
                .map(|(a, b)| ((a * 1000.0).round() as i64, (b * 1000.0).round() as i64)),
            spot,
        };
        thread.next_queued += 1;
        thread.queued.push(item.clone());
        thread.updated_at = Utc::now().to_rfc3339();
        thread.enforce_bounds();
        self.save_thread(&thread)?;
        self.cache_thread(thread.clone());
        self.emit_chat_event(svc, &thread, None);
        Ok(item)
    }

    /// Pop the next queued prompt (FIFO) to run once the active turn finishes.
    pub fn take_next_queued(
        &self,
        svc: &AgentService,
        chat_id: &str,
    ) -> Result<Option<QueuedMessage>, AgentError> {
        let mut thread = self.require_thread(chat_id)?;
        if thread.queued.is_empty() {
            return Ok(None);
        }
        let item = thread.queued.remove(0);
        thread.updated_at = Utc::now().to_rfc3339();
        self.save_thread(&thread)?;
        self.cache_thread(thread.clone());
        self.emit_chat_event(svc, &thread, None);
        Ok(Some(item))
    }

    /// Remove and return a specific queued prompt by id (used by Remove and Steer/Send now).
    pub fn remove_queued(
        &self,
        svc: &AgentService,
        chat_id: &str,
        queued_id: &str,
    ) -> Result<Option<QueuedMessage>, AgentError> {
        let mut thread = self.require_thread(chat_id)?;
        let Some(idx) = thread.queued.iter().position(|q| q.id == queued_id) else {
            return Ok(None);
        };
        let item = thread.queued.remove(idx);
        thread.updated_at = Utc::now().to_rfc3339();
        self.save_thread(&thread)?;
        self.cache_thread(thread.clone());
        self.emit_chat_event(svc, &thread, None);
        Ok(Some(item))
    }

    /// Register a new active provider run and return a Tokio cancellation receiver.
    pub fn start_run(
        &self,
        svc: &AgentService,
        chat_id: &str,
    ) -> Result<watch::Receiver<bool>, AgentError> {
        self.start_run_tracked(svc, chat_id).map(|(_, rx)| rx)
    }

    /// Register a new active provider run with a monotonic generation token so superseded turns
    /// (for example when steering interrupts a running turn) never clobber the newer run.
    pub fn start_run_tracked(
        &self,
        svc: &AgentService,
        chat_id: &str,
    ) -> Result<(u64, watch::Receiver<bool>), AgentError> {
        let mut thread = self.require_thread(chat_id)?;
        let run_id = self.next_run_id.fetch_add(1, Ordering::Relaxed);
        let (handle, rx) = RunCancelHandle::new();
        {
            let mut cancels = self
                .active_cancels
                .write()
                .expect("active cancels lock poisoned");
            if let Some((_, prev)) = cancels.insert(chat_id.to_string(), (run_id, handle)) {
                prev.cancel();
            }
        }
        thread.state = ChatRunState::Starting;
        thread.error = None;
        thread.active_tool = None;
        thread.live_tools.clear();
        thread.run_started_at_ms = Some(Utc::now().timestamp_millis());
        thread.streaming_words.clear();
        thread.updated_at = Utc::now().to_rfc3339();
        self.save_thread(&thread)?;
        self.cache_thread(thread.clone());
        self.emit_chat_event(svc, &thread, None);
        Ok((run_id, rx))
    }

    /// Open the way for live notes into run `run_id`, which works in `app`.
    pub fn open_notes(&self, chat_id: &str, run_id: u64, app: ProviderKind) -> NoteReceiver {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut cancels = self
            .active_cancels
            .write()
            .expect("active cancels lock poisoned");
        if app.hears_live_notes()
            && let Some((id, handle)) = cancels.get_mut(chat_id)
            && *id == run_id
        {
            handle.notes = Some((app, tx));
        }
        rx
    }

    /// Hand `text` to the agent working on `chat_id` without stopping it. False when nothing runs,
    /// the app cannot listen mid-turn, or the note names another app.
    pub fn tell_running_agent(&self, chat_id: &str, text: &str) -> bool {
        let cancels = self
            .active_cancels
            .read()
            .expect("active cancels lock poisoned");
        let Some((app, tx)) = cancels.get(chat_id).and_then(|(_, h)| h.notes.as_ref()) else {
            return false;
        };
        resolve_routing(text, *app).target_provider == Some(*app)
            && tx.send(text.to_string()).is_ok()
    }

    /// Return whether `run_id` is still the current active run for `chat_id`.
    pub fn is_active_run(&self, chat_id: &str, run_id: u64) -> bool {
        let cancels = self
            .active_cancels
            .read()
            .expect("active cancels lock poisoned");
        cancels.get(chat_id).is_some_and(|(id, _)| *id == run_id)
    }

    /// Cancel an active run on `chat_id` via its Tokio cancellation handle.
    pub fn cancel_run(&self, svc: &AgentService, chat_id: &str) -> Result<bool, AgentError> {
        validate_chat_id(chat_id)?;
        let cancelled_handle = {
            let mut cancels = self
                .active_cancels
                .write()
                .expect("active cancels lock poisoned");
            cancels.remove(chat_id).map(|(_, handle)| handle)
        };
        if let Some(handle) = cancelled_handle {
            handle.cancel();
            if let Some(mut thread) = self.load_thread(chat_id)? {
                thread.state = ChatRunState::Cancelled;
                thread.active_tool = None;
                let reached = calls_reaching_protected_places(&thread.live_tools);
                keep_reached_calls(&mut thread.messages, reached);
                thread.live_tools.clear();
                thread.run_started_at_ms = None;
                thread.streaming_words.clear();
                thread.updated_at = Utc::now().to_rfc3339();
                self.save_thread(&thread)?;
                self.cache_thread(thread.clone());
                self.emit_chat_event(svc, &thread, None);
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Return whether `chat_id` currently has a live cancellable run.
    pub fn is_running(&self, chat_id: &str) -> bool {
        let cancels = self
            .active_cancels
            .read()
            .expect("active cancels lock poisoned");
        cancels.contains_key(chat_id)
    }

    /// Push a streaming text chunk and emit a `chat-words` SSE/WS event.
    pub fn push_stream_chunk(
        &self,
        svc: &AgentService,
        chat_id: &str,
        delta: &str,
    ) -> Result<(), AgentError> {
        if delta.is_empty() {
            return Ok(());
        }
        let mut thread = self.require_thread(chat_id)?;
        thread.state = ChatRunState::Running;
        let now = Utc::now().to_rfc3339();
        for tool in &mut thread.live_tools {
            if tool.finished_at.is_none() && tool.status == "running" {
                tool.status = "done".to_string();
                tool.finished_at = Some(now.clone());
            }
        }
        thread.streaming_words.push_str(delta);
        if thread.streaming_words.len() > MAX_MESSAGE_BYTES {
            let drop_to = thread
                .streaming_words
                .ceil_char_boundary(thread.streaming_words.len() - MAX_MESSAGE_BYTES);
            thread.streaming_words.drain(..drop_to);
        }
        let project_id = thread.project_id.clone();
        let words = thread.streaming_words.clone();
        self.cache_thread(thread);
        svc.emit_event(json!({
            "type": "chat-words",
            "projectId": project_id,
            "id": chat_id,
            "words": words,
        }));
        Ok(())
    }

    /// Record a tool-call summary and emit a `chat-tool` event.
    pub fn record_tool_call(
        &self,
        svc: &AgentService,
        chat_id: &str,
        summary: ToolCallSummary,
    ) -> Result<(), AgentError> {
        const MAX_LIVE_TOOLS: usize = 32;
        let mut thread = self.require_thread(chat_id)?;
        thread.state = ChatRunState::Running;
        thread.active_tool = Some(summary.name.clone());
        let now = Utc::now().to_rfc3339();
        for prev in &mut thread.live_tools {
            if prev.finished_at.is_none() && prev.status == "running" {
                prev.status = "done".to_string();
                prev.finished_at = Some(now.clone());
            }
        }
        thread.live_tools.push(summary.clone());
        if thread.live_tools.len() > MAX_LIVE_TOOLS {
            let excess = thread.live_tools.len() - MAX_LIVE_TOOLS;
            thread.live_tools.drain(..excess);
        }
        let project_id = thread.project_id.clone();
        self.cache_thread(thread);
        svc.emit_event(json!({
            "type": "chat-tool",
            "projectId": project_id,
            "id": chat_id,
            "tool": summary,
        }));
        Ok(())
    }

    /// Mark the latest active provider tool call done or failed and emit a `chat-tool` event.
    pub fn finish_tool_call(
        &self,
        svc: &AgentService,
        chat_id: &str,
        ok: bool,
    ) -> Result<(), AgentError> {
        let mut thread = self.require_thread(chat_id)?;
        let now = Utc::now().to_rfc3339();
        let mut changed = false;
        if let Some(last) = thread
            .live_tools
            .iter_mut()
            .rev()
            .find(|t| t.finished_at.is_none() && t.status == "running")
        {
            last.status = if ok {
                "done".to_string()
            } else {
                "failed".to_string()
            };
            last.finished_at = Some(now);
            changed = true;
        }
        if thread.active_tool.take().is_some() {
            changed = true;
        }
        let project_id = thread.project_id.clone();
        self.cache_thread(thread);
        if changed {
            svc.emit_event(json!({
                "type": "chat-tool",
                "projectId": project_id,
                "id": chat_id,
                "done": true,
                "ok": ok,
            }));
        }
        Ok(())
    }

    /// Transition a `Starting` thread to `Running` when thinking tokens begin, so the UI stops
    /// showing "Starting..." as soon as the model is actively reasoning.
    pub fn mark_thinking(&self, svc: &AgentService, chat_id: &str) -> Result<(), AgentError> {
        let mut thread = self.require_thread(chat_id)?;
        if thread.state != ChatRunState::Starting {
            return Ok(());
        }
        thread.state = ChatRunState::Running;
        let project_id = thread.project_id.clone();
        self.cache_thread(thread);
        svc.emit_event(json!({
            "type": "chat-state",
            "projectId": project_id,
            "id": chat_id,
            "state": "running",
        }));
        Ok(())
    }

    /// Record a permission request on the thread and broadcast `chat-permission`.
    pub fn request_permission(
        &self,
        svc: &AgentService,
        chat_id: &str,
        tool_name: &str,
        kind: &str,
        summary: &str,
    ) -> Result<PermissionRecord, AgentError> {
        let mut thread = self.require_thread(chat_id)?;
        let record = PermissionRecord {
            id: format!("perm-{}", thread.next_permission),
            tool_name: tool_name.to_string(),
            kind: kind.to_string(),
            summary: summary.to_string(),
            status: PermissionStatus::Pending,
            always: false,
            requested_at: Utc::now().to_rfc3339(),
            resolved_at: None,
            note: None,
        };
        thread.next_permission += 1;
        thread.permissions.push(record.clone());
        thread.updated_at = record.requested_at.clone();
        self.save_thread(&thread)?;
        self.cache_thread(thread.clone());
        svc.emit_event(json!({
            "type": "chat-permission",
            "projectId": thread.project_id,
            "id": chat_id,
            "permission": record,
        }));
        Ok(record)
    }

    /// Approve or deny a pending permission record on the thread.
    pub fn resolve_permission(
        &self,
        svc: &AgentService,
        chat_id: &str,
        permission_id: &str,
        approved: bool,
        always: bool,
        note: Option<&str>,
    ) -> Result<PermissionRecord, AgentError> {
        let mut thread = self.require_thread(chat_id)?;
        let now = Utc::now().to_rfc3339();
        let record = thread
            .permissions
            .iter_mut()
            .find(|p| p.id == permission_id)
            .ok_or_else(|| {
                AgentError::NotFound(format!("Permission \"{permission_id}\" was not found."))
            })?;
        record.status = if approved {
            PermissionStatus::Approved
        } else {
            PermissionStatus::Denied
        };
        record.always = always;
        record.resolved_at = Some(now.clone());
        record.note = note.map(ToOwned::to_owned);
        let updated = record.clone();
        thread.updated_at = now;
        self.save_thread(&thread)?;
        self.cache_thread(thread.clone());
        svc.emit_event(json!({
            "type": "chat-permission",
            "projectId": thread.project_id,
            "id": chat_id,
            "permission": updated,
        }));
        Ok(updated)
    }

    /// Apply one normalized `ChatStreamEvent` from `providers.rs` only if `run_id` is still the
    /// active run on `chat_id`. Returns `Ok(false)` when a newer steering run superseded `run_id`.
    pub fn apply_provider_event_for_run(
        &self,
        svc: &AgentService,
        chat_id: &str,
        run_id: u64,
        event: &ChatStreamEvent,
    ) -> Result<bool, AgentError> {
        if !self.is_active_run(chat_id, run_id) {
            return Ok(false);
        }
        if let ChatStreamEvent::End {
            ok, text, error, ..
        } = event
        {
            let finished = self.finish_run_for_run(
                svc,
                chat_id,
                run_id,
                *ok,
                (!text.is_empty()).then_some(text.as_str()),
                error.as_deref(),
            )?;
            return Ok(finished.is_some());
        }
        self.apply_provider_event(svc, chat_id, event)?;
        Ok(true)
    }

    /// Apply one normalized `ChatStreamEvent` from `providers.rs` to the thread.
    pub fn apply_provider_event(
        &self,
        svc: &AgentService,
        chat_id: &str,
        event: &ChatStreamEvent,
    ) -> Result<(), AgentError> {
        match event {
            ChatStreamEvent::Session { id } => {
                let mut thread = self.require_thread(chat_id)?;
                if thread.session.as_deref() != Some(id.as_str()) {
                    thread.session = Some(id.clone());
                    thread.updated_at = Utc::now().to_rfc3339();
                    self.save_thread(&thread)?;
                    self.cache_thread(thread);
                }
                // The app is open: nothing is starting any more.
                self.mark_thinking(svc, chat_id)?;
            }
            ChatStreamEvent::Words { text } => {
                self.push_stream_chunk(svc, chat_id, text)?;
            }
            ChatStreamEvent::Said { text } => {
                self.append_agent_message(svc, chat_id, text, None, None, Vec::new())?;
            }
            ChatStreamEvent::Thinking => {
                self.mark_thinking(svc, chat_id)?;
            }
            ChatStreamEvent::Tool { name, said, target } => {
                let summary = ToolCallSummary {
                    name: name.clone(),
                    status: "running".to_string(),
                    summary: said.clone(),
                    target: target.clone(),
                    started_at: Utc::now().to_rfc3339(),
                    finished_at: None,
                };
                self.record_tool_call(svc, chat_id, summary)?;
            }
            ChatStreamEvent::ToolDone { ok } => {
                self.finish_tool_call(svc, chat_id, *ok)?;
            }
            ChatStreamEvent::PermissionRequest {
                tool_name,
                kind,
                allowed,
                ..
            } => {
                let rec = self.request_permission(
                    svc,
                    chat_id,
                    tool_name,
                    kind,
                    &format!("Agent requested {tool_name} ({kind})"),
                )?;
                self.resolve_permission(
                    svc,
                    chat_id,
                    &rec.id,
                    *allowed,
                    false,
                    Some("auto-policy"),
                )?;
            }
            ChatStreamEvent::Problem { text } => {
                let mut thread = self.require_thread(chat_id)?;
                thread.error = Some(text.clone());
                self.cache_thread(thread);
            }
            ChatStreamEvent::End {
                ok, text, error, ..
            } => {
                self.finish_run(
                    svc,
                    chat_id,
                    *ok,
                    (!text.is_empty()).then_some(text.as_str()),
                    error.as_deref(),
                )?;
            }
        }
        Ok(())
    }

    /// Finalize an active run only if `run_id` is still the active run on `chat_id`.
    /// Returns `Ok(None)` when `run_id` was already superseded by a newer steering run or
    /// explicitly cancelled.
    pub fn finish_run_for_run(
        &self,
        svc: &AgentService,
        chat_id: &str,
        run_id: u64,
        ok: bool,
        reply: Option<&str>,
        error: Option<&str>,
    ) -> Result<Option<ChatThread>, AgentError> {
        let matched = {
            let mut cancels = self
                .active_cancels
                .write()
                .expect("active cancels lock poisoned");
            if cancels.get(chat_id).is_some_and(|(id, _)| *id == run_id) {
                cancels.remove(chat_id);
                true
            } else {
                false
            }
        };
        if !matched {
            return Ok(None);
        }
        self.finish_run_inner(svc, chat_id, ok, reply, error)
            .map(Some)
    }

    /// Finalize an active run, clearing its cancel handle and persisting final reply/error.
    pub fn finish_run(
        &self,
        svc: &AgentService,
        chat_id: &str,
        ok: bool,
        reply: Option<&str>,
        error: Option<&str>,
    ) -> Result<ChatThread, AgentError> {
        {
            let mut cancels = self
                .active_cancels
                .write()
                .expect("active cancels lock poisoned");
            cancels.remove(chat_id);
        }
        self.finish_run_inner(svc, chat_id, ok, reply, error)
    }

    fn finish_run_inner(
        &self,
        svc: &AgentService,
        chat_id: &str,
        ok: bool,
        reply: Option<&str>,
        error: Option<&str>,
    ) -> Result<ChatThread, AgentError> {
        let mut thread = self.require_thread(chat_id)?;
        let was_cancelled = thread.state == ChatRunState::Cancelled;
        thread.state = if was_cancelled {
            ChatRunState::Cancelled
        } else if ok {
            ChatRunState::Ended
        } else {
            ChatRunState::Failed
        };
        thread.active_tool = None;
        let reached = calls_reaching_protected_places(&thread.live_tools);
        thread.live_tools.clear();
        thread.run_started_at_ms = None;
        thread.streaming_words.clear();
        thread.error = if ok || was_cancelled {
            None
        } else {
            error.map(ToOwned::to_owned)
        };
        let mut appended: Option<ChatMessage> = None;
        if ok
            && let Some(text) = reply
            && !text.trim().is_empty()
        {
            thread.last_reply = Some(truncate_utf8(text, MAX_MESSAGE_BYTES));
            let same_as_last = thread.messages.last().is_some_and(|m| {
                m.role == ChatRole::Agent && m.text == truncate_utf8(text, MAX_MESSAGE_BYTES)
            });
            if !same_as_last {
                let msg = ChatMessage {
                    id: format!("m{}", thread.next_message),
                    role: ChatRole::Agent,
                    text: truncate_utf8(text, MAX_MESSAGE_BYTES),
                    at: Utc::now().to_rfc3339(),
                    agent_id: None,
                    agent_name: Some(fallback_agent_name(0)),
                    mentions: Vec::new(),
                    tool_calls: Vec::new(),
                    project_rev: None,
                };
                thread.next_message += 1;
                thread.messages.push(msg.clone());
                appended = Some(msg);
            }
        }
        keep_reached_calls(&mut thread.messages, reached);
        if !ok && error.is_some_and(|e| e.contains("could not find this chat")) {
            thread.session = None;
        }
        thread.updated_at = Utc::now().to_rfc3339();
        thread.enforce_bounds();
        self.save_thread(&thread)?;
        self.cache_thread(thread.clone());
        self.emit_chat_event(svc, &thread, appended.as_ref());
        Ok(thread)
    }

    /// Return a dashboard snapshot for `chat_id`.
    pub fn snapshot(&self, chat_id: &str) -> Result<Option<ChatSnapshot>, AgentError> {
        Ok(self.load_thread(chat_id)?.map(|t| t.snapshot()))
    }

    /// List snapshots of persisted chat threads on disk (newest updated first).
    pub fn list_threads(&self) -> Result<Vec<ChatSnapshot>, AgentError> {
        let entries = match std::fs::read_dir(&self.chat_dir) {
            Ok(rd) => rd,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(AgentError::Io(err)),
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(id) = name.to_str() else {
                continue;
            };
            if let Ok(Some(thread)) = self.load_thread(id) {
                out.push(thread.snapshot());
            }
        }
        out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        Ok(out)
    }

    fn require_thread(&self, chat_id: &str) -> Result<ChatThread, AgentError> {
        self.load_thread(chat_id)?.ok_or_else(|| {
            AgentError::NotFound(format!("Chat thread \"{chat_id}\" was not found."))
        })
    }

    fn save_thread(&self, thread: &ChatThread) -> Result<(), AgentError> {
        let folder = self.thread_folder(&thread.id);
        ensure_private_dir(&folder)?;
        let bytes = serde_json::to_vec_pretty(thread)
            .map_err(|e| AgentError::Internal(format!("failed to serialize chat.json: {e}")))?;
        write_atomic(&self.thread_file(&thread.id), &bytes)?;
        Ok(())
    }

    fn cache_thread(&self, thread: ChatThread) {
        let mut guard = self.threads.write().expect("chat threads lock poisoned");
        guard.insert(thread.id.clone(), thread);
        if guard.len() > MAX_IDLE_CHATS_IN_MEMORY {
            let victim = guard
                .values()
                .filter(|t| !t.state.is_alive())
                .min_by(|a, b| a.updated_at.cmp(&b.updated_at))
                .map(|t| t.id.clone());
            if let Some(id) = victim {
                guard.remove(&id);
            }
        }
    }

    fn trim_disk_folders(&self) {
        let Ok(entries) = std::fs::read_dir(&self.chat_dir) else {
            return;
        };
        let mut folders: Vec<(String, std::time::SystemTime)> = entries
            .flatten()
            .filter_map(|e| {
                let id = e.file_name().to_str()?.to_string();
                let mtime = std::fs::metadata(self.thread_file(&id))
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                Some((id, mtime))
            })
            .collect();
        if folders.len() <= MAX_CHAT_FOLDERS {
            return;
        }
        folders.sort_by_key(|(_, mtime)| *mtime);
        let remove_count = folders.len() - MAX_CHAT_FOLDERS;
        for (id, _) in folders.into_iter().take(remove_count) {
            if !self.is_running(&id) {
                let _ = std::fs::remove_dir_all(self.thread_folder(&id));
            }
        }
    }

    async fn link_project_state(
        &self,
        svc: &AgentService,
        project_id: &str,
        chat_id: &str,
    ) -> Result<(), AgentError> {
        let now = Utc::now().to_rfc3339();
        let cid = chat_id.to_string();
        svc.agent_state()
            .update(project_id, |state| {
                state
                    .extra
                    .insert("chat".to_string(), json!({ "id": cid, "at": now }));
                state.extra.remove("appSession");
            })
            .await?;
        Ok(())
    }

    fn emit_chat_event(
        &self,
        svc: &AgentService,
        thread: &ChatThread,
        message: Option<&ChatMessage>,
    ) {
        let mut payload = json!({
            "type": "chat",
            "projectId": thread.project_id,
            "chat": thread.snapshot(),
        });
        if let Some(msg) = message
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("message".to_string(), json!(msg));
        }
        svc.emit_event(payload);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ServiceConfig;

    #[test]
    fn mention_and_routing_parser() {
        let route = resolve_routing(
            "@codex tighten timing on s2 L4 with @agent",
            ProviderKind::ClaudeCode,
        );
        assert_eq!(route.target_provider, Some(ProviderKind::Codex));
        assert_eq!(route.target_agent.as_deref(), Some("agent"));
        assert_eq!(route.scene_ref.as_deref(), Some("s2"));
        assert_eq!(route.layer_ref.as_deref(), Some("L4"));
        assert_eq!(route.mentions, vec!["codex", "agent"]);
    }

    #[tokio::test]
    async fn chat_thread_persistence_streaming_permissions_and_cancel() {
        let _perf = crate::tests::perf_gate().read().await;
        let dir = std::env::temp_dir().join(format!("kino-chat-test-{}", Uuid::new_v4()));
        let svc = AgentService::open(ServiceConfig::new(&dir)).expect("open service");
        let mgr = ChatManager::new(&dir);
        let mut events = svc.subscribe_events();

        let thread = mgr
            .create_thread(&svc, ProviderKind::ClaudeCode, Some("proj-1"))
            .await
            .expect("create thread");
        let first_ev = events.try_recv().expect("chat created event");
        assert_eq!(first_ev["type"], "chat");
        assert_eq!(first_ev["projectId"], "proj-1");

        // User message + routing
        let umsg = mgr
            .append_user_message(&svc, &thread.id, "@agy animate s1 L1")
            .expect("append user msg");
        assert_eq!(umsg.role, ChatRole::User);
        let _ = events.try_recv().unwrap();

        // Start active run + stream chunks + tool summary + permission flow
        let cancel_rx = mgr.start_run(&svc, &thread.id).expect("start run");
        assert!(mgr.is_running(&thread.id));
        let _ = events.try_recv().unwrap();

        mgr.apply_provider_event(
            &svc,
            &thread.id,
            &ChatStreamEvent::Words {
                text: "Building intro".to_string(),
            },
        )
        .expect("stream chunk");
        let words_ev = events.try_recv().expect("words event");
        assert_eq!(words_ev["type"], "chat-words");
        assert_eq!(words_ev["words"], "Building intro");

        let perm = mgr
            .request_permission(
                &svc,
                &thread.id,
                "mcp__kino__render",
                "render",
                "Export MP4",
            )
            .expect("request perm");
        assert_eq!(perm.status, PermissionStatus::Pending);
        let _ = events.try_recv().unwrap();

        let resolved = mgr
            .resolve_permission(&svc, &thread.id, &perm.id, true, false, Some("approved"))
            .expect("resolve perm");
        assert_eq!(resolved.status, PermissionStatus::Approved);
        let _ = events.try_recv().unwrap();

        // A call into a guarded folder stays on the turn's agent message after the run ends.
        mgr.apply_provider_event(
            &svc,
            &thread.id,
            &ChatStreamEvent::Said {
                text: "Looking for the song.".to_string(),
            },
        )
        .expect("said");
        mgr.apply_provider_event(
            &svc,
            &thread.id,
            &ChatStreamEvent::Tool {
                name: "run_command".to_string(),
                said: Some("Find the song".to_string()),
                target: Some("ls ~/Music ~/Downloads".to_string()),
            },
        )
        .expect("tool");

        // Cancel active run via Tokio watch handle
        assert!(mgr.cancel_run(&svc, &thread.id).expect("cancel run"));
        assert!(*cancel_rx.borrow());
        assert!(!mgr.is_running(&thread.id));

        // Verify disk reload + project lookup
        let mgr2 = ChatManager::new(&dir);
        let reloaded = mgr2
            .thread_for_project(&svc, "proj-1")
            .await
            .expect("lookup by project")
            .expect("thread exists");
        assert_eq!(reloaded.id, thread.id);
        assert_eq!(reloaded.messages.len(), 2);
        let kept = &reloaded.messages[1].tool_calls;
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].summary.as_deref(), Some("Find the song"));
        assert_eq!(kept[0].target.as_deref(), Some("ls ~/Music ~/Downloads"));
        assert_eq!(reloaded.permissions.len(), 1);
        assert_eq!(reloaded.permissions[0].status, PermissionStatus::Approved);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn append_with_project_rev_and_rewind_to_message() {
        let _perf = crate::tests::perf_gate().read().await;
        let dir = std::env::temp_dir().join(format!("kino-chat-rewind-{}", Uuid::new_v4()));
        let svc = AgentService::open(ServiceConfig::new(&dir)).expect("open service");
        let mgr = ChatManager::new(&dir);

        // Old JSON without projectRev deserializes cleanly as None.
        let legacy: ChatMessage = serde_json::from_value(json!({
            "id": "m0",
            "role": "user",
            "text": "old prompt",
            "at": "2026-12-18T00:00:00Z"
        }))
        .expect("deserialize legacy chat message");
        assert_eq!(legacy.project_rev, None);

        let thread = mgr
            .create_thread(&svc, ProviderKind::ClaudeCode, Some("proj-r"))
            .await
            .expect("create thread");
        let m1 = mgr
            .append_user_message_at_rev(&svc, &thread.id, "First note", Some(1))
            .expect("m1");
        assert_eq!(m1.project_rev, Some(1));
        let a1 = mgr
            .append_agent_message(&svc, &thread.id, "Done first", None, None, Vec::new())
            .expect("a1");
        let m2 = mgr
            .append_user_message_at_rev(&svc, &thread.id, "Second note", Some(4))
            .expect("m2");
        assert_eq!(m2.project_rev, Some(4));

        // Simulate an active provider session and running turn.
        mgr.apply_provider_event(
            &svc,
            &thread.id,
            &ChatStreamEvent::Session {
                id: "sess-123".to_string(),
            },
        )
        .expect("set session");
        let cancel_rx = mgr.start_run(&svc, &thread.id).expect("start run");
        assert!(mgr.is_running(&thread.id));

        // Reject agent messages and unknown message IDs.
        assert!(mgr.rewind_to_message(&svc, &thread.id, &a1.id).is_err());
        assert!(mgr.rewind_to_message(&svc, &thread.id, "m999").is_err());

        // Rewind to m2 cancels the run, clears session, and keeps m1 + a1.
        let removed = mgr
            .rewind_to_message(&svc, &thread.id, &m2.id)
            .expect("rewind to m2");
        assert_eq!(removed.id, m2.id);
        assert_eq!(removed.text, "Second note");
        assert_eq!(removed.project_rev, Some(4));
        assert!(*cancel_rx.borrow());
        assert!(!mgr.is_running(&thread.id));

        let reloaded = mgr
            .load_thread(&thread.id)
            .expect("load thread")
            .expect("thread exists");
        assert_eq!(reloaded.session, None);
        assert_eq!(reloaded.state, ChatRunState::Idle);
        assert!(reloaded.last_reply.is_none());
        let ids: Vec<&str> = reloaded.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec![m1.id.as_str(), a1.id.as_str()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn queue_fifo_and_generation_guarded_steer_never_clobbers_newer_run() {
        let _perf = crate::tests::perf_gate().read().await;
        let dir = std::env::temp_dir().join(format!("kino-chat-queue-{}", Uuid::new_v4()));
        let svc = AgentService::open(ServiceConfig::new(&dir)).expect("open service");
        let mgr = ChatManager::new(&dir);

        let thread = mgr
            .create_thread(&svc, ProviderKind::ClaudeCode, Some("proj-q"))
            .await
            .expect("create thread");

        // Enqueue two prompts in order and verify FIFO pop + explicit removal.
        let q1 = mgr
            .enqueue_message(&svc, &thread.id, "After turn 1", Some(2.5), None, None)
            .expect("q1");
        let q2 = mgr
            .enqueue_message(
                &svc,
                &thread.id,
                "After turn 2",
                None,
                Some((1.0, 3.0)),
                None,
            )
            .expect("q2");
        assert_eq!(q1.frame_time_secs(), Some(2.5));
        assert_eq!(q2.range_secs(), Some((1.0, 3.0)));

        let removed = mgr
            .remove_queued(&svc, &thread.id, &q2.id)
            .expect("remove q2")
            .expect("q2 existed");
        assert_eq!(removed.text, "After turn 2");

        let popped = mgr
            .take_next_queued(&svc, &thread.id)
            .expect("pop q1")
            .expect("q1 existed");
        assert_eq!(popped.id, q1.id);
        assert!(
            mgr.take_next_queued(&svc, &thread.id)
                .expect("empty")
                .is_none()
        );

        // Start run 1, then immediately steer with run 2: run 1 is cancelled, and stale events
        // or finish_run_for_run(run_1) must not clobber run 2's active state.
        let (run1, rx1) = mgr.start_run_tracked(&svc, &thread.id).expect("run 1");
        let (run2, rx2) = mgr.start_run_tracked(&svc, &thread.id).expect("run 2");
        assert!(*rx1.borrow());
        assert!(!*rx2.borrow());
        assert!(!mgr.is_active_run(&thread.id, run1));
        assert!(mgr.is_active_run(&thread.id, run2));

        let applied_stale = mgr
            .apply_provider_event_for_run(
                &svc,
                &thread.id,
                run1,
                &ChatStreamEvent::Words {
                    text: "stale chunk".into(),
                },
            )
            .expect("stale event ignored");
        assert!(!applied_stale);
        let stale_finish = mgr
            .finish_run_for_run(&svc, &thread.id, run1, false, None, Some("cancelled"))
            .expect("stale finish ignored");
        assert!(stale_finish.is_none());
        assert!(mgr.is_active_run(&thread.id, run2));

        let live = mgr.load_thread(&thread.id).expect("load").expect("thread");
        assert!(live.state.is_alive());

        let finished2 = mgr
            .finish_run_for_run(&svc, &thread.id, run2, true, Some("Steered done"), None)
            .expect("finish run 2")
            .expect("run 2 finished");
        assert_eq!(finished2.state, ChatRunState::Ended);
        assert_eq!(finished2.last_reply.as_deref(), Some("Steered done"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn switch_thread_provider_or_session_resets_safely() {
        let _perf = crate::tests::perf_gate().read().await;
        let dir = std::env::temp_dir().join(format!("kino-chat-switch-{}", Uuid::new_v4()));
        let svc = AgentService::open(ServiceConfig::new(&dir)).expect("open service");
        let mgr = ChatManager::new(&dir);
        let mut events = svc.subscribe_events();

        let thread = mgr
            .create_thread(&svc, ProviderKind::ClaudeCode, Some("proj-s"))
            .await
            .expect("create thread");
        let _ = events.try_recv().unwrap();

        mgr.apply_provider_event(
            &svc,
            &thread.id,
            &ChatStreamEvent::Session {
                id: "cli-sess-abc".to_string(),
            },
        )
        .expect("set session");

        // Same provider with reset_session=false keeps the existing session.
        let kept = mgr
            .switch_thread_provider_or_session(
                &svc,
                &thread.id,
                ProviderKind::ClaudeCode,
                false,
                None,
            )
            .expect("same provider keep");
        assert_eq!(kept.app, ProviderKind::ClaudeCode);
        assert_eq!(kept.routing.target_provider, None);
        assert_eq!(kept.session.as_deref(), Some("cli-sess-abc"));
        assert!(kept.messages.is_empty());
        assert_eq!(events.try_recv().expect("event")["type"], "chat");

        // Same provider with reset_session=true clears session for fresh token budget.
        let reset = mgr
            .switch_thread_provider_or_session(
                &svc,
                &thread.id,
                ProviderKind::ClaudeCode,
                true,
                Some("  "),
            )
            .expect("same provider reset");
        assert_eq!(reset.session, None);
        assert!(reset.messages.is_empty());
        let _ = events.try_recv().unwrap();

        // Restore session, then switch provider with reset_session=false: session MUST clear.
        mgr.apply_provider_event(
            &svc,
            &thread.id,
            &ChatStreamEvent::Session {
                id: "cli-sess-def".to_string(),
            },
        )
        .expect("restore session");
        let switched = mgr
            .switch_thread_provider_or_session(
                &svc,
                &thread.id,
                ProviderKind::Codex,
                false,
                Some("Switched to Codex \u{2014} starting fresh session"),
            )
            .expect("cross-provider switch");
        assert_eq!(switched.app, ProviderKind::Codex);
        assert_eq!(switched.routing.target_provider, None);
        assert_eq!(switched.session, None);
        assert_eq!(switched.messages.len(), 1);
        assert_eq!(switched.messages[0].role, ChatRole::System);
        assert!(!switched.messages[0].text.contains('\u{2014}'));
        assert!(switched.messages[0].text.contains("Switched to Codex"));
        let ev = events.try_recv().expect("switch event");
        assert_eq!(ev["type"], "chat");
        assert_eq!(ev["message"]["role"], "system");

        let reloaded = ChatManager::new(&dir)
            .load_thread(&thread.id)
            .expect("reload")
            .expect("exists");
        assert_eq!(reloaded.app, ProviderKind::Codex);
        assert_eq!(reloaded.session, None);
        assert_eq!(reloaded.messages.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
