//! Differential parity test harness comparing Node JS reference engine modules
//! against the Rust Phase 1 crates (`kino-schema`, `kino-geom`, `kino-text`, `kino-anim`).

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Return the repository root containing the JS reference `engine/` directory.
pub fn repo_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/kino-parity should sit two levels under repo root")
        .to_path_buf()
}

/// Evaluate a short ESM JavaScript snippet via `node --input-type=module` from the repo root
/// and parse its stdout as JSON.
pub fn eval_node_json(script: &str) -> Result<Value, String> {
    let output = Command::new("node")
        .current_dir(repo_root())
        .arg("--input-type=module")
        .arg("-e")
        .arg(script)
        .output()
        .map_err(|err| format!("failed to spawn node: {err}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("node exited with {}: {}", output.status, stderr.trim()));
    }

    let stdout = String::from_utf8(output.stdout)
        .map_err(|err| format!("node stdout was not UTF-8: {err}"))?;
    serde_json::from_str(&stdout)
        .map_err(|err| format!("failed to parse node JSON stdout: {err}\nstdout: {stdout}"))
}

/// Compare two JSON values recursively, allowing a numeric tolerance `eps` for floating-point
/// values while requiring exact equality for booleans, strings, nulls, array lengths, and keys.
pub fn assert_json_approx_eq(left: &Value, right: &Value, eps: f64, path: &str) -> Result<(), String> {
    match (left, right) {
        (Value::Null, Value::Null) => Ok(()),
        (Value::Bool(a), Value::Bool(b)) if a == b => Ok(()),
        (Value::String(a), Value::String(b)) if a == b => Ok(()),
        (Value::Number(a), Value::Number(b)) => {
            let af = a.as_f64().ok_or_else(|| format!("{path}: non-f64 left number {a}"))?;
            let bf = b.as_f64().ok_or_else(|| format!("{path}: non-f64 right number {b}"))?;
            if (af - bf).abs() <= eps {
                Ok(())
            } else {
                Err(format!("{path}: number mismatch left={af} right={bf} (eps={eps})"))
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return Err(format!("{path}: array len mismatch left={} right={}", a.len(), b.len()));
            }
            for (idx, (la, rb)) in a.iter().zip(b.iter()).enumerate() {
                assert_json_approx_eq(la, rb, eps, &format!("{path}[{idx}]"))?;
            }
            Ok(())
        }
        (Value::Object(a), Value::Object(b)) => {
            if a.len() != b.len() {
                return Err(format!("{path}: object key count mismatch left={} right={}", a.len(), b.len()));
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
