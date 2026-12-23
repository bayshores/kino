//! Dashboard persisted state (`agent/dashboard.json`) and desktop runtime connection file
//! (`runtime.json`).

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use chrono::Utc;
use kino_schema::{ALWAYS_ASK_KINDS, ApprovalPolicy, DashboardSettings, load_settings};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::approval_match::{filmed_by, question_key, standing_yes};
use crate::atomic::{
    FILE_MODE, FileStamp, current_uid, ensure_private_dir, file_stamp, write_atomic,
    write_atomic_fast,
};
use crate::error::{StoreError, StoreResult};
use crate::lock::KeyedSerialQueue;
use crate::shares::{SHARE_LINK_RESULT, ShareLinkPayload, SingleUseShareLinks, hide_share_secrets};

mod film_stop;

pub const EVENTS_KEPT: usize = 1_000;
pub const APPROVALS_KEPT: usize = 200;
pub const RUNTIME_FILE_MAX_BYTES: u64 = 4_096;
pub const RUNTIME_VERSION: u32 = 1;

/// `via` of an approval Auto mode allowed: never the person's own answer.
pub const VIA_AUTO: &str = "auto";

/// The approval kind of recording this Mac's screen. Its targets name the picture first (the app,
/// display or area), then the microphone and the sound. A yes to it lasts for the video
/// (`person_allowed`).
pub const FILM_APP: &str = "film-app";
/// Filming a web address in kino's own browser: allowed once per video for each address.
pub const FILM_SITE: &str = "film-site";
/// Pressing a button that sends, deletes, pays or publishes: one yes is one press.
pub const FILM_RISKY: &str = "film-risky";

/// Outcome recorded on an approval once executed or closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalResult {
    pub text: String,
    pub is_error: bool,
    pub job: Option<String>,
}

/// Persisted approval queue entry in `agent/dashboard.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRecord {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub kinds: Vec<String>,
    pub project_id: Option<String>,
    pub verb: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
    pub r#match: String,
    pub client: Option<String>,
    pub agent: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub targets: Option<BTreeMap<String, Vec<String>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<u64>,
    pub summary: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<Value>,
    #[serde(default)]
    pub resend: bool,
    /// A yes that no longer counts: it was used up, or the person set its kind to Never later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<bool>,
    pub created_at: String,
    pub answered_at: Option<String>,
    #[serde(default)]
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub always: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    pub result: Option<ApprovalResult>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl ApprovalRecord {
    /// Every kind this approval asks for (records from before `kinds` hold only `kind`).
    pub fn all_kinds(&self) -> Vec<String> {
        if self.kinds.is_empty() {
            vec![self.kind.clone()]
        } else {
            self.kinds.clone()
        }
    }

    /// Public copy omitting stored `input` and delete `targets` (`publicApproval`).
    pub fn public_copy(&self) -> Self {
        let mut copy = self.clone();
        copy.input = None;
        copy.targets = None;
        copy
    }
}

/// Agent write-hold state persisted in `agent/dashboard.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HoldState {
    pub on: bool,
    pub since: Option<String>,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DashboardFile {
    settings: DashboardSettings,
    #[serde(default)]
    approvals: Vec<ApprovalRecord>,
    #[serde(default = "default_one")]
    next_approval: u64,
    #[serde(default)]
    hold: HoldState,
    /// The videos whose person pressed Stop while kino filmed a page. Filming one asks again,
    /// also under Auto mode or Always allow, until they say yes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    filming_stopped: Vec<String>,
}

fn default_one() -> u64 {
    1
}

impl Default for DashboardFile {
    fn default() -> Self {
        Self {
            settings: DashboardSettings::default(),
            approvals: Vec::new(),
            next_approval: 1,
            hold: HoldState::default(),
            filming_stopped: Vec::new(),
        }
    }
}

/// One kind descriptor passed to [`DashboardStateStore::request_approval`].
#[derive(Debug, Clone)]
pub struct ApprovalKindSpec {
    pub kind: String,
    pub summary: String,
    pub targets: Option<Vec<String>>,
    /// The facts the question to the person names (`{ "file": "reel.mp4" }`), one object.
    pub spec: Option<Value>,
}

impl ApprovalKindSpec {
    /// The same ask with the facts the question to the person names.
    pub fn with_facts(mut self, facts: Value) -> Self {
        self.spec = Some(facts);
        self
    }
}

/// Request payload for [`DashboardStateStore::request_approval`].
#[derive(Debug, Clone)]
pub struct ApprovalRequest {
    /// Nobody can answer during this job (the task's own line): a final render goes on by itself,
    /// recorded as `NOT_SEEN`. Every other kind still waits for a person.
    pub nobody: Option<String>,
    pub kinds: Vec<ApprovalKindSpec>,
    pub project_id: Option<String>,
    pub verb: String,
    pub input: Value,
    pub client: Option<String>,
    pub agent: Option<Value>,
    pub rev: Option<u64>,
}

