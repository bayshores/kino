//! Each installed agent app's own list of models, asked from the app itself, never hardcoded:
//! - Claude Code: the `initialize` control request of `claude -p --input-format stream-json`,
//!   whose answer lists `models` (the list its own model picker shows).
//! - Codex: `model/list` over `codex app-server` (JSON-RPC on stdin and stdout).
//! - Antigravity: `agy models` (one `id<TAB>name` line per model).
//!
//! Effort levels come from the same answers: Claude Code's `supportedEffortLevels` and Codex's
//! `supportedReasoningEfforts` per model. Antigravity lists one model per level (`neon-high`
//! named `Neon (High)`); kino folds those into one model whose levels pick the listed id.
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
/// Longest effort level kino passes on.
const EFFORT_MAX: usize = 16;
/// Kept lists of an older shape (before effort levels and video-watching capability) are asked again.
const LIST_VERSION: u32 = 3;
/// Effort words in rising order, only to sort levels an app lists out of order (Antigravity);
/// a word not here keeps its listed place after these.
const EFFORT_ORDER: [&str; 8] = [
    "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
];

/// One model an app offers: the id the app takes, the name it shows for it, and the effort
/// levels it takes, lowest first (empty: the app offers no effort choice for it).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderModel {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    /// For an app that lists one model per level: the listed id for each level, in the app's
    /// order (the first is used when no level is chosen).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<EffortVariant>,
    /// Whether this model watches video natively (with audio when present).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub watches_video: bool,
}

/// One listed model that is another model at one effort level.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffortVariant {
    pub effort: String,
    pub id: String,
}

/// An app's answer: its models, and the effort levels it takes when no model is chosen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelList {
    pub models: Vec<ProviderModel>,
    pub default_efforts: Vec<String>,
}

/// What kino starts an app with: the model and the effort level (`None`: the app decides).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    pub model: Option<String>,
    pub effort: Option<String>,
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
    /// Effort levels the app takes with its own default model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_efforts: Vec<String>,
    /// The list's shape; an entry older than `LIST_VERSION` is asked again.
    #[serde(default)]
    pub version: u32,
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

    /// The app's last known list with its default effort levels.
    pub fn list(&self, kind: ProviderKind) -> ModelList {
        self.entries
            .get(kind.as_str())
            .map(|entry| ModelList {
                models: entry.models.clone(),
                default_efforts: entry.default_efforts.clone(),
            })
            .unwrap_or_default()
    }

    /// True when the app has no list asked from this binary, the list is a day old, or it was
    /// kept in an older shape.
    pub fn needs_refresh(&self, kind: ProviderKind, key: &BinaryKey, now_secs: u64) -> bool {
        self.entries.get(kind.as_str()).is_none_or(|entry| {
            entry.key != *key
                || entry.version < LIST_VERSION
                || now_secs.saturating_sub(entry.fetched_at) >= REFRESH_AFTER_SECS
        })
    }

    /// Keeps a fresh answer (at most `MODEL_LIST_LIMIT` models).
    pub fn put(&mut self, kind: ProviderKind, key: BinaryKey, now_secs: u64, list: ModelList) {
        let ModelList {
            mut models,
            default_efforts,
        } = list;
        models.truncate(MODEL_LIST_LIMIT);
        self.entries.insert(
            kind.as_str().to_string(),
            ModelListEntry {
                key,
                fetched_at: now_secs,
                models,
                default_efforts,
                version: LIST_VERSION,
            },
        );
    }

    /// The model and effort to start the app with, from the saved choices: each is used only
    /// while the app still lists it (a level only for the model it was listed with).
    pub fn launch(
        &self,
        kind: ProviderKind,
        saved_model: Option<&str>,
        saved_effort: Option<&str>,
    ) -> Launch {
        let list = self.list(kind);
        resolve_launch(saved_model, saved_effort, &list)
    }

    /// True when the resolved launch model (or saved model entry in the cache) watches video.
    pub fn watches_video(
        &self,
        kind: ProviderKind,
        resolved_id: Option<&str>,
        saved_id: Option<&str>,
    ) -> bool {
        let models = self.models(kind);
        if let Some(id) = resolved_id
            && let Some(m) = models
                .iter()
                .find(|m| m.id == id || m.variants.iter().any(|v| v.id == id))
        {
            return m.watches_video;
        }
        if let Some(id) = saved_id
            && let Some(m) = models.iter().find(|m| m.id == id)
        {
            return m.watches_video;
        }
        resolved_id
            .or(saved_id)
            .is_some_and(|id| model_watches_video(id, ""))
    }
}

