//! `kino-cli`: command-line interface driving the ten kino verbs plus `mcp`, `setup`, `doctor`,
//! and `serve`.

use clap::Parser;
use thiserror::Error;

/// Top-level CLI arguments (scaffold).
#[derive(Debug, Parser)]
#[command(name = "kino", about = "Make motion videos from the command line or an AI agent.")]
pub struct Cli {
    /// Verb or subcommand followed by key=value arguments or JSON input.
    #[arg(trailing_var_arg = true)]
    pub args: Vec<String>,
}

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

/// Entry point invoked by the `kino` binary. Returns the process exit code.
pub fn run_from_env() -> i32 {
    let cli = Cli::parse();
    if cli.args.is_empty() {
        eprintln!("kino: run `kino --help` for usage.");
        return 0;
    }
    eprintln!(
        "kino CLI command {:?} is not wired yet.",
        cli.args[0]
    );
    1
}