/// The approval kind of a long final render.
pub const FINAL_RENDER: &str = "final-render";
/// Copying a file over the person's size limit into the library.
pub const LARGE_IMPORT: &str = "large-import";
/// The kinds a job with nobody there may pass. Deleting, sharing and overwriting need a person.
pub const UNSEEN_KINDS: [&str; 2] = [FINAL_RENDER, LARGE_IMPORT];
/// The status of an approval nobody could give: its call ran, and no person approved it.
pub const NOT_SEEN: &str = "not_seen";
/// The decision that makes it so.
pub const GO_ON: &str = "go_on";

/// Immediate outcome of [`DashboardStateStore::request_approval`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalDecision {
    Allowed {
        id: Option<String>,
    },
    Denied {
        kind: String,
        summary: String,
    },
    Pending {
        id: String,
        summary: String,
        rev: Option<u64>,
        replaced: Option<String>,
    },
}

/// Answer submitted for a pending approval.
#[derive(Debug, Clone)]
pub struct ApprovalAnswer {
    pub decision: String, // "allow" | "deny" | GO_ON
    pub always: bool,
    pub note: String,
    pub via: String, // "dashboard" | "chat"
    pub words: String,
}

/// Reply returned by executing an approved action callback.
#[derive(Debug, Clone, Default)]
pub struct ApprovedRunReply {
    pub text: String,
    pub is_error: bool,
    pub job: Option<String>,
    pub share_link: Option<ShareLinkPayload>,
}

/// Numbered dashboard event kept in the replay ring buffer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardEvent {
    pub seq: u64,
    pub at: String,
    pub payload: Value,
}

struct DashboardInner {
    saved: DashboardFile,
    /// The file as `saved` was read or written: another process's write changes it, and `saved`
    /// is read again (the app and each agent's `kino mcp` share this file).
    stamp: Option<FileStamp>,
    dropped_warnings: Vec<String>,
    recovered_approvals: usize,
    boot: String,
    seq: u64,
    dropped_through: u64,
    events: VecDeque<DashboardEvent>,
    held_projects: Vec<String>,
}

/// Persisted dashboard settings, approval queue, hold state, and single-use share
/// link handoff (`<dataRoot>/agent/dashboard.json`).
#[derive(Clone)]
pub struct DashboardStateStore {
    file: PathBuf,
    inner: Arc<StdMutex<DashboardInner>>,
    write_queue: Arc<KeyedSerialQueue>,
    share_links: Arc<SingleUseShareLinks>,
}

