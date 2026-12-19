//! What one agent tool call says and touches, in words a person can read.
//!
//! Provider streams (Claude Code, Codex, agy) carry each call's input: a shell command, a file
//! path, a search pattern or a URL, and often the agent's own one-line reason. kino keeps a short,
//! secret-masked copy of both so the chat can say what a step does, and names the macOS-guarded
//! places a call reaches (Downloads, Music, Google Drive...) so a permission prompt never comes
//! out of nowhere.

use regex_lite::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// Longest target or reason kept for one call, in characters.
const MAX_CHARS: usize = 200;

/// Input keys that hold the agent's own reason, in order of preference.
const SAID_KEYS: &[&str] = &["description", "toolsummary", "why", "summary"];

/// Input keys that hold what a call touches, in order of preference.
const TARGET_KEYS: &[&str] = &[
    "command",
    "commandline",
    "cmd",
    "file_path",
    "absolutepath",
    "targetfile",
    "path",
    "directorypath",
    "searchdirectory",
    "searchpath",
    "url",
    "query",
];

/// The agent's reason and the call's target, read from a tool input object. Both come back
/// redacted, on one line and at most 200 characters.
pub fn said_and_target(input: &Value) -> (Option<String>, Option<String>) {
    let said = SAID_KEYS
        .iter()
        .find_map(|key| text_field(input, key))
        .map(|s| short_target(&redact_secrets(&s)))
        .filter(|s| !s.is_empty());
    let pattern = text_field(input, "pattern");
    let target = TARGET_KEYS
        .iter()
        .find_map(|key| text_field(input, key))
        .map(|found| match &pattern {
            Some(p) if !found.contains(p.as_str()) => format!("\"{p}\" in {found}"),
            _ => found,
        })
        .or(pattern)
        .map(|s| short_target(&redact_secrets(&s)))
        .filter(|s| !s.is_empty());
    (said, target)
}

/// A string (or a list of strings joined with spaces) under `key`, matched without case.
fn text_field(input: &Value, key: &str) -> Option<String> {
    let map = input.as_object()?;
    let value = map
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)?;
    let text = match value {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" "),
        _ => return None,
    };
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// One line, whitespace collapsed, at most 200 characters (cut with an ellipsis).
pub fn short_target(raw: &str) -> String {
    let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX_CHARS {
        return line;
    }
    let mut cut: String = line.chars().take(MAX_CHARS - 1).collect();
    cut.push('…');
    cut
}

static BEARER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(bearer\s+)[A-Za-z0-9._~+/=-]{6,}").unwrap());
static NAMED_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)([A-Z0-9_]*(?:KEY|TOKEN|SECRET|PASSWORD|PASSWD)[A-Z0-9_]*\s*[=:]\s*)("[^"]*"|'[^']*'|[^\s"']+)"#,
    )
    .unwrap()
});
static SECRET_FLAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(--?(?:password|passwd|token|api-key|apikey|secret|auth)(?:=|\s+))("[^"]*"|'[^']*'|[^\s"']+)"#,
    )
    .unwrap()
});
static URL_LOGIN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(://)[^/\s:@]+:[^/\s@]+@").unwrap());
static KNOWN_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:sk-|pk_|sk_|ghp_|gho_|github_pat_|xox[abp]-|AKIA|AIza)[A-Za-z0-9_\-]{12,}")
        .unwrap()
});
static LONG_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9_\-]{32,}").unwrap());

/// Masks secrets before a command or path is stored or shown: bearer tokens, `*_KEY=` and
/// `--password` values, logins inside URLs, well-known key prefixes and long mixed-case keys.
pub fn redact_secrets(raw: &str) -> String {
    let text = BEARER.replace_all(raw, "${1}•••");
    let text = NAMED_SECRET.replace_all(&text, "${1}•••");
    let text = SECRET_FLAG.replace_all(&text, "${1}•••");
    let text = URL_LOGIN.replace_all(&text, "${1}•••@");
    let text = KNOWN_KEY.replace_all(&text, "•••");
    LONG_WORD
        .replace_all(&text, |caps: &regex_lite::Captures<'_>| {
            let word = &caps[0];
            let mixed = word.chars().any(|c| c.is_ascii_uppercase())
                && word.chars().any(|c| c.is_ascii_lowercase())
                && word.chars().any(|c| c.is_ascii_digit());
            if mixed {
                "•••".to_string()
            } else {
                word.to_string()
            }
        })
        .into_owned()
}

