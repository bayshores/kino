//! Each installed agent app's own list of models, asked from the app itself, never hardcoded:
//! - Claude Code: the `initialize` control request of `claude -p --input-format stream-json`,
//!   whose answer lists `models` (the list its own model picker shows).
//! - Codex: `model/list` over `codex app-server` (JSON-RPC on stdin and stdout).
//! - Antigravity: `agy models` (one `id<TAB>name` line per model).
//!
//! kino never reads an app's credentials and never calls a provider's web API: the app answers
//! with its own sign-in. Lists are kept in `<data_dir>/agent/provider-models.json`, one entry per
//! app (at most `ProviderKind::ALL.len()` entries, `MODEL_LIST_LIMIT` models each), keyed by the
//! app binary's path, size and modified time, so an updated app is asked again.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kino_store::{ensure_private_dir, write_atomic};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::providers::{ProviderKind, sanitized_agent_env};
use crate::types::AgentError;

/// Most models kept for one app (the rest of a longer list is dropped).
pub const MODEL_LIST_LIMIT: usize = 40;
/// A kept list older than this is asked again when the agent menu opens.
pub const REFRESH_AFTER_SECS: u64 = 24 * 60 * 60;
/// The file, under `<data_dir>/agent/`, that keeps the lists.
pub const MODEL_CACHE_FILE: &str = "provider-models.json";
/// Longest wait for an app to answer with its list.
const ASK_TIMEOUT: Duration = Duration::from_secs(20);
/// Longest model id kino passes on (ids go on the app's command line).
const MODEL_ID_MAX: usize = 128;
/// The control request id kino sends to Claude Code.
const CLAUDE_REQUEST_ID: &str = "kino-models";

/// One model an app offers: the id the app takes and the name it shows for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModel {
    pub id: String,
    pub name: String,
}

/// What a kept list was asked from: the app binary's real path, size and modified time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BinaryKey {
    pub path: String,
    pub size: u64,
    pub modified_ms: u64,
}

impl BinaryKey {
    /// The key of the binary at `program` (a link is followed to the file it points at).
    pub fn of(program: &Path) -> Option<Self> {
        let real = std::fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
        let meta = std::fs::metadata(&real).ok()?;
        let modified_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as u64);
        Some(Self {
            path: real.to_string_lossy().into_owned(),
            size: meta.len(),
            modified_ms,
        })
    }
}

/// One app's kept list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelListEntry {
    pub key: BinaryKey,
    /// Seconds since 1970 when the app answered.
    pub fetched_at: u64,
    pub models: Vec<ProviderModel>,
}

/// Every app's kept list, by `ProviderKind::as_str`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCache {
    #[serde(default)]
    pub entries: BTreeMap<String, ModelListEntry>,
}

impl ModelCache {
    /// Where the lists are kept for a data folder.
    pub fn path_in(data_dir: &Path) -> PathBuf {
        data_dir.join("agent").join(MODEL_CACHE_FILE)
    }

    /// The kept lists; an absent or unreadable file is an empty cache.
    pub fn load(path: &Path) -> Self {
        let mut cache: Self = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        cache
            .entries
            .retain(|kind, _| ProviderKind::parse(kind).is_some_and(|k| k.as_str() == kind));
        cache
    }

    pub fn save(&self, path: &Path) -> Result<(), AgentError> {
        if let Some(dir) = path.parent() {
            ensure_private_dir(dir)?;
        }
        let bytes = serde_json::to_vec(self)
            .map_err(|e| AgentError::Internal(format!("could not write the model lists: {e}")))?;
        write_atomic(path, &bytes)?;
        Ok(())
    }

    /// The app's last known models (even when the app changed since; empty when never asked).
    pub fn models(&self, kind: ProviderKind) -> &[ProviderModel] {
        self.entries
            .get(kind.as_str())
            .map_or(&[], |entry| entry.models.as_slice())
    }

