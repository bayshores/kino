//! Unified argument dispatcher for the `kino` single binary (`kino-app`).
//!
//! Routes invocations cleanly across:
//! 1. Offscreen Metal PNG capture (`--snapshot <dir|file.png> [--theme ...] [--matrix]`)
//! 2. CLI subcommands and the 10 agent verbs (`mcp`, `serve`, `setup`, `doctor`, `watch`,
//!    `version`, `--help`, `status`, `edit`, `check`, `inspect`, `look`, `render`, `notes`,
//!    `library`, `project`, `history`)
//! 3. Native macOS GPUI desktop launch (no subcommand, optional GUI flags)

use std::path::PathBuf;

use kino_ui::ThemeMode;

/// Known CLI subcommands and 10 agent verbs forwarded directly to `kino_cli::run_argv`.
pub const CLI_COMMANDS: &[&str] = &[
    "mcp", "serve", "setup", "doctor", "watch", "version", "help", "status", "edit", "check",
    "inspect", "look", "render", "notes", "library", "project", "history",
];

/// Theme selection for `--snapshot` runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SnapshotTheme {
    #[default]
    Dark,
    Light,
    Both,
}

impl SnapshotTheme {
    pub fn parse(raw: &str) -> Option<Self> {
        if raw.eq_ignore_ascii_case("dark") {
            Some(Self::Dark)
        } else if raw.eq_ignore_ascii_case("light") {
            Some(Self::Light)
        } else if raw.eq_ignore_ascii_case("both") || raw.eq_ignore_ascii_case("all") {
            Some(Self::Both)
        } else {
            None
        }
    }

    pub fn modes(self) -> Vec<ThemeMode> {
        match self {
            Self::Dark => vec![ThemeMode::Dark],
            Self::Light => vec![ThemeMode::Light],
            Self::Both => vec![ThemeMode::Dark, ThemeMode::Light],
        }
    }
}

/// Options parsed for headless `--snapshot` mode.
#[derive(Clone, Debug, PartialEq)]
pub struct SnapshotOptions {
    pub output: PathBuf,
    pub theme: SnapshotTheme,
    pub matrix: bool,
    pub width: f32,
    pub height: f32,
    pub fixture: Option<String>,
    /// Pictures for the fixture (`--picture <file>`, repeatable): the shots in order, or the
    /// projects in list order where the fixture shows Home.
    pub pictures: Vec<PathBuf>,
    /// Interaction script to play before saving frames (`--drive <file>`).
    pub drive: Option<PathBuf>,
    /// With `--drive`: play the script on this workspace folder's real videos, not a fixture.
    pub data_dir: Option<PathBuf>,
}

/// Options parsed for interactive GUI desktop launch.
#[derive(Clone, Debug, PartialEq)]
pub struct DesktopOptions {
    pub theme: Option<ThemeMode>,
    pub width: f32,
    pub height: f32,
    pub data_dir: Option<PathBuf>,
}

impl Default for DesktopOptions {
    fn default() -> Self {
        Self {
            theme: None,
            width: 1280.0,
            height: 800.0,
            data_dir: None,
        }
    }
}

/// Resolved startup mode for `kino-app`.
#[derive(Clone, Debug, PartialEq)]
pub enum LaunchMode {
    Cli(Vec<String>),
    Snapshot(SnapshotOptions),
    Desktop(DesktopOptions),
}

