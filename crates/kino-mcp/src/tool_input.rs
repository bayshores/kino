//! What an agent sends to a tool: checked against the tool's schema, cleaned, or refused with
//! the closest call that would work.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use crate::tools::{JsonNode, MAX_SAFE_INTEGER, MIN_SAFE_INTEGER, tool_keeps_unknown_keys};

/// Detailed input schema validation failure used to build kino's `schemaRefusal` response.
#[derive(Debug, Clone, PartialEq)]
pub enum SchemaValidationError {
    BadChoice {
        field: String,
        value: Value,
        choices: Vec<String>,
    },
    MissingRequired {
        field: String,
    },
    InvalidField {
        field: String,
        message: String,
    },
}

impl SchemaValidationError {
    pub fn reason(&self) -> String {
        match self {
            SchemaValidationError::BadChoice { field, choices, .. } => {
                let quoted: Vec<String> = choices.iter().map(|c| format!("\"{c}\"")).collect();
                format!(
                    "Invalid option: expected one of {} at {field}",
                    quoted.join("|")
                )
            }
            SchemaValidationError::MissingRequired { field } => {
                format!("Required field missing at {field}")
            }
            SchemaValidationError::InvalidField { field, message } => {
                if field.is_empty() {
                    message.clone()
                } else {
                    format!("{message} at {field}")
                }
            }
        }
    }
}

/// Validate `raw_input` against the schema for `tool_name` and return the cleaned object.
///
/// Performs BAML-style silent boundary coercion (stringified numbers/booleans, single scalar
/// to 1-element array, and safe enum aliases) before returning the validated object.
/// For the tools of `KEEP_UNKNOWN_KEYS_TOOLS` unknown keys are preserved verbatim. For the 3 strict
/// ones (`status`, `check`, `history`) they are stripped to match Zod `z.object(...)` behavior.
pub fn validate_tool_input(
    tool_name: &str,
    schema: &JsonNode,
    raw_input: &Value,
) -> Result<Value, SchemaValidationError> {
    let mut map = match raw_input {
        Value::Null => Map::new(),
        Value::Object(m) => m.clone(),
        _ => {
            return Err(SchemaValidationError::InvalidField {
                field: String::new(),
                message: "Expected object arguments".to_string(),
            });
        }
    };

    coerce_validate_object_schema(tool_name, schema, &mut map, "")?;

    if tool_keeps_unknown_keys(tool_name) {
        Ok(Value::Object(map))
    } else {
        let allowed: HashSet<&str> = schema
            .get("properties")
            .and_then(|p| match p {
                JsonNode::Object(entries) => {
                    Some(entries.iter().map(|(k, _)| k.as_str()).collect())
                }
                _ => None,
            })
            .unwrap_or_default();
        let filtered: Map<String, Value> = map
            .into_iter()
            .filter(|(k, _)| {
                let k = k.as_str();
                allowed.contains(k)
                    || (tool_name == "check" && kino_agent::check::RULE_FIELDS.contains(&k))
            })
            .collect();
        Ok(Value::Object(filtered))
    }
}

fn join_path(prefix: &str, segment: &str) -> String {
    if prefix.is_empty() {
        segment.to_string()
    } else {
        format!("{prefix}.{segment}")
    }
}

fn enum_alias(tool_name: &str, field_path: &str, raw: &str) -> Option<&'static str> {
    let word = raw.trim().to_ascii_lowercase();
    match (tool_name, field_path, word.as_str()) {
        ("project", "action", "new") => Some("create"),
        ("history", "action", "undo") => Some("revert"),
        ("library", "topic", "recipes") => Some("blocks"),
        ("notes", "action", "plan") => Some("set_plan"),
        ("render", "format", "png-sequence") => Some("png-zip"),
        _ => None,
    }
}

fn parse_coerced_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn has_canonical_int_digits(digits: &str) -> bool {
    !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && (digits.len() == 1 || !digits.starts_with('0'))
}

