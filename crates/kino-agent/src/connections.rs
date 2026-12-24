//! What ties kino to the rest of this Mac, managed by the app: each agent's connection and its
//! copy of the kino skill, and the `kino` command in Terminal. The app and the command line are
//! one program, so only these can fall behind it.
//!
//! - An untouched skill copy from an older kino is replaced without asking.
//! - Connecting an agent, replacing a copy the person edited, and installing the command wait
//!   for a click.

use std::collections::HashMap;
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ready::{find_executable, search_folders};
use crate::setup::{
    SetupClient, SetupOptions, SingleClient, SkillCopy, StepStatus, execute_setup, mcp_command,
    mcp_is_disabled, plan_setup, skill_copy,
};
use crate::types::AgentError;

const CLIENTS: [SingleClient; 3] = [SingleClient::Claude, SingleClient::Codex, SingleClient::Agy];

/// Where one agent stands with this kino.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentLink {
    /// The agent is not on this Mac.
    NotInstalled,
    NotConnected,
    UpToDate,
    /// One click brings it up to date. `remind` is false when the person chose this state.
    NeedsUpdate {
        why: String,
        remind: bool,
    },
    /// kino will not touch it, and says why.
    Blocked(String),
}

/// Where the `kino` command in Terminal stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommandLink {
    NotInstalled,
    /// The command at this path runs this app.
    UpToDate(PathBuf),
    /// The command at this path runs another or a removed copy of the app.
    NeedsUpdate(PathBuf),
    /// Another program has the name.
    Taken(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connections {
    pub agents: Vec<(SingleClient, AgentLink)>,
    pub command: CommandLink,
}

impl Connections {
    /// The agents that need a click to work with this kino, for one reminder at launch.
    pub fn reminders(&self) -> Vec<&'static str> {
        self.agents
            .iter()
            .filter(|(_, link)| matches!(link, AgentLink::NeedsUpdate { remind: true, .. }))
            .map(|(client, _)| client.label())
            .collect()
    }
}

/// What changed when connecting or updating an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectOutcome {
    Connected,
    Updated,
    AlreadyUpToDate,
}

/// Reads and changes the connections of one home folder.
#[derive(Debug, Clone)]
pub struct ConnectionManager {
    opts: SetupOptions,
    /// Folders Terminal looks for commands in.
    terminal_path: Vec<PathBuf>,
    /// Folders an agent's program may be in (a superset of `terminal_path`).
    program_folders: Vec<PathBuf>,
    shell: String,
}

impl ConnectionManager {
    /// `env` is the app's environment; `login_path` the PATH of the person's login shell.
    pub fn new(mut opts: SetupOptions, env: &HashMap<String, String>, login_path: &str) -> Self {
        opts.include_mcp = true;
        opts.include_skill = true;
        opts.dry_run = false;
        opts.uninstall = false;
        let mut env = env.clone();
        env.insert("KINO_LOGIN_PATH".to_string(), login_path.to_string());
        env.insert("HOME".to_string(), opts.home.display().to_string());
        Self {
            terminal_path: std::env::split_paths(login_path)
                .filter(|folder| folder.is_absolute())
                .collect(),
            program_folders: search_folders(&env),
            shell: env.get("SHELL").cloned().unwrap_or_default(),
            opts,
        }
    }

    pub fn read(&self) -> Connections {
        Connections {
            agents: CLIENTS
                .into_iter()
                .map(|client| (client, self.agent_link(client)))
                .collect(),
            command: self.command_link(),
        }
    }

