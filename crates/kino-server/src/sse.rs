//! `/api/dashboard/stream` SSE hub backed by a 1,000-event ring buffer, monotonic `seq`,
//! `boot` ID, `Last-Event-ID` / `?since=` replay, 20-second keepalive pings, and
//! `active_app_streams` tracking + `AgentService::app_seen()` updates.

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::http::HeaderMap;
use axum::response::sse::{Event, Sse};
use futures_util::Stream;
use kino_agent::AgentService;
use kino_store::{DashboardEvent, DashboardStateStore};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc, watch};
use tokio_stream::wrappers::UnboundedReceiverStream;

use crate::auth::{from_app_window, sanitize_json_secrets};

/// Default keepalive ping interval for SSE connections (20 seconds).
pub const DEFAULT_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(20);

/// Broadcast channel depth for live dashboard events.
const SSE_BROADCAST_CAPACITY: usize = 512;

/// Query parameters accepted by `GET /api/dashboard/stream`.
#[derive(Debug, Default, Deserialize)]
pub struct StreamQuery {
    pub since: Option<u64>,
    pub boot: Option<String>,
}

/// Live SSE hub wrapping `DashboardStateStore`'s 1,000-event replay ring buffer.
#[derive(Clone)]
pub struct SseHub {
    dashboard_state: Arc<DashboardStateStore>,
    tx: broadcast::Sender<DashboardEvent>,
    shutdown_tx: watch::Sender<bool>,
    active_app_streams: Arc<AtomicUsize>,
    keepalive_interval: Duration,
}

impl SseHub {
    pub fn new(dashboard_state: Arc<DashboardStateStore>) -> Self {
        Self::with_keepalive(dashboard_state, DEFAULT_KEEPALIVE_INTERVAL)
    }

    pub fn with_keepalive(
        dashboard_state: Arc<DashboardStateStore>,
        keepalive_interval: Duration,
    ) -> Self {
        let (tx, _) = broadcast::channel(SSE_BROADCAST_CAPACITY);
        let (shutdown_tx, _) = watch::channel(false);
        Self {
            dashboard_state,
            tx,
            shutdown_tx,
            active_app_streams: Arc::new(AtomicUsize::new(0)),
            keepalive_interval,
        }
    }

    /// Signal all open SSE streams to close cleanly (used during graceful server shutdown).
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    pub fn boot_id(&self) -> String {
        self.dashboard_state.boot_id()
    }

    pub fn seq(&self) -> u64 {
        self.dashboard_state.seq()
    }

    pub fn active_app_streams(&self) -> usize {
        self.active_app_streams.load(Ordering::Relaxed)
    }

