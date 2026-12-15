//! `/collaboration` WebSocket hub: per-project rooms, cursor/playhead/selection/presence sync,
//! per-kind rate limiting, 45-second stale peer expiry, 10 non-purple peer colors,
//! share revocation disconnects, and live comments broadcast.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use kino_schema::{CommentRecord, Document, MAX_COMMENT_AUTHOR};
use kino_store::{Access, public_comments};
use serde_json::{Value, json};
use tokio::sync::{RwLock, mpsc};
use uuid::Uuid;

use crate::ServerState;
use crate::auth::require_project;

/// Exact 10 non-purple peer colors from `backend/presence.mjs`.
pub const PRESENCE_COLORS: [&str; 10] = [
    "#0E7490", "#1D4ED8", "#0F766E", "#15803D", "#B45309", "#C2410C", "#BE123C", "#4D7C0F",
    "#475569", "#854D0E",
];

pub const MAX_WS_PAYLOAD_BYTES: usize = 64 * 1024;
pub const MAX_SELECTION_LAYERS: usize = 200;
pub const MAX_CURSOR_COORDINATE: f64 = 1_000_000.0;
pub const RATE_WINDOW: Duration = Duration::from_secs(1);
pub const RATE_WINDOW_LIMIT: usize = 10;
pub const DEFAULT_PEER_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Debug, Clone)]
enum WsOut {
    Text(String),
    Close(u16, String),
}

#[derive(Debug)]
struct PeerEntry {
    id: String,
    name: String,
    color: String,
    project_id: String,
    grant_id: Option<String>,
    actor_id: Option<String>,
    scene_id: Option<String>,
    selection: Option<Value>,
    playhead: Option<f64>,
    last_seen: Instant,
    rates: HashMap<String, VecDeque<Instant>>,
    tx: mpsc::UnboundedSender<WsOut>,
}

/// Shared collaboration hub managing WebSocket peer rooms across projects.
#[derive(Clone)]
pub struct CollaborationHub {
    peers: Arc<RwLock<HashMap<Uuid, PeerEntry>>>,
    revoked_grants: Arc<RwLock<HashSet<String>>>,
    peer_timeout: Duration,
}

impl Default for CollaborationHub {
    fn default() -> Self {
        Self::new()
    }
}

impl CollaborationHub {
    pub fn new() -> Self {
        Self::with_timeout(DEFAULT_PEER_TIMEOUT)
    }

    pub fn with_timeout(peer_timeout: Duration) -> Self {
        Self {
            peers: Arc::new(RwLock::new(HashMap::new())),
            revoked_grants: Arc::new(RwLock::new(HashSet::new())),
            peer_timeout,
        }
    }

