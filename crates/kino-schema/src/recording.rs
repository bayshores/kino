//! Compact screen-recording event log attached to a video layer (`engine/recording.js`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::limits::{MAX_RECORDING_ITEMS, MAX_RECORDING_MOVES, RECORDING_VERSION};

/// Recorded pointer button kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClickButton {
    Left,
    Right,
    Other,
}

/// Recorded click origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClickSource {
    Agent,
    Person,
    Unknown,
}

/// Compact copy of a kino screen recording stored on `layer.recording`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerRecording {
    pub version: u32,
    pub frame: [f64; 2],
    pub scale: f64,
    pub duration: f64,
    /// `[t, x, y, shapeIndex]`
    pub moves: Vec<(f64, f64, f64, usize)>,
    pub shapes: Vec<String>,
    /// `[t, x, y, button, source]`
    pub clicks: Vec<(f64, f64, f64, ClickButton, ClickSource)>,
    /// `[pressAt, releaseAt]`
    pub drags: Vec<[f64; 2]>,
    /// `[t, keyKindOrShortcut, isShortcut (0 | 1)]`
    pub keys: Vec<(f64, String, u8)>,
    /// `[t, label]`
    pub marks: Vec<(f64, String)>,
    /// `[t, x, y, width, height]`
    pub carets: Vec<[f64; 5]>,
    /// `[t, x, y]`
    pub scrolls: Vec<[f64; 3]>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Validate a raw JSON `layer.recording` object according to `engine/recording.js`.
pub fn validate_recording_value(value: &Value, path: &str) -> Result<(), String> {
    let obj = value
        .as_object()
        .ok_or_else(|| format!("{path}: must be a compact recording"))?;

    let version = obj
        .get("version")
        .and_then(Value::as_u64)
        .filter(|&v| v == u64::from(RECORDING_VERSION));
    if version.is_none() {
        return Err(format!("{path}.version: must be {RECORDING_VERSION}"));
    }

    let frame = obj.get("frame").and_then(Value::as_array).filter(|a| {
        a.len() == 2
            && a.iter()
                .all(|v| v.as_f64().is_some_and(|n| n.is_finite() && n > 0.0))
    });
    if frame.is_none() {
        return Err(format!("{path}.frame: must be [width, height] in points"));
    }

    let scale = obj
        .get("scale")
        .and_then(Value::as_f64)
        .filter(|&n| n.is_finite() && n > 0.0 && n <= 8.0);
    if scale.is_none() {
        return Err(format!("{path}.scale: must be pixels per point (0 to 8)"));
    }

    let duration = obj
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|&n| n.is_finite() && n >= 0.0);
    if duration.is_none() {
        return Err(format!("{path}.duration: must be seconds"));
    }

    let shapes = obj
        .get("shapes")
        .and_then(Value::as_array)
        .filter(|a| {
            !a.is_empty()
                && a.len() <= 64
                && a.iter().all(|v| v.as_str().is_some_and(|s| s.len() <= 32))
        })
        .ok_or_else(|| format!("{path}.shapes: must be a list of cursor shape names"))?;
    let shape_count = shapes.len();

    check_tuples(
        obj.get("moves"),
        &format!("{path}.moves"),
        MAX_RECORDING_MOVES,
        |entry| {
            entry.len() == 4
                && entry[0].as_f64().is_some_and(f64::is_finite)
                && entry[1].as_f64().is_some_and(f64::is_finite)
                && entry[2].as_f64().is_some_and(f64::is_finite)
                && entry[3]
                    .as_u64()
                    .is_some_and(|idx| (idx as usize) < shape_count)
        },
    )?;

    check_tuples(
        obj.get("clicks"),
        &format!("{path}.clicks"),
        MAX_RECORDING_ITEMS,
        |entry| {
            entry.len() == 5
                && entry[0].as_f64().is_some_and(f64::is_finite)
                && entry[1].as_f64().is_some_and(f64::is_finite)
                && entry[2].as_f64().is_some_and(f64::is_finite)
                && matches!(entry[3].as_str(), Some("left" | "right" | "other"))
                && matches!(entry[4].as_str(), Some("agent" | "person" | "unknown"))
        },
    )?;

    check_tuples(
        obj.get("drags"),
        &format!("{path}.drags"),
        MAX_RECORDING_ITEMS,
        |entry| entry.len() == 2 && entry.iter().all(|v| v.as_f64().is_some_and(f64::is_finite)),
    )?;

    check_tuples(
        obj.get("keys"),
        &format!("{path}.keys"),
        MAX_RECORDING_ITEMS,
        |entry| {
            entry.len() == 3
                && entry[0].as_f64().is_some_and(f64::is_finite)
                && entry[1].as_str().is_some_and(|s| s.len() <= 32)
                && matches!(entry[2].as_u64(), Some(0 | 1))
        },
    )?;

    check_tuples(
        obj.get("marks"),
        &format!("{path}.marks"),
        MAX_RECORDING_ITEMS,
        |entry| {
            entry.len() == 2
                && entry[0].as_f64().is_some_and(f64::is_finite)
                && entry[1].as_str().is_some_and(|s| s.len() <= 120)
        },
    )?;

    check_tuples(
        obj.get("carets"),
        &format!("{path}.carets"),
        MAX_RECORDING_ITEMS,
        |entry| entry.len() == 5 && entry.iter().all(|v| v.as_f64().is_some_and(f64::is_finite)),
    )?;

    check_tuples(
        obj.get("scrolls"),
        &format!("{path}.scrolls"),
        MAX_RECORDING_ITEMS,
        |entry| entry.len() == 3 && entry.iter().all(|v| v.as_f64().is_some_and(f64::is_finite)),
    )?;

    Ok(())
}

fn check_tuples<F>(value: Option<&Value>, path: &str, max: usize, check: F) -> Result<(), String>
where
    F: Fn(&[Value]) -> bool,
{
    let list = value
        .and_then(Value::as_array)
        .filter(|a| a.len() <= max)
        .ok_or_else(|| format!("{path}: must be a list of at most {max} entries"))?;
    for (idx, item) in list.iter().enumerate() {
        let arr = item
            .as_array()
            .filter(|a| check(a))
            .ok_or_else(|| format!("{path}[{idx}]: has the wrong shape"))?;
        let _ = arr;
    }
    Ok(())
}
