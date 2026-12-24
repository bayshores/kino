//! `kino-cli`: command-line interface driving the ten kino verbs (`status`, `edit`, `check`,
//! `inspect`, `look`, `render`, `notes`, `library`, `project`, `history`) plus top-level
//! subcommands (`mcp`, `serve`, `setup`, `doctor`, `watch`, `version`).

pub mod client;
pub mod doctor;
pub mod format;
pub mod verb_parser;
pub mod watch;

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand};
use kino_agent::{AgentService, ServiceConfig, ToolResponse, ToolVerb};
use kino_mcp::McpServerConfig;
use kino_server::{ServerConfig, ServerOptions, spawn_server};
use kino_store::{RUNTIME_VERSION, RuntimeInfo, write_runtime_file};
use thiserror::Error;

use crate::client::{default_data_dir, default_runtime_file, dispatch_verb};
use crate::doctor::{DoctorConfig, format_doctor_report, run_doctor};
use crate::format::{FormatOptions, format_tool_response, outputs_differ, stdout_is_tty};
use crate::verb_parser::{UsageError, closest_choices, parse_command, split_options, verb_help};
use crate::watch::{WatchOptions, run_watch};
use kino_agent::setup::{SetupClient, SetupOptions, execute_setup};

/// All recognized command names (the 10 verbs plus top-level subcommands) for typo suggestions.
pub const ALL_COMMANDS: &[&str] = &[
    "status", "edit", "check", "look", "inspect", "render", "library", "history", "notes",
    "project", "doctor", "mcp", "serve", "setup", "watch", "version", "help",
];

/// Top-level help text printed for `kino`, `kino help` and `kino --help` (one verb: `verb_help`).
pub const HELP_TEXT: &str = "\
kino: make motion videos from the command line or an AI agent.

  kino status                          open project outline, Pre-Action Cheat Sheet, plan and inbox
  kino library inspire search=\"editorial launch film\"   search vetted references into RefDna
  kino library inspire name=\"save yt:sample00002\" take=\"short cuts, one long hold\"   study one into RefDna
  kino notes try auto=true             render 3 contrasting 6s sketches (or kind=sound to audition audio)
  kino look try                        inspect rendered sketch frames before picking
  kino edit '[{\"op\":\"compose\",\"from\":\"dna\",\"ref\":\"yt:sample00002\",\"footage\":[\"M1\",\"M2\"]}]'
  kino edit ops.json                   apply operations from a file (or - for stdin)
  kino check                           objective physical, legibility and sync defects with fix ops
  kino check fix=auto                  apply the fixes marked (auto)
  kino look review                     review key moments and seams (or look versus for RefDna deltas)
  kino look source layer=clip t=2      a clip's whole frame, crop and subject boxes
  kino look frame t=2.5                one rendered frame (or look sheet for 12 shots)
  kino inspect title \"text[fontSize>40]\"   (or layers=title,body)
  kino render start quality=final out=~/Movies && kino render wait
  kino library op compose              one operation's fields
  kino notes --help                    one verb's fields (kino <verb> [action] --help)
  kino history                         turns; kino history undo T3 undoes one, undo 12 only the edit of rev 12
  kino notes brief ask=\"30s product launch from my clips\"
  kino project create id=launch name=\"Launch\" duration=30
  kino project import /path/to/clip.mp4   (or path=~/clip.mp4)

  key=value sets any field (values are read as JSON when they can be: t=2 full=true).
  Dot-nested keys work too: options.fps=60. @file or - reads JSON input.
  A JSON object after the verb sets all fields: kino look '{\"mode\":\"versus\"}'.
  Fields are never --flags: kino look frame t=3, not --time 3. The only options are below.

Options go before or after the verb: kino --project launch status, kino status --project launch.
  --json             print the whole reply as JSON
  --you              record the action as yours, not an agent's
  --project <id>     act on this project instead of the open one (--project=<id> works too)
  --data-dir <dir>   use a specific workspace data directory