    fn agent_link(&self, client: SingleClient) -> AgentLink {
        let command = mcp_command(client, &self.opts.home);
        let copy = match &self.opts.skill_source {
            Some(source) => skill_copy(client, &self.opts.home, source),
            None => {
                return AgentLink::Blocked("This copy of kino has no agent instructions.".into());
            }
        };
        let installed = find_executable(client.program(), None, &self.program_folders).is_some();
        if !installed && command.is_none() {
            return AgentLink::NotInstalled;
        }

        let mut opts = self.opts.clone();
        opts.client = only(client);
        let plan = plan_setup(&opts);
        if let Some(step) = plan
            .steps
            .iter()
            .find(|step| step.status == StepStatus::Blocked)
        {
            return AgentLink::Blocked(step.message.clone());
        }
        let Some(command) = command else {
            return AgentLink::NotConnected;
        };

        let needs = |why: &str, remind: bool| AgentLink::NeedsUpdate {
            why: why.to_string(),
            remind,
        };
        let connected_here = plan
            .steps
            .first()
            .is_some_and(|step| step.status == StepStatus::AlreadyDone);
        if !connected_here {
            if mcp_is_disabled(client, &self.opts.home) {
                return needs("Turned off in its settings.", false);
            }
            let works = find_executable(&command, None, &self.program_folders).is_some();
            return if works {
                needs("Uses another copy of kino.", false)
            } else {
                needs("Its copy of kino is gone.", true)
            };
        }
        match copy {
            SkillCopy::Current | SkillCopy::Newer => AgentLink::UpToDate,
            SkillCopy::Missing => needs("Its kino instructions are missing.", true),
            SkillCopy::Edited => needs(
                "You changed its kino instructions. Update keeps a backup.",
                false,
            ),
            _ => needs("Its kino instructions are old.", true),
        }
    }

    /// Connects `client` to this kino, or brings it up to date.
    pub fn connect(&self, client: SingleClient) -> Result<ConnectOutcome, AgentError> {
        self.refuse_temporary_app()?;
        let was_disconnected = matches!(self.agent_link(client), AgentLink::NotConnected);
        let mut opts = self.opts.clone();
        opts.client = only(client);
        let report = execute_setup(&opts)?;
        if let Some(step) = report
            .steps
            .iter()
            .find(|step| step.status == StepStatus::Blocked)
        {
            return Err(AgentError::InvalidInput(step.message.clone()));
        }
        let applied = report
            .steps
            .iter()
            .any(|step| step.status == StepStatus::Applied);
        if !applied {
            Ok(ConnectOutcome::AlreadyUpToDate)
        } else if was_disconnected {
            Ok(ConnectOutcome::Connected)
        } else {
            Ok(ConnectOutcome::Updated)
        }
    }

    /// Replaces every untouched skill copy from an older kino. Returns the agents it updated.
    pub fn refresh_copies(&self) -> Result<Vec<SingleClient>, AgentError> {
        let Some(source) = &self.opts.skill_source else {
            return Ok(Vec::new());
        };
        let mut updated = Vec::new();
        for client in CLIENTS {
            let copy = skill_copy(client, &self.opts.home, source);
            // A current copy goes through setup too: it gets its record if it has none.
            if !matches!(copy, SkillCopy::Old | SkillCopy::Current) {
                continue;
            }
            let mut opts = self.opts.clone();
            opts.client = only(client);
            opts.include_mcp = false;
            execute_setup(&opts)?;
            if copy == SkillCopy::Old {
                updated.push(client);
            }
        }
        Ok(updated)
    }

    fn command_link(&self) -> CommandLink {
        let Some(path) = self
            .terminal_path
            .iter()
            .map(|folder| folder.join("kino"))
            .find(|path| path.symlink_metadata().is_ok())
        else {
            return CommandLink::NotInstalled;
        };
        let Ok(target) = fs::read_link(&path) else {
            return CommandLink::Taken(path);
        };
        let runs_this = fs::canonicalize(&path)
            .ok()
            .zip(fs::canonicalize(&self.opts.kino_bin).ok())
            .is_some_and(|(link, app)| link == app);
        if runs_this {
            CommandLink::UpToDate(path)
        } else if target.ends_with("Contents/MacOS/kino") {
            CommandLink::NeedsUpdate(path)
        } else {
            CommandLink::Taken(path)
        }
    }