    pub fn active_app_streams_counter(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.active_app_streams)
    }

    /// Record a new event in the 1,000-event ring buffer (if `keep` is true), assign the next
    /// monotonic `seq`, and broadcast it to all connected SSE clients.
    pub fn publish(&self, payload: Value, keep: bool) -> DashboardEvent {
        let clean = sanitize_json_secrets(payload);
        let event = self.dashboard_state.publish(clean, keep);
        let _ = self.tx.send(event.clone());
        event
    }

    /// Replay kept events strictly after `since` when `boot_id` matches and `since` is still
    /// inside the ring buffer window. Returns `None` when the client must resync.
    pub fn replay(&self, since: u64, boot_id: &str) -> Option<Vec<DashboardEvent>> {
        self.dashboard_state.replay(since, boot_id)
    }

    /// Spawn a background task forwarding `AgentService::subscribe_events()` into this SSE hub.
    pub fn bridge_agent_events(self: &Arc<Self>, service: &AgentService) {
        let mut rx = service.subscribe_events();
        let hub = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(payload) => {
                        hub.publish(payload, true);
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    /// Build an Axum `Sse` response for `GET /api/dashboard/stream`.
    pub fn subscribe_response(
        &self,
        headers: &HeaderMap,
        query: StreamQuery,
        service: Arc<AgentService>,
    ) -> Sse<impl Stream<Item = Result<Event, Infallible>> + Send + 'static + use<>> {
        // Subscribe BEFORE inspecting the replay buffer so we never lose an event between
        // replay and live tailing.
        let mut live_rx = self.tx.subscribe();
        let boot = self.boot_id();

        let (since, requested_boot) = resolve_replay_cursor(headers, &query, &boot);

        let is_app = from_app_window(headers);
        let active_counter = Arc::clone(&self.active_app_streams);
        let guard = if is_app {
            active_counter.fetch_add(1, Ordering::Relaxed);
            service.app_seen(1);
            Some(AppStreamGuard {
                counter: active_counter,
                service: Arc::clone(&service),
            })
        } else {
            None
        };

        let (out_tx, out_rx) = mpsc::unbounded_channel::<Result<Event, Infallible>>();

        // Prepare initial hello / replay / resync frames synchronously before spawning the live task.
        let mut last_sent_seq = 0u64;
        if let Some(since_seq) = since {
            let boot_to_check = requested_boot.as_deref().unwrap_or(boot.as_str());
            match self.replay(since_seq, boot_to_check) {
                Some(missed) => {
                    let count = missed.len();
                    for ev in missed {
                        last_sent_seq = last_sent_seq.max(ev.seq);
                        let _ = out_tx.send(Ok(format_dashboard_event(&ev)));
                    }
                    let current_seq = self.seq();
                    last_sent_seq = last_sent_seq.max(since_seq);
                    let replayed = json!({
                        "type": "replayed",
                        "count": count,
                        "boot": boot,
                        "seq": current_seq,
                    });
                    let _ = out_tx.send(Ok(Event::default().data(replayed.to_string())));
                }
                None => {
                    let current_seq = self.seq();
                    last_sent_seq = current_seq;
                    let resync = json!({
                        "type": "resync",
                        "boot": boot,
                        "seq": current_seq,
                    });
                    let _ = out_tx.send(Ok(Event::default().data(resync.to_string())));
                }
            }
        } else {
            let current_seq = self.seq();
            last_sent_seq = current_seq;
            let hello = json!({
                "type": "hello",
                "boot": boot,
                "seq": current_seq,
            });
            let _ = out_tx.send(Ok(Event::default().data(hello.to_string())));
        }

        let keepalive_interval = self.keepalive_interval;
        let hub_clone = self.clone();
        let service_for_ping = Arc::clone(&service);
        let mut shutdown_rx = self.shutdown_tx.subscribe();

        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(keepalive_interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // Consume the immediate first tick so the first ping fires after `keepalive_interval`.
            ticker.tick().await;

            loop {
                if *shutdown_rx.borrow() {
                    break;
                }
                tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    _ = out_tx.closed() => break,
                    _ = ticker.tick() => {
                        let ping = Event::default().event("ping").data("{}");
                        if out_tx.send(Ok(ping)).is_err() {
                            break;
                        }
                        if is_app {
                            service_for_ping.app_seen(0);
                        }
                    }
                    recv = live_rx.recv() => {
                        match recv {
                            Ok(ev) => {
                                if ev.seq <= last_sent_seq {
                                    continue;
                                }
                                last_sent_seq = ev.seq;
                                if out_tx.send(Ok(format_dashboard_event(&ev))).is_err() {
                                    break;
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                let seq = hub_clone.seq();
                                last_sent_seq = seq;
                                let resync = json!({
                                    "type": "resync",
                                    "boot": hub_clone.boot_id(),
                                    "seq": seq,
                                });
                                if out_tx.send(Ok(Event::default().data(resync.to_string()))).is_err() {
                                    break;
                                }
                            }
                            Err(broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        });

        let stream = GuardedStream {
            inner: UnboundedReceiverStream::new(out_rx),
            _guard: guard,
        };
        Sse::new(stream)
    }
}

fn resolve_replay_cursor(
    headers: &HeaderMap,
    query: &StreamQuery,
    current_boot: &str,
) -> (Option<u64>, Option<String>) {
    if let Some(since) = query.since {
        return (
            Some(since),
            query
                .boot
                .clone()
                .or_else(|| Some(current_boot.to_string())),
        );
    }
    if let Some(raw_id) = headers.get("last-event-id").and_then(|v| v.to_str().ok()) {
        let trimmed = raw_id.trim();
        if let Some((b, s)) = trimmed.split_once(':')
            && let Ok(seq) = s.parse::<u64>()
        {
            return (Some(seq), Some(b.to_string()));
        }
        if let Ok(seq) = trimmed.parse::<u64>() {
            return (
                Some(seq),
                query
                    .boot
                    .clone()
                    .or_else(|| Some(current_boot.to_string())),
            );
        }
    }
    (None, query.boot.clone())
}

fn format_dashboard_event(ev: &DashboardEvent) -> Event {
    let mut obj = serde_json::Map::new();
    obj.insert("seq".to_string(), json!(ev.seq));
    obj.insert("at".to_string(), json!(ev.at));
    if let Value::Object(map) = &ev.payload {
        for (k, v) in map {
            if k != "seq" && k != "at" {
                obj.insert(k.clone(), v.clone());
            }
        }
    } else {
        obj.insert("payload".to_string(), ev.payload.clone());
    }
    Event::default()
        .id(ev.seq.to_string())
        .data(Value::Object(obj).to_string())
}

struct AppStreamGuard {
    counter: Arc<AtomicUsize>,
    service: Arc<AgentService>,
}

impl Drop for AppStreamGuard {
    fn drop(&mut self) {
        let _ = self
            .counter
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                Some(cur.saturating_sub(1))
            });
        self.service.app_seen(-1);
    }
}

struct GuardedStream<S> {
    inner: S,
    _guard: Option<AppStreamGuard>,
}

impl<S> Stream for GuardedStream<S>
where
    S: Stream + Unpin,
{
    type Item = S::Item;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.inner).poll_next(cx)
    }
}