Exit code: 0 when it worked; 1 when kino refused the command or the render failed;
2 for an unknown command or option.

Connecting agents and running the server:
  kino doctor   check Rust, Node.js, FFmpeg, ffprobe, Gifski, whisper-cli, helpers, and clients
  kino mcp      run the MCP stdio server (agents start this themselves)
  kino serve    run the local HTTP and SSE dashboard server
  kino setup    connect Claude Code, Codex, and Antigravity to kino (--dry-run, --client, --uninstall)
  kino watch    stream live activity from a running server or tail .events.jsonl (or: kino watch pending)
  kino version  print the kino version";

/// Errors produced while parsing or running CLI commands.
#[derive(Debug, Error)]
pub enum CliError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("agent error: {0}")]
    Agent(#[from] kino_agent::AgentError),

    #[error("server error: {0}")]
    Server(#[from] kino_server::ServerError),

    #[error("mcp error: {0}")]
    Mcp(#[from] kino_mcp::McpError),

    #[error("cli error: {0}")]
    Usage(String),
}

/// Top-level `clap` CLI for non-verb subcommands (`mcp`, `serve`, `setup`, `doctor`, `watch`, `version`).
#[derive(Debug, Parser)]
#[command(
    name = "kino",
    about = "Make motion videos from the command line or an AI agent.",
    disable_version_flag = true
)]
pub struct TopLevelCli {
    /// Print output as JSON where supported.
    #[arg(long, global = true)]
    pub json: bool,

    /// Workspace data directory override.
    #[arg(long = "data-dir", global = true)]
    pub data_dir: Option<PathBuf>,

    #[command(subcommand)]
    pub command: TopSubcommand,
}

/// Top-level administrative and daemon subcommands.
#[derive(Debug, Subcommand)]
pub enum TopSubcommand {
    /// Run the MCP stdio server for AI coding agents.
    Mcp(McpArgs),
    /// Run the local HTTP and SSE kino server.
    Serve(ServeArgs),
    /// Install, update, or uninstall kino MCP and skill configs for coding agents.
    Setup(SetupArgs),
    /// Check prerequisites, media tools, helpers, runtime.json, and agent clients.
    Doctor(DoctorArgs),
    /// Stream live server SSE activity or tail local .events.jsonl files.
    Watch(WatchArgs),
    /// Print the kino CLI version.
    Version,
}

/// Arguments for `kino mcp`.
#[derive(Debug, Args)]
pub struct McpArgs {
    /// Optional base URL of a running kino server.
    #[arg(long)]
    pub base_url: Option<String>,
    /// Optional owner or share token.
    #[arg(long)]
    pub token: Option<String>,
    /// Optional caller client label.
    #[arg(long)]
    pub client_name: Option<String>,
}

/// Arguments for `kino serve`.
#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Host IP to bind (default: 127.0.0.1).
    #[arg(long, default_value = "127.0.0.1")]
    pub host: IpAddr,
    /// Port to listen on (default: 4781).
    #[arg(long, default_value_t = 4781)]
    pub port: u16,
    /// Optional 64-character hex owner token.
    #[arg(long)]
    pub token: Option<String>,
    /// Optional allowed CORS origin.
    #[arg(long)]
    pub cors_origin: Option<String>,
    /// Optional path to write runtime.json while serving.
    #[arg(long)]
    pub runtime_file: Option<PathBuf>,
}

/// Arguments for `kino setup`.
#[derive(Debug, Args)]
pub struct SetupArgs {
    /// Show every planned change without modifying any file.
    #[arg(long)]
    pub dry_run: bool,
    /// Which client to configure: claude, codex, agy, or all.
    #[arg(long, default_value = "all")]
    pub client: String,
    /// Remove kino MCP entries and skill files instead of installing them.
    #[arg(long)]
    pub uninstall: bool,
    /// Only install/update/remove skill files (unless --mcp is also set).
    #[arg(long)]
    pub skill: bool,
    /// Only install/update/remove MCP config entries (unless --skill is also set).
    #[arg(long)]
    pub mcp: bool,
    /// Apply changes without prompting.
    #[arg(short = 'y', long)]
    pub yes: bool,
}

