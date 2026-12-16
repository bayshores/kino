//! Output formatting for `kino` CLI verb replies: `cli_text()`, `--json` pretty/compact output,
//! `next:` stderr duplication when stdout and stderr differ, and exit-code calculation.

use kino_agent::{ToolResponse, ToolVerb};
use serde_json::{Map, Value};

use crate::verb_parser::{ListGuess, guess_note};

/// A top `next:` line longer than this prints only the tool name; the exact call stays on the last line.
pub const FIRST_NEXT_MAX: usize = 300;

/// Options controlling how a `ToolResponse` is rendered for stdout and stderr.
#[derive(Debug, Clone, Copy, Default)]
pub struct FormatOptions {
    pub json: bool,
    pub compact_json: bool,
    pub tty: bool,
    pub outputs_differ: bool,
}

/// Formatted output ready to be written to stdout/stderr with the resolved exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedReply {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

/// Returns the answer's final `next:` line: the last line of a text answer starting with `next: `,
/// or the `"next"` string field of a JSON answer formatted as `next: <call>`.
pub fn final_next_line(text: &str) -> Option<String> {
    let trimmed = text.trim_end();
    let last = trimmed.rsplit('\n').next().unwrap_or("");
    if last.starts_with("next: ") {
        return Some(last.to_string());
    }
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed)
        && let Some(Value::String(next)) = map.get("next")
        && !next.is_empty()
    {
        return Some(format!("next: {next}"));
    }
    None
}

/// Formats a text answer for human or piped agent consumption:
/// - When 2 or more lines start with `image `, adds a single reminder after the last one to read
///   all images in parallel in one message.
/// - When not writing to a TTY, not a JSON answer, and no `next: ` line already appears in the
///   first 3 lines, duplicates the final `next:` line onto line 2 so `| head -3` preserves it.
pub fn cli_text(text: &str, tty: bool) -> String {
    let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
    let image_indices: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| line.starts_with("image ").then_some(idx))
        .collect();
    if image_indices.len() > 1 {
        let insert_at = *image_indices.last().unwrap() + 1;
        lines.insert(
            insert_at,
            format!(
                "Read all {} images above in one message (parallel Read calls), not one per turn.",
                image_indices.len()
            ),
        );
    }

    let joined = lines.join("\n");
    let Some(last) = final_next_line(&joined) else {
        return joined;
    };
    let is_json = lines
        .first()
        .is_some_and(|first| first.trim_start().starts_with('{'));
    let has_early_next = lines.iter().take(3).any(|l| l.starts_with("next: "));
    if tty || is_json || has_early_next {
        return joined;
    }

    let first_next = if last.len() <= FIRST_NEXT_MAX {
        last
    } else {
        let tool = last
            .strip_prefix("next: ")
            .unwrap_or(&last)
            .split_whitespace()
            .next()
            .unwrap_or("");
        format!("next: {tool} (the exact call is on the last line)")
    };

    let mut out = Vec::with_capacity(lines.len() + 1);
    if !lines.is_empty() {
        out.push(lines[0].clone());
        out.push(first_next);
        out.extend_from_slice(&lines[1..]);
    } else {
        out.push(first_next);
    }
    out.join("\n")
}

/// Returns true when stdout (fd 1) and stderr (fd 2) refer to different open files (for example,
/// stdout is piped to `head` while stderr goes to a terminal or separate pipe).
#[cfg(unix)]
pub fn outputs_differ() -> bool {
    outputs_differ_with(|fd| {
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::fstat(fd, &mut st) };
        if rc == 0 {
            Some((st.st_dev as u64, st.st_ino as u64))
        } else {
            None
        }
    })
}

#[cfg(not(unix))]
pub fn outputs_differ() -> bool {
    false
}

/// Injectable helper for testing `outputs_differ()` without real file descriptors.
pub fn outputs_differ_with<F>(stat_fn: F) -> bool
where
    F: Fn(i32) -> Option<(u64, u64)>,
{
    match (stat_fn(1), stat_fn(2)) {
        (Some((dev1, ino1)), Some((dev2, ino2))) => dev1 != dev2 || ino1 != ino2,
        _ => false,
    }
}

/// Returns true when stdout is an interactive terminal.
#[cfg(unix)]
pub fn stdout_is_tty() -> bool {
    unsafe { libc::isatty(1) != 0 }
}