/// See `ModelCache::launch`. A model listed once per level starts as the listed id of the
/// chosen level (or the app's first listed one), with no separate effort.
pub fn resolve_launch(
    saved_model: Option<&str>,
    saved_effort: Option<&str>,
    list: &ModelList,
) -> Launch {
    let model = resolve_model(saved_model, &list.models)
        .and_then(|id| list.models.iter().find(|m| m.id == id));
    let effort = saved_effort.map(str::trim).filter(|e| !e.is_empty());
    match model {
        Some(m) if !m.variants.is_empty() => {
            let variant = effort
                .and_then(|e| m.variants.iter().find(|v| v.effort == e))
                .unwrap_or(&m.variants[0]);
            Launch {
                model: Some(variant.id.clone()),
                effort: None,
            }
        }
        Some(m) => Launch {
            model: Some(m.id.clone()),
            effort: effort
                .filter(|e| m.efforts.iter().any(|l| l == e))
                .map(str::to_string),
        },
        None => Launch {
            model: None,
            effort: effort
                .filter(|e| list.default_efforts.iter().any(|l| l == e))
                .map(str::to_string),
        },
    }
}

/// An effort word an app may take on its command line.
pub fn usable_effort(effort: &str) -> bool {
    !effort.is_empty()
        && effort.len() <= EFFORT_MAX
        && effort
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// The usable effort words in a JSON list, as listed (each once).
fn efforts_in(list: Option<&Value>, word: impl Fn(&Value) -> Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in list.and_then(Value::as_array).into_iter().flatten() {
        if let Some(e) = word(item).filter(|e| usable_effort(e))
            && !out.iter().any(|o| o == e)
        {
            out.push(e.to_string());
        }
    }
    out
}

/// Levels lowest first by `EFFORT_ORDER`; unknown words keep their order after the known ones.
fn rank_efforts(mut efforts: Vec<String>) -> Vec<String> {
    efforts.sort_by_key(|e| {
        EFFORT_ORDER
            .iter()
            .position(|k| k == e)
            .unwrap_or(EFFORT_ORDER.len())
    });
    efforts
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

/// Pure fallback check for known native video-watching model families when a provider does not
/// report explicit video capability fields.
pub fn model_watches_video(id: &str, name: &str) -> bool {
    let combined = format!("{} {}", id.to_ascii_lowercase(), name.to_ascii_lowercase());
    if (combined.contains("gemini") && !combined.contains("embedding"))
        || combined.contains("qwen2.5-omni")
        || combined.contains("qwen3-omni")
    {
        return true;
    }
    astra_watches_video(&combined)
}

/// Matches `astra-6.3`, `astra 6.3`, `astra-6.4`+, `astra-7`+ and prefix forms like
/// `gpt-6.3-astra` / `GPT-6.3-Astra` while leaving earlier versions (`6.2`, `6`, `5`) and
/// date-stamped IDs (`astra-2026-01-01`) false.
fn astra_watches_video(lower: &str) -> bool {
    let version_ok = |ver: &str| -> bool {
        let mut parts = ver.split('.');
        let Some(major) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            return false;
        };
        if (7..=99).contains(&major) {
            return true;
        }
        if major == 6
            && let Some(minor) = parts.next().and_then(|s| s.parse::<u32>().ok())
        {
            return minor >= 3;
        }
        false
    };

    let mut rest = lower;
    while let Some(pos) = rest.find("astra") {
        // Suffix form: `astra-6.3`, `astra 6.4`, `astra-7`
        let after = &rest[pos + "astra".len()..];
        let trimmed_after = after.trim_start_matches(['-', '_', ' ', ':']);
        if trimmed_after.len() < after.len() {
            let end = trimmed_after
                .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                .unwrap_or(trimmed_after.len());
            if end > 0 && version_ok(&trimmed_after[..end]) {
                return true;
            }
        }
        // Prefix form: `gpt-6.3-astra`, `6.3 astra`, `gpt-7-astra`
        let before = &rest[..pos];
        let trimmed_before = before.trim_end_matches(['-', '_', ' ', ':']);
        if trimmed_before.len() < before.len() {
            let start = trimmed_before
                .rfind(|c: char| !(c.is_ascii_digit() || c == '.'))
                .map_or(0, |i| i + 1);
            if start < trimmed_before.len() && version_ok(&trimmed_before[start..]) {
                return true;
            }
        }
        rest = after;
    }
    false
}

/// Reads provider-reported video capability fields first, falling back to `model_watches_video`.
/// Explicit `supportsVideo: false` always opts out; some CLIs list only `["text", "image"]` in
/// `inputModalities` even for video-capable models, so an array without `"video"` falls back to
/// `model_watches_video`.
fn json_watches_video(model: &Value, id: &str, name: &str) -> bool {
    if let Some(explicit) = model.get("supportsVideo").and_then(Value::as_bool) {
        return explicit;
    }
    for key in ["modalities", "input_modalities", "inputModalities"] {
        if let Some(list) = model.get(key).and_then(Value::as_array)
            && list.iter().any(|entry| {
                entry
                    .as_str()
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("video"))
            })
        {
            return true;
        }
    }
    model_watches_video(id, name)
}