/// Arguments for `kino doctor`.
#[derive(Debug, Args)]
pub struct DoctorArgs {}

/// Arguments for `kino watch`.
#[derive(Debug, Args)]
pub struct WatchArgs {
    /// Filter activity or pending notes to one project id.
    #[arg(long)]
    pub project: Option<String>,
    /// Seconds to wait after the last note before printing a batch (default: 8).
    #[arg(long)]
    pub settle: Option<f64>,
    /// Trailing shorthand arguments such as `pending` or `settle=2.5`.
    #[arg(trailing_var_arg = true)]
    pub rest: Vec<String>,
}

const TOP_SUBCOMMANDS: &[&str] = &["mcp", "serve", "setup", "doctor", "watch", "version"];

/// Entry point invoked by the `kino` binary. Returns the process exit code.
pub fn run_from_env() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // A long render outlives the command that started it: this program goes on with it.
    if let Ok(program) = std::env::current_exe() {
        kino_agent::background::set_worker(program);
    }
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .thread_stack_size(kino_agent::WORKER_STACK)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Failed to start async runtime: {err}");
            return 1;
        }
    };
    rt.block_on(run_argv(&args))
}

/// Asynchronous entry point taking raw CLI arguments (without argv[0]) and returning an exit code.
pub async fn run_argv(argv: &[String]) -> i32 {
    if argv.is_empty() {
        println!("{HELP_TEXT}");
        return 0;
    }

    if argv.len() == 1 && matches!(argv[0].as_str(), "help" | "--help" | "-h") {
        println!("{HELP_TEXT}");
        return 0;
    }

    if argv.len() == 1 && matches!(argv[0].as_str(), "version" | "--version" | "-V") {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return 0;
    }

    // Peek at the first non-global-option token to decide between clap subcommands and the 10 verbs.
    let first_cmd = peek_command_word(argv);

    if let Some(cmd) = first_cmd {
        if matches!(cmd.as_str(), "help" | "--help" | "-h") {
            // `kino help edit` is `kino edit --help`.
            let verb = argv.iter().find_map(|word| ToolVerb::parse(word));
            println!(
                "{}",
                verb.map_or(HELP_TEXT.to_string(), |verb| verb_help(verb, argv))
            );
            return 0;
        }
        if cmd == RENDER_JOB {
            return run_render_job(argv).await;
        }
        if TOP_SUBCOMMANDS.contains(&cmd.as_str()) {
            return run_top_subcommand(argv).await;
        }
        if let Some(verb) = ToolVerb::parse(&cmd) {
            if argv.iter().any(|w| w == "--help" || w == "-h") {
                println!("{}", verb_help(verb, argv));
                return 0;
            }
            return run_verb_argv(argv).await;
        }
        if cmd.starts_with('-') {
            eprintln!(
                "Unknown option \"{cmd}\". Options: --json, --you, --project <id>, --data-dir <dir>, before or after the verb. (kino help)"
            );
            return 2;
        }
        let suggestions = closest_choices(&cmd, ALL_COMMANDS, 3);
        eprintln!(
            "Unknown command \"{cmd}\". Did you mean {}? (kino help)",
            suggestions.join(", ")
        );
        return 2;
    }

    // Only global options were given without a command; validate them via split_options.
    match split_options(argv) {
        Ok(_) => {
            println!("{HELP_TEXT}");
            0
        }
        Err(UsageError(msg)) => {
            eprintln!("{msg}");
            2
        }
    }
}

/// The command kino gives itself to make a video a `kino render` handed over: not for people, so
/// the help does not list it.
const RENDER_JOB: &str = "render-job";