#[cfg(not(unix))]
pub fn stdout_is_tty() -> bool {
    false
}

/// Resolves the process exit code for a verb response.
/// - Error replies exit non-zero (`reply.exit_code`, or `1` if `reply.exit_code == 0`).
/// - A failed or canceled render exits `1`, except `kino render cancel` itself.
/// - Writes refused during a hold (`data.held == true`) or waiting stop (`data.waiting` + `data.next`) exit `1`.
pub fn exit_code_for(verb: ToolVerb, input: &Value, reply: &ToolResponse) -> i32 {
    if !reply.ok {
        return if reply.exit_code != 0 {
            reply.exit_code
        } else {
            1
        };
    }

    if verb == ToolVerb::Render
        && let Some(status) = reply.data.get("status").and_then(Value::as_str)
    {
        let action = input.get("action").and_then(Value::as_str);
        if status == "failed" || (status == "canceled" && action != Some("cancel")) {
            return 1;
        }
    }

    if reply.data.get("held").and_then(Value::as_bool) == Some(true) {
        return 1;
    }

    let waiting_truthy = reply.data.get("waiting").is_some_and(is_truthy_json);
    let next_truthy = reply.data.get("next").is_some_and(is_truthy_json);
    if waiting_truthy && next_truthy {
        return 1;
    }

    reply.exit_code
}

fn is_truthy_json(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Builds the full reply text, appending `next: <call>` when `reply.next` is set and not already
/// reflected in `reply.text`.
pub fn effective_reply_text(reply: &ToolResponse) -> String {
    let base = reply.text.as_str();
    let Some(ref next) = reply.next else {
        return base.to_string();
    };
    if next.is_empty() || final_next_line(base).is_some() {
        return base.to_string();
    }
    let trimmed = base.trim_start();
    if trimmed.starts_with('{') {
        return base.to_string();
    }
    if base.is_empty() {
        format!("next: {next}")
    } else if base.ends_with('\n') {
        format!("{base}next: {next}")
    } else {
        format!("{base}\nnext: {next}")
    }
}

/// Strips inline base64 `data` fields from image entries in a JSON reply envelope so `--json`
/// prints paths and metadata instead of multi-megabyte blobs.
fn strip_inline_image_data(value: &mut Value) {
    if let Value::Object(map) = value {
        if let Some(Value::Array(images)) = map.get_mut("images") {
            for img in images {
                if let Value::Object(img_map) = img {
                    img_map.remove("data");
                }
            }
        }
        if let Some(data) = map.get_mut("data") {
            strip_inline_image_data(data);
        }
    }
}

/// Formats a `ToolResponse` into stdout, stderr, and exit code.
pub fn format_tool_response(
    verb: ToolVerb,
    input: &Value,
    reply: &ToolResponse,
    opts: FormatOptions,
    guesses: &[ListGuess],
) -> FormattedReply {
    let text = effective_reply_text(reply);

    let stdout = if opts.json {
        let mut envelope = Map::new();
        envelope.insert("ok".to_string(), Value::Bool(reply.ok));
        envelope.insert("text".to_string(), Value::String(text.clone()));
        if !reply.data.is_null() {
            let mut data = reply.data.clone();
            strip_inline_image_data(&mut data);
            envelope.insert("data".to_string(), data);
        }
        if let Some(ref next) = reply.next {
            envelope.insert("next".to_string(), Value::String(next.clone()));
        }
        if let Some(ref code) = reply.error_code {
            envelope.insert("errorCode".to_string(), Value::String(code.clone()));
        }
        if !reply.ok {
            envelope.insert("isError".to_string(), Value::Bool(true));
        }
        let val = Value::Object(envelope);
        if opts.compact_json {
            serde_json::to_string(&val).unwrap_or_default()
        } else {
            serde_json::to_string_pretty(&val).unwrap_or_default()
        }
    } else {
        cli_text(&text, opts.tty)
    };

    let mut stderr_lines = Vec::new();
    if opts.outputs_differ
        && let Some(next_line) = final_next_line(&text)
    {
        stderr_lines.push(next_line);
    }
    if !reply.ok && !guesses.is_empty() {
        let note = guess_note(guesses);
        if !note.is_empty() {
            stderr_lines.push(note);
        }
    }

    let exit_code = exit_code_for(verb, input, reply);
    FormattedReply {
        stdout,
        stderr: stderr_lines.join("\n"),
        exit_code,
    }
}