/// Adds a model unless its id is unusable or already listed.
fn push_model(
    out: &mut Vec<ProviderModel>,
    id: &str,
    name: &str,
    efforts: Vec<String>,
    watches_video: bool,
) {
    if usable_id(id) && !out.iter().any(|m| m.id == id) && out.len() < MODEL_LIST_LIMIT {
        let name = name.trim();
        out.push(ProviderModel {
            id: id.to_string(),
            name: if name.is_empty() { id } else { name }
                .chars()
                .take(60)
                .collect(),
            efforts,
            variants: Vec::new(),
            watches_video,
        });
    }
}

/// Claude Code's effort levels for one model entry (none when it says it takes no effort).
fn claude_efforts(model: &Value) -> Vec<String> {
    if model.get("supportsEffort").and_then(Value::as_bool) == Some(false) {
        return Vec::new();
    }
    efforts_in(model.get("supportedEffortLevels"), Value::as_str)
}

/// The models in Claude Code's answer to kino's `initialize` control request (one stdout line),
/// as its own picker lists them: not its "default" entry (whose levels are the default ones)
/// and not the ones it tucks away.
pub fn parse_claude_models(line: &str) -> Option<ModelList> {
    let parsed: Value = serde_json::from_str(line.trim()).ok()?;
    if parsed.get("type").and_then(Value::as_str) != Some("control_response") {
        return None;
    }
    let response = parsed.get("response")?;
    if response.get("request_id").and_then(Value::as_str) != Some(CLAUDE_REQUEST_ID) {
        return None;
    }
    let listed = response.get("response")?.get("models")?.as_array()?;
    let mut out = ModelList::default();
    for model in listed {
        let id = model.get("value").and_then(Value::as_str).unwrap_or("");
        if id == "default" {
            out.default_efforts = claude_efforts(model);
            continue;
        }
        if model.get("overflow").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let name = model
            .get("displayName")
            .and_then(Value::as_str)
            .unwrap_or(id);
        let watches = json_watches_video(model, id, name);
        push_model(&mut out.models, id, name, claude_efforts(model), watches);
    }
    Some(out)
}

/// The models in Codex's `model/list` result, without the ones it hides from its picker; the
/// default levels are those of the model it marks as its default.
pub fn parse_codex_models(result: &Value) -> ModelList {
    let mut out = ModelList::default();
    for model in result
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let efforts = efforts_in(model.get("supportedReasoningEfforts"), |e| {
            e.get("reasoningEffort").and_then(Value::as_str)
        });
        if model.get("isDefault").and_then(Value::as_bool) == Some(true) {
            out.default_efforts = efforts.clone();
        }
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
        let watches = json_watches_video(model, id, name);
        push_model(&mut out.models, id, name, efforts, watches);
    }
    out
}