async fn run_render_job(argv: &[String]) -> i32 {
    let made = async {
        let (options, words) = split_options(argv).map_err(|UsageError(words)| words)?;
        let id = words.get(1).ok_or("render-job needs a job id.")?;
        let data_dir = options.data_dir.unwrap_or_else(default_data_dir);
        let service =
            AgentService::open(ServiceConfig::new(data_dir)).map_err(|e| e.to_string())?;
        kino_agent::render::run_handed_over(&service, id)
            .await
            .map_err(|e| e.to_string())
    };
    let made: Result<bool, String> = made.await;
    if made == Ok(false) {
        // Nothing waits for a canceled film: what is still being checked or drawn ends with it.
        std::process::exit(0);
    }
    kino_agent::background::settled().await;
    match made {
        Ok(_) => 0,
        Err(words) => {
            eprintln!("{words}");
            1
        }
    }
}

/// Finds the first token in `argv` that is not a recognized global option (`--json`, `--you`,
/// `--project <id>`, `--data-dir <dir>`).
fn peek_command_word(argv: &[String]) -> Option<String> {
    let mut i = 0;
    while i < argv.len() {
        let word = &argv[i];
        if word == "--json"
            || word == "--you"
            || word.starts_with("--project=")
            || word.starts_with("--data-dir=")
        {
            i += 1;
            continue;
        }
        if word == "--project" || word == "--data-dir" {
            i += 2;
            continue;
        }
        return Some(word.clone());
    }
    None
}

async fn run_top_subcommand(argv: &[String]) -> i32 {
    let parsed = match TopLevelCli::try_parse_from(
        std::iter::once("kino".to_string()).chain(argv.iter().cloned()),
    ) {
        Ok(cli) => cli,
        Err(err) => {
            let code = err.exit_code();
            let _ = err.print();
            return code;
        }
    };

    let data_dir = parsed.data_dir.unwrap_or_else(default_data_dir);

    match parsed.command {
        TopSubcommand::Version => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            0
        }
        TopSubcommand::Doctor(_) => {
            let cfg = DoctorConfig::from_env(data_dir, default_runtime_file());
            let report = run_doctor(&cfg);
            if parsed.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
            } else {
                println!("{}", format_doctor_report(&report));
            }
            if report.ok { 0 } else { 1 }
        }
        TopSubcommand::Setup(args) => {
            let client = match SetupClient::parse(&args.client) {
                Ok(c) => c,
                Err(msg) => {
                    eprintln!("{msg}");
                    return 2;
                }
            };
            let opts = match SetupOptions::from_env(
                client,
                args.dry_run,
                args.uninstall,
                args.skill,
                args.mcp,
            ) {
                Ok(o) => o,
                Err(err) => {
                    eprintln!("{err}");
                    return 1;
                }
            };
            match execute_setup(&opts) {
                Ok(report) => {
                    if parsed.json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&report).unwrap_or_default()
                        );
                    } else {
                        println!("{}", report.format_human());
                    }
                    if report.has_blocked() { 1 } else { 0 }
                }
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        TopSubcommand::Watch(args) => {
            let mut pending_only = false;
            let mut settle_secs = args.settle.unwrap_or(8.0);
            for word in &args.rest {
                if word == "pending" {
                    pending_only = true;
                } else if let Some(val) = word.strip_prefix("settle=") {
                    match val.parse::<f64>() {
                        Ok(n) if n.is_finite() && n >= 0.0 => settle_secs = n,
                        _ => {
                            eprintln!(
                                "Invalid settle value \"{val}\": expected a non-negative number of seconds."
                            );
                            return 2;
                        }
                    }
                } else {
                    eprintln!(
                        "Unknown watch argument \"{word}\". Usage: kino watch [pending] [settle=<seconds>] [--project <id>]"
                    );
                    return 2;
                }
            }
            let opts = WatchOptions {
                project: args.project,
                data_dir,
                settle_secs,
                pending_only,
                json: parsed.json,
            };
            match run_watch(opts).await {
                Ok(code) => code,
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        TopSubcommand::Mcp(args) => {
            let service = match AgentService::open(ServiceConfig::new(data_dir.clone())) {
                Ok(s) => Arc::new(s),
                Err(err) => {
                    eprintln!("Failed to open kino workspace: {err}");
                    return 1;
                }
            };
            let backend: Arc<dyn kino_mcp::protocol::ToolBackend> =
                Arc::new(crate::client::LiveOrLocalToolBackend::new(
                    Arc::clone(&service),
                    data_dir,
                    args.base_url.clone(),
                    args.token.clone(),
                ));
            let cfg = McpServerConfig {
                base_url: args.base_url,
                token: args.token,
                client_name: args.client_name,
            };
            match kino_mcp::run_stdio_with_backend(service, backend, cfg).await {
                Ok(()) => 0,
                Err(err) => {
                    eprintln!("{err}");
                    1
                }
            }
        }
        TopSubcommand::Serve(args) => run_serve(data_dir, args).await,
    }
}