/// Classifies raw CLI arguments (excluding `argv[0]`) into `Snapshot`, `Cli`, or `Desktop`.
pub fn parse_launch_mode(args: &[String]) -> Result<LaunchMode, String> {
    if args.is_empty() {
        return Ok(LaunchMode::Desktop(DesktopOptions::default()));
    }

    if args
        .iter()
        .any(|arg| arg == "--snapshot" || arg.starts_with("--snapshot="))
    {
        return parse_snapshot_args(args).map(LaunchMode::Snapshot);
    }

    // Immediate CLI help/version flags or CLI-only global options.
    if args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--help" | "-h" | "--version" | "-V" | "--json" | "--you" | "--project"
        ) || arg.starts_with("--project=")
    }) {
        return Ok(LaunchMode::Cli(args.to_vec()));
    }

    // Check if there is a positional command word (skipping `--data-dir` and GUI flags).
    if let Some(cmd) = first_positional_word(args) {
        if CLI_COMMANDS.contains(&cmd.as_str()) {
            return Ok(LaunchMode::Cli(args.to_vec()));
        }
        // Any unknown positional word is delegated to `kino_cli::run_argv` for typo suggestions.
        return Ok(LaunchMode::Cli(args.to_vec()));
    }

    // Only flag arguments remain: try parsing as Desktop GUI options, otherwise forward to CLI.
    match parse_desktop_args(args) {
        Some(opts) => Ok(LaunchMode::Desktop(opts)),
        None => Ok(LaunchMode::Cli(args.to_vec())),
    }
}

fn first_positional_word(args: &[String]) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--data-dir" || arg == "--theme" || arg == "--width" || arg == "--height" {
            i += 2;
            continue;
        }
        if arg.starts_with("--data-dir=")
            || arg.starts_with("--theme=")
            || arg.starts_with("--width=")
            || arg.starts_with("--height=")
        {
            i += 1;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        return Some(arg.clone());
    }
    None
}

fn parse_desktop_args(args: &[String]) -> Option<DesktopOptions> {
    let mut opts = DesktopOptions::default();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if let Some(val) = arg.strip_prefix("--theme=") {
            opts.theme = Some(parse_single_theme(val)?);
            i += 1;
        } else if arg == "--theme" {
            let val = args.get(i + 1)?;
            opts.theme = Some(parse_single_theme(val)?);
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--width=") {
            opts.width = parse_positive_f32(val)?;
            i += 1;
        } else if arg == "--width" {
            let val = args.get(i + 1)?;
            opts.width = parse_positive_f32(val)?;
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--height=") {
            opts.height = parse_positive_f32(val)?;
            i += 1;
        } else if arg == "--height" {
            let val = args.get(i + 1)?;
            opts.height = parse_positive_f32(val)?;
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--data-dir=") {
            opts.data_dir = Some(PathBuf::from(val));
            i += 1;
        } else if arg == "--data-dir" {
            let val = args.get(i + 1)?;
            opts.data_dir = Some(PathBuf::from(val));
            i += 2;
        } else {
            return None;
        }
    }
    Some(opts)
}

fn parse_snapshot_args(args: &[String]) -> Result<SnapshotOptions, String> {
    let mut output: Option<PathBuf> = None;
    let mut theme = SnapshotTheme::Dark;
    let mut matrix = false;
    let mut width = 1280.0_f32;
    let mut height = 800.0_f32;
    let mut fixture: Option<String> = None;
    let mut pictures: Vec<PathBuf> = Vec::new();
    let mut drive: Option<PathBuf> = None;
    let mut data_dir: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if let Some(val) = arg.strip_prefix("--snapshot=") {
            output = Some(PathBuf::from(val));
            i += 1;
        } else if arg == "--snapshot" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "Missing path after --snapshot".to_string())?;
            output = Some(PathBuf::from(val));
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--theme=") {
            theme = SnapshotTheme::parse(val).ok_or_else(|| {
                format!("Invalid --theme \"{val}\" (expected dark, light, or both)")
            })?;
            i += 1;
        } else if arg == "--theme" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "Missing value after --theme".to_string())?;
            theme = SnapshotTheme::parse(val).ok_or_else(|| {
                format!("Invalid --theme \"{val}\" (expected dark, light, or both)")
            })?;
            i += 2;
        } else if arg == "--matrix" {
            matrix = true;
            i += 1;
        } else if let Some(val) = arg.strip_prefix("--width=") {
            width = parse_positive_f32(val).ok_or_else(|| format!("Invalid --width \"{val}\""))?;
            i += 1;
        } else if arg == "--width" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "Missing value after --width".to_string())?;
            width = parse_positive_f32(val).ok_or_else(|| format!("Invalid --width \"{val}\""))?;
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--height=") {
            height =
                parse_positive_f32(val).ok_or_else(|| format!("Invalid --height \"{val}\""))?;
            i += 1;
        } else if arg == "--height" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "Missing value after --height".to_string())?;
            height =
                parse_positive_f32(val).ok_or_else(|| format!("Invalid --height \"{val}\""))?;
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--fixture=") {
            fixture = Some(val.to_string());
            i += 1;
        } else if arg == "--fixture" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "Missing value after --fixture".to_string())?;
            fixture = Some(val.clone());
            i += 2;
        } else if let Some(val) = arg.strip_prefix("--picture=") {
            pictures.push(PathBuf::from(val));
            i += 1;
        } else if arg == "--picture" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "Missing file after --picture".to_string())?;
            pictures.push(PathBuf::from(val));
            i += 2;
        } else if arg == "--drive" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "Missing file after --drive".to_string())?;
            drive = Some(PathBuf::from(val));
            i += 2;
        } else if arg == "--data-dir" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| "Missing folder after --data-dir".to_string())?;
            data_dir = Some(PathBuf::from(val));
            i += 2;
        } else {
            return Err(format!("Unknown snapshot option \"{arg}\""));
        }
    }

    let output = output.ok_or_else(|| "Missing --snapshot path".to_string())?;
    Ok(SnapshotOptions {
        output,
        theme,
        matrix,
        width,
        height,
        fixture,
        pictures,
        drive,
        data_dir,
    })
}

