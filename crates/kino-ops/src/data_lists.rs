//! `set_data`, and the `data` field of a program or a sound: named lists of numbers the project
//! keeps once, however many of them read one.

use std::borrow::Cow;
use std::collections::BTreeMap;

use kino_schema::{Document, is_list_name, read_rows};
use serde_json::{Map, Value, json};

use crate::OpsError;

/// The ops whose own `data` names lists. Anywhere else `data` counts only beside a `code`.
const READERS: [&str; 5] = [
    "add_animation",
    "update_animation",
    "update_animations",
    "transition",
    "make_sound",
];

fn problem(message: impl Into<String>) -> OpsError {
    OpsError::Operation(message.into())
}

/// Saves `rows` as the list `name`; null takes the list out.
pub fn set_data(document: &mut Document, name: &str, rows: &Value) -> Result<(), OpsError> {
    if !is_list_name(name) {
        return Err(problem(format!(
            "\"{name}\" cannot name a list: use 1 to 32 letters, digits or _, starting with a letter."
        )));
    }
    let lists = document.data_lists.get_or_insert_default();
    if rows.is_null() {
        lists.remove(name);
    } else {
        let rows = read_rows(rows).map_err(|e| problem(format!("The list {name}: {e}.")))?;
        lists.insert(name.to_string(), rows);
    }
    if lists.is_empty() {
        document.data_lists = None;
    }
    Ok(())
}

/// The lists `data` names, each under the name the code reads it by: `["bites"]`, or
/// `{bites: "storm"}`. Rows written in place are saved by `keep_rows` first.
pub fn data_names(data: Option<&Value>) -> Result<BTreeMap<String, String>, OpsError> {
    let pair = |name: &str, list: &Value| match list.as_str() {
        Some(list) if is_list_name(name) => Ok((name.to_string(), list.to_string())),
        _ => Err(problem(
            "data is [\"bites\"], {bites: \"<list>\"} or {bites: [[1.2, 300, 80]]}.",
        )),
    };
    match data {
        None | Some(Value::Null) => Ok(BTreeMap::new()),
        Some(Value::Array(names)) => names
            .iter()
            .map(|name| pair(name.as_str().unwrap_or_default(), name))
            .collect(),
        Some(Value::Object(lists)) => (lists.iter().filter(|(_, list)| !list.is_null()))
            .map(|(name, list)| pair(name, list))
            .collect(),
        Some(name) => pair(name.as_str().unwrap_or_default(), name).map(|one| [one].into()),
    }
}

/// Why `data` or `//! data` cannot read `list`, with what the project does have.
pub fn missing_list(document: &Document, name: &str, list: &str) -> String {
    let there = match document.data_names()[..] {
        [] => String::new(),
        ref names => format!(" It has {}.", names.join(", ")),
    };
    format!(
        "the list {list}, which this project does not have.{there} Save it with set_data {{name: \"{list}\", rows: [[...]]}}, or write the rows in data: {{{name}: [[...]]}}."
    )
}

/// `op` with every list written straight into a `data` saved in the document under its name.
pub fn keep_rows<'o>(document: &mut Document, op: &'o Value) -> Result<Cow<'o, Value>, OpsError> {
    let kind = op["type"].as_str().or_else(|| op["op"].as_str());
    let reads = kind.is_some_and(|kind| READERS.contains(&kind));
    if !has_rows(op, reads) {
        return Ok(Cow::Borrowed(op));
    }
    let mut op = op.clone();
    save_rows(document, &mut op, reads)?;
    Ok(Cow::Owned(op))
}

fn written_rows(holder: &Map<String, Value>, reads: bool) -> bool {
    let lists = holder.get("data").and_then(Value::as_object);
    (reads || holder.get("code").is_some_and(Value::is_string))
        && lists.is_some_and(|lists| lists.values().any(Value::is_array))
}

fn has_rows(value: &Value, reads: bool) -> bool {
    match value {
        Value::Object(holder) => {
            written_rows(holder, reads) || holder.values().any(|v| has_rows(v, reads))
        }
        Value::Array(items) => items.iter().any(|v| has_rows(v, reads)),
        _ => false,
    }
}

fn save_rows(document: &mut Document, value: &mut Value, reads: bool) -> Result<(), OpsError> {
    match value {
        Value::Object(holder) => {
            if written_rows(holder, reads)
                && let Some(Value::Object(lists)) = holder.get_mut("data")
            {
                for (name, list) in lists.iter_mut().filter(|(_, list)| list.is_array()) {
                    set_data(document, name, list)?;
                    *list = json!(name);
                }
            }
            holder
                .values_mut()
                .try_for_each(|v| save_rows(document, v, reads))
        }
        Value::Array(items) => items
            .iter_mut()
            .try_for_each(|v| save_rows(document, v, reads)),
        _ => Ok(()),
    }
}

/// `code` with a `//! data` line for each list in `data` it does not declare, after its own lines
/// so those keep their numbers.
pub fn with_data_lines(code: &str, data: &BTreeMap<String, String>) -> String {
    let (own, pieces) = code.split_at(kino_program::own_code(code).len());
    let mut out = own.to_string();
    for name in data.keys() {
        let said = |line: &str| {
            let words = line.trim().strip_prefix("//!").map(str::split_whitespace);
            words.is_some_and(|words| words.take(2).eq(["data", name]))
        };
        if !code.lines().any(said) {
            out.push_str(&format!("\n//! data {name}"));
        }
    }
    out.push_str(pieces);
    out
}