fn parse_coerced_integer(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('+') {
        return None;
    }
    let unsigned = trimmed.strip_prefix('-').unwrap_or(trimmed);
    if !unsigned.contains('.') && !unsigned.contains('e') && !unsigned.contains('E') {
        if !has_canonical_int_digits(unsigned) {
            return None;
        }
        let i = trimmed.parse::<i64>().ok()?;
        if !(MIN_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&i) {
            return None;
        }
        return Some(Value::Number(serde_json::Number::from(i)));
    }
    if let Some((int_part, _)) = unsigned.split_once('.')
        && !has_canonical_int_digits(int_part)
    {
        return None;
    }
    let f = trimmed.parse::<f64>().ok()?;
    if !f.is_finite()
        || f.fract() != 0.0
        || f < (MIN_SAFE_INTEGER as f64)
        || f > (MAX_SAFE_INTEGER as f64)
    {
        return None;
    }
    Some(Value::Number(serde_json::Number::from(f as i64)))
}

fn parse_coerced_number(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(i) = trimmed.parse::<i64>() {
        return Some(Value::Number(serde_json::Number::from(i)));
    }
    let f = trimmed.parse::<f64>().ok()?;
    if !f.is_finite() {
        return None;
    }
    serde_json::Number::from_f64(f).map(Value::Number)
}

fn coerce_validate_object_schema(
    tool_name: &str,
    schema: &JsonNode,
    map: &mut Map<String, Value>,
    path: &str,
) -> Result<(), SchemaValidationError> {
    if let Some(JsonNode::Array(required)) = schema.get("required") {
        for req in required {
            if let Some(name) = req.as_str()
                && !map.contains_key(name)
            {
                return Err(SchemaValidationError::MissingRequired {
                    field: join_path(path, name),
                });
            }
        }
    }

    if let Some(JsonNode::Object(props)) = schema.get("properties") {
        for (prop_name, prop_schema) in props {
            if let Some(val) = map.get(prop_name).cloned() {
                let field_path = join_path(path, prop_name);
                let coerced = coerce_validate_node(tool_name, prop_schema, &val, &field_path)?;
                map.insert(prop_name.clone(), coerced);
            }
        }
    }
    Ok(())
}

