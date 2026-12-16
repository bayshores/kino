//! Differential parity test harness comparing Node JS reference engine modules
//! against the Rust Phase 1, 2, and 3 crates (`kino-schema`, `kino-geom`, `kino-text`,
//! `kino-anim`, `kino-audio-plan`, `kino-ops`, `kino-blocks`, `kino-quality`, `kino-store`).

pub use kino_anim;
pub use kino_audio_plan;
pub use kino_blocks;
pub use kino_geom;
pub use kino_ops;
pub use kino_quality;
pub use kino_schema;
pub use kino_store;
pub use kino_text;

use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Return the repository root containing this Rust workspace and `engine/` directory.
pub fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/kino-parity should sit two levels under repo root")
        .to_path_buf()
}

/// Return the directory from which Node should import `engine/*.js` and `tests/golden/scenes.mjs`.
/// Prefers `repo_root()` if `node_modules/` is installed there; otherwise uses a sibling `kino/`
/// checkout that provides `node_modules/` alongside `engine/`.
pub fn js_reference_root() -> PathBuf {
    let root = repo_root();
    if root.join("node_modules").is_dir() {
        return root;
    }
    if let Some(parent) = root.parent() {
        let sibling = parent.join("kino");
        if sibling.join("engine").is_dir() && sibling.join("node_modules").is_dir() {
            return sibling;
        }
    }
    root
}

/// Evaluate a short ESM JavaScript snippet via `node --input-type=module` from `js_reference_root()`
/// and parse its stdout as JSON.
pub fn eval_node_json(script: &str) -> Result<Value, String> {
    let output = Command::new("node")
        .current_dir(js_reference_root())
        .arg("--input-type=module")
        .arg("-e")
        .arg(script)
        .output()
        .map_err(|err| format!("failed to spawn node: {err}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "node exited with {}: {}",
            output.status,
            stderr.trim()
        ));
    }

    let stdout = String::from_utf8(output.stdout)
        .map_err(|err| format!("node stdout was not UTF-8: {err}"))?;
    serde_json::from_str(&stdout)
        .map_err(|err| format!("failed to parse node JSON stdout: {err}\nstdout: {stdout}"))
}

/// Evaluate an ESM JavaScript snippet passing a JSON value on stdin and parsing stdout as JSON.
pub fn eval_node_json_with_stdin(script: &str, input: &Value) -> Result<Value, String> {
    let mut child = Command::new("node")
        .current_dir(js_reference_root())
        .arg("--input-type=module")
        .arg("-e")
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("failed to spawn node: {err}"))?;

    let payload = serde_json::to_vec(input)
        .map_err(|err| format!("failed to serialize stdin JSON: {err}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&payload)
            .map_err(|err| format!("failed to write stdin to node: {err}"))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|err| format!("failed to wait on node: {err}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "node exited with {}: {}",
            output.status,
            stderr.trim()
        ));
    }

    let stdout = String::from_utf8(output.stdout)
        .map_err(|err| format!("node stdout was not UTF-8: {err}"))?;
    serde_json::from_str(&stdout)
        .map_err(|err| format!("failed to parse node JSON stdout: {err}\nstdout: {stdout}"))
}

/// Compare two JSON values recursively, allowing a numeric tolerance `eps` for floating-point
/// values while requiring exact equality for booleans, strings, nulls, array lengths, and keys.
pub fn assert_json_approx_eq(
    left: &Value,
    right: &Value,
    eps: f64,
    path: &str,
) -> Result<(), String> {
    match (left, right) {
        (Value::Null, Value::Null) => Ok(()),
        (Value::Bool(a), Value::Bool(b)) if a == b => Ok(()),
        (Value::String(a), Value::String(b)) if a == b => Ok(()),
        (Value::Number(a), Value::Number(b)) => {
            let af = a
                .as_f64()
                .ok_or_else(|| format!("{path}: non-f64 left number {a}"))?;
            let bf = b
                .as_f64()
                .ok_or_else(|| format!("{path}: non-f64 right number {b}"))?;
            if (af - bf).abs() <= eps {
                Ok(())
            } else {
                Err(format!(
                    "{path}: number mismatch left={af} right={bf} (eps={eps})"
                ))
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return Err(format!(
                    "{path}: array len mismatch left={} right={}",
                    a.len(),
                    b.len()
                ));
            }
            for (idx, (la, rb)) in a.iter().zip(b.iter()).enumerate() {
                assert_json_approx_eq(la, rb, eps, &format!("{path}[{idx}]"))?;
            }
            Ok(())
        }
        (Value::Object(a), Value::Object(b)) => {
            if a.len() != b.len() {
                let mut left_only: Vec<&String> =
                    a.keys().filter(|k| !b.contains_key(*k)).collect();
                let mut right_only: Vec<&String> =
                    b.keys().filter(|k| !a.contains_key(*k)).collect();
                left_only.sort();
                right_only.sort();
                return Err(format!(
                    "{path}: object key count mismatch left={} right={} (left_only={left_only:?}, right_only={right_only:?})",
                    a.len(),
                    b.len()
                ));
            }
            for (k, la) in a {
                let Some(rb) = b.get(k) else {
                    return Err(format!("{path}.{k}: missing key on right side"));
                };
                assert_json_approx_eq(la, rb, eps, &format!("{path}.{k}"))?;
            }
            Ok(())
        }
        _ => Err(format!("{path}: value mismatch left={left} right={right}")),
    }
}