    /// True when the app has no list asked from this binary, or the list is a day old.
    pub fn needs_refresh(&self, kind: ProviderKind, key: &BinaryKey, now_secs: u64) -> bool {
        self.entries.get(kind.as_str()).is_none_or(|entry| {
            entry.key != *key || now_secs.saturating_sub(entry.fetched_at) >= REFRESH_AFTER_SECS
        })
    }

    /// Keeps a fresh answer (at most `MODEL_LIST_LIMIT` models).
    pub fn put(
        &mut self,
        kind: ProviderKind,
        key: BinaryKey,
        now_secs: u64,
        mut models: Vec<ProviderModel>,
    ) {
        models.truncate(MODEL_LIST_LIMIT);
        self.entries.insert(
            kind.as_str().to_string(),
            ModelListEntry {
                key,
                fetched_at: now_secs,
                models,
            },
        );
    }
}

/// Seconds since 1970 now.
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The model to start the app with: the saved one while the app still lists it, else `None`
/// (Default: the app decides).
pub fn resolve_model(saved: Option<&str>, listed: &[ProviderModel]) -> Option<String> {
    let saved = saved.map(str::trim).filter(|s| !s.is_empty())?;
    listed
        .iter()
        .any(|m| m.id == saved)
        .then(|| saved.to_string())
}

fn usable_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MODEL_ID_MAX
        && !id.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Adds a model unless its id is unusable or already listed.
fn push_model(out: &mut Vec<ProviderModel>, id: &str, name: &str) {
    if usable_id(id) && !out.iter().any(|m| m.id == id) && out.len() < MODEL_LIST_LIMIT {
        let name = name.trim();
        out.push(ProviderModel {
            id: id.to_string(),
            name: if name.is_empty() { id } else { name }
                .chars()
                .take(60)
                .collect(),
        });
    }
}

/// The models in Claude Code's answer to kino's `initialize` control request (one stdout line),
/// as its own picker lists them: not its "default" entry and not the ones it tucks away.
pub fn parse_claude_models(line: &str) -> Option<Vec<ProviderModel>> {
    let parsed: Value = serde_json::from_str(line.trim()).ok()?;
    if parsed.get("type").and_then(Value::as_str) != Some("control_response") {
        return None;
    }
    let response = parsed.get("response")?;
    if response.get("request_id").and_then(Value::as_str) != Some(CLAUDE_REQUEST_ID) {
        return None;
    }
    let listed = response.get("response")?.get("models")?.as_array()?;
    let mut out = Vec::new();
    for model in listed {
        let id = model.get("value").and_then(Value::as_str).unwrap_or("");
        let tucked = model.get("overflow").and_then(Value::as_bool) == Some(true);
        if id == "default" || tucked {
            continue;
        }
        let name = model
            .get("displayName")
            .and_then(Value::as_str)
            .unwrap_or(id);
        push_model(&mut out, id, name);
    }
    Some(out)
}

/// The models in Codex's `model/list` result, without the ones it hides from its picker.
pub fn parse_codex_models(result: &Value) -> Vec<ProviderModel> {
    let mut out = Vec::new();
    for model in result
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if model.get("hidden").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let id = model
            .get("model")
            .or_else(|| model.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let name = model
            .get("displayName")
            .and_then(Value::as_str)
            .unwrap_or(id);
        push_model(&mut out, id, name);
    }
    out
}

/// The models `agy models` prints, one `id<TAB>name` line each (other lines are not models).
pub fn parse_agy_models(stdout: &str) -> Vec<ProviderModel> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        if let Some((id, name)) = line.split_once('\t') {
            push_model(&mut out, id.trim(), name);
        }
    }
    out
}

