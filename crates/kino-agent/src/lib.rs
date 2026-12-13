//! `kino-agent`: core agent service dispatching the ten kino verbs (`status`, `edit`, `check`,
//! `inspect`, `look`, `render`, `notes`, `library`, `project`, `history`) over `kino-store` and
//! the engine/render crates.

pub mod types;

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;

use chrono::Utc;
use kino_store::{
    AgentStateStore, CurrentProjectStore, DashboardStateStore, HouseMemory, MediaLibrary,
    PieceStore, ShareStore, Store, TasteLog,
};
use serde_json::Value;
use tokio::sync::{broadcast, RwLock};

pub use types::{AgentError, CallerContext, ServiceConfig, ToolResponse, ToolVerb};

/// Default window (ms) during which a dashboard read counts as an active viewer.
pub const APP_SEEN_MS: i64 = 15_000;

/// Broadcast channel capacity for live activity and dashboard events.
const EVENT_CHANNEL_CAPACITY: usize = 256;

/// Shared runtime service backing the HTTP API, MCP server, and CLI.
#[derive(Clone)]
pub struct AgentService {
    store: Arc<Store>,
    config: ServiceConfig,
    agent_state: Arc<AgentStateStore>,
    dashboard_state: Arc<DashboardStateStore>,
    current_project: Arc<CurrentProjectStore>,
    media: Arc<MediaLibrary>,
    shares: Arc<ShareStore>,
    pieces: Arc<PieceStore>,
    house: Arc<HouseMemory>,
    taste_log: Arc<TasteLog>,
    event_tx: broadcast::Sender<Value>,
    app_streams: Arc<AtomicUsize>,
    app_seen_ms: Arc<AtomicI64>,
    refused_edits: Arc<RwLock<HashMap<String, Value>>>,
    render_jobs: Arc<RwLock<HashMap<String, Value>>>,
}

impl AgentService {
    /// Construct an `AgentService` around an already-opened [`Store`] and [`ServiceConfig`].
    pub fn new(store: Arc<Store>, config: ServiceConfig) -> Result<Self, AgentError> {
        let data_dir = &config.data_dir;
        let agent_dir = data_dir.join("agent");
        let media_dir = data_dir.join("media");
        let pieces_dir = data_dir.join("pieces");
        let house_dir = data_dir.join("house");
        let taste_dir = data_dir.join("taste");

        let agent_state = Arc::new(AgentStateStore::new(data_dir));
        let dashboard_state = Arc::new(DashboardStateStore::open(&agent_dir)?);
        let current_project = Arc::new(CurrentProjectStore::new(&agent_dir));
        let media = Arc::new(MediaLibrary::open(&media_dir)?);
        let shares = Arc::new(ShareStore::open(data_dir)?);
        let pieces = Arc::new(PieceStore::new(pieces_dir, media_dir));
        let house = Arc::new(HouseMemory::new(house_dir));
        let taste_log = Arc::new(TasteLog::new(taste_dir));
        let (event_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);

        Ok(Self {
            store,
            config,
            agent_state,
            dashboard_state,
            current_project,
            media,
            shares,
            pieces,
            house,
            taste_log,
            event_tx,
            app_streams: Arc::new(AtomicUsize::new(0)),
            app_seen_ms: Arc::new(AtomicI64::new(i64::MIN)),
            refused_edits: Arc::new(RwLock::new(HashMap::new())),
            render_jobs: Arc::new(RwLock::new(HashMap::new())),
        })
    }

    /// Open a workspace store at `config.data_dir` and build an `AgentService`.
    pub fn open(config: ServiceConfig) -> Result<Self, AgentError> {
        let store = Arc::new(Store::open(&config.data_dir)?);
        Self::new(store, config)
    }

    /// Access the underlying persisted project store.
    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    /// Access the immutable service configuration.
    pub fn config(&self) -> &ServiceConfig {
        &self.config
    }

    /// Access the per-project agent state and event log store.
    pub fn agent_state(&self) -> &Arc<AgentStateStore> {
        &self.agent_state
    }

    /// Access the persisted dashboard settings, holds, and approval queue.
    pub fn dashboard_state(&self) -> &Arc<DashboardStateStore> {
        &self.dashboard_state
    }

    /// Access the open/current project pointer store.
    pub fn current_project(&self) -> &Arc<CurrentProjectStore> {
        &self.current_project
    }

    /// Access the workspace media library.
    pub fn media(&self) -> &Arc<MediaLibrary> {
        &self.media
    }

    /// Access the share link store.
    pub fn shares(&self) -> &Arc<ShareStore> {
        &self.shares
    }

    /// Access the workspace piece archive store.
    pub fn pieces(&self) -> &Arc<PieceStore> {
        &self.pieces
    }

    /// Access the cross-project house memory store.
    pub fn house(&self) -> &Arc<HouseMemory> {
        &self.house
    }

    /// Access the append-only taste choice log.
    pub fn taste_log(&self) -> &Arc<TasteLog> {
        &self.taste_log
    }

    /// Subscribe to live activity events emitted by verb calls.
    pub fn subscribe_events(&self) -> broadcast::Receiver<Value> {
        self.event_tx.subscribe()
    }

    /// Broadcast an event to active dashboard/SSE subscribers.
    pub fn emit_event(&self, event: Value) {
        let _ = self.event_tx.send(event);
    }

    /// Access the runtime registry of refused edits for `edit { retry }`.
    pub fn refused_edits(&self) -> &Arc<RwLock<HashMap<String, Value>>> {
        &self.refused_edits
    }

    /// Access the runtime registry of active and recent render jobs.
    pub fn render_jobs(&self) -> &Arc<RwLock<HashMap<String, Value>>> {
        &self.render_jobs
    }

    /// Record a dashboard read or stream open/close (`+1` open, `-1` close, `0` ping).
    pub fn app_seen(&self, stream_delta: isize) {
        if stream_delta > 0 {
            self.app_streams
                .fetch_add(stream_delta as usize, Ordering::Relaxed);
        } else if stream_delta < 0 {
            let sub = stream_delta.unsigned_abs();
            let _ = self
                .app_streams
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                    Some(cur.saturating_sub(sub))
                });
        }
        self.app_seen_ms
            .store(Utc::now().timestamp_millis(), Ordering::Relaxed);
    }

    /// Return whether a dashboard client is currently connected or was seen within `window_ms`.
    pub fn app_seen_within_ms(&self, window_ms: i64) -> bool {
        if self.app_streams.load(Ordering::Relaxed) > 0 {
            return true;
        }
        let seen = self.app_seen_ms.load(Ordering::Relaxed);
        if seen == i64::MIN {
            return false;
        }
        Utc::now().timestamp_millis().saturating_sub(seen) <= window_ms
    }

    /// Dispatch one agent verb call against the workspace store and engine services.
    pub async fn call(
        &self,
        verb: ToolVerb,
        input: Value,
        caller: CallerContext,
    ) -> Result<ToolResponse, AgentError> {
        let _ = (&input, &caller);
        match verb {
            ToolVerb::Status
            | ToolVerb::Edit
            | ToolVerb::Check
            | ToolVerb::Inspect
            | ToolVerb::Look
            | ToolVerb::Render
            | ToolVerb::Notes
            | ToolVerb::Library
            | ToolVerb::Project
            | ToolVerb::History => Err(AgentError::Internal(format!(
                "verb \"{}\" handler is not wired yet",
                verb.as_str()
            ))),
        }
    }
}