    /// Spawn a background sweeper that expires inactive peers every second.
    pub fn spawn_expiry_sweeper(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let hub = Arc::clone(self);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let _ = hub.expire_stale_peers().await;
            }
        })
    }

    /// Return the current peer roster for a project.
    pub async fn people(&self, project_id: &str) -> Vec<Value> {
        let peers = self.peers.read().await;
        people_from_map(&peers, project_id)
    }

    /// Broadcast a JSON message to every peer in `project_id` except `except`.
    pub async fn broadcast_project(&self, project_id: &str, message: &Value, except: Option<Uuid>) {
        let serialized = message.to_string();
        let peers = self.peers.read().await;
        for (sock_id, peer) in peers.iter() {
            if peer.project_id == project_id && Some(*sock_id) != except {
                let _ = peer.tx.send(WsOut::Text(serialized.clone()));
            }
        }
    }

    /// Broadcast updated comments (stripped of `authorKeyHash`) to all peers in `project_id`.
    pub async fn broadcast_comments(&self, project_id: &str, comments: &[CommentRecord]) {
        let clean = public_comments(comments);
        let msg = json!({
            "type": "comments",
            "comments": clean,
        });
        self.broadcast_project(project_id, &msg, None).await;
    }

    /// Broadcast the latest presence roster to every peer in `project_id`.
    pub async fn broadcast_presence(&self, project_id: &str) {
        let peers = self.peers.read().await;
        let roster = people_from_map(&peers, project_id);
        for peer in peers.values() {
            if peer.project_id == project_id {
                let msg = json!({
                    "type": "presence",
                    "people": roster,
                    "selfId": peer.id,
                });
                let _ = peer.tx.send(WsOut::Text(msg.to_string()));
            }
        }
    }

    /// Revoke a share grant: record it as revoked, disconnect all sockets using it,
    /// and broadcast updated presence for the project.
    pub async fn revoke_grant(&self, project_id: &str, grant_id: &str) {
        self.revoked_grants
            .write()
            .await
            .insert(grant_id.to_string());
        let removed_senders: Vec<mpsc::UnboundedSender<WsOut>> = {
            let mut peers = self.peers.write().await;
            let to_remove: Vec<Uuid> = peers
                .iter()
                .filter(|(_, p)| p.grant_id.as_deref() == Some(grant_id))
                .map(|(k, _)| *k)
                .collect();
            to_remove
                .into_iter()
                .filter_map(|k| peers.remove(&k).map(|p| p.tx))
                .collect()
        };
        for tx in removed_senders {
            let _ = tx.send(WsOut::Close(1008, "Sharing link revoked.".to_string()));
        }
        self.broadcast_presence(project_id).await;
    }

    /// Notify a room that a project was trashed/deleted and drop share-link peers.
    pub async fn project_unavailable(&self, project_id: &str, lifecycle_state: &str) {
        let msg = json!({
            "type": "project-lifecycle",
            "projectId": project_id,
            "state": lifecycle_state,
        });
        self.broadcast_project(project_id, &msg, None).await;

        let removed_senders: Vec<mpsc::UnboundedSender<WsOut>> = {
            let mut peers = self.peers.write().await;
            let mut to_remove = Vec::new();
            for (sock_id, peer) in peers.iter_mut() {
                if peer.project_id != project_id {
                    continue;
                }
                peer.scene_id = None;
                peer.selection = None;
                if peer.grant_id.is_some() {
                    to_remove.push(*sock_id);
                }
            }
            to_remove
                .into_iter()
                .filter_map(|k| peers.remove(&k).map(|p| p.tx))
                .collect()
        };
        for tx in removed_senders {
            let _ = tx.send(WsOut::Close(
                1008,
                "Shared file is unavailable.".to_string(),
            ));
        }
        self.broadcast_presence(project_id).await;
    }

    /// Expire peers whose `last_seen` exceeds `peer_timeout`. Returns the number expired.
    pub async fn expire_stale_peers(&self) -> usize {
        let now = Instant::now();
        let (expired_senders, affected_projects) = {
            let mut peers = self.peers.write().await;
            let stale_keys: Vec<Uuid> = peers
                .iter()
                .filter(|(_, p)| now.duration_since(p.last_seen) >= self.peer_timeout)
                .map(|(k, _)| *k)
                .collect();
            if stale_keys.is_empty() {
                return 0;
            }
            let mut senders = Vec::with_capacity(stale_keys.len());
            let mut projects = HashSet::new();
            for key in stale_keys {
                if let Some(peer) = peers.remove(&key) {
                    projects.insert(peer.project_id);
                    senders.push(peer.tx);
                }
            }
            (senders, projects)
        };
        let count = expired_senders.len();
        for tx in expired_senders {
            let _ = tx.send(WsOut::Close(1001, "This session was inactive.".to_string()));
        }
        for project_id in affected_projects {
            self.broadcast_presence(&project_id).await;
        }
        count
    }

    /// Drive an upgraded Axum WebSocket connection until disconnect.
    pub async fn handle_socket(
        self: Arc<Self>,
        socket: WebSocket,
        access: Access,
        state: ServerState,
    ) {
        let socket_id = Uuid::new_v4();
        let (mut ws_sink, mut ws_stream) = socket.split();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<WsOut>();

        let writer = tokio::spawn(async move {
            while let Some(item) = out_rx.recv().await {
                match item {
                    WsOut::Text(text) => {
                        if ws_sink.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    WsOut::Close(code, reason) => {
                        let _ = ws_sink
                            .send(Message::Close(Some(CloseFrame {
                                code,
                                reason: reason.into(),
                            })))
                            .await;
                        break;
                    }
                }
            }
        });

        let mut join_times: VecDeque<Instant> = VecDeque::new();

        while let Some(frame_res) = ws_stream.next().await {
            let msg = match frame_res {
                Ok(m) => m,
                Err(_) => break,
            };

            let raw_text = match msg {
                Message::Text(t) => {
                    if t.len() > MAX_WS_PAYLOAD_BYTES {
                        let _ = out_tx.send(WsOut::Close(1009, "Message too large.".to_string()));
                        break;
                    }
                    t.to_string()
                }
                Message::Binary(b) => {
                    if b.len() > MAX_WS_PAYLOAD_BYTES {
                        let _ = out_tx.send(WsOut::Close(1009, "Message too large.".to_string()));
                        break;
                    }
                    match String::from_utf8(b.to_vec()) {
                        Ok(s) => s,
                        Err(_) => {
                            send_ws_error(&out_tx, "Invalid collaboration message.");
                            continue;
                        }
                    }
                }
                Message::Ping(_) => {
                    self.touch_peer(socket_id).await;
                    continue;
                }
                Message::Pong(_) => {
                    self.touch_peer(socket_id).await;
                    continue;
                }
                Message::Close(_) => break,
            };

            let parsed: Value = match serde_json::from_str(&raw_text) {
                Ok(Value::Object(map)) => Value::Object(map),
                _ => {
                    send_ws_error(&out_tx, "Invalid collaboration message.");
                    continue;
                }
            };

            let msg_type = parsed
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default();

            match msg_type {
                "ping" => {
                    if self.touch_peer(socket_id).await {
                        let _ = out_tx.send(WsOut::Text(json!({ "type": "pong" }).to_string()));
                    }
                }
                "leave" => {
                    if let Some(prev_project) = self.remove_peer(socket_id).await {
                        self.broadcast_presence(&prev_project).await;
                    }
                }
                "join" => {
                    let now = Instant::now();
                    while let Some(front) = join_times.front() {
                        if now.duration_since(*front) >= RATE_WINDOW {
                            join_times.pop_front();
                        } else {
                            break;
                        }
                    }
                    if join_times.len() >= RATE_WINDOW_LIMIT {
                        send_ws_error(&out_tx, "Too many joins.");
                        continue;
                    }
                    join_times.push_back(now);

                    let Some(project_id) = parsed
                        .get("projectId")
                        .and_then(Value::as_str)
                        .filter(|id| is_safe_id(id))
                    else {
                        send_ws_error(&out_tx, "Invalid project.");
                        continue;
                    };

                    if require_project(&access, project_id).is_err() {
                        let _ = out_tx.send(WsOut::Close(
                            1008,
                            "Access to this shared file is unavailable.".to_string(),
                        ));
                        break;
                    }

                    if let Some(ref grant_id) = access.grant_id
                        && self.revoked_grants.read().await.contains(grant_id)
                    {
                        let _ = out_tx.send(WsOut::Close(
                            1008,
                            "Access to this shared file is unavailable.".to_string(),
                        ));
                        break;
                    }

                    let record = match state.service.store().get_project(project_id).await {
                        Ok(Some(rec)) => rec,
                        _ => {
                            send_ws_error(&out_tx, "This project could not be found.");
                            continue;
                        }
                    };

                    if record.trashed_at.is_some() && access.grant_id.is_some() {
                        let _ = out_tx.send(WsOut::Close(
                            1008,
                            "Access to this shared file is unavailable.".to_string(),
                        ));
                        break;
                    }

                    let name = sanitize_display_name(parsed.get("name").and_then(Value::as_str));
                    let actor_id = parsed
                        .get("clientId")
                        .and_then(Value::as_str)
                        .filter(|s| is_safe_id(s))
                        .map(str::to_string);

                    let (previous_project, existing_selections) = {
                        let mut peers = self.peers.write().await;
                        let prev = peers.get(&socket_id).map(|p| p.project_id.clone());
                        if let Some(existing) = peers.get_mut(&socket_id)
                            && existing.project_id == project_id
                        {
                            existing.name = name;
                            existing.actor_id = actor_id;
                            existing.last_seen = Instant::now();
                        } else {
                            peers.remove(&socket_id);
                            let color = pick_least_used_color(project_id, &peers);
                            let peer = PeerEntry {
                                id: Uuid::new_v4().to_string(),
                                name,
                                color,
                                project_id: project_id.to_string(),
                                grant_id: access.grant_id.clone(),
                                actor_id,
                                scene_id: None,
                                selection: None,
                                playhead: None,
                                last_seen: Instant::now(),
                                rates: HashMap::new(),
                                tx: out_tx.clone(),
                            };
                            peers.insert(socket_id, peer);
                        }
                        let selections: Vec<Value> = peers
                            .iter()
                            .filter(|(k, p)| **k != socket_id && p.project_id == project_id)
                            .filter_map(|(_, p)| {
                                p.selection.as_ref().map(|sel| {
                                    let mut map = sel.as_object().cloned().unwrap_or_default();
                                    map.insert("type".to_string(), json!("selection"));
                                    map.insert("id".to_string(), json!(p.id));
                                    map.insert("name".to_string(), json!(p.name));
                                    map.insert("color".to_string(), json!(p.color));
                                    Value::Object(map)
                                })
                            })
                            .collect();
                        (prev, selections)
                    };

                    if let Some(prev) = previous_project
                        && prev != project_id
                    {
                        self.broadcast_presence(&prev).await;
                    }
                    self.broadcast_presence(project_id).await;

                    for sel in existing_selections {
                        let _ = out_tx.send(WsOut::Text(sel.to_string()));
                    }
                    if record.trashed_at.is_some() {
                        let _ = out_tx.send(WsOut::Text(
                            json!({
                                "type": "project-lifecycle",
                                "projectId": project_id,
                                "state": "trashed",
                            })
                            .to_string(),
                        ));
                    }
                    let _ = out_tx.send(WsOut::Text(
                        json!({
                            "type": "comments",
                            "comments": public_comments(&record.comments),
                        })
                        .to_string(),
                    ));
                }
                "cursor" => {
                    let Some((project_id, peer_id, peer_name, peer_color)) =
                        self.check_rate_and_meta(socket_id, "cursor").await
                    else {
                        continue;
                    };
                    let Ok(Some(record)) = state
                        .service
                        .store()
                        .get_project_readonly(&project_id)
                        .await
                    else {
                        continue;
                    };
                    if record.trashed_at.is_some() {
                        send_ws_error(&out_tx, "The file is in Trash.");
                        continue;
                    }
                    match validate_cursor(&record.document, &parsed) {
                        Ok((scene_id, x, y)) => {
                            let relay = json!({
                                "type": "cursor",
                                "id": peer_id,
                                "name": peer_name,
                                "color": peer_color,
                                "sceneId": scene_id,
                                "x": x,
                                "y": y,
                            });
                            self.broadcast_project(&project_id, &relay, Some(socket_id))
                                .await;
                        }
                        Err(msg) => send_ws_error(&out_tx, msg),
                    }
                }
                "playhead" => {
                    let Some((project_id, peer_id, peer_name, peer_color)) =
                        self.check_rate_and_meta(socket_id, "playhead").await
                    else {
                        continue;
                    };
                    let Some(time) = parsed
                        .get("time")
                        .and_then(Value::as_f64)
                        .filter(|t| t.is_finite() && *t >= 0.0 && *t <= 86_400.0)
                    else {
                        send_ws_error(&out_tx, "Invalid playhead time.");
                        continue;
                    };
                    let scene_id = parsed
                        .get("sceneId")
                        .and_then(Value::as_str)
                        .filter(|s| is_safe_id(s))
                        .map(str::to_string);
                    let playing = parsed
                        .get("playing")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);

                    {
                        let mut peers = self.peers.write().await;
                        if let Some(peer) = peers.get_mut(&socket_id) {
                            peer.playhead = Some(time);
                            if scene_id.is_some() {
                                peer.scene_id = scene_id.clone();
                            }
                        }
                    }

                    let relay = json!({
                        "type": "playhead",
                        "id": peer_id,
                        "name": peer_name,
                        "color": peer_color,
                        "sceneId": scene_id,
                        "time": time,
                        "playing": playing,
                    });
                    self.broadcast_project(&project_id, &relay, Some(socket_id))
                        .await;
                }
                "selection" => {
                    let Some((project_id, peer_id, peer_name, peer_color)) =
                        self.check_rate_and_meta(socket_id, "selection").await
                    else {
                        continue;
                    };
                    let Ok(Some(record)) = state
                        .service
                        .store()
                        .get_project_readonly(&project_id)
                        .await
                    else {
                        continue;
                    };
                    if record.trashed_at.is_some() {
                        send_ws_error(&out_tx, "The file is in Trash.");
                        continue;
                    }
                    match validate_selection(&record.document, &parsed) {
                        Ok(ValidatedSelection {
                            scene_id,
                            layer_ids,
                            component_path,
                        }) => {
                            let mut sel = json!({
                                "sceneId": scene_id,
                                "layerIds": layer_ids,
                            });
                            if let Some(ref cp) = component_path {
                                sel["componentPath"] = json!(cp);
                            }
                            let scene_changed = {
                                let mut peers = self.peers.write().await;
                                if let Some(peer) = peers.get_mut(&socket_id) {
                                    let changed = peer.scene_id != scene_id;
                                    peer.scene_id = scene_id.clone();
                                    peer.selection = Some(sel.clone());
                                    changed
                                } else {
                                    false
                                }
                            };
                            if scene_changed {
                                self.broadcast_presence(&project_id).await;
                            }
                            let mut relay = sel.as_object().cloned().unwrap_or_default();
                            relay.insert("type".to_string(), json!("selection"));
                            relay.insert("id".to_string(), json!(peer_id));
                            relay.insert("name".to_string(), json!(peer_name));
                            relay.insert("color".to_string(), json!(peer_color));
                            self.broadcast_project(
                                &project_id,
                                &Value::Object(relay),
                                Some(socket_id),
                            )
                            .await;
                        }
                        Err(msg) => send_ws_error(&out_tx, msg),
                    }
                }
                _ => {
                    send_ws_error(&out_tx, "Unknown collaboration message.");
                }
            }
        }

        if let Some(project_id) = self.remove_peer(socket_id).await {
            self.broadcast_presence(&project_id).await;
        }
        drop(out_tx);
        let _ = writer.await;
    }

    async fn touch_peer(&self, socket_id: Uuid) -> bool {
        let mut peers = self.peers.write().await;
        if let Some(peer) = peers.get_mut(&socket_id) {
            peer.last_seen = Instant::now();
            true
        } else {
            false
        }
    }

    async fn remove_peer(&self, socket_id: Uuid) -> Option<String> {
        let mut peers = self.peers.write().await;
        peers.remove(&socket_id).map(|p| p.project_id)
    }

    async fn check_rate_and_meta(
        &self,
        socket_id: Uuid,
        kind: &str,
    ) -> Option<(String, String, String, String)> {
        let mut peers = self.peers.write().await;
        let peer = peers.get_mut(&socket_id)?;
        let now = Instant::now();
        let queue = peer.rates.entry(kind.to_string()).or_default();
        while let Some(front) = queue.front() {
            if now.duration_since(*front) >= RATE_WINDOW {
                queue.pop_front();
            } else {
                break;
            }
        }
        if queue.len() >= RATE_WINDOW_LIMIT {
            return None;
        }
        queue.push_back(now);
        peer.last_seen = now;
        Some((
            peer.project_id.clone(),
            peer.id.clone(),
            peer.name.clone(),
            peer.color.clone(),
        ))
    }
}