fn parse_q_number(id: &str) -> u64 {
    id.strip_prefix('Q')
        .and_then(|rest| rest.parse::<u64>().ok())
        .unwrap_or(0)
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// "Never" ends every earlier yes of its kind: when the person sets it back to Ask, kino asks.
fn end_yeses_set_to_never(saved: &mut DashboardFile) {
    let rules = &saved.settings.approvals;
    for yes in (saved.approvals.iter_mut()).filter(|a| a.status == "allowed") {
        if (yes.all_kinds().iter()).any(|kind| rules.get(kind) == Some(&ApprovalPolicy::Deny)) {
            yes.used = Some(true);
        }
    }
}

/// Read `dashboard.json` with forgiving settings load (`kino_schema::load_settings`): the saved
/// state and the settings it dropped, or None when the file is missing or not JSON.
fn read_dashboard_file(file: &Path) -> Option<(DashboardFile, Vec<String>)> {
    let text = fs::read_to_string(file).ok()?;
    let stored = serde_json::from_str::<Value>(&text).ok()?;
    let (settings, dropped) = match stored.get("settings") {
        Some(v) => load_settings(v),
        None => (DashboardSettings::default(), Vec::new()),
    };
    let approvals: Vec<ApprovalRecord> = stored
        .get("approvals")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| serde_json::from_value::<ApprovalRecord>(item.clone()).ok())
                .collect()
        })
        .unwrap_or_default();
    let highest = approvals
        .iter()
        .map(|e| parse_q_number(&e.id))
        .max()
        .unwrap_or(0);
    let stored_next = stored
        .get("nextApproval")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let hold = stored.get("hold");
    let hold = HoldState {
        on: hold
            .and_then(|h| h.get("on"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        since: hold
            .and_then(|h| h.get("since"))
            .and_then(Value::as_str)
            .map(str::to_string),
        note: hold
            .and_then(|h| h.get("note"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    };
    let saved = DashboardFile {
        settings,
        approvals,
        next_approval: stored_next.max(highest + 1),
        hold,
        filming_stopped: stored
            .get("filmingStopped")
            .and_then(|ids| serde_json::from_value(ids.clone()).ok())
            .unwrap_or_default(),
    };
    Some((saved, dropped))
}

impl DashboardStateStore {
    /// Open `agent/dashboard.json` with forgiving settings load (`kino_schema::load_settings`)
    /// and automatic crash recovery of mid-flight `allowed` approvals.
    pub fn open(agent_directory: impl AsRef<Path>) -> StoreResult<Self> {
        let dir = agent_directory.as_ref().to_path_buf();
        let file = dir.join("dashboard.json");

        let stamp = file_stamp(&file)?;
        let (mut saved, dropped_warnings) = read_dashboard_file(&file).unwrap_or_default();
        // Crash recovery: mid-flight allowed entries without a result are marked failed.
        let mut recovered_approvals = 0usize;
        for entry in &mut saved.approvals {
            if entry.status == "allowed" && !entry.resend && entry.result.is_none() {
                entry.result = Some(ApprovalResult {
                    text: "The app stopped before the approved action finished.".to_string(),
                    is_error: true,
                    job: None,
                });
                recovered_approvals += 1;
            }
        }

        let boot = Uuid::new_v4().to_string()[..8].to_string();
        let store = Self {
            file,
            inner: Arc::new(StdMutex::new(DashboardInner {
                saved,
                stamp,
                dropped_warnings,
                recovered_approvals,
                boot,
                seq: 0,
                dropped_through: 0,
                events: VecDeque::new(),
                held_projects: Vec::new(),
            })),
            write_queue: Arc::new(KeyedSerialQueue::new()),
            share_links: Arc::new(SingleUseShareLinks::new(APPROVALS_KEPT)),
        };

        if recovered_approvals > 0 {
            let _ = store.persist_sync();
        }
        Ok(store)
    }

    pub fn boot_id(&self) -> String {
        self.inner
            .lock()
            .expect("dashboard lock poisoned")
            .boot
            .clone()
    }

    pub fn dropped_settings_warnings(&self) -> Vec<String> {
        self.inner
            .lock()
            .expect("dashboard lock poisoned")
            .dropped_warnings
            .clone()
    }

    pub fn recovered_approval_count(&self) -> usize {
        self.inner
            .lock()
            .expect("dashboard lock poisoned")
            .recovered_approvals
    }

    fn persist_sync(&self) -> StoreResult<()> {
        let mut inner = self.inner.lock().expect("dashboard lock poisoned");
        let bytes = serde_json::to_vec(&inner.saved)?;
        write_atomic_fast(&self.file, &bytes, FILE_MODE)?;
        inner.stamp = file_stamp(&self.file)?;
        Ok(())
    }

    /// Reads the file again when another process wrote it since this one last read or wrote it
    /// (one file stat when nothing changed).
    fn refresh(&self) {
        let Ok(Some(stamp)) = file_stamp(&self.file) else {
            return;
        };
        let mut inner = self.inner.lock().expect("dashboard lock poisoned");
        if inner.stamp == Some(stamp) {
            return;
        }
        if let Some((saved, dropped)) = read_dashboard_file(&self.file) {
            inner.saved = saved;
            inner.dropped_warnings = dropped;
        }
        inner.stamp = Some(stamp);
    }

    /// Starts one change: holds `dashboard.json.lock` (other processes wait) and reads the file
    /// again if another process changed it, so the change is made on the newest state. Keep the
    /// returned file until the change is saved.
    fn begin_change(&self) -> StoreResult<fs::File> {
        if let Some(dir) = self.file.parent() {
            ensure_private_dir(dir)?;
        }
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.file.with_extension("json.lock"))?;
        lock.lock()?;
        self.refresh();
        Ok(lock)
    }

    async fn persist(&self) -> StoreResult<()> {
        self.write_queue
            .run("dashboard", || async { self.persist_sync() })
            .await
    }

    // ---- Events ----------------------------------------------------------------------------

    pub fn seq(&self) -> u64 {
        self.inner.lock().expect("dashboard lock poisoned").seq
    }

    pub fn publish(&self, payload: Value, keep: bool) -> DashboardEvent {
        let mut inner = self.inner.lock().expect("dashboard lock poisoned");
        inner.seq += 1;
        let event = DashboardEvent {
            seq: inner.seq,
            at: now_iso(),
            payload,
        };
        if keep {
            inner.events.push_back(event.clone());
            if inner.events.len() > EVENTS_KEPT
                && let Some(dropped) = inner.events.pop_front()
            {
                inner.dropped_through = dropped.seq;
            }
        }
        event
    }

    pub fn replay(&self, since: u64, boot_id: &str) -> Option<Vec<DashboardEvent>> {
        let inner = self.inner.lock().expect("dashboard lock poisoned");
        if boot_id != inner.boot || since > inner.seq || since < inner.dropped_through {
            return None;
        }
        Some(
            inner
                .events
                .iter()
                .filter(|e| e.seq > since)
                .cloned()
                .collect(),
        )
    }

    // ---- Settings --------------------------------------------------------------------------

    pub fn settings(&self) -> DashboardSettings {
        self.refresh();
        self.inner
            .lock()
            .expect("dashboard lock poisoned")
            .saved
            .settings
            .clone()
    }

    pub async fn replace_settings(
        &self,
        next: DashboardSettings,
    ) -> StoreResult<DashboardSettings> {
        self.change_settings(|settings| *settings = next).await
    }

    /// Changes the newest saved settings in one step: nobody else's change is lost in between.
    /// When the file cannot be written, the settings stay as they were.
    pub async fn change_settings(
        &self,
        change: impl FnOnce(&mut DashboardSettings),
    ) -> StoreResult<DashboardSettings> {
        let _held = self.begin_change()?;
        let (before, next) = {
            let mut inner = self.inner.lock().expect("dashboard lock poisoned");
            let before = inner.saved.settings.clone();
            change(&mut inner.saved.settings);
            // Even when the save below fails: then kino only asks once more.
            end_yeses_set_to_never(&mut inner.saved);
            (before, inner.saved.settings.clone())
        };
        if let Err(error) = self.persist().await {
            let mut inner = self.inner.lock().expect("dashboard lock poisoned");
            inner.saved.settings = before;
            return Err(error);
        }
        self.publish(
            serde_json::json!({ "type": "settings", "settings": &next }),
            true,
        );
        Ok(next)
    }

    // ---- Hold ------------------------------------------------------------------------------

    pub fn hold(&self) -> HoldState {
        self.refresh();
        self.inner
            .lock()
            .expect("dashboard lock poisoned")
            .saved
            .hold
            .clone()
    }

    pub fn note_held_project(&self, project_id: &str) {
        let mut inner = self.inner.lock().expect("dashboard lock poisoned");
        if !inner.held_projects.iter().any(|p| p == project_id) {
            inner.held_projects.push(project_id.to_string());
        }
    }

    /// Update hold state. Returns the new `HoldState` and any previously held project IDs when
    /// releasing an active hold.
    pub async fn set_hold(&self, on: bool, note: &str) -> StoreResult<(HoldState, Vec<String>)> {
        let _held = self.begin_change()?;
        let (next_hold, released_projects) = {
            let mut inner = self.inner.lock().expect("dashboard lock poisoned");
            let was_on = inner.saved.hold.on;
            inner.saved.hold = if on {
                HoldState {
                    on: true,
                    since: if was_on {
                        inner.saved.hold.since.clone()
                    } else {
                        Some(now_iso())
                    },
                    note: note.chars().take(300).collect(),
                }
            } else {
                HoldState::default()
            };
            let released = if was_on && !on {
                std::mem::take(&mut inner.held_projects)
            } else {
                Vec::new()
            };
            (inner.saved.hold.clone(), released)
        };
        self.persist().await?;
        self.publish(
            serde_json::json!({ "type": "hold", "hold": &next_hold }),
            true,
        );
        Ok((next_hold, released_projects))
    }

    // ---- Approvals -------------------------------------------------------------------------

    pub async fn request_approval(&self, req: ApprovalRequest) -> StoreResult<ApprovalDecision> {
        let filmed = filmed_by(&req);
        let match_key = question_key(&req);
        let resend = req.verb == "project"
            && req.input.get("action").and_then(Value::as_str) == Some("import");

        let _held = self.begin_change()?;
        let (decision, needs_persist) = {
            let mut inner = self.inner.lock().expect("dashboard lock poisoned");
            let saved = &inner.saved;
            let settings = &saved.settings;
            let policy = |kind: &str| saved.policy(req.project_id.as_deref(), kind);
            if let Some(denied) = req
                .kinds
                .iter()
                .find(|k| policy(&k.kind) == ApprovalPolicy::Deny)
            {
                return Ok(ApprovalDecision::Denied {
                    kind: denied.kind.clone(),
                    summary: denied.summary.clone(),
                });
            }
            let mut asking: Vec<&ApprovalKindSpec> = req
                .kinds
                .iter()
                .filter(|k| policy(&k.kind) != ApprovalPolicy::Allow)
                .collect();
            // Nothing to ask, but only because of Auto mode: keep a record that says so.
            let by_auto = asking.is_empty();
            if by_auto {
                asking = (req.kinds.iter())
                    .filter(|k| settings.allowed_by_auto(&k.kind))
                    .collect();
            }
            if asking.is_empty() {
                return Ok(ApprovalDecision::Allowed { id: None });
            }
            let nobody = req.nobody.clone().filter(|_| {
                !by_auto
                    && asking
                        .iter()
                        .all(|k| UNSEEN_KINDS.contains(&k.kind.as_str()))
            });

            let primary_kind = asking[0].kind.clone();
            if let Some(allowed) = inner.saved.approvals.iter_mut().find(|a| {
                a.status == "allowed"
                    && a.used != Some(true)
                    && a.resend
                    && a.kind == primary_kind
                    && a.project_id == req.project_id
                    && a.r#match == match_key
            }) {
                allowed.used = Some(true);
                let id = allowed.id.clone();
                (ApprovalDecision::Allowed { id: Some(id) }, true)
            } else if let Some(pending) = inner
                .saved
                .approvals
                .iter()
                .find(|a| {
                    a.status == "pending"
                        && a.kind == primary_kind
                        && a.project_id == req.project_id
                        && a.r#match == match_key
                        && a.rev == req.rev
                        // The microphone or the sound added or left out is a new question, which
                        // takes the place of this one below.
                        && filmed.is_none_or(|(kind, targets)| {
                            let asked = a.targets.as_ref().and_then(|t| t.get(kind));
                            asked == Some(targets)
                        })
                })
                .filter(|_| nobody.is_none() && !by_auto)
            {
                return Ok(ApprovalDecision::Pending {
                    id: pending.id.clone(),
                    summary: pending.summary.clone(),
                    rev: pending.rev,
                    replaced: None,
                });
            } else {
                let id = format!("Q{}", inner.saved.next_approval);
                inner.saved.next_approval += 1;
                let summary: String = asking
                    .iter()
                    .map(|k| k.summary.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
                    .chars()
                    .take(300)
                    .collect();

                // The same call waits once, also when Auto mode now covers a part of it.
                let mut replaced_id = None;
                if let Some(old_pending) = inner.saved.approvals.iter_mut().find(|a| {
                    a.status == "pending"
                        && a.project_id == req.project_id
                        && a.r#match == match_key
                }) {
                    let why = match req.rev {
                        _ if by_auto => format!("Auto mode let {id} go on instead"),
                        Some(r) => format!("{id} asks for rev {r} instead"),
                        None => format!("{id} asks again instead"),
                    };
                    old_pending.status = "replaced".to_string();
                    old_pending.answered_at = Some(now_iso());
                    old_pending.result = Some(ApprovalResult {
                        text: why,
                        is_error: false,
                        job: None,
                    });
                    replaced_id = Some(old_pending.id.clone());
                }

                let mut targets_map = BTreeMap::new();
                for k in &asking {
                    if let Some(ref t) = k.targets {
                        targets_map.insert(k.kind.clone(), t.clone());
                    }
                }
                // The facts of every kind it asks for, side by side.
                let mut facts = serde_json::Map::new();
                for spec in asking.iter().filter_map(|k| k.spec.as_ref()) {
                    facts.extend(spec.as_object().cloned().unwrap_or_default());
                }
                let spec = (!facts.is_empty()).then_some(Value::Object(facts));

                let record = ApprovalRecord {
                    id: id.clone(),
                    kind: primary_kind,
                    kinds: asking.iter().map(|k| k.kind.clone()).collect(),
                    project_id: req.project_id.clone(),
                    verb: req.verb,
                    input: Some(req.input),
                    r#match: match_key,
                    client: req.client,
                    agent: req.agent,
                    targets: if targets_map.is_empty() {
                        None
                    } else {
                        Some(targets_map)
                    },
                    rev: req.rev,
                    summary: summary.clone(),
                    status: match (by_auto, nobody.is_some()) {
                        (true, _) => "allowed",
                        (_, true) => NOT_SEEN,
                        _ => "pending",
                    }
                    .to_string(),
                    spec,
                    resend,
                    // Spent at once: the same call asks again when the mode is back to Ask.
                    used: by_auto.then_some(true),
                    created_at: now_iso(),
                    answered_at: (by_auto || nobody.is_some()).then(now_iso),
                    note: String::new(),
                    always: None,
                    via: match (by_auto, nobody.is_some()) {
                        (true, _) => Some(VIA_AUTO.to_string()),
                        (_, true) => Some("nobody".to_string()),
                        _ => None,
                    },
                    words: nobody.clone(),
                    result: by_auto.then(|| ApprovalResult {
                        text: "Auto mode let it go on.".to_string(),
                        is_error: false,
                        job: None,
                    }),
                    extra: BTreeMap::new(),
                };
                inner.saved.approvals.push(record);
                while inner.saved.approvals.len() > APPROVALS_KEPT {
                    // The oldest answered one goes first: a question that waits is not lost.
                    let answered =
                        (inner.saved.approvals.iter()).position(|a| a.status != "pending");
                    inner.saved.approvals.remove(answered.unwrap_or(0));
                }
                let decision = if by_auto || nobody.is_some() {
                    ApprovalDecision::Allowed { id: Some(id) }
                } else {
                    ApprovalDecision::Pending {
                        id,
                        summary,
                        rev: req.rev,
                        replaced: replaced_id,
                    }
                };
                (decision, true)
            }
        };

        if needs_persist {
            self.persist().await?;
        }
        Ok(decision)
    }

    /// Answer a pending approval (`allow` or `deny`), running `run` when allowed and not `resend`.
    /// Share link URLs are stored in the single-consumption in-memory map and redacted from disk.
    pub async fn answer_approval<F, Fut>(
        &self,
        id: &str,
        ans: ApprovalAnswer,
        run: F,
    ) -> StoreResult<ApprovalRecord>
    where
        F: FnOnce(ApprovalRecord) -> Fut,
        Fut: std::future::Future<Output = ApprovedRunReply>,
    {
        if !["allow", "deny", GO_ON].contains(&ans.decision.as_str()) {
            return Err(StoreError::dashboard(400, "decision is allow or deny."));
        }
        let nobody = ans.decision == GO_ON;
        let chat = ans.via == "chat";
        let auto = ans.via == VIA_AUTO;
        if chat && ans.words.trim().is_empty() {
            return Err(StoreError::dashboard(
                400,
                "An answer from the chat keeps the person's words: give words.",
            ));
        }
        let always = !chat && !auto && ans.always;
        let clean_note: String = ans.note.trim().chars().take(500).collect();

        let held = self.begin_change()?;
        let (snapshot, is_denied, is_resend, before) = {
            let mut inner = self.inner.lock().expect("dashboard lock poisoned");
            let idx = inner
                .saved
                .approvals
                .iter()
                .position(|a| a.id == id)
                .ok_or_else(|| StoreError::dashboard(404, format!("No approval {id}.")))?;

            if inner.saved.approvals[idx].status != "pending" {
                let st = inner.saved.approvals[idx].status.clone();
                let why = if st == "canceled" || st == "replaced" {
                    let txt = inner.saved.approvals[idx]
                        .result
                        .as_ref()
                        .map_or("", |r| r.text.as_str());
                    format!("no longer waits: {txt}")
                } else {
                    format!("was already answered ({st})")
                };
                return Err(StoreError::dashboard(409, format!("{id} {why}.")));
            }

            // Auto mode answers only what the settings let go on right now.
            if auto {
                let asked = &inner.saved.approvals[idx];
                let (kinds, project) = (asked.all_kinds(), asked.project_id.as_deref());
                let settings = &inner.saved.settings;
                let covered = ans.decision == "allow"
                    && (kinds.iter())
                        .all(|k| inner.saved.policy(project, k) == ApprovalPolicy::Allow)
                    && kinds.iter().any(|k| settings.allowed_by_auto(k));
                if !covered {
                    let why = format!("{id} needs the person: Auto mode does not cover it.");
                    return Err(StoreError::dashboard(400, why));
                }
            }

            let rules = inner.saved.settings.approvals.clone();
            let stopped = inner.saved.filming_stopped.clone();
            let approval = &mut inner.saved.approvals[idx];
            let before = (approval.clone(), rules, stopped);
            if nobody && (approval.kinds.iter()).any(|kind| !UNSEEN_KINDS.contains(&kind.as_str()))
            {
                let why = format!(
                    "{id} needs a person: only a final render or a large import goes on without one."
                );
                return Err(StoreError::dashboard(400, why));
            }
            approval.status = if nobody {
                NOT_SEEN.to_string()
            } else if ans.decision == "allow" {
                "allowed".to_string()
            } else {
                "denied".to_string()
            };
            approval.answered_at = Some(now_iso());
            approval.note = clean_note;
            approval.always = Some(always);
            let via = match (nobody, chat) {
                (true, _) => "nobody",
                (false, true) => "chat",
                (false, false) if auto => VIA_AUTO,
                (false, false) => "dashboard",
            };
            approval.via = Some(via.to_string());
            if chat {
                approval.words = Some(ans.words.trim().chars().take(500).collect());
            }

            if auto && approval.resend {
                // The agent sends it again itself, and Auto mode lets that one go on too.
                approval.used = Some(true);
            }

            let kinds = approval.all_kinds();
            let snap = approval.clone();
            let denied = snap.status == "denied";
            let resend = snap.resend;
            if snap.status == "allowed" && kinds.iter().any(|kind| kind == FILM_SITE) {
                let project = snap.project_id.as_deref();
                (inner.saved.filming_stopped).retain(|id| project != Some(id.as_str()));
            }

            if always {
                let policy = if ans.decision == "allow" {
                    ApprovalPolicy::Allow
                } else {
                    ApprovalPolicy::Deny
                };
                for k in kinds {
                    // Allowed this once: no rule may let a kind that always asks go on alone.
                    if policy == ApprovalPolicy::Allow && ALWAYS_ASK_KINDS.contains(&k.as_str()) {
                        continue;
                    }
                    inner.saved.settings.approvals.insert(k, policy);
                }
                end_yeses_set_to_never(&mut inner.saved);
            }

            (snap, denied, resend, before)
        };

        if let Err(error) = self.persist().await {
            // Not saved: it waits as before, and no "always" rule is in force.
            let (waiting, rules, stopped) = before;
            let mut inner = self.inner.lock().expect("dashboard lock poisoned");
            if let Some(entry) = inner.saved.approvals.iter_mut().find(|a| a.id == id) {
                *entry = waiting;
            }
            inner.saved.settings.approvals = rules;
            inner.saved.filming_stopped = stopped;
            return Err(error);
        }
        // Not held while the approved action runs: it may take long.
        drop(held);
        if is_denied || is_resend {
            return Ok(snapshot.public_copy());
        }

        let reply = run(snapshot.clone()).await;
        let made_link = !reply.is_error
            && (snapshot.kinds.iter().any(|k| k == "share-link") || snapshot.kind == "share-link");
        if made_link && let Some(link) = reply.share_link {
            self.share_links.insert(snapshot.id.clone(), link);
        }
        let result_text = if made_link {
            SHARE_LINK_RESULT.to_string()
        } else {
            let first_line = reply.text.lines().next().unwrap_or("");
            let truncated: String = first_line.chars().take(400).collect();
            hide_share_secrets(&truncated)
        };

        let _held = self.begin_change()?;
        let public = {
            let mut inner = self.inner.lock().expect("dashboard lock poisoned");
            let entry = inner
                .saved
                .approvals
                .iter_mut()
                .find(|a| a.id == id)
                .ok_or_else(|| StoreError::dashboard(404, format!("No approval {id}.")))?;
            entry.result = Some(ApprovalResult {
                text: result_text,
                is_error: reply.is_error,
                job: reply.job,
            });
            entry.public_copy()
        };
        self.persist().await?;
        Ok(public)
    }

    /// Withdraw a pending approval. Returns `Ok(None)` when not pending.
    pub async fn cancel_approval(&self, id: &str) -> StoreResult<Option<ApprovalRecord>> {
        let lower = id.to_ascii_lowercase();
        let _held = self.begin_change()?;
        let canceled = {
            let mut inner = self.inner.lock().expect("dashboard lock poisoned");
            let Some(entry) = inner
                .saved
                .approvals
                .iter_mut()
                .find(|a| a.id.to_ascii_lowercase() == lower)
            else {
                return Ok(None);
            };
            if entry.status != "pending" {
                return Ok(None);
            }
            entry.status = "canceled".to_string();
            entry.answered_at = Some(now_iso());
            entry.result = Some(ApprovalResult {
                text: "the agent withdrew it".to_string(),
                is_error: false,
                job: None,
            });
            entry.public_copy()
        };
        self.persist().await?;
        Ok(Some(canceled))
    }

    pub fn get_approval(&self, id: &str) -> Option<ApprovalRecord> {
        let lower = id.to_ascii_lowercase();
        self.refresh();
        self.inner
            .lock()
            .expect("dashboard lock poisoned")
            .saved
            .approvals
            .iter()
            .find(|a| a.id.to_ascii_lowercase() == lower)
            .cloned()
    }

    /// True when the person already allowed `kind` for everything in `targets` in this project, so
    /// it is not asked twice. It is read from the answers kept here, so it ends when they answer
    /// no to all or a part of it later (or to it and more), when they set the rule to Never, or
    /// when that answer is no longer among the last [`APPROVALS_KEPT`].
    /// What Auto mode or a job with nobody there let go on is not the person's yes.
    pub fn person_allowed(&self, project_id: &str, kind: &str, targets: &[String]) -> bool {
        self.refresh();
        let mut inner = self.inner.lock().expect("dashboard lock poisoned");
        standing_yes(&mut inner.saved.approvals, project_id, kind, targets).is_some()
    }

    /// Uses up the person's yes to one thing, so the next time asks again. False when there is
    /// none to use.
    pub async fn spend_yes(&self, project_id: &str, kind: &str, target: &str) -> StoreResult<bool> {
        let _held = self.begin_change()?;
        {
            let mut inner = self.inner.lock().expect("dashboard lock poisoned");
            let targets = [target.to_string()];
            let Some(yes) = standing_yes(&mut inner.saved.approvals, project_id, kind, &targets)
            else {
                return Ok(false);
            };
            yes.used = Some(true);
        }
        self.persist().await?;
        Ok(true)
    }

    pub fn approvals(&self, project_id: Option<&str>) -> Vec<ApprovalRecord> {
        self.refresh();
        self.inner
            .lock()
            .expect("dashboard lock poisoned")
            .saved
            .approvals
            .iter()
            .filter(|a| project_id.is_none_or(|pid| a.project_id.as_deref() == Some(pid)))
            .map(ApprovalRecord::public_copy)
            .collect()
    }

    /// What the waiting requests of one kind are about, which the public copies leave out.
    pub fn pending_targets(&self, project_id: &str, kind: &str) -> Vec<String> {
        self.refresh();
        let inner = self.inner.lock().expect("dashboard lock poisoned");
        let waiting = inner.saved.approvals.iter();
        waiting
            .filter(|a| a.status == "pending" && a.project_id.as_deref() == Some(project_id))
            .filter_map(|a| a.targets.as_ref()?.get(kind))
            .flatten()
            .cloned()
            .collect()
    }

    pub fn pending_count(&self) -> usize {
        self.refresh();
        self.inner
            .lock()
            .expect("dashboard lock poisoned")
            .saved
            .approvals
            .iter()
            .filter(|a| a.status == "pending")
            .count()
    }

    /// Consume the in-memory share link created by an approved `share-link` action, once.
    pub fn take_share_link(&self, approval_id: &str) -> Option<ShareLinkPayload> {
        self.share_links.take(approval_id)
    }
}

// ---- runtime.json --------------------------------------------------------------------------

/// Connection file written by the desktop app (`runtime.json`, `0o600`, `<= 4096 B`, uid-owned,
/// loopback `http://127.0.0.1:<port>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInfo {
    pub version: u32,
    pub origin: String,
    pub owner_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

fn is_valid_loopback_origin(origin: &str) -> bool {
    let Some(rest) = origin.strip_prefix("http://127.0.0.1:") else {
        return false;
    };
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    rest.parse::<u16>().is_ok_and(|port| port > 0)
}

fn is_valid_owner_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Atomically write `runtime.json` with `0o600` permissions after verifying version, loopback
/// origin, 64-char hex owner token, and `<= 4096 B` size cap.
pub fn write_runtime_file(path: &Path, info: &RuntimeInfo) -> StoreResult<()> {
    if info.version != RUNTIME_VERSION {
        return Err(StoreError::coded(
            "ERR_RUNTIME",
            400,
            "runtime.json version must be 1.",
        ));
    }
    if !is_valid_loopback_origin(&info.origin) {
        return Err(StoreError::coded(
            "ERR_RUNTIME",
            400,
            "runtime.json origin must be http://127.0.0.1:<port>.",
        ));
    }
    if !is_valid_owner_token(&info.owner_token) {
        return Err(StoreError::coded(
            "ERR_RUNTIME",
            400,
            "runtime.json ownerToken must be a 64-character lowercase hex digest.",
        ));
    }
    let bytes = serde_json::to_vec(info)?;
    if bytes.len() as u64 > RUNTIME_FILE_MAX_BYTES {
        return Err(StoreError::coded(
            "ERR_RUNTIME",
            400,
            "runtime.json cannot exceed 4096 bytes.",
        ));
    }
    write_atomic(path, &bytes)?;
    Ok(())
}

/// Strictly read and validate `runtime.json`:
/// - Must be a regular file (never a symlink)
/// - Size `<= 4096` bytes
/// - Mode `(mode & 0o077) == 0` (owner-only permissions)
/// - Owned by current user (`meta.uid() == getuid()`)
/// - Valid JSON with `version == 1`, loopback `http://127.0.0.1:<port>`, 64-hex `ownerToken`.
///
/// Returns `None` if any security or format check fails.
pub fn read_runtime_file(path: &Path) -> Option<RuntimeInfo> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    if meta.len() > RUNTIME_FILE_MAX_BYTES {
        return None;
    }
    if (meta.mode() & 0o077) != 0 {
        return None;
    }
    if meta.uid() != current_uid() {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let info: RuntimeInfo = serde_json::from_str(&text).ok()?;
    if info.version != RUNTIME_VERSION
        || !is_valid_loopback_origin(&info.origin)
        || !is_valid_owner_token(&info.owner_token)
    {
        return None;
    }
    Some(info)
}