fn parse_single_theme(raw: &str) -> Option<ThemeMode> {
    if raw.eq_ignore_ascii_case("dark") {
        Some(ThemeMode::Dark)
    } else if raw.eq_ignore_ascii_case("light") {
        Some(ThemeMode::Light)
    } else {
        None
    }
}

fn parse_positive_f32(raw: &str) -> Option<f32> {
    let val = raw.parse::<f32>().ok()?;
    if val.is_finite() && val >= 320.0 {
        Some(val)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn empty_args_launches_desktop() {
        assert_eq!(
            parse_launch_mode(&[]).expect("parse empty"),
            LaunchMode::Desktop(DesktopOptions::default())
        );
    }

    #[test]
    fn cli_subcommands_and_all_ten_verbs_delegate_to_cli() {
        for cmd in CLI_COMMANDS {
            let args = vec_s(&[cmd]);
            assert_eq!(
                parse_launch_mode(&args).expect("parse cmd"),
                LaunchMode::Cli(args),
                "expected {cmd} to route to CLI"
            );
        }

        let help_args = vec_s(&["--help"]);
        assert_eq!(
            parse_launch_mode(&help_args).expect("help"),
            LaunchMode::Cli(help_args)
        );

        let global_first = vec_s(&["--data-dir", "/tmp/ws", "status", "--json"]);
        assert_eq!(
            parse_launch_mode(&global_first).expect("global first"),
            LaunchMode::Cli(global_first)
        );
    }

    #[test]
    fn snapshot_mode_parses_dir_file_theme_and_matrix() {
        let args = vec_s(&[
            "--snapshot",
            "/tmp/snaps",
            "--theme",
            "light",
            "--matrix",
            "--picture",
            "a.jpg",
            "--picture=b.jpg",
        ]);
        assert_eq!(
            parse_launch_mode(&args).expect("snapshot"),
            LaunchMode::Snapshot(SnapshotOptions {
                output: PathBuf::from("/tmp/snaps"),
                theme: SnapshotTheme::Light,
                matrix: true,
                width: 1280.0,
                height: 800.0,
                fixture: None,
                pictures: vec![PathBuf::from("a.jpg"), PathBuf::from("b.jpg")],
                drive: None,
                data_dir: None,
            })
        );
    }

    #[test]
    fn desktop_flags_without_subcommand_launch_desktop() {
        let args = vec_s(&["--theme", "light", "--width", "1440", "--height", "900"]);
        assert_eq!(
            parse_launch_mode(&args).expect("desktop"),
            LaunchMode::Desktop(DesktopOptions {
                theme: Some(ThemeMode::Light),
                width: 1440.0,
                height: 900.0,
                data_dir: None,
            })
        );
    }
}