fn send_ws_error(tx: &mpsc::UnboundedSender<WsOut>, message: &str) {
    let _ = tx.send(WsOut::Text(
        json!({ "type": "error", "error": message }).to_string(),
    ));
}

fn people_from_map(peers: &HashMap<Uuid, PeerEntry>, project_id: &str) -> Vec<Value> {
    let mut list: Vec<Value> = peers
        .values()
        .filter(|p| p.project_id == project_id)
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "color": p.color,
                "sceneId": p.scene_id,
                "playhead": p.playhead,
            })
        })
        .collect();
    list.sort_by(|a, b| {
        let ai = a.get("id").and_then(Value::as_str).unwrap_or("");
        let bi = b.get("id").and_then(Value::as_str).unwrap_or("");
        ai.cmp(bi)
    });
    list
}

fn pick_least_used_color(project_id: &str, peers: &HashMap<Uuid, PeerEntry>) -> String {
    let mut counts: HashMap<&str, usize> = PRESENCE_COLORS.iter().map(|c| (*c, 0)).collect();
    for peer in peers.values() {
        if peer.project_id == project_id
            && let Some(entry) = counts.get_mut(peer.color.as_str())
        {
            *entry += 1;
        }
    }
    let best = PRESENCE_COLORS
        .iter()
        .copied()
        .min_by_key(|c| counts.get(c).copied().unwrap_or(0))
        .unwrap_or(PRESENCE_COLORS[0]);
    best.to_string()
}

