//! `kino setup`: safely installs, updates, or uninstalls kino's MCP server entries and skill
//! files for Claude Code (`claude`), Codex (`codex`), and Antigravity (`agy`).
//!
//! Guarantees:
//! - `--dry-run` plans and prints every action without modifying any file.
//! - Config updates use atomic temp-file + rename and create a `.bak` backup before modifying
//!   existing files.
//! - Unrelated JSON keys, other MCP servers, and unrelated TOML sections are always preserved.
//! - Non-kino skill directories and invalid JSON configs are reported as blocked, never overwritten.
//! - Every skill copy carries a small record of what was copied (`COPY_RECORD`), so a copy the
//!   person edited is told apart from an old one, and is backed up before it is replaced.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::types::AgentError;

/// Which agent client(s) `kino setup` should target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SetupClient {
    Claude,
    Codex,
    Agy,
    All,
}

impl SetupClient {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            "agy" | "antigravity" => Ok(Self::Agy),
            "all" => Ok(Self::All),
            other => Err(format!(
                "Unknown client \"{other}\". Expected one of: claude, codex, agy, all."
            )),
        }
    }

    pub fn expand(self) -> Vec<SingleClient> {
        match self {
            Self::Claude => vec![SingleClient::Claude],
            Self::Codex => vec![SingleClient::Codex],
            Self::Agy => vec![SingleClient::Agy],
            Self::All => vec![SingleClient::Claude, SingleClient::Codex, SingleClient::Agy],
        }
    }
}

/// One concrete agent client supported by `kino setup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SingleClient {
    Claude,
    Codex,
    Agy,
}

impl SingleClient {
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Agy => "Antigravity",
        }
    }

    fn app(self) -> kino_platform::AgentAppKind {
        match self {
            Self::Claude => kino_platform::AgentAppKind::ClaudeCode,
            Self::Codex => kino_platform::AgentAppKind::Codex,
            Self::Agy => kino_platform::AgentAppKind::Agy,
        }
    }

    /// The agent's command-line program (`claude`, `codex`, `agy`).
    pub fn program(self) -> &'static str {
        self.app().program()
    }

    /// The page that installs the agent.
    pub fn install_url(self) -> &'static str {
        self.app().install_url()
    }

    pub fn mcp_config_path(self, home: &Path) -> PathBuf {
        match self {
            Self::Claude => home.join(".claude.json"),
            Self::Codex => home.join(".codex").join("config.toml"),
            Self::Agy => home.join(".gemini").join("config").join("mcp_config.json"),
        }
    }

    /// Where the agent keeps its copy of `skill`.
    pub fn skill_dir_path(self, home: &Path, skill: ShippedSkill) -> PathBuf {
        let folder = match self {
            Self::Claude => home.join(".claude"),
            Self::Codex => home.join(".agents"),
            Self::Agy => home.join(".gemini").join("config"),
        };
        folder.join("skills").join(skill.name())
    }
}

/// The skills kino gives an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShippedSkill {
    /// How to make a video with kino.
    Kino,
    /// A repository in, its launch video out. It needs the kino skill.
    LaunchVideo,
}

impl ShippedSkill {
    const ALL: [Self; 2] = [Self::Kino, Self::LaunchVideo];

    /// Its folder, and the name in its `SKILL.md`.
    fn name(self) -> &'static str {
        match self {
            Self::Kino => "kino",
            Self::LaunchVideo => "launch-video",
        }
    }

    /// Its folder beside the kino skill's own at `kino_source`.
    fn source(self, kino_source: &Path) -> PathBuf {
        match self {
            Self::Kino => kino_source.to_path_buf(),
            Self::LaunchVideo => kino_source.with_file_name(self.name()),
        }
    }

    /// Whether `dir` holds this skill, and not a skill of the person's with the same name.
    pub fn is_in(self, dir: &Path) -> bool {
        fs::read_to_string(dir.join("SKILL.md")).is_ok_and(|text| {
            let named = |line: &str| {
                let name = line.trim().strip_prefix("name:");
                name.is_some_and(|name| name.trim() == self.name())
            };
            text.lines().any(named) && text.contains("kino")
        })
    }
}

