//! Named lists of numbers a document keeps once (`set_data`), read by GPU programs and by sounds
//! made from code. A followed object (`track`) reads the same way, as a path over time.

use std::borrow::Cow;

use serde_json::{Map, Value};

use crate::SchemaError;
use crate::document::Document;

/// How many lists one document keeps, and how many rows one list has.
pub const MAX_DATA_LISTS: usize = 16;
pub const MAX_DATA_ROWS: usize = 4_096;
/// How many numbers one row holds.
pub const MAX_ROW_NUMBERS: usize = 4;
/// Below this a followed object was not really seen, so its place is left out.
const SEEN: f64 = 0.3;

/// Whether `name` can name a list: it is also a name in WGSL and in JavaScript.
pub fn is_list_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.len() <= 32
}

/// Rows as a document keeps them; a bare number is a row of one. The error says what is wrong.
pub fn read_rows(value: &Value) -> Result<Vec<Vec<f64>>, String> {
    let rows = value
        .as_array()
        .filter(|rows| !rows.is_empty())
        .ok_or("rows is a list of rows of 1 to 4 numbers: [[1.2, 300, 80], [1.9, 420, 95]]")?;
    if rows.len() > MAX_DATA_ROWS {
        return Err(format!(
            "{} rows; a list holds at most {MAX_DATA_ROWS}",
            rows.len()
        ));
    }
    let read = |(i, row): (usize, &Value)| {
        let numbers = match row {
            Value::Array(row) => row.iter().map(Value::as_f64).collect(),
            one => one.as_f64().map(|n| vec![n]),
        };
        numbers
            .filter(|row| (1..=MAX_ROW_NUMBERS).contains(&row.len()))
            // A program holds them as 32-bit numbers.
            .filter(|row| row.iter().all(|n| (*n as f32).is_finite()))
            .ok_or_else(|| format!("row {i} is not 1 to {MAX_ROW_NUMBERS} numbers: {row}"))
    };
    rows.iter().enumerate().map(read).collect()
}

impl Document {
    /// The rows of the list `name`: one saved with `set_data`, else an object followed with `track`
    /// in `scene` (or in any other scene) as [scene second, center x, center y, width].
    pub fn data_rows(&self, scene: &str, name: &str) -> Option<Cow<'_, [Vec<f64>]>> {
        if let Some(rows) = self.data_lists.as_ref().and_then(|lists| lists.get(name)) {
            return Some(Cow::Borrowed(rows));
        }
        let (here, others): (Vec<_>, Vec<_>) = self.scenes.iter().partition(|s| s.id == scene);
        let track = here
            .into_iter()
            .chain(others)
            .flat_map(|s| s.tracks.iter().flatten())
            .find(|track| track.name == name)?;
        let seen = |least: f64| -> Vec<Vec<f64>> {
            let good = track.samples.iter().filter(|s| s[5] >= least);
            good.map(|s| s[..4].to_vec()).collect()
        };
        let mut rows = seen(SEEN);
        if rows.is_empty() {
            rows = seen(f64::NEG_INFINITY);
        }
        Some(Cow::Owned(rows))
    }

    /// The names `data` can point at, for an answer that says what is there.
    pub fn data_names(&self) -> Vec<&str> {
        let lists = self.data_lists.iter().flatten().map(|(name, _)| name);
        let tracks = self.scenes.iter().flat_map(|s| s.tracks.iter().flatten());
        lists
            .chain(tracks.map(|track| &track.name))
            .map(String::as_str)
            .collect()
    }
}

/// Checks `document.dataLists` and writes every row out in full.
pub(crate) fn normalize_data_lists(doc: &mut Map<String, Value>) -> Result<(), SchemaError> {
    let path = "document.dataLists";
    let Some(given) = doc.remove("dataLists").filter(|v| !v.is_null()) else {
        return Ok(());
    };
    let Value::Object(lists) = given else {
        return Err(SchemaError::validation(path, "must be an object of lists"));
    };
    if lists.len() > MAX_DATA_LISTS {
        return Err(SchemaError::validation(
            path,
            format!("a project keeps at most {MAX_DATA_LISTS} lists; remove one with rows: null"),
        ));
    }
    let mut out = Map::new();
    for (name, rows) in lists {
        let path = format!("{path}.{name}");
        if !is_list_name(&name) {
            return Err(SchemaError::validation(
                path,
                "a list is named with 1 to 32 letters, digits or _, starting with a letter",
            ));
        }
        let rows = read_rows(&rows).map_err(|e| SchemaError::validation(path, e))?;
        out.insert(name, serde_json::json!(rows));
    }
    if !out.is_empty() {
        doc.insert("dataLists".to_string(), Value::Object(out));
    }
    Ok(())
}