    /// Links `kino` into a folder Terminal already looks in, so the command is always this app.
    /// Without such a folder it uses `~/.local/bin` and adds that folder to zsh's PATH.
    /// Returns the link.
    pub fn install_command(&self) -> Result<PathBuf, AgentError> {
        self.refuse_temporary_app()?;
        let local_bin = self.opts.home.join(".local").join("bin");
        let link = match self.command_link() {
            CommandLink::UpToDate(path) => return Ok(path),
            CommandLink::Taken(path) => {
                return Err(AgentError::InvalidInput(format!(
                    "Another program is already at {}.",
                    path.display()
                )));
            }
            CommandLink::NeedsUpdate(path) => path,
            CommandLink::NotInstalled => {
                let listed = |folder: &&PathBuf| self.terminal_path.contains(folder);
                let shared = [
                    PathBuf::from("/opt/homebrew/bin"),
                    PathBuf::from("/usr/local/bin"),
                ];
                if self.terminal_path.contains(&local_bin) {
                    local_bin.join("kino")
                } else if let Some(folder) = shared
                    .iter()
                    .filter(listed)
                    .find(|folder| can_write(folder))
                {
                    folder.join("kino")
                } else {
                    self.add_local_bin_to_path()?;
                    local_bin.join("kino")
                }
            }
        };
        if let Some(folder) = link.parent() {
            fs::create_dir_all(folder)?;
        }
        // Made beside the old link and moved over it, so the command never disappears.
        let staged = link.with_file_name(format!(".kino-link-{}", std::process::id()));
        let _ = fs::remove_file(&staged);
        std::os::unix::fs::symlink(&self.opts.kino_bin, &staged)?;
        kino_store::atomic::move_into_place(&staged, &link)?;
        Ok(link)
    }

    fn add_local_bin_to_path(&self) -> Result<(), AgentError> {
        if !self.shell.ends_with("/zsh") {
            return Err(AgentError::InvalidInput(
                "Add ~/.local/bin to your shell's PATH, then try again.".into(),
            ));
        }
        const LINE: &str = "export PATH=\"$HOME/.local/bin:$PATH\"";
        let profile = self.opts.home.join(".zprofile");
        let mut text = match fs::read_to_string(&profile) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => return Err(err.into()),
        };
        if text.lines().any(|line| line.trim() == LINE) {
            return Ok(());
        }
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str("\n# The kino command\n");
        text.push_str(LINE);
        text.push('\n');
        // Written in place: the profile may be a link into a dotfiles folder.
        fs::write(&profile, text)?;
        Ok(())
    }

    /// An app opened from a disk image or straight from Downloads runs from a folder that
    /// disappears, so nothing may point at it.
    fn refuse_temporary_app(&self) -> Result<(), AgentError> {
        let bin = &self.opts.kino_bin;
        let temporary = bin.starts_with("/Volumes")
            || bin
                .components()
                .any(|part| part.as_os_str() == "AppTranslocation");
        if temporary {
            return Err(AgentError::InvalidInput(
                "Move kino to the Applications folder first.".into(),
            ));
        }
        Ok(())
    }
}

fn only(client: SingleClient) -> SetupClient {
    match client {
        SingleClient::Claude => SetupClient::Claude,
        SingleClient::Codex => SetupClient::Codex,
        SingleClient::Agy => SetupClient::Agy,
    }
}