/// What kind of setup step is planned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepKind {
    Mcp,
    Skill,
}

/// Outcome / planned status of one setup step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Planned,
    Applied,
    AlreadyDone,
    Blocked,
}

/// One planned or executed step in a `kino setup` run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupStep {
    pub client: SingleClient,
    pub kind: StepKind,
    pub target: PathBuf,
    pub status: StepStatus,
    pub message: String,
}

/// Configuration for planning or running `kino setup`.
#[derive(Debug, Clone)]
pub struct SetupOptions {
    pub home: PathBuf,
    pub kino_bin: PathBuf,
    pub skill_source: Option<PathBuf>,
    pub client: SetupClient,
    pub dry_run: bool,
    pub uninstall: bool,
    pub include_mcp: bool,
    pub include_skill: bool,
    /// Where a skill copy the person edited is kept before it is replaced: the newest one per
    /// agent.
    pub backup_dir: PathBuf,
}

impl SetupOptions {
    /// Builds `SetupOptions` from CLI flags and environment variables (`KINO_SETUP_HOME` or `HOME`).
    pub fn from_env(
        client: SetupClient,
        dry_run: bool,
        uninstall: bool,
        only_skill: bool,
        only_mcp: bool,
    ) -> Result<Self, AgentError> {
        let home = std::env::var("KINO_SETUP_HOME")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::var("HOME").ok().filter(|s| !s.is_empty()))
            .map(PathBuf::from)
            .ok_or_else(|| {
                AgentError::Internal(
                    "Could not determine home directory (HOME is not set).".to_string(),
                )
            })?;

        // Through the `kino` command's link this is still the app itself.
        let kino_bin = std::env::current_exe()
            .and_then(fs::canonicalize)
            .unwrap_or_else(|_| PathBuf::from("kino"));
        let skill_source = discover_skill_source(&kino_bin);
        let backup_dir = skill_backup_dir(&home_data_dir(&home));

        let (include_mcp, include_skill) = match (only_mcp, only_skill) {
            (false, false) => (true, true),
            (m, s) => (m, s),
        };

        Ok(Self {
            home,
            kino_bin,
            skill_source,
            client,
            dry_run,
            uninstall,
            include_mcp,
            include_skill,
            backup_dir,
        })
    }
}

/// kino's own data folder in the home folder `home`.
pub fn home_data_dir(home: &Path) -> PathBuf {
    let base = if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support")
    } else {
        home.join(".local").join("share")
    };
    base.join("kino").join("data")
}

/// Where replaced skill copies are kept inside a kino data folder.
pub fn skill_backup_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("skill-backups")
}

/// Full report returned by `plan_setup` or `execute_setup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupReport {
    pub dry_run: bool,
    pub uninstall: bool,
    pub steps: Vec<SetupStep>,
}

impl SetupReport {
    pub fn has_blocked(&self) -> bool {
        self.steps.iter().any(|s| s.status == StepStatus::Blocked)
    }

    pub fn format_human(&self) -> String {
        let mut lines = Vec::new();
        let mode = if self.uninstall {
            "kino setup --uninstall"
        } else {
            "kino setup"
        };
        lines.push(format!(
            "{mode}{}:",
            if self.dry_run { " (dry run)" } else { "" }
        ));

        for step in &self.steps {
            let icon = match step.status {
                StepStatus::Applied => "[OK]",
                StepStatus::AlreadyDone => "[DONE]",
                StepStatus::Planned => "[PLAN]",
                StepStatus::Blocked => "[BLOCKED]",
            };
            lines.push(format!(
                "  {icon} {}: {}",
                step.client.label(),
                step.message
            ));
        }

        if self.dry_run {
            lines.push("(--dry-run: nothing changed)".to_string());
        } else if self
            .steps
            .iter()
            .all(|s| s.status == StepStatus::AlreadyDone)
        {
            lines.push("Nothing to change.".to_string());
        } else if self.has_blocked() {
            lines.push(
                "Some items were skipped because they are blocked; see [BLOCKED] lines above."
                    .to_string(),
            );
        } else {
            lines.push(
                "Done. Run `kino doctor` to verify FFmpeg, helpers, and client setup.".to_string(),
            );
        }
        lines.join("\n")
    }
}