fn sanitize_display_name(raw: Option<&str>) -> String {
    let Some(s) = raw else {
        return "Guest".to_string();
    };
    let trimmed: String = s.trim().chars().take(MAX_COMMENT_AUTHOR).collect();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|c| matches!(c as u32, 0x00..=0x1F | 0x7F))
    {
        "Guest".to_string()
    } else {
        trimmed
    }
}

pub fn is_safe_id(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

fn validate_cursor(document: &Document, msg: &Value) -> Result<(String, f64, f64), &'static str> {
    let Some(scene_id) = msg.get("sceneId").and_then(Value::as_str) else {
        return Err("Invalid cursor sceneId.");
    };
    if !is_safe_id(scene_id) || !document.scenes.iter().any(|s| s.id == scene_id) {
        return Err("sceneId is malformed or not in this file.");
    }
    let Some(x) = msg
        .get("x")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && v.abs() <= MAX_CURSOR_COORDINATE)
    else {
        return Err("x must be finite and within cursor bounds.");
    };
    let Some(y) = msg
        .get("y")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && v.abs() <= MAX_CURSOR_COORDINATE)
    else {
        return Err("y must be finite and within cursor bounds.");
    };
    Ok((scene_id.to_string(), x, y))
}

struct ValidatedSelection {
    scene_id: Option<String>,
    layer_ids: Vec<String>,
    component_path: Option<String>,
}