fn coerce_validate_node(
    tool_name: &str,
    schema: &JsonNode,
    value: &Value,
    path: &str,
) -> Result<Value, SchemaValidationError> {
    // Empty schema `{}` accepts any JSON value (e.g. `library.explore`, `notes.log[]`).
    if matches!(schema, JsonNode::Object(entries) if entries.is_empty()) {
        return Ok(value.clone());
    }

    if let Some(JsonNode::Array(variants)) = schema.get("anyOf") {
        let mut last_err = None;
        for variant in variants {
            match coerce_validate_node(tool_name, variant, value, path) {
                Ok(coerced) => return Ok(coerced),
                Err(e) => last_err = Some(e),
            }
        }
        return Err(
            last_err.unwrap_or_else(|| SchemaValidationError::InvalidField {
                field: path.to_string(),
                message: "Invalid input".to_string(),
            }),
        );
    }

    if let Some(const_node) = schema.get("const") {
        match const_node {
            JsonNode::Str(expected) => {
                if value.as_str() != Some(expected.as_str()) {
                    return Err(SchemaValidationError::BadChoice {
                        field: path.to_string(),
                        value: value.clone(),
                        choices: vec![expected.clone()],
                    });
                }
                return Ok(value.clone());
            }
            JsonNode::Bool(expected) => {
                let coerced = value
                    .as_bool()
                    .or_else(|| value.as_str().and_then(parse_coerced_bool));
                if coerced != Some(*expected) {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: format!("Expected {expected}"),
                    });
                }
                return Ok(Value::Bool(*expected));
            }
            _ => {}
        }
    }

    if let Some(JsonNode::Array(enum_nodes)) = schema.get("enum") {
        let choices: Vec<String> = enum_nodes
            .iter()
            .filter_map(|n| n.as_str().map(ToString::to_string))
            .collect();
        if let Some(raw) = value.as_str() {
            if let Some(exact) = choices.iter().find(|c| c.as_str() == raw) {
                return Ok(Value::String(exact.clone()));
            }
            if let Some(mapped) = enum_alias(tool_name, path, raw)
                && choices.iter().any(|c| c == mapped)
            {
                return Ok(Value::String(mapped.to_string()));
            }
        }
        return Err(SchemaValidationError::BadChoice {
            field: path.to_string(),
            value: value.clone(),
            choices,
        });
    }

    if let Some(expected_type) = schema.get("type").and_then(JsonNode::as_str) {
        match expected_type {
            "string" => {
                let Some(s) = value.as_str() else {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: "Expected string".to_string(),
                    });
                };
                if let Some(JsonNode::Int(max_len)) = schema.get("maxLength")
                    && (s.chars().count() as i64) > *max_len
                {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: format!("Too long: expected at most {max_len} characters"),
                    });
                }
                return Ok(value.clone());
            }
            "boolean" => {
                let b = value
                    .as_bool()
                    .or_else(|| value.as_str().and_then(parse_coerced_bool))
                    .ok_or_else(|| SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: "Expected boolean".to_string(),
                    })?;
                return Ok(Value::Bool(b));
            }
            "integer" => {
                let coerced = match value {
                    Value::String(s) => parse_coerced_integer(s),
                    Value::Number(_) => Some(value.clone()),
                    _ => None,
                }
                .ok_or_else(|| SchemaValidationError::InvalidField {
                    field: path.to_string(),
                    message: "Expected integer".to_string(),
                })?;
                let n = coerced.as_f64().unwrap_or(f64::NAN);
                if !n.is_finite() || n.fract() != 0.0 {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: "Expected integer".to_string(),
                    });
                }
                check_numeric_bounds(schema, n, path)?;
                return Ok(coerced);
            }
            "number" => {
                let coerced = match value {
                    Value::String(s) => parse_coerced_number(s),
                    Value::Number(_) => Some(value.clone()),
                    _ => None,
                }
                .ok_or_else(|| SchemaValidationError::InvalidField {
                    field: path.to_string(),
                    message: "Expected number".to_string(),
                })?;
                let n = coerced.as_f64().unwrap_or(f64::NAN);
                if !n.is_finite() {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: "Expected finite number".to_string(),
                    });
                }
                check_numeric_bounds(schema, n, path)?;
                return Ok(coerced);
            }
            "array" => {
                let mut arr = match value {
                    Value::Array(items) => items.clone(),
                    Value::String(_) | Value::Number(_) | Value::Object(_) => vec![value.clone()],
                    _ => {
                        return Err(SchemaValidationError::InvalidField {
                            field: path.to_string(),
                            message: "Expected array".to_string(),
                        });
                    }
                };
                if let Some(JsonNode::Int(min_items)) = schema.get("minItems")
                    && (arr.len() as i64) < *min_items
                {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: format!("Too small: expected array to have >={min_items} items"),
                    });
                }
                if let Some(JsonNode::Int(max_items)) = schema.get("maxItems")
                    && (arr.len() as i64) > *max_items
                {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: format!("Too big: expected array to have <={max_items} items"),
                    });
                }
                if let Some(item_schema) = schema.get("items") {
                    for (idx, item) in arr.iter_mut().enumerate() {
                        *item = coerce_validate_node(
                            tool_name,
                            item_schema,
                            item,
                            &format!("{path}[{idx}]"),
                        )?;
                    }
                }
                return Ok(Value::Array(arr));
            }
            "object" => {
                let Some(mut obj) = value.as_object().cloned() else {
                    return Err(SchemaValidationError::InvalidField {
                        field: path.to_string(),
                        message: "Expected object".to_string(),
                    });
                };
                coerce_validate_object_schema(tool_name, schema, &mut obj, path)?;
                return Ok(Value::Object(obj));
            }
            _ => {}
        }
    }

    Ok(value.clone())
}

fn check_numeric_bounds(
    schema: &JsonNode,
    n: f64,
    path: &str,
) -> Result<(), SchemaValidationError> {
    if let Some(min) = schema.get("minimum").and_then(node_as_f64)
        && n < min
    {
        return Err(SchemaValidationError::InvalidField {
            field: path.to_string(),
            message: format!("Too small: expected >= {min}"),
        });
    }
    if let Some(ex_min) = schema.get("exclusiveMinimum").and_then(node_as_f64)
        && n <= ex_min
    {
        return Err(SchemaValidationError::InvalidField {
            field: path.to_string(),
            message: format!("Too small: expected > {ex_min}"),
        });
    }
    if let Some(max) = schema.get("maximum").and_then(node_as_f64)
        && n > max
    {
        return Err(SchemaValidationError::InvalidField {
            field: path.to_string(),
            message: format!("Too big: expected <= {max}"),
        });
    }
    if let Some(ex_max) = schema.get("exclusiveMaximum").and_then(node_as_f64)
        && n >= ex_max
    {
        return Err(SchemaValidationError::InvalidField {
            field: path.to_string(),
            message: format!("Too big: expected < {ex_max}"),
        });
    }
    Ok(())
}