/// Finds the `skills/kino` folder that belongs to the program at `kino_bin`:
/// `KINO_SKILL_SOURCE`, then the copy installed with it (`kino_platform::resources_dir_of`), then
/// the source checkout the program was built in, then the current folder.
pub fn discover_skill_source(kino_bin: &Path) -> Option<PathBuf> {
    let explicit = std::env::var("KINO_SKILL_SOURCE")
        .ok()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let installed = kino_platform::resources_dir_of(kino_bin);
    let checkout = kino_bin.ancestors().take(5).map(Path::to_path_buf);
    let here = std::env::current_dir().ok();
    explicit
        .into_iter()
        .chain(
            installed
                .into_iter()
                .chain(checkout)
                .chain(here)
                .map(|folder| folder.join("skills").join("kino")),
        )
        .find(|folder| folder.join("SKILL.md").is_file())
}

/// Plans setup without writing any files.
pub fn plan_setup(opts: &SetupOptions) -> SetupReport {
    let mut dry = opts.clone();
    dry.dry_run = true;
    execute_setup(&dry).unwrap_or_else(|e| SetupReport {
        dry_run: true,
        uninstall: opts.uninstall,
        steps: vec![SetupStep {
            client: SingleClient::Claude,
            kind: StepKind::Mcp,
            target: opts.home.clone(),
            status: StepStatus::Blocked,
            message: e.to_string(),
        }],
    })
}

/// Executes (or dry-runs) `kino setup` according to `opts`.
pub fn execute_setup(opts: &SetupOptions) -> Result<SetupReport, AgentError> {
    let mut steps = Vec::new();
    for client in opts.client.expand() {
        if opts.include_mcp {
            let step = handle_mcp_step(client, opts)?;
            steps.push(step);
        }
        if opts.include_skill {
            for skill in ShippedSkill::ALL {
                steps.extend(handle_skill_step(client, skill, opts)?);
            }
        }
    }
    Ok(SetupReport {
        dry_run: opts.dry_run,
        uninstall: opts.uninstall,
        steps,
    })
}

fn handle_mcp_step(client: SingleClient, opts: &SetupOptions) -> Result<SetupStep, AgentError> {
    let target = client.mcp_config_path(&opts.home);
    match client {
        SingleClient::Claude => handle_json_mcp(client, &target, opts, true),
        SingleClient::Agy => handle_json_mcp(client, &target, opts, false),
        SingleClient::Codex => handle_codex_toml_mcp(&target, opts),
    }
}