static HOME_PLACE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(?:~|\$HOME|\$\{HOME\}|/Users/[^/\s"']+)/(Desktop|Documents|Downloads|Music|Pictures|Movies|Library/CloudStorage(?:/[^/\s"']*)?|Library/Mobile Documents|Library/Containers|Library/Group Containers)(?:[/\s"'):;|&]|$)"#,
    )
    .unwrap()
});
static VOLUMES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:^|[\s"'=])/Volumes/"#).unwrap());
static SPOTLIGHT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[\s;|&(])mdfind\b").unwrap());
static BARE_HOME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:^|[\s"'=])(?:~|\$HOME|\$\{HOME\}|/Users/[^/\s"']+)/?(?:[\s"';|&)]|$)"#)
        .unwrap()
});
static WALKS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\s;|&(])(?:find|rg|fd|du|tree|grep\s+-[A-Za-z]*[rR]|ls\s+-[A-Za-z]*R)\b")
        .unwrap()
});

/// Plain names of the macOS-guarded places a path or shell command reaches, in the order they
/// appear: the folders macOS asks about (Desktop, Documents, Downloads, Music, Pictures,
/// Movies), cloud folders (Google Drive, Dropbox, OneDrive, iCloud Drive), other apps' data,
/// external drives, a Spotlight search of the whole Mac and a walk of the whole home folder.
pub fn protected_places(target: &str) -> Vec<&'static str> {
    let mut found: Vec<(usize, &'static str)> = Vec::new();
    for caps in HOME_PLACE.captures_iter(target) {
        let at = caps.get(0).map_or(0, |m| m.start());
        let folder = caps[1].to_ascii_lowercase();
        let name = match folder.as_str() {
            "desktop" => "Desktop",
            "documents" => "Documents",
            "downloads" => "Downloads",
            "music" => "Music",
            "pictures" => "Pictures",
            "movies" => "Movies",
            "library/mobile documents" => "iCloud Drive",
            "library/containers" | "library/group containers" => "other apps' data",
            cloud => cloud_name(cloud),
        };
        found.push((at, name));
    }
    if let Some(m) = VOLUMES.find(target) {
        found.push((m.start(), "external drives"));
    }
    if let Some(m) = SPOTLIGHT.find(target) {
        found.push((m.start(), "your whole Mac"));
    }
    if WALKS.is_match(target)
        && let Some(m) = BARE_HOME.find(target)
    {
        found.push((m.start(), "your home folder"));
    }
    found.sort_by_key(|(at, _)| *at);
    let mut names: Vec<&'static str> = Vec::new();
    for (_, name) in found {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The cloud service behind a `Library/CloudStorage/<folder>` path, lowercased.
fn cloud_name(folder: &str) -> &'static str {
    let sub = folder
        .trim_start_matches("library/cloudstorage")
        .trim_start_matches('/');
    if sub.starts_with("googledrive") {
        "Google Drive"
    } else if sub.starts_with("dropbox") {
        "Dropbox"
    } else if sub.starts_with("onedrive") {
        "OneDrive"
    } else if sub.starts_with("box") {
        "Box"
    } else {
        "cloud folders"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn protected_places_names_the_real_song_search() {
        // The godspeed turn's first command (agy), which made macOS ask about Music and more.
        let command = r#"pwd; mdfind -name "Scorned" | head; ls -la ~/Downloads ~/Music ~/Desktop 2>/dev/null | grep -iE "scorn|raw""#;
        assert_eq!(
            protected_places(command),
            vec!["your whole Mac", "Downloads", "Music", "Desktop"]
        );
        assert_eq!(
            protected_places(
                "/Users/sam/Library/CloudStorage/GoogleDrive-sam@x.com/My Drive/a.mp3"
            ),
            vec!["Google Drive"]
        );
        assert_eq!(
            protected_places("find ~ -name '*.wav' && ls /Volumes/T7"),
            vec!["your home folder", "external drives"]
        );
        assert!(protected_places("cat ~/Code/learnharness/README.md").is_empty());
        assert!(protected_places("ls ~/Documentation-notes").is_empty());
    }

    #[test]
    fn said_and_target_mask_secrets_and_stay_short() {
        let input = json!({
            "description": "Call the API",
            "command": "curl -H 'Authorization: Bearer abc123def456' https://me:hunter2@x.io?a OPENAI_API_KEY=sk-live1234567890abcd run --password s3cret",
        });
        let (said, target) = said_and_target(&input);
        assert_eq!(said.as_deref(), Some("Call the API"));
        let target = target.unwrap();
        for leaked in ["abc123def456", "hunter2", "sk-live", "s3cret"] {
            assert!(!target.contains(leaked), "{leaked} leaked in {target}");
        }
        let grep = json!({ "pattern": "Scorned", "path": "/Users/sam/Music" });
        assert_eq!(
            said_and_target(&grep).1.as_deref(),
            Some("\"Scorned\" in /Users/sam/Music")
        );
        assert_eq!(short_target(&"a ".repeat(300)).chars().count(), 200);
    }
}