fn validate_selection(
    document: &Document,
    msg: &Value,
) -> Result<ValidatedSelection, &'static str> {
    let Some(layer_arr) = msg.get("layerIds").and_then(Value::as_array) else {
        return Err("layerIds must be an array.");
    };
    if layer_arr.len() > MAX_SELECTION_LAYERS {
        return Err("Too many selected layers.");
    }
    let component_path = match msg.get("componentPath") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() && s.len() <= 256 => Some(s.clone()),
        _ => return Err("componentPath must be a non-empty string."),
    };
    let scene_val = msg.get("sceneId");
    if matches!(scene_val, None | Some(Value::Null)) {
        if !layer_arr.is_empty() || component_path.is_some() {
            return Err("Cleared selection cannot include layers or componentPath.");
        }
        return Ok(ValidatedSelection {
            scene_id: None,
            layer_ids: Vec::new(),
            component_path: None,
        });
    }
    let Some(scene_id) = scene_val.and_then(Value::as_str) else {
        return Err("sceneId is malformed.");
    };
    if !is_safe_id(scene_id) {
        return Err("sceneId is malformed.");
    }
    let Some(scene) = document.scenes.iter().find(|s| s.id == scene_id) else {
        return Err("sceneId is not in this file.");
    };
    let known_layers: HashSet<&str> = scene.layers.iter().map(|l| l.id.as_str()).collect();
    let mut seen = HashSet::with_capacity(layer_arr.len());
    let mut out = Vec::with_capacity(layer_arr.len());
    for item in layer_arr {
        let Some(id) = item.as_str() else {
            return Err("layerIds contains a malformed ID.");
        };
        if !is_safe_id(id) || !known_layers.contains(id) || !seen.insert(id) {
            return Err("layerIds contains an unknown, malformed, or duplicate layer ID.");
        }
        out.push(id.to_string());
    }
    Ok(ValidatedSelection {
        scene_id: Some(scene_id.to_string()),
        layer_ids: out,
        component_path,
    })
}