/// What kino starts to ask an app, and the lines it writes to the app's stdin.
fn ask_command(kind: ProviderKind) -> (Vec<&'static str>, Vec<Value>) {
    match kind {
        ProviderKind::ClaudeCode => (
            vec![
                "-p",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
                "--strict-mcp-config",
                "--tools",
                "",
                "--no-session-persistence",
                "--setting-sources",
                "",
                "--disable-slash-commands",
            ],
            vec![json!({
                "type": "control_request",
                "request_id": CLAUDE_REQUEST_ID,
                "request": { "subtype": "initialize" },
            })],
        ),
        ProviderKind::Codex => (
            vec!["app-server"],
            vec![
                json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                        "params": { "clientInfo": { "name": "kino", "version": "1" } } }),
                json!({ "jsonrpc": "2.0", "method": "initialized" }),
                json!({ "jsonrpc": "2.0", "id": 2, "method": "model/list",
                        "params": { "limit": MODEL_LIST_LIMIT } }),
            ],
        ),
        ProviderKind::Agy => (vec!["models"], Vec::new()),
    }
}

/// The list in one stdout line, when this line is the app's answer.
fn answer_in_line(kind: ProviderKind, line: &str) -> Option<Vec<ProviderModel>> {
    match kind {
        ProviderKind::ClaudeCode => parse_claude_models(line),
        ProviderKind::Codex => {
            let parsed: Value = serde_json::from_str(line.trim()).ok()?;
            (parsed.get("id").and_then(Value::as_u64) == Some(2))
                .then(|| parsed.get("result").map(parse_codex_models))
                .flatten()
        }
        ProviderKind::Agy => None,
    }
}

/// Asks the app at `program` for its models, at low priority, in the private folder `cwd`, with
/// kino's own settings kept out of its environment; `env_overrides` (such as the login shell's
/// PATH, so a Finder-opened kino still runs a node-based app) win. Gives up after `ASK_TIMEOUT`.
pub async fn ask_models(
    kind: ProviderKind,
    program: &Path,
    cwd: &Path,
    env_overrides: &BTreeMap<String, String>,
) -> Result<Vec<ProviderModel>, AgentError> {
    ensure_private_dir(cwd)?;
    let (args, input) = ask_command(kind);
    let env: std::collections::HashMap<String, String> = std::env::vars().collect();
    let mut cmd = Command::new(program);
    cmd.args(&args)
        .current_dir(cwd)
        .env_clear()
        .envs(sanitized_agent_env(&env, env_overrides))
        .stdin(if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    // SAFETY: setpriority is async-signal-safe and changes only the new child process.
    unsafe {
        cmd.pre_exec(|| {
            libc::setpriority(libc::PRIO_PROCESS as _, 0, 10);
            Ok(())
        });
    }
    let label = kind.label();
    let mut child = cmd
        .spawn()
        .map_err(|e| AgentError::Internal(format!("{label} could not start: {e}")))?;
    // Stdin stays open until the answer: an app may stop reading once its input ends.
    let mut stdin = child.stdin.take();
    if let Some(pipe) = stdin.as_mut() {
        for line in &input {
            let mut text = line.to_string();
            text.push('\n');
            pipe.write_all(text.as_bytes())
                .await
                .map_err(|e| AgentError::Internal(format!("{label} did not listen: {e}")))?;
        }
        let _ = pipe.flush().await;
    }
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AgentError::Internal(format!("{label} gave no output")))?;
    let read = async {
        let mut lines = BufReader::new(stdout).lines();
        let mut all = String::new();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(models) = answer_in_line(kind, &line) {
                return Some(models);
            }
            if kind == ProviderKind::Agy {
                all.push_str(&line);
                all.push('\n');
            }
        }
        (kind == ProviderKind::Agy).then(|| parse_agy_models(&all))
    };
    let answer = tokio::time::timeout(ASK_TIMEOUT, read).await;
    drop(stdin);
    let _ = child.kill().await;
    match answer {
        Ok(Some(models)) => Ok(models),
        Ok(None) => Err(AgentError::Internal(format!("{label} listed no models"))),
        Err(_) => Err(AgentError::Internal(format!(
            "{label} did not list its models in time"
        ))),
    }
}