fn handle_json_mcp(
    client: SingleClient,
    target: &Path,
    opts: &SetupOptions,
    include_stdio_type: bool,
) -> Result<SetupStep, AgentError> {
    let bin_str = opts.kino_bin.to_string_lossy().to_string();
    let desired_entry = if include_stdio_type {
        json!({
            "type": "stdio",
            "command": bin_str,
            "args": ["mcp"],
        })
    } else {
        json!({
            "command": bin_str,
            "args": ["mcp"],
        })
    };

    let existed = target.exists();
    let mut root_map = if existed {
        let raw = fs::read_to_string(target)?;
        match serde_json::from_str::<Value>(&raw) {
            Ok(Value::Object(map)) => map,
            Ok(_) | Err(_) => {
                return Ok(SetupStep {
                    client,
                    kind: StepKind::Mcp,
                    target: target.to_path_buf(),
                    status: StepStatus::Blocked,
                    message: format!("{} is not a valid JSON object", target.display()),
                });
            }
        }
    } else {
        Map::new()
    };

    if opts.uninstall {
        let has_kino = root_map
            .get("mcpServers")
            .and_then(Value::as_object)
            .is_some_and(|servers| servers.contains_key("kino"));
        if !has_kino {
            return Ok(SetupStep {
                client,
                kind: StepKind::Mcp,
                target: target.to_path_buf(),
                status: StepStatus::AlreadyDone,
                message: format!("no kino MCP entry in {}", target.display()),
            });
        }
        let msg = format!("remove kino MCP entry from {}", target.display());
        if opts.dry_run {
            return Ok(SetupStep {
                client,
                kind: StepKind::Mcp,
                target: target.to_path_buf(),
                status: StepStatus::Planned,
                message: msg,
            });
        }
        if let Some(Value::Object(servers)) = root_map.get_mut("mcpServers") {
            servers.remove("kino");
        }
        let serialized = format!(
            "{}\n",
            serde_json::to_string_pretty(&Value::Object(root_map)).unwrap()
        );
        write_config_with_backup(target, serialized.as_bytes(), existed)?;
        return Ok(SetupStep {
            client,
            kind: StepKind::Mcp,
            target: target.to_path_buf(),
            status: StepStatus::Applied,
            message: msg,
        });
    }

    // Install / update path
    if let Some(existing_servers) = root_map.get("mcpServers")
        && !existing_servers.is_object()
    {
        return Ok(SetupStep {
            client,
            kind: StepKind::Mcp,
            target: target.to_path_buf(),
            status: StepStatus::Blocked,
            message: format!("mcpServers in {} is not a JSON object", target.display()),
        });
    }

    let already_matches = root_map
        .get("mcpServers")
        .and_then(Value::as_object)
        .and_then(|servers| servers.get("kino"))
        .is_some_and(|entry| entry == &desired_entry);

    if already_matches {
        return Ok(SetupStep {
            client,
            kind: StepKind::Mcp,
            target: target.to_path_buf(),
            status: StepStatus::AlreadyDone,
            message: format!("kino MCP entry already up to date in {}", target.display()),
        });
    }

    let action = if root_map
        .get("mcpServers")
        .and_then(Value::as_object)
        .is_some_and(|s| s.contains_key("kino"))
    {
        "update"
    } else {
        "add"
    };
    let msg = format!("{action} kino MCP entry in {}", target.display());
    if opts.dry_run {
        return Ok(SetupStep {
            client,
            kind: StepKind::Mcp,
            target: target.to_path_buf(),
            status: StepStatus::Planned,
            message: msg,
        });
    }

    let servers = root_map
        .entry("mcpServers".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    servers
        .as_object_mut()
        .unwrap()
        .insert("kino".to_string(), desired_entry);
    let serialized = format!(
        "{}\n",
        serde_json::to_string_pretty(&Value::Object(root_map)).unwrap()
    );
    write_config_with_backup(target, serialized.as_bytes(), existed)?;
    Ok(SetupStep {
        client,
        kind: StepKind::Mcp,
        target: target.to_path_buf(),
        status: StepStatus::Applied,
        message: msg,
    })
}

/// The command of the kino entry in `client`'s MCP config: `None` without an entry, an empty
/// string for an entry with no command.
pub fn mcp_command(client: SingleClient, home: &Path) -> Option<String> {
    let text = fs::read_to_string(client.mcp_config_path(home)).ok()?;
    if client == SingleClient::Codex {
        let lines: Vec<&str> = text.lines().collect();
        let (start, end) = find_toml_section(&lines, "[mcp_servers.kino]")?;
        let command = lines[start + 1..end].iter().find_map(|line| {
            let value = line
                .trim()
                .strip_prefix("command")?
                .trim_start()
                .strip_prefix('=')?
                .trim();
            serde_json::from_str::<String>(value)
                .ok()
                .or_else(|| Some(value.trim_matches('\'').to_string()))
        });
        return Some(command.unwrap_or_default());
    }
    let config: Value = serde_json::from_str(&text).ok()?;
    let entry = config.get("mcpServers")?.get("kino")?;
    Some(
        entry
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    )
}

/// Whether `client`'s existing `kino` MCP entry is explicitly disabled (`"disabled": true`).
pub fn mcp_is_disabled(client: SingleClient, home: &Path) -> bool {
    if client == SingleClient::Codex {
        return false;
    }
    let Ok(text) = fs::read_to_string(client.mcp_config_path(home)) else {
        return false;
    };
    let Ok(config) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    config
        .get("mcpServers")
        .and_then(|servers| servers.get("kino"))
        .and_then(|entry| entry.get("disabled"))
        .and_then(Value::as_bool)
        == Some(true)
}

fn toml_quote(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// Finds the `[mcp_servers.kino]` section range `(start_line, end_line_exclusive)` in a TOML file.
fn find_toml_section(lines: &[&str], header: &str) -> Option<(usize, usize)> {
    let start = lines.iter().position(|line| line.trim() == header)?;
    let mut end = start + 1;
    while end < lines.len() {
        let trimmed = lines[end].trim();
        if trimmed.starts_with('[') && !trimmed.starts_with("[[") {
            break;
        }
        if trimmed.starts_with("[[") {
            break;
        }
        end += 1;
    }
    Some((start, end))
}

fn handle_codex_toml_mcp(target: &Path, opts: &SetupOptions) -> Result<SetupStep, AgentError> {
    let header = "[mcp_servers.kino]";
    let cmd_line = format!("command = {}", toml_quote(&opts.kino_bin.to_string_lossy()));
    let args_line = "args = [\"mcp\"]".to_string();

    let existed = target.exists();
    let content = if existed {
        fs::read_to_string(target)?
    } else {
        String::new()
    };
    let lines: Vec<&str> = content.lines().collect();
    let section = find_toml_section(&lines, header);

    if opts.uninstall {
        let Some((start, end)) = section else {
            return Ok(SetupStep {
                client: SingleClient::Codex,
                kind: StepKind::Mcp,
                target: target.to_path_buf(),
                status: StepStatus::AlreadyDone,
                message: format!("no kino MCP entry in {}", target.display()),
            });
        };
        let msg = format!("remove [mcp_servers.kino] from {}", target.display());
        if opts.dry_run {
            return Ok(SetupStep {
                client: SingleClient::Codex,
                kind: StepKind::Mcp,
                target: target.to_path_buf(),
                status: StepStatus::Planned,
                message: msg,
            });
        }
        let mut kept: Vec<&str> = Vec::with_capacity(lines.len());
        kept.extend_from_slice(&lines[..start]);
        // Drop a single blank separator line immediately before the removed section if present.
        if kept.last().is_some_and(|l| l.trim().is_empty()) && end >= lines.len() {
            kept.pop();
        }
        kept.extend_from_slice(&lines[end..]);
        let mut updated = kept.join("\n");
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        write_config_with_backup(target, updated.as_bytes(), existed)?;
        return Ok(SetupStep {
            client: SingleClient::Codex,
            kind: StepKind::Mcp,
            target: target.to_path_buf(),
            status: StepStatus::Applied,
            message: msg,
        });
    }

    // Install / update path
    if let Some((start, end)) = section {
        let body = &lines[start + 1..end];
        let has_cmd = body.iter().any(|l| l.trim() == cmd_line);
        let has_args = body.iter().any(|l| l.trim() == args_line);
        if has_cmd && has_args {
            return Ok(SetupStep {
                client: SingleClient::Codex,
                kind: StepKind::Mcp,
                target: target.to_path_buf(),
                status: StepStatus::AlreadyDone,
                message: format!("kino MCP entry already up to date in {}", target.display()),
            });
        }
        let msg = format!("update [mcp_servers.kino] in {}", target.display());
        if opts.dry_run {
            return Ok(SetupStep {
                client: SingleClient::Codex,
                kind: StepKind::Mcp,
                target: target.to_path_buf(),
                status: StepStatus::Planned,
                message: msg,
            });
        }
        let mut new_lines: Vec<String> = lines[..=start].iter().map(|s| (*s).to_string()).collect();
        let mut replaced_cmd = false;
        let mut replaced_args = false;
        for line in body {
            let t = line.trim();
            if t.starts_with("command") && t[7..].trim_start().starts_with('=') {
                new_lines.push(cmd_line.clone());
                replaced_cmd = true;
            } else if t.starts_with("args") && t[4..].trim_start().starts_with('=') {
                new_lines.push(args_line.clone());
                replaced_args = true;
            } else {
                new_lines.push((*line).to_string());
            }
        }
        if !replaced_cmd {
            new_lines.push(cmd_line);
        }
        if !replaced_args {
            new_lines.push(args_line);
        }
        new_lines.extend(lines[end..].iter().map(|s| (*s).to_string()));
        let mut updated = new_lines.join("\n");
        if !updated.ends_with('\n') {
            updated.push('\n');
        }
        write_config_with_backup(target, updated.as_bytes(), existed)?;
        return Ok(SetupStep {
            client: SingleClient::Codex,
            kind: StepKind::Mcp,
            target: target.to_path_buf(),
            status: StepStatus::Applied,
            message: msg,
        });
    }

    let msg = format!("add [mcp_servers.kino] to {}", target.display());
    if opts.dry_run {
        return Ok(SetupStep {
            client: SingleClient::Codex,
            kind: StepKind::Mcp,
            target: target.to_path_buf(),
            status: StepStatus::Planned,
            message: msg,
        });
    }

    let mut updated = content;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    if !updated.is_empty() {
        updated.push('\n');
    }
    updated.push_str(header);
    updated.push('\n');
    updated.push_str(&cmd_line);
    updated.push('\n');
    updated.push_str(&args_line);
    updated.push('\n');
    write_config_with_backup(target, updated.as_bytes(), existed)?;

    Ok(SetupStep {
        client: SingleClient::Codex,
        kind: StepKind::Mcp,
        target: target.to_path_buf(),
        status: StepStatus::Applied,
        message: msg,
    })
}

fn write_config_with_backup(target: &Path, bytes: &[u8], existed: bool) -> Result<(), AgentError> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    if existed {
        let mut backup_name = target.as_os_str().to_os_string();
        backup_name.push(".bak");
        let backup_path = PathBuf::from(backup_name);
        let _ = fs::copy(target, &backup_path);
    }
    // The folder is the person's (it can be their home), so only the file changes.
    kino_store::atomic::write_atomic_shared(target, kino_store::atomic::FILE_MODE, |file| {
        std::io::Write::write_all(file, bytes)
    })
    .map(|_| ())
    .map_err(|e| AgentError::Internal(format!("Failed writing {}: {e}", target.display())))
}

/// The record kept inside each skill copy: which kino wrote it and what it wrote.
const COPY_RECORD: &str = ".kino-copy.json";

#[derive(Debug, Serialize, Deserialize)]
struct CopyRecord {
    version: String,
    files: String,
}

fn files_digest(files: &BTreeMap<PathBuf, Vec<u8>>) -> String {
    let mut hash = Sha256::new();
    for (path, data) in files {
        hash.update(path.to_string_lossy().as_bytes());
        hash.update([0]);
        hash.update((data.len() as u64).to_le_bytes());
        hash.update(data);
    }
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn write_copy_record(target: &Path, files: &BTreeMap<PathBuf, Vec<u8>>) -> Result<(), AgentError> {
    let record = CopyRecord {
        version: env!("CARGO_PKG_VERSION").to_string(),
        files: files_digest(files),
    };
    let text = serde_json::to_string(&record).unwrap_or_default();
    fs::write(target.join(COPY_RECORD), text)?;
    Ok(())
}

/// How an agent's copy of the kino skill compares with the one this kino ships.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillCopy {
    Missing,
    Current,
    /// An untouched copy from an older kino: safe to replace.
    Old,
    /// An untouched copy from a newer kino than this one.
    Newer,
    /// Different, with no record of who wrote it (copied before kino kept records).
    Unknown,
    /// The person changed it after kino copied it, or it is a link they made.
    Edited,
    /// Not a kino skill.
    Foreign,
}

/// Compares `client`'s copies of kino's skills with the ones at `source` (the kino skill's folder)
/// and beside it. The kino skill decides; one that goes with it only says what needs doing.
pub fn skill_copy(client: SingleClient, home: &Path, source: &Path) -> SkillCopy {
    let copy = |skill: ShippedSkill| {
        let files = read_folder_files(&skill.source(source));
        let ours = !files.is_empty();
        ours.then(|| compare_copy(skill, &client.skill_dir_path(home, skill), &files))
    };
    let kino = copy(ShippedSkill::Kino).unwrap_or(SkillCopy::Missing);
    if !matches!(kino, SkillCopy::Current | SkillCopy::Old) {
        return kino;
    }
    match copy(ShippedSkill::LaunchVideo) {
        Some(SkillCopy::Missing | SkillCopy::Old) => SkillCopy::Old,
        None | Some(SkillCopy::Current | SkillCopy::Foreign) => kino,
        Some(other) => other,
    }
}

fn compare_copy(
    skill: ShippedSkill,
    target: &Path,
    source_files: &BTreeMap<PathBuf, Vec<u8>>,
) -> SkillCopy {
    let files = read_folder_files(target);
    if files.is_empty() {
        return SkillCopy::Missing;
    }
    if files == *source_files {
        return SkillCopy::Current;
    }
    if !skill.is_in(target) {
        return SkillCopy::Foreign;
    }
    if target.is_symlink() {
        return SkillCopy::Edited;
    }
    let record = fs::read_to_string(target.join(COPY_RECORD))
        .ok()
        .and_then(|text| serde_json::from_str::<CopyRecord>(&text).ok());
    match record {
        None => SkillCopy::Unknown,
        Some(record) if record.files != files_digest(&files) => SkillCopy::Edited,
        Some(record)
            if kino_platform::update_package::is_newer(
                &record.version,
                env!("CARGO_PKG_VERSION"),
            ) =>
        {
            SkillCopy::Newer
        }
        Some(_) => SkillCopy::Old,
    }
}

fn read_folder_files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    fn walk(root: &Path, cur: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        let Ok(entries) = fs::read_dir(cur) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                walk(root, &path, out);
            } else if ft.is_file()
                && entry.file_name() != COPY_RECORD
                && entry.file_name() != ".DS_Store"
                && let Ok(rel) = path.strip_prefix(root)
                && let Ok(data) = fs::read(&path)
            {
                out.insert(rel.to_path_buf(), data);
            }
        }
    }
    if dir.is_dir() {
        walk(dir, dir, &mut files);
    }
    files
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), AgentError> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let ft = entry.file_type()?;
        if ft.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if ft.is_file() {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

/// Copies, updates or removes one skill for `client`. `None` when there is nothing to say: this
/// kino has no such skill, or there is none to remove.
fn handle_skill_step(
    client: SingleClient,
    skill: ShippedSkill,
    opts: &SetupOptions,
) -> Result<Option<SetupStep>, AgentError> {
    let target = client.skill_dir_path(&opts.home, skill);
    let name = skill.name();
    let main = skill == ShippedSkill::Kino;
    let step = |status: StepStatus, message: String| {
        Ok(Some(SetupStep {
            client,
            kind: StepKind::Skill,
            target: target.clone(),
            status,
            message,
        }))
    };
    // Another skill called kino is in the way. One that shares the second skill's name is not.
    let not_ours = |refused: &str| {
        let at = target.display();
        if main {
            step(
                StepStatus::Blocked,
                format!("{at} exists and is not a kino skill; {refused}"),
            )
        } else {
            step(
                StepStatus::AlreadyDone,
                format!("{at} is another skill with that name: left alone"),
            )
        }
    };

    if opts.uninstall {
        let Ok(meta) = fs::symlink_metadata(&target) else {
            if main {
                return step(
                    StepStatus::AlreadyDone,
                    "kino skill is not installed".to_string(),
                );
            }
            return Ok(None);
        };
        let is_link = meta.file_type().is_symlink();
        if !skill.is_in(&target) && !(main && is_link) {
            return not_ours("refusing to remove it");
        }
        let msg = format!("remove {name} skill at {}", target.display());
        if opts.dry_run {
            return step(StepStatus::Planned, msg);
        }
        if is_link {
            fs::remove_file(&target)?;
        } else {
            fs::remove_dir_all(&target)?;
        }
        return step(StepStatus::Applied, msg);
    }

    let Some(source) = opts.skill_source.as_deref().map(|kino| skill.source(kino)) else {
        if main {
            return step(
                StepStatus::Blocked,
                "could not locate skills/kino source folder (set KINO_SKILL_SOURCE)".to_string(),
            );
        }
        return Ok(None);
    };

    let source_files = read_folder_files(&source);
    if source_files.is_empty() {
        if main {
            return step(
                StepStatus::Blocked,
                format!("skill source {} is empty or unreadable", source.display()),
            );
        }
        return Ok(None);
    }

    let copy = compare_copy(skill, &target, &source_files);
    match copy {
        SkillCopy::Current => {
            // A copy from before kino kept records gets one, so the next update is automatic.
            if !opts.dry_run && !target.is_symlink() && !target.join(COPY_RECORD).exists() {
                write_copy_record(&target, &source_files)?;
            }
            return step(
                StepStatus::AlreadyDone,
                format!("skill already up to date in {}", target.display()),
            );
        }
        SkillCopy::Foreign => return not_ours("move it away and run setup again"),
        _ => {}
    }

    let verb = if copy == SkillCopy::Missing {
        "copy"
    } else {
        "update"
    };
    let msg = format!("{verb} the {name} skill to {}", target.display());
    if opts.dry_run {
        return step(StepStatus::Planned, msg);
    }

    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    // The new copy is complete before the old one goes, so a failure never leaves half a skill.
    let staged = target.with_file_name(format!(".kino-new-{}", std::process::id()));
    if staged.exists() {
        fs::remove_dir_all(&staged)?;
    }
    let copied = copy_dir_recursive(&source, &staged)
        .and_then(|()| write_copy_record(&staged, &source_files));
    if let Err(err) = copied {
        let _ = fs::remove_dir_all(&staged);
        return Err(err);
    }
    if matches!(copy, SkillCopy::Edited | SkillCopy::Unknown)
        && !target.is_symlink()
        && target.exists()
    {
        let backup = opts.backup_dir.join(match skill {
            ShippedSkill::Kino => client.program().to_string(),
            ShippedSkill::LaunchVideo => format!("{}-{name}", client.program()),
        });
        if backup.exists() {
            fs::remove_dir_all(&backup)?;
        }
        copy_dir_recursive(&target, &backup)?;
    }
    kino_store::atomic::replace_folder(&staged, &target)?;

    step(StepStatus::Applied, msg)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    /// The config sits in a folder of the person's (their home, a dotfiles checkout), not kino's.
    #[test]
    fn a_config_save_leaves_the_folder_the_mode_and_a_link_as_they_were() {
        let root = std::env::temp_dir().join(format!("kino-config-{}", uuid::Uuid::new_v4()));
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        fs::create_dir_all(root.join("dotfiles")).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        let real = root.join("dotfiles/config.toml");
        fs::write(&real, "old").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o644)).unwrap();
        let link = root.join("config.toml");
        symlink(&real, &link).unwrap();

        write_config_with_backup(&link, b"new", true).unwrap();

        assert_eq!(mode(&root), 0o755);
        assert_eq!(mode(&real), 0o644);
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "new");
        assert_eq!(
            fs::read_to_string(root.join("config.toml.bak")).unwrap(),
            "old"
        );
        fs::remove_dir_all(root).unwrap();
    }
}