fn node_as_f64(node: &JsonNode) -> Option<f64> {
    match node {
        JsonNode::Int(i) => Some(*i as f64),
        JsonNode::Float(f) => Some(*f),
        _ => None,
    }
}

/// Format a schema validation failure in kino's refusal shape: `{error:"bad_input", reason, next?}`.
pub fn schema_refusal(tool_name: &str, input: &Value, err: &SchemaValidationError) -> Value {
    let mut reply = Map::new();
    reply.insert("error".to_string(), json!("bad_input"));

    match err {
        SchemaValidationError::BadChoice {
            field,
            value,
            choices,
        } => {
            let value_str = match value {
                Value::String(s) => s.as_str(),
                _ => "",
            };
            let best = closest_choice(value_str, choices);
            let val_json = serde_json::to_string(value).unwrap_or_else(|_| "null".to_string());
            let suggestion = best
                .as_deref()
                .map(|b| format!(" Did you mean {b}?"))
                .unwrap_or_default();
            reply.insert(
                "reason".to_string(),
                json!(format!(
                    "{field} {val_json} is not one of {}.{suggestion}",
                    choices.join(", ")
                )),
            );
            if let Some(best_choice) = best
                && !field.contains('.')
                && !field.contains('[')
            {
                let mut next_input = input.as_object().cloned().unwrap_or_default();
                next_input.insert(field.clone(), json!(best_choice));
                let encoded = serde_json::to_string(&Value::Object(next_input))
                    .unwrap_or_else(|_| "{}".to_string());
                reply.insert("next".to_string(), json!(format!("{tool_name} {encoded}")));
            }
        }
        _ => {
            let reason = err.reason();
            reply.insert("reason".to_string(), json!(reason));
            if let Some(next_call) = missing_field_call(tool_name, input) {
                reply.insert("next".to_string(), json!(next_call));
            } else if tool_name == "edit"
                && matches!(
                    err,
                    SchemaValidationError::InvalidField { field, .. }
                        | SchemaValidationError::MissingRequired { field }
                        if field == "ops"
                )
            {
                reply.insert(
                    "next".to_string(),
                    json!(
                        "library {\"topic\":\"op\",\"name\":\"<the op's name, such as add_layer>\"}"
                    ),
                );
            }
        }
    }

    let text = serde_json::to_string(&Value::Object(reply)).unwrap_or_else(|_| "{}".to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": true
    })
}

fn closest_choice(value: &str, choices: &[String]) -> Option<String> {
    if choices.is_empty() {
        return None;
    }
    let word = value.trim().to_ascii_lowercase();
    let alias = match word.as_str() {
        "recipes" | "recipe" => Some("blocks"),
        "docs" | "help" => Some("guide"),
        "fields" => Some("op"),
        "delete" | "remove" | "trash" => Some("archive"),
        _ => None,
    };
    if let Some(mapped) = alias
        && choices.iter().any(|c| c == mapped)
    {
        return Some(mapped.to_string());
    }

    let part_matches: Vec<&String> = choices
        .iter()
        .filter(|choice| choice.split('_').any(|part| part == word))
        .collect();
    if part_matches.len() == 1 {
        return Some(part_matches[0].clone());
    }

    let mut unique: Vec<&String> = Vec::new();
    for c in choices {
        if !unique.contains(&c) {
            unique.push(c);
        }
    }
    unique.sort_by(|a, b| {
        let da = damerau_levenshtein(&word, &a.to_ascii_lowercase());
        let db = damerau_levenshtein(&word, &b.to_ascii_lowercase());
        da.cmp(&db).then_with(|| a.cmp(b))
    });
    unique.first().map(|s| (*s).clone())
}

/// Optimal string alignment (Damerau-Levenshtein) distance.
fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();
    let mut table = vec![vec![0usize; n + 1]; m + 1];
    for (i, row) in table.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in table[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=m {
        for j in 1..=n {
            let cost = usize::from(a_chars[i - 1] != b_chars[j - 1]);
            let mut val = (table[i - 1][j] + 1)
                .min(table[i][j - 1] + 1)
                .min(table[i - 1][j - 1] + cost);
            if i > 1
                && j > 1
                && a_chars[i - 1] == b_chars[j - 2]
                && a_chars[i - 2] == b_chars[j - 1]
            {
                val = val.min(table[i - 2][j - 2] + 1);
            }
            table[i][j] = val;
        }
    }
    table[m][n]
}