fn can_write(folder: &Path) -> bool {
    CString::new(folder.as_os_str().as_bytes())
        // SAFETY: `path` is a valid C string for the length of the call.
        .is_ok_and(|path| unsafe { libc::access(path.as_ptr(), libc::W_OK) } == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::{ShippedSkill, skill_backup_dir};

    /// A home folder with Claude Code and Codex installed, and a kino.app beside it.
    struct Mac {
        root: PathBuf,
    }

    impl Mac {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("kino-links-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            let mac = Self {
                root: fs::canonicalize(root).unwrap(),
            };
            for program in ["claude", "codex"] {
                mac.program(&format!("tools/{program}"));
            }
            mac.app("kino.app", "one");
            mac
        }

        fn program(&self, path: &str) -> PathBuf {
            use std::os::unix::fs::PermissionsExt;
            let path = self.root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            path
        }

        /// Installs (or updates) an app whose skill says `text`.
        fn app(&self, name: &str, text: &str) -> PathBuf {
            let skill = self.root.join(name).join("Contents/Resources/skills/kino");
            fs::create_dir_all(skill.join("references")).unwrap();
            fs::write(
                skill.join("SKILL.md"),
                format!("---\nname: kino\n---\n{text}\n"),
            )
            .unwrap();
            fs::write(skill.join("references/edits.md"), text).unwrap();
            let second = skill.with_file_name("launch-video");
            fs::create_dir_all(&second).unwrap();
            let words = format!("---\nname: launch-video\n---\nkino {text}\n");
            fs::write(second.join("SKILL.md"), words).unwrap();
            self.program(&format!("{name}/Contents/MacOS/kino"))
        }

        fn home(&self) -> PathBuf {
            self.root.join("home")
        }

        fn manager(&self, terminal: &[&str]) -> ConnectionManager {
            let home = self.home();
            fs::create_dir_all(&home).unwrap();
            let kino_bin = self.root.join("kino.app/Contents/MacOS/kino");
            let opts = SetupOptions {
                skill_source: Some(self.root.join("kino.app/Contents/Resources/skills/kino")),
                backup_dir: skill_backup_dir(&self.root.join("data")),
                kino_bin,
                home,
                client: SetupClient::All,
                dry_run: false,
                uninstall: false,
                include_mcp: true,
                include_skill: true,
            };
            let env = HashMap::from([("SHELL".to_string(), "/bin/zsh".to_string())]);
            let path = std::env::join_paths(
                ["tools"]
                    .iter()
                    .chain(terminal)
                    .map(|folder| self.root.join(folder)),
            )
            .unwrap();
            let mut manager = ConnectionManager::new(opts, &env, path.to_str().unwrap());
            // Only this Mac's folders, not the real one's.
            manager.program_folders = manager.terminal_path.clone();
            manager
        }

        fn claude_skill(&self) -> PathBuf {
            SingleClient::Claude.skill_dir_path(&self.home(), ShippedSkill::Kino)
        }
    }

    impl Drop for Mac {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn an_agent_is_connected_once_and_then_follows_the_app() {
        let mac = Mac::new("agent");
        let manager = mac.manager(&[]);
        let claude = || manager.agent_link(SingleClient::Claude);
        assert_eq!(claude(), AgentLink::NotConnected);
        assert_eq!(
            manager.agent_link(SingleClient::Agy),
            AgentLink::NotInstalled
        );
        assert!(manager.refresh_copies().unwrap().is_empty());
        assert!(!mac.claude_skill().exists(), "nothing is installed unasked");

        manager.connect(SingleClient::Claude).unwrap();
        assert_eq!(claude(), AgentLink::UpToDate);

        // The app updates: the untouched copy follows by itself.
        mac.app("kino.app", "two");
        assert_eq!(manager.read().reminders(), vec!["Claude Code"]);
        assert_eq!(
            manager.refresh_copies().unwrap(),
            vec![SingleClient::Claude]
        );
        assert_eq!(claude(), AgentLink::UpToDate);
        let edits = mac.claude_skill().join("references/edits.md");
        assert_eq!(fs::read_to_string(&edits).unwrap(), "two");
        // So does the skill that goes with it, also for an agent that never had it.
        let second = mac.claude_skill().with_file_name("launch-video");
        assert!(
            fs::read_to_string(second.join("SKILL.md"))
                .unwrap()
                .contains("kino two")
        );
        fs::remove_dir_all(&second).unwrap();
        manager.refresh_copies().unwrap();
        assert!(second.join("SKILL.md").is_file());

        // A copy the person changed stays until they click, and is backed up then.
        fs::write(&edits, "mine").unwrap();
        mac.app("kino.app", "three");
        assert!(manager.refresh_copies().unwrap().is_empty());
        assert_eq!(fs::read_to_string(&edits).unwrap(), "mine");
        assert!(matches!(
            claude(),
            AgentLink::NeedsUpdate { remind: false, .. }
        ));
        manager.connect(SingleClient::Claude).unwrap();
        assert_eq!(fs::read_to_string(&edits).unwrap(), "three");
        let backup = mac
            .root
            .join("data/skill-backups/claude/references/edits.md");
        assert_eq!(fs::read_to_string(backup).unwrap(), "mine");
    }

    #[test]
    fn an_old_connection_says_whether_its_kino_still_runs() {
        let mac = Mac::new("mcp");
        let manager = mac.manager(&[]);
        let other = mac.program("other/kino");
        let config = SingleClient::Codex.mcp_config_path(&mac.home());
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(
            &config,
            format!("[mcp_servers.kino]\ncommand = \"{}\"\n", other.display()),
        )
        .unwrap();
        let codex = || manager.agent_link(SingleClient::Codex);
        assert!(matches!(
            codex(),
            AgentLink::NeedsUpdate { remind: false, .. }
        ));
        fs::remove_file(&other).unwrap();
        assert!(matches!(
            codex(),
            AgentLink::NeedsUpdate { remind: true, .. }
        ));
        manager.connect(SingleClient::Codex).unwrap();
        assert_eq!(codex(), AgentLink::UpToDate);
    }

    #[test]
    fn the_command_is_a_link_to_the_app_and_never_replaces_another_program() {
        let mac = Mac::new("command");
        let manager = mac.manager(&["home/.local/bin"]);
        assert_eq!(manager.command_link(), CommandLink::NotInstalled);
        let link = manager.install_command().unwrap();
        assert_eq!(link, mac.home().join(".local/bin/kino"));
        assert_eq!(manager.command_link(), CommandLink::UpToDate(link.clone()));

        // A link to a removed app is fixed; another program keeps the name.
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("/gone/kino.app/Contents/MacOS/kino", &link).unwrap();
        assert_eq!(
            manager.command_link(),
            CommandLink::NeedsUpdate(link.clone())
        );
        manager.install_command().unwrap();
        assert_eq!(manager.command_link(), CommandLink::UpToDate(link.clone()));
        fs::remove_file(&link).unwrap();
        fs::write(&link, "another program").unwrap();
        assert_eq!(manager.command_link(), CommandLink::Taken(link.clone()));
        assert!(manager.install_command().is_err());
        assert_eq!(fs::read_to_string(&link).unwrap(), "another program");

        // With no usable folder on PATH, zsh learns ~/.local/bin, once.
        fs::remove_file(&link).unwrap();
        let bare = mac.manager(&[]);
        bare.install_command().unwrap();
        bare.install_command().unwrap();
        let profile = fs::read_to_string(mac.home().join(".zprofile")).unwrap();
        assert_eq!(profile.matches(".local/bin").count(), 1);
    }

    #[test]
    fn antigravity_uses_config_mcp_path_and_reports_disabled_entries() {
        let mac = Mac::new("agy");
        mac.program("tools/agy");
        let manager = mac.manager(&[]);

        let expected = mac.home().join(".gemini/config/mcp_config.json");
        assert_eq!(SingleClient::Agy.mcp_config_path(&mac.home()), expected);
        assert_eq!(
            manager.agent_link(SingleClient::Agy),
            AgentLink::NotConnected
        );

        assert_eq!(
            manager.connect(SingleClient::Agy).unwrap(),
            ConnectOutcome::Connected
        );
        assert_eq!(manager.agent_link(SingleClient::Agy), AgentLink::UpToDate);
        assert!(expected.is_file());
        assert_eq!(
            manager.connect(SingleClient::Agy).unwrap(),
            ConnectOutcome::AlreadyUpToDate
        );

        // A disabled entry in ~/.gemini/config/mcp_config.json is called out clearly.
        fs::write(
            &expected,
            r#"{
  "mcpServers": {
    "kino": {
      "command": "/usr/bin/node",
      "args": ["/old/kino.mjs", "mcp"],
      "disabled": true
    }
  }
}"#,
        )
        .unwrap();
        assert_eq!(
            manager.agent_link(SingleClient::Agy),
            AgentLink::NeedsUpdate {
                why: "Turned off in its settings.".to_string(),
                remind: false,
            }
        );

        assert_eq!(
            manager.connect(SingleClient::Agy).unwrap(),
            ConnectOutcome::Updated
        );
        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&expected).unwrap()).unwrap();
        assert!(written["mcpServers"]["kino"].get("disabled").is_none());
        assert_eq!(manager.agent_link(SingleClient::Agy), AgentLink::UpToDate);
    }
}