/// A listed model that names a level: `neon-high` named `Neon (High)` is `neon` / `Neon` at
/// `high` (the id must end in the level the name gives in brackets).
fn level_of<'a>(id: &'a str, name: &'a str) -> Option<(&'a str, &'a str, String)> {
    let (base_name, rest) = name.trim().rsplit_once(" (")?;
    let level = rest.strip_suffix(')')?.to_ascii_lowercase();
    let base_id = id.strip_suffix(level.as_str())?.strip_suffix('-')?;
    (usable_effort(&level) && !base_id.is_empty() && !base_name.trim().is_empty())
        .then(|| (base_id, base_name.trim(), level))
}

/// The models `agy models` prints, one `id<TAB>name` line each (other lines are not models).
/// Two or more lines that are one model at different levels become that model with those
/// levels, at the place of its first line; any other line stays a model of its own.
pub fn parse_agy_models(stdout: &str) -> ModelList {
    let lines: Vec<(&str, &str)> = stdout
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(id, name)| (id.trim(), name.trim()))
        .filter(|(id, _)| usable_id(id))
        .collect();
    let base_of = |id: &str, name: &str| -> Option<String> {
        let (base_id, base_name, _) = level_of(id, name)?;
        let siblings = lines
            .iter()
            .filter(|(i, n)| {
                level_of(i, n).is_some_and(|(b, bn, _)| b == base_id && bn == base_name)
            })
            .count();
        (siblings >= 2).then(|| base_id.to_string())
    };
    let mut out = ModelList::default();
    for &(id, name) in &lines {
        let Some(base_id) = base_of(id, name) else {
            let watches = model_watches_video(id, name);
            push_model(&mut out.models, id, name, Vec::new(), watches);
            continue;
        };
        let Some((_, base_name, level)) = level_of(id, name) else {
            continue;
        };
        if !out.models.iter().any(|m| m.id == base_id) {
            let watches = model_watches_video(&base_id, base_name);
            push_model(&mut out.models, &base_id, base_name, Vec::new(), watches);
        }
        if let Some(model) = out.models.iter_mut().find(|m| m.id == base_id)
            && !model.variants.iter().any(|v| v.effort == level)
        {
            model.watches_video |= model_watches_video(id, name);
            model.variants.push(EffortVariant {
                effort: level.clone(),
                id: id.to_string(),
            });
            model.efforts = rank_efforts(model.variants.iter().map(|v| v.effort.clone()).collect());
        }
    }
    // With no model chosen, a level goes to the app's own default model as its thinking level
    // (`run_acp_turn` checks the session lists it): any level the app lists a model at.
    let mut all = Vec::new();
    for effort in out.models.iter().flat_map(|m| &m.efforts) {
        if !all.contains(effort) {
            all.push(effort.clone());
        }
    }
    out.default_efforts = rank_efforts(all);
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
fn answer_in_line(kind: ProviderKind, line: &str) -> Option<ModelList> {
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
) -> Result<ModelList, AgentError> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_watches_video_matches_known_families_only() {
        for (id, name) in [
            ("gemini-2.5-pro", "Gemini 2.5 Pro"),
            ("gemini-3-flash-high", "Gemini 3 Flash (High)"),
            ("astra-6.3", "Astra 6.3"),
            ("gpt-6.3-astra", "GPT-6.3-Astra"),
            ("gpt-6.4-astra", "GPT-6.4-Astra"),
            ("gpt-7-astra", "GPT-7-Astra"),
            ("astra-6.4-preview", "Astra 6.4"),
            ("my-model", "Astra 6.3 Turbo"),
            ("astra-7", "Astra 7"),
            ("astra-7.1", "Astra 7.1"),
            ("qwen2.5-omni-7b", "Qwen2.5 Omni"),
            ("qwen3-omni-30b", "Qwen3 Omni"),
        ] {
            assert!(
                model_watches_video(id, name),
                "expected video support for {id} ({name})"
            );
        }

        for (id, name) in [
            ("haiku", "Haiku 4.5"),
            ("sonnet", "Sonnet 4.5"),
            ("opus", "Opus 4.6"),
            ("gpt-5-codex", "GPT-5 Codex"),
            ("o3", "o3"),
            ("astra-6.2", "Astra 6.2"),
            ("astra-2026-01-01", "Astra 2026-01-01"),
            ("gemini-embedding-001", "Gemini Embedding"),
            ("gpt-6.2-astra", "GPT-6.2-Astra"),
            ("gpt-6-astra", "GPT-6-Astra"),
            ("gpt-6.2-sol", "GPT-6.2-Sol"),
            ("fable", "Fable 5.2"),
            ("astra-5", "Astra 5"),
            ("qwen2.5-vl-7b", "Qwen2.5 VL"),
            ("llama-3.3-70b", "Llama 3.3"),
        ] {
            assert!(
                !model_watches_video(id, name),
                "did not expect video support for {id} ({name})"
            );
        }
    }

    #[test]
    fn provider_reported_video_capability_overrides_name_fallback() {
        let claude = r#"{"type":"control_response","response":{"subtype":"success","request_id":"kino-models","response":{"models":[{"value":"custom-v","displayName":"Custom Model","supportsVideo":true},{"value":"gemini-novid","displayName":"Gemini Text","supportsVideo":false},{"value":"sonnet","displayName":"Sonnet 4.5"}]}}}"#;
        let parsed = parse_claude_models(claude).expect("parsed");
        assert!(parsed.models[0].watches_video);
        assert!(!parsed.models[1].watches_video);
        assert!(!parsed.models[2].watches_video);

        let codex = json!({
            "data": [
                { "id": "m1", "model": "mod-vid", "displayName": "Mod Video", "modalities": ["text", "video"] },
                { "id": "m2", "model": "mod-img", "displayName": "Mod Image", "input_modalities": ["text", "image"] },
                { "id": "m3", "model": "gemini-in", "displayName": "Gemini In" },
                { "id": "m4", "model": "gpt-6.3-astra", "displayName": "GPT-6.3-Astra", "inputModalities": ["text", "image"] }
            ]
        });
        let codex = parse_codex_models(&codex);
        assert!(codex.models[0].watches_video);
        assert!(!codex.models[1].watches_video);
        assert!(codex.models[2].watches_video);
        assert!(codex.models[3].watches_video);

        // Old version 2 entries trigger refresh.
        let mut cache = ModelCache::default();
        let key = BinaryKey {
            path: "/bin/stub".to_string(),
            size: 10,
            modified_ms: 20,
        };
        cache.put(ProviderKind::ClaudeCode, key.clone(), 100, parsed);
        assert!(!cache.needs_refresh(ProviderKind::ClaudeCode, &key, 101));
        cache
            .entries
            .get_mut(ProviderKind::ClaudeCode.as_str())
            .unwrap()
            .version = 2;
        assert!(cache.needs_refresh(ProviderKind::ClaudeCode, &key, 101));
    }

    #[test]
    fn model_cache_watches_video_resolves_variants_and_explicit_false() {
        let agy = parse_agy_models(
            "gemini-2.5-pro-low\tGemini 2.5 Pro (Low)\ngemini-2.5-pro-high\tGemini 2.5 Pro (High)\nclaude-sonnet-4\tClaude Sonnet 4\n",
        );
        let mut cache = ModelCache::default();
        let key = BinaryKey {
            path: "/bin/agy".to_string(),
            size: 1,
            modified_ms: 1,
        };
        cache.put(ProviderKind::Agy, key, 10, agy);
        assert!(cache.watches_video(ProviderKind::Agy, Some("gemini-2.5-pro-high"), None));
        assert!(cache.watches_video(ProviderKind::Agy, Some("gemini-2.5-pro"), None));
        assert!(!cache.watches_video(ProviderKind::Agy, Some("claude-sonnet-4"), None));
    }
}