fn missing_field_call(tool: &str, input: &Value) -> Option<String> {
    let mut asked = Map::new();
    if let Some(obj) = input.as_object() {
        for (k, v) in obj {
            if !matches!(k.as_str(), "why" | "next" | "client") && !v.is_null() {
                asked.insert(k.clone(), v.clone());
            }
        }
    }
    let sub = asked
        .get("action")
        .or_else(|| asked.get("topic"))
        .and_then(Value::as_str);
    let key = match sub {
        Some(s) => format!("{tool}.{s}"),
        None => tool.to_string(),
    };

    let needed: Vec<(&str, Value)> = match key.as_str() {
        "notes.reply" => vec![
            ("id", json!("<the note's id, such as N2>")),
            ("text", json!("<what you changed>")),
        ],
        "notes.resolve" => vec![("id", json!("<the note's id, such as N2>"))],
        "notes.keep" => vec![
            ("id", json!("<the note's id, such as N2>")),
            ("layers", json!(["<the layer it is about>"])),
        ],
        "notes.add" => vec![("text", json!("<the note>"))],
        "notes.checkpoint" => vec![(
            "id",
            json!("<the stop status step: names: board, rough, color, sound or critique>"),
        )],
        "notes.answer" => vec![
            ("id", json!("<the stop's id, such as C1>")),
            ("words", json!("<their words, whole>")),
            ("read_as", json!("<what you take them to mean>")),
        ],
        "notes.set_plan" => vec![("steps", json!(["<step 1>", "<step 2>", "<step 3>"]))],
        "library.op" => vec![("name", json!("<the op's name, such as add_layer>"))],
        "library.search" => vec![("search", json!("<a word, such as move>"))],
        _ if tool == "inspect" => {
            vec![("targets", json!(["<a layer's name or code, such as L1>"]))]
        }
        _ => return None,
    };

    let mut any_missing = false;
    for (field, placeholder) in needed {
        let missing = match asked.get(field) {
            None => true,
            Some(Value::String(s)) => s.is_empty(),
            Some(Value::Array(a)) => a.is_empty(),
            _ => false,
        };
        if missing {
            any_missing = true;
            asked.insert(field.to_string(), placeholder);
        }
    }

    if !any_missing {
        return None;
    }
    let encoded = serde_json::to_string(&Value::Object(asked)).unwrap_or_else(|_| "{}".to_string());
    Some(format!("{tool} {encoded}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{KEEP_UNKNOWN_KEYS_TOOLS, default_agent_tools};

    #[test]
    fn status_schema_declares_fresh_and_coercion_rejects_non_canonical_and_unsafe_ints() {
        let tools = default_agent_tools();
        let status_schema = tools[0].get("inputSchema").unwrap();
        let inspect_schema = tools[4].get("inputSchema").unwrap();

        let v = validate_tool_input("status", status_schema, &json!({"fresh": "true"})).unwrap();
        assert_eq!(v["fresh"], true);

        // Canonical zero works when allowed by schema, and safe bounds pass/fail properly.
        assert_eq!(parse_coerced_integer("0"), Some(json!(0)));
        assert_eq!(
            parse_coerced_integer("9007199254740991"),
            Some(json!(9007199254740991_i64))
        );
        assert_eq!(
            parse_coerced_integer("-9007199254740991"),
            Some(json!(-9007199254740991_i64))
        );
        for bad in [
            "+5",
            "+0",
            "00",
            "05",
            "-00",
            "00.0",
            "+3.0",
            "9007199254740993",
            "-9007199254740993",
            "1e999",
        ] {
            assert_eq!(
                parse_coerced_integer(bad),
                None,
                "expected {bad} to be rejected by parse_coerced_integer"
            );
        }
        // Negative integer string checked against min=1 bound on status.page.
        assert!(validate_tool_input("status", status_schema, &json!({"page": "-2"})).is_err());
        // Empty string coerced to 1-element array keeps its string value cleanly without panicking.
        let v = validate_tool_input("inspect", inspect_schema, &json!({"targets": ""})).unwrap();
        assert_eq!(v["targets"], json!([""]));
    }

    #[test]
    fn validate_tool_input_coerces_scalars_and_aliases_and_keeps_valid_keys() {
        let tools = default_agent_tools();
        let status_schema = tools[0].get("inputSchema").unwrap();
        let edit_schema = tools[1].get("inputSchema").unwrap();
        let check_schema = tools[2].get("inputSchema").unwrap();
        let look_schema = tools[3].get("inputSchema").unwrap();
        let inspect_schema = tools[4].get("inputSchema").unwrap();
        let render_schema = tools[5].get("inputSchema").unwrap();
        let library_schema = tools[6].get("inputSchema").unwrap();
        let notes_schema = tools[8].get("inputSchema").unwrap();
        let project_schema = tools[9].get("inputSchema").unwrap();

        // Stringified integers and floats
        let v = validate_tool_input(
            "status",
            status_schema,
            &json!({"page": "3", "full": "true"}),
        )
        .unwrap();
        assert_eq!(v["page"].as_u64(), Some(3));
        assert_eq!(v["full"], true);

        let v = validate_tool_input("status", status_schema, &json!({"page": "3.0"})).unwrap();
        assert_eq!(v["page"].as_u64(), Some(3));

        let v = validate_tool_input("look", look_schema, &json!({"t": "0.5"})).unwrap();
        assert_eq!(v["t"].as_f64(), Some(0.5));

        for bad in ["NaN", "inf", "infinity", "abc", "   "] {
            assert!(
                validate_tool_input("look", look_schema, &json!({"t": bad})).is_err(),
                "expected {bad} to fail number coercion"
            );
        }
        assert!(validate_tool_input("status", status_schema, &json!({"page": "3.5"})).is_err());
        assert!(validate_tool_input("status", status_schema, &json!({"full": "yes"})).is_err());
        assert!(validate_tool_input("status", status_schema, &json!({"full": "1"})).is_err());

        // Single scalar coerced to 1-element array
        let v = validate_tool_input(
            "inspect",
            inspect_schema,
            &json!({"targets": "L1", "at": "1.25", "unknown": 1}),
        )
        .unwrap();
        assert_eq!(v["targets"], json!(["L1"]));
        assert_eq!(v["at"].as_f64(), Some(1.25));
        assert_eq!(v["unknown"], 1, "inspect names it in its answer");

        let v =
            validate_tool_input("edit", edit_schema, &json!({"ops": {"op": "add_layer"}})).unwrap();
        assert_eq!(v["ops"], json!([{"op": "add_layer"}]));

        let v = validate_tool_input(
            "notes",
            notes_schema,
            &json!({"action": "plan", "steps": "draft", "done": "2"}),
        )
        .unwrap();
        assert_eq!(v["action"], "set_plan");
        assert_eq!(v["steps"], json!(["draft"]));
        assert_eq!(v["done"].as_u64(), Some(2));

        assert!(validate_tool_input("inspect", inspect_schema, &json!({"targets": true})).is_err());
        assert!(validate_tool_input("inspect", inspect_schema, &json!({"targets": null})).is_err());

        // check keeps newly declared listen/scope/limit and coerces them
        let v = validate_tool_input(
            "check",
            check_schema,
            &json!({"listen": "FALSE", "scope": "scene", "limit": "10", "rules": "contrast", "extra": 9}),
        )
        .unwrap();
        assert_eq!(v["listen"], false);
        assert_eq!(v["scope"], "scene");
        assert_eq!(v["limit"].as_u64(), Some(10));
        assert_eq!(v["rules"], json!(["contrast"]));
        assert!(v.get("extra").is_none());
        // The word a finding and a waiver use for a rule reaches check too.
        let v = validate_tool_input("check", check_schema, &json!({"code": "contrast"})).unwrap();
        assert_eq!(v["code"], "contrast");

        let v = validate_tool_input("check", check_schema, &json!({"rules": "true"})).unwrap();
        assert_eq!(v["rules"], true);

        // Safe enum aliases and synced formats
        assert_eq!(
            validate_tool_input("project", project_schema, &json!({"action": "new"})).unwrap()["action"],
            "create"
        );
        assert_eq!(
            validate_tool_input("library", library_schema, &json!({"topic": "recipes"})).unwrap()["topic"],
            "blocks"
        );
        assert_eq!(
            validate_tool_input("render", render_schema, &json!({"format": "png-sequence"}))
                .unwrap()["format"],
            "png-zip"
        );
        assert_eq!(
            validate_tool_input("render", render_schema, &json!({"format": "png-zip"})).unwrap()["format"],
            "png-zip"
        );
        assert_eq!(
            validate_tool_input("render", render_schema, &json!({"format": "still"})).unwrap()["format"],
            "still"
        );

        // Dead notes actions removed
        assert!(validate_tool_input("notes", notes_schema, &json!({"action": "radio"})).is_err());
        assert!(validate_tool_input("notes", notes_schema, &json!({"action": "helper"})).is_err());
    }

    #[test]
    fn schema_refusal_suggests_closest_choice_and_missing_fields() {
        let tools = default_agent_tools();
        let look_schema = tools[3].get("inputSchema").unwrap();
        let bad_look = json!({"mode": "shet", "t": 2});
        let err = validate_tool_input("look", look_schema, &bad_look).unwrap_err();
        let refusal = schema_refusal("look", &bad_look, &err);
        assert_eq!(refusal["isError"], true);
        let parsed: Value =
            serde_json::from_str(refusal["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(parsed["error"], "bad_input");
        assert!(
            parsed["reason"]
                .as_str()
                .unwrap()
                .contains("Did you mean sheet?")
        );
        assert_eq!(parsed["next"], r#"look {"mode":"sheet","t":2}"#);

        // notes action:"chekpoint" -> checkpoint via Damerau-Levenshtein
        let notes_schema = tools[8].get("inputSchema").unwrap();
        let bad_notes = json!({"action": "chekpoint", "id": "rough"});
        let err = validate_tool_input("notes", notes_schema, &bad_notes).unwrap_err();
        let refusal = schema_refusal("notes", &bad_notes, &err);
        let parsed: Value =
            serde_json::from_str(refusal["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            parsed["next"],
            r#"notes {"action":"checkpoint","id":"rough"}"#
        );

        // library topic:"docs" -> guide via closest_choice alias hint
        let library_schema = tools[6].get("inputSchema").unwrap();
        let bad_lib = json!({"topic": "docs"});
        let err = validate_tool_input("library", library_schema, &bad_lib).unwrap_err();
        let refusal = schema_refusal("library", &bad_lib, &err);
        let parsed: Value =
            serde_json::from_str(refusal["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(parsed["next"], r#"library {"topic":"guide"}"#);

        // inspect {} -> fills targets placeholder
        let inspect_schema = tools[4].get("inputSchema").unwrap();
        let err = validate_tool_input("inspect", inspect_schema, &json!({})).unwrap_err();
        let refusal = schema_refusal("inspect", &json!({}), &err);
        let parsed: Value =
            serde_json::from_str(refusal["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            parsed["next"],
            r#"inspect {"targets":["<a layer's name or code, such as L1>"]}"#
        );

        // edit {ops:[]} -> library topic:"op"
        let edit_schema = tools[1].get("inputSchema").unwrap();
        let err = validate_tool_input("edit", edit_schema, &json!({"ops": []})).unwrap_err();
        let refusal = schema_refusal("edit", &json!({"ops": []}), &err);
        let parsed: Value =
            serde_json::from_str(refusal["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(
            parsed["next"]
                .as_str()
                .unwrap()
                .starts_with(r#"library {"topic":"op""#)
        );
    }

    #[test]
    fn keep_unknown_keys_applies_to_the_named_tools() {
        let tools = default_agent_tools();
        for tool in &tools {
            let name = tool.get("name").and_then(JsonNode::as_str).unwrap();
            let schema = tool.get("inputSchema").unwrap();
            let mut input = Map::new();
            input.insert("extra_field".to_string(), json!("kept"));
            if name == "inspect" {
                input.insert("targets".to_string(), json!(["L1"]));
            } else if name == "library" {
                input.insert("topic".to_string(), json!("topics"));
            } else if name == "project" {
                input.insert("action".to_string(), json!("list"));
            }
            let validated = validate_tool_input(name, schema, &Value::Object(input)).unwrap();
            let kept = validated.get("extra_field").is_some();
            assert_eq!(
                kept,
                KEEP_UNKNOWN_KEYS_TOOLS.contains(&name),
                "unexpected keepUnknownKeys behavior for {name}"
            );
        }
    }
}