async fn run_serve(data_dir: PathBuf, args: ServeArgs) -> i32 {
    let service = match AgentService::open(ServiceConfig::new(data_dir)) {
        Ok(s) => Arc::new(s),
        Err(err) => {
            eprintln!("Failed to open kino workspace: {err}");
            return 1;
        }
    };
    let bind_addr = SocketAddr::new(args.host, args.port);
    let server_cfg = ServerConfig {
        bind_addr,
        token: args.token.clone(),
        cors_origin: args.cors_origin,
    };
    // The connection file goes where `--runtime-file` says, not into the data folder.
    let options = ServerOptions {
        write_runtime_json: false,
        ..ServerOptions::default()
    };
    let server = match spawn_server(service, server_cfg, options).await {
        Ok(server) => server,
        Err(err) => {
            eprintln!("Failed to serve on {bind_addr}: {err}");
            return 1;
        }
    };
    let origin = server.base_url();

    let runtime_written = if let (Some(path), Some(token)) = (&args.runtime_file, &args.token) {
        let info = RuntimeInfo {
            version: RUNTIME_VERSION,
            origin: origin.clone(),
            owner_token: token.clone(),
            pid: Some(std::process::id()),
        };
        if let Err(err) = write_runtime_file(path, &info) {
            eprintln!("Warning: could not write {}: {err}", path.display());
            None
        } else {
            Some(path.clone())
        }
    } else {
        None
    };

    println!("kino server listening on {origin}");

    let _ = tokio::signal::ctrl_c().await;
    let server_result = server.shutdown().await;

    if let Some(path) = runtime_written {
        let _ = std::fs::remove_file(path);
    }

    match server_result {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("kino server exited with error: {err}");
            1
        }
    }
}

async fn run_verb_argv(argv: &[String]) -> i32 {
    let parsed = match parse_command(argv) {
        Ok(p) => p,
        Err(UsageError(msg)) => {
            eprintln!("{msg}");
            return 2;
        }
    };

    let reply: ToolResponse = match dispatch_verb(
        parsed.verb,
        parsed.input.clone(),
        parsed.options.project.clone(),
        parsed.options.you,
        parsed.options.data_dir.as_deref(),
    )
    .await
    {
        Ok(r) => r,
        Err(err) => {
            eprintln!("{err}");
            return 1;
        }
    };

    let formatted = format_tool_response(
        parsed.verb,
        &parsed.input,
        &reply,
        FormatOptions {
            json: parsed.options.json,
            compact_json: false,
            tty: stdout_is_tty(),
            outputs_differ: outputs_differ(),
        },
        &parsed.guesses,
    );

    if !formatted.stdout.is_empty() {
        println!("{}", formatted.stdout);
    }
    if !formatted.stderr.is_empty() {
        eprintln!("{}", formatted.stderr);
    }
    formatted.exit_code
}
