//! Bounded CSV parser/writer with formula-injection protection (`engine/csv.js`)
//! and Bulk Create variant scene planning/application (`engine/bulkCreate.js`).

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_schema::{
    create_layer_with_id, create_scene_with_id, BulkVariant, ComponentVisibility, Document, Layer,
    LayerType, Scene, MAX_LAYERS_TOTAL, MAX_SCENES, MAX_STRING_LENGTH,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::animations::{animation_tree_ids, map_animation_tree_ids};
use crate::components::{component_overrides_with_patch, component_overrides_without_keys};
use crate::merge::same_json_value;
use crate::OpsError;

/// Maximum UTF-8 byte length of a CSV input (2 MiB).
pub const MAX_CSV_BYTES: usize = 2 * 1024 * 1024;
const MAX_COLUMNS: usize = 256;
const MAX_DATA_ROWS: usize = MAX_SCENES + 1;

fn is_formula_prefix(ch: char) -> bool {
    matches!(ch, '=' | '+' | '-' | '@' | '\t' | '\r')
}

/// Parsed CSV document (first record is the header).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedCsv {
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

fn csv_err(message: impl std::fmt::Display, line: usize) -> OpsError {
    OpsError::Operation(format!("{message} (line {line})"))
}

fn detect_delimiter(text: &str) -> char {
    let mut commas = 0usize;
    let mut semicolons = 0usize;
    let mut in_quotes = false;
    let mut field_is_empty = true;
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;

    while index < chars.len() {
        let ch = chars[index];
        if in_quotes {
            if ch == '"' {
                if chars.get(index + 1) == Some(&'"') {
                    index += 1;
                } else {
                    in_quotes = false;
                }
            }
            index += 1;
            continue;
        }
        if ch == '\r' || ch == '\n' {
            break;
        }
        if ch == '"' && field_is_empty {
            in_quotes = true;
        } else if ch == ',' {
            commas += 1;
            field_is_empty = true;
        } else if ch == ';' {
            semicolons += 1;
            field_is_empty = true;
        } else {
            field_is_empty = false;
        }
        index += 1;
    }

    if semicolons > 0 && commas == 0 {
        ';'
    } else {
        ','
    }
}

fn validate_delimiter(delimiter: char) -> Result<char, OpsError> {
    if matches!(delimiter, '"' | '\r' | '\n') {
        return Err(csv_err(
            "Delimiter must be one character other than a quote or line break",
            1,
        ));
    }
    Ok(delimiter)
}

fn unprotect_formula_cell(value: &str) -> String {
    let mut apostrophes = 0usize;
    let mut chars = value.chars();
    let mut after: Option<char> = None;
    for ch in chars.by_ref() {
        if ch == '\'' {
            apostrophes += 1;
        } else {
            after = Some(ch);
            break;
        }
    }
    if apostrophes > 0 && after.is_some_and(is_formula_prefix) {
        value[1..].to_string()
    } else {
        value.to_string()
    }
}

fn finish_cell(value: &str, line: usize) -> Result<String, OpsError> {
    let cell = unprotect_formula_cell(value);
    if cell.chars().count() > MAX_STRING_LENGTH {
        return Err(csv_err(
            format!("Cell exceeds the {MAX_STRING_LENGTH} character limit"),
            line,
        ));
    }
    Ok(cell)
}

/// Parse a bounded CSV document whose first record is the header (`engine/csv.js`).
///
/// Preserves quoted newlines verbatim, handles CRLF/LF/CR record endings, auto-detects `,` vs `;`,
/// strips UTF-8 BOM, and reverses spreadsheet formula-injection apostrophe protection.
pub fn parse_csv(input: &str, delimiter: Option<char>) -> Result<ParsedCsv, OpsError> {
    if input.len() > MAX_CSV_BYTES {
        return Err(csv_err("CSV exceeds the 2 MiB input limit", 1));
    }

    let text = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    if text.is_empty() {
        return Ok(ParsedCsv {
            header: Vec::new(),
            rows: Vec::new(),
        });
    }

    let separator = match delimiter {
        Some(d) => validate_delimiter(d)?,
        None => detect_delimiter(text),
    };

    let chars: Vec<char> = text.chars().collect();
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut fields: Vec<String> = Vec::new();
    let mut value = String::new();
    let mut line = 1usize;
    let mut quoted_at_line = 1usize;
    let mut in_quotes = false;
    let mut after_quote = false;
    let mut record_has_content = false;

    let finish_record = |final_blank_line: bool,
                         line: usize,
                         fields: &mut Vec<String>,
                         value: &mut String,
                         after_quote: &mut bool,
                         record_has_content: &mut bool,
                         records: &mut Vec<Vec<String>>|
     -> Result<(), OpsError> {
        fields.push(finish_cell(value, line)?);
        if final_blank_line
            && !*record_has_content
            && !records.is_empty()
            && fields.len() == 1
            && fields[0].is_empty()
        {
            fields.clear();
            value.clear();
            *after_quote = false;
            *record_has_content = false;
            return Ok(());
        }
        if fields.len() > MAX_COLUMNS {
            return Err(csv_err(
                format!("CSV rows may contain at most {MAX_COLUMNS} columns"),
                line,
            ));
        }
        records.push(std::mem::take(fields));
        if records.len() > 1 && records.len() - 1 > MAX_DATA_ROWS {
            return Err(csv_err(
                format!("CSV may contain at most {MAX_DATA_ROWS} data rows"),
                line,
            ));
        }
        value.clear();
        *after_quote = false;
        *record_has_content = false;
        Ok(())
    };

    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];

        if in_quotes {
            if ch == '"' {
                if chars.get(index + 1) == Some(&'"') {
                    value.push('"');
                    index += 1;
                } else {
                    in_quotes = false;
                    after_quote = true;
                }
            } else if ch == '\r' || ch == '\n' {
                if ch == '\r' && chars.get(index + 1) == Some(&'\n') {
                    value.push_str("\r\n");
                    index += 1;
                } else {
                    value.push(ch);
                }
                line += 1;
            } else {
                value.push(ch);
            }
            index += 1;
            continue;
        }

        if after_quote {
            if ch == separator {
                fields.push(finish_cell(&value, line)?);
                if fields.len() >= MAX_COLUMNS {
                    return Err(csv_err(
                        format!("CSV rows may contain at most {MAX_COLUMNS} columns"),
                        line,
                    ));
                }
                value.clear();
                after_quote = false;
                record_has_content = true;
            } else if ch == '\r' || ch == '\n' {
                let final_line_ending = index == chars.len() - 1
                    || (ch == '\r'
                        && chars.get(index + 1) == Some(&'\n')
                        && index + 1 == chars.len() - 1);
                finish_record(
                    final_line_ending,
                    line,
                    &mut fields,
                    &mut value,
                    &mut after_quote,
                    &mut record_has_content,
                    &mut records,
                )?;
                if ch == '\r' && chars.get(index + 1) == Some(&'\n') {
                    index += 1;
                }
                line += 1;
            } else {
                return Err(csv_err("Unexpected character after a closing quote", line));
            }
            index += 1;
            continue;
        }

        if ch == separator {
            fields.push(finish_cell(&value, line)?);
            if fields.len() >= MAX_COLUMNS {
                return Err(csv_err(
                    format!("CSV rows may contain at most {MAX_COLUMNS} columns"),
                    line,
                ));
            }
            value.clear();
            record_has_content = true;
        } else if ch == '\r' || ch == '\n' {
            let final_line_ending = index == chars.len() - 1
                || (ch == '\r'
                    && chars.get(index + 1) == Some(&'\n')
                    && index + 1 == chars.len() - 1);
            finish_record(
                final_line_ending,
                line,
                &mut fields,
                &mut value,
                &mut after_quote,
                &mut record_has_content,
                &mut records,
            )?;
            if ch == '\r' && chars.get(index + 1) == Some(&'\n') {
                index += 1;
            }
            line += 1;
        } else if ch == '"' && value.is_empty() {
            in_quotes = true;
            quoted_at_line = line;
            record_has_content = true;
        } else {
            value.push(ch);
            record_has_content = true;
        }
        index += 1;
    }

    if in_quotes {
        return Err(csv_err("Unterminated quoted cell", quoted_at_line));
    }
    if record_has_content || !fields.is_empty() || !value.is_empty() || after_quote {
        finish_record(
            false,
            line,
            &mut fields,
            &mut value,
            &mut after_quote,
            &mut record_has_content,
            &mut records,
        )?;
    }

    if records.is_empty() {
        return Ok(ParsedCsv {
            header: Vec::new(),
            rows: Vec::new(),
        });
    }
    let header = records.remove(0);
    Ok(ParsedCsv {
        header,
        rows: records,
    })
}

fn protect_formula_cell(value: &str) -> String {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    if is_formula_prefix(first) {
        return format!("'{value}");
    }
    if first == '\'' {
        for ch in chars {
            if ch == '\'' {
                continue;
            }
            if is_formula_prefix(ch) {
                return format!("'{value}");
            }
            break;
        }
    }
    value.to_string()
}

fn quote_cell(value: &str, force: bool) -> String {
    let protected = protect_formula_cell(value);
    if force
        || protected
            .chars()
            .any(|c| matches!(c, ',' | '"' | '\r' | '\n'))
    {
        format!("\"{}\"", protected.replace('"', "\"\""))
    } else {
        protected
    }
}

/// Write rows as comma-separated CSV with CRLF record endings, formula protection, and optional BOM.
pub fn write_csv(rows: &[Vec<String>], bom: bool) -> String {
    let body = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|cell| quote_cell(cell, row.len() == 1 && cell.is_empty()))
                .collect::<Vec<_>>()
                .join(",")
        })
        .collect::<Vec<_>>()
        .join("\r\n");
    if bom {
        format!("\u{FEFF}{body}")
    } else {
        body
    }
}

// ---------------------------------------------------------------------------
// Bulk Create (`engine/bulkCreate.js`)
// ---------------------------------------------------------------------------

/// Kind of layer fillable from a Bulk Create CSV column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BulkColumnKind {
    Text,
    Image,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkColumn {
    pub name: String,
    pub layer_id: String,
    pub kind: BulkColumnKind,
    #[serde(default)]
    pub index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkSkipped {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkChange {
    pub layer_id: String,
    pub kind: BulkColumnKind,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_src: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkRowEntry {
    pub index: usize,
    pub row: usize,
    pub key: String,
    pub changes: Vec<BulkChange>,
    pub scene_id: String,
    pub instance_id: String,
    #[serde(default)]
    pub background_animation_id_map: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkDeleteEntry {
    pub key: String,
    pub scene_id: String,
    pub instance_id: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkRowResult {
    pub index: usize,
    pub row: usize,
    pub key: String,
    pub status: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<String>,
}

/// Optional metadata record describing an uploaded/saved media entry for Bulk Create resolution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkMediaRecord {
    pub src: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub mime: Option<String>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub media_source_duration: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkCreatePlan {
    pub base_scene_id: String,
    pub columns: Vec<BulkColumn>,
    pub creates: Vec<BulkRowEntry>,
    pub updates: Vec<BulkRowEntry>,
    pub unchanged: Vec<BulkRowEntry>,
    pub deletes: Vec<BulkDeleteEntry>,
    pub skipped: Vec<BulkSkipped>,
    pub errors: Vec<BulkRowResult>,
    pub row_results: Vec<BulkRowResult>,
}

fn is_valid_image_source(src: &str) -> bool {
    let Some(rest) = src.strip_prefix("/api/media/") else {
        return false;
    };
    if rest.is_empty()
        || !rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return false;
    }
    let lower = rest.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".webp", ".gif", ".svg"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

fn is_image_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".webp", ".gif", ".svg"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

fn base_of<'a>(document: &'a Document, base_scene_id: &str) -> Result<&'a Scene, OpsError> {
    document
        .scenes
        .iter()
        .find(|s| s.id == base_scene_id)
        .ok_or_else(|| OpsError::Operation("The base scene is no longer in this file.".to_string()))
}

fn variant_instance<'a>(scene: &'a Scene, base: &Scene) -> Option<&'a Layer> {
    let inst_id = scene.bulk_variant.as_ref()?.instance_id.as_str();
    scene.layers.iter().find(|layer| {
        layer.id == inst_id
            && layer.layer_type == LayerType::Component
            && layer.component_scene_id.as_deref() == Some(base.id.as_str())
    })
}

/// Result of inspecting a base scene for fillable CSV columns and skipped layer names.
pub type BulkColumnsResult = (Vec<BulkColumn>, Vec<(String, String)>);

/// Inspects a base scene and returns the uniquely named text/image columns fillable from CSV.
pub fn bulk_create_columns(
    document: &Document,
    base_scene_id: &str,
) -> Result<BulkColumnsResult, OpsError> {
    let base = base_of(document, base_scene_id)?;
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for layer in &base.layers {
        *counts.entry(layer.name.as_str()).or_insert(0) += 1;
    }
    let mut columns = Vec::new();
    let mut skipped = Vec::new();
    let mut reported: HashSet<&str> = HashSet::new();

    for layer in &base.layers {
        let lower = layer.name.to_ascii_lowercase();
        let reason = if layer.layer_type != LayerType::Text && layer.layer_type != LayerType::Image
        {
            Some("Only text and image layers can be filled from CSV".to_string())
        } else if lower == "id" || lower == "info_log" {
            Some(format!("{} is a reserved CSV column name", layer.name))
        } else if layer.name.trim().is_empty() {
            Some("Give this layer a unique name".to_string())
        } else if counts.get(layer.name.as_str()).copied().unwrap_or(0) > 1 {
            Some(format!(
                "Rename one of the {} layers named {}",
                counts[layer.name.as_str()],
                layer.name
            ))
        } else {
            None
        };

        if let Some(msg) = reason {
            if reported.insert(layer.name.as_str()) {
                skipped.push((layer.name.clone(), msg));
            }
        } else {
            columns.push(BulkColumn {
                name: layer.name.clone(),
                layer_id: layer.id.clone(),
                kind: if layer.layer_type == LayerType::Text {
                    BulkColumnKind::Text
                } else {
                    BulkColumnKind::Image
                },
                index: 0,
            });
        }
    }
    Ok((columns, skipped))
}

/// Export the CSV template rows for a base scene and its existing Bulk variants.
pub fn bulk_create_template(
    document: &Document,
    base_scene_id: &str,
) -> Result<Vec<Vec<String>>, OpsError> {
    let base = base_of(document, base_scene_id)?;
    let (columns, _) = bulk_create_columns(document, base_scene_id)?;
    if columns.len() > 254 {
        return Err(OpsError::Operation(
            "The CSV template supports at most 254 uniquely named text and image layers (256 columns including id and info_log)."
                .to_string(),
        ));
    }
    let base_values: Vec<String> = columns
        .iter()
        .map(|col| {
            let layer = base.layers.iter().find(|l| l.id == col.layer_id).unwrap();
            if col.kind == BulkColumnKind::Text {
                layer.text.clone()
            } else {
                layer.src.clone()
            }
        })
        .collect();

    let mut rows = Vec::new();
    let mut header = vec!["id".to_string()];
    header.extend(columns.iter().map(|c| c.name.clone()));
    header.push("info_log".to_string());
    rows.push(header);

    let mut base_row = vec![String::new()];
    base_row.extend(base_values.clone());
    base_row.push("Base scene (not created)".to_string());
    rows.push(base_row);

    for scene in document
        .scenes
        .iter()
        .filter(|s| s.bulk_variant.as_ref().map(|v| v.base_scene_id.as_str()) == Some(base.id.as_str()))
    {
        let bv = scene.bulk_variant.as_ref().unwrap();
        let instance = variant_instance(scene, base);
        let mut row = vec![bv.key.clone()];
        for (idx, col) in columns.iter().enumerate() {
            let prop = if col.kind == BulkColumnKind::Text {
                "text"
            } else {
                "src"
            };
            let val = instance
                .and_then(|inst| inst.component_overrides.as_ref())
                .and_then(|ov| ov.get(&col.layer_id))
                .and_then(|entry| entry.get(prop))
                .and_then(Value::as_str)
                .unwrap_or(&base_values[idx]);
            row.push(if val == base_values[idx] {
                String::new()
            } else {
                val.to_string()
            });
        }
        row.push(if instance.is_some() {
            String::new()
        } else {
            format!("Error: Variant {} no longer uses {}; skipped", bv.key, base.name)
        });
        rows.push(row);
    }

    Ok(rows)
}

fn check_rows(header: &[String], rows: &[Vec<String>]) -> Result<(), OpsError> {
    if header.is_empty() || header.len() > MAX_COLUMNS {
        return Err(OpsError::Operation(
            "CSV needs a header with 1 to 256 text columns.".to_string(),
        ));
    }
    if rows.len() > MAX_DATA_ROWS {
        return Err(OpsError::Operation(format!(
            "CSV supports at most {MAX_DATA_ROWS} data rows."
        )));
    }
    let mut bytes = 0usize;
    for row in std::iter::once(header).chain(rows.iter().map(Vec::as_slice)) {
        if row.len() > MAX_COLUMNS {
            return Err(OpsError::Operation(
                "CSV rows must contain at most 256 text cells.".to_string(),
            ));
        }
        for cell in row {
            if cell.chars().count() > MAX_STRING_LENGTH {
                return Err(OpsError::Operation(format!(
                    "A CSV cell exceeds {MAX_STRING_LENGTH} characters."
                )));
            }
            bytes += cell.len() + 1;
        }
    }
    if bytes > MAX_CSV_BYTES {
        return Err(OpsError::Operation("CSV must be at most 2 MB.".to_string()));
    }
    Ok(())
}

fn matching_columns(
    header: &[String],
    available: &[BulkColumn],
    skipped: &mut Vec<BulkSkipped>,
) -> Result<(usize, Vec<BulkColumn>), OpsError> {
    let exact_id = header.iter().position(|n| n == "id");
    let id_candidates: Vec<usize> = header
        .iter()
        .enumerate()
        .filter(|(_, n)| n.eq_ignore_ascii_case("id"))
        .map(|(i, _)| i)
        .collect();
    let id_index = if let Some(idx) = exact_id {
        idx
    } else if id_candidates.len() == 1 {
        id_candidates[0]
    } else {
        return Err(OpsError::Operation(
            "CSV needs one unambiguous id column.".to_string(),
        ));
    };
    if id_candidates.len() != 1 {
        return Err(OpsError::Operation(
            "CSV needs one unambiguous id column.".to_string(),
        ));
    }

    let mut indexes: Vec<usize> = (0..header.len()).collect();
    indexes.sort_by_key(|&idx| {
        let exact = available.iter().any(|c| c.name == header[idx]);
        (!exact, idx)
    });

    let mut matched = Vec::new();
    let mut owned: HashSet<String> = HashSet::new();
    for index in indexes {
        let name = &header[index];
        if index == id_index || name.eq_ignore_ascii_case("info_log") {
            continue;
        }
        let exact: Vec<&BulkColumn> = available.iter().filter(|c| c.name == *name).collect();
        let matches: Vec<&BulkColumn> = if !exact.is_empty() {
            exact
        } else {
            available
                .iter()
                .filter(|c| c.name.eq_ignore_ascii_case(name))
                .collect()
        };
        if matches.len() != 1 || owned.contains(&matches[0].layer_id) {
            let message = if matches.len() > 1 || matches.first().is_some_and(|m| owned.contains(&m.layer_id)) {
                format!("Column {name} is ambiguous; use each exact layer name once.")
            } else {
                format!("Column {name} does not match a unique text or image layer; ignored.")
            };
            skipped.push(BulkSkipped {
                column: Some(name.clone()),
                row: None,
                key: None,
                message,
            });
            continue;
        }
        owned.insert(matches[0].layer_id.clone());
        let mut col = matches[0].clone();
        col.index = index;
        matched.push(col);
    }
    matched.sort_by_key(|c| c.index);
    Ok((id_index, matched))
}

struct IdAllocator {
    used: HashSet<String>,
    next: usize,
}

impl IdAllocator {
    fn new(document: &Document) -> Self {
        let mut used = HashSet::new();
        for scene in &document.scenes {
            used.insert(scene.id.clone());
            for id in animation_tree_ids(&scene.background_animations) {
                used.insert(id);
            }
            for layer in &scene.layers {
                used.insert(layer.id.clone());
                for id in animation_tree_ids(&layer.animations) {
                    used.insert(id);
                }
            }
        }
        Self { used, next: 1 }
    }

    fn alloc(&mut self, kind: &str) -> String {
        loop {
            let id = format!("bulk-{kind}-{}", self.next);
            self.next += 1;
            if self.used.insert(id.clone()) {
                return id;
            }
        }
    }
}

fn deletion_problem(document: &Document, scene: &Scene) -> String {
    let refs = document
        .scenes
        .iter()
        .flat_map(|s| s.layers.iter())
        .filter(|l| {
            l.layer_type == LayerType::Component
                && l.component_scene_id.as_deref() == Some(scene.id.as_str())
        })
        .count();
    if refs > 0 {
        let key = scene
            .bulk_variant
            .as_ref()
            .map(|v| v.key.as_str())
            .unwrap_or("");
        format!(
            "Variant {key} is used by {refs} linked instance{}; detach them before deleting it.",
            if refs == 1 { "" } else { "s" }
        )
    } else {
        String::new()
    }
}

fn match_image_cell(
    value: &str,
    media_by_src: &HashMap<String, BulkMediaRecord>,
    original_src: Option<&str>,
) -> Result<Option<String>, String> {
    if is_valid_image_source(value) {
        return Ok(None);
    }
    if value.starts_with("/api/media/") {
        return Err(format!("{value}: not an image"));
    }
    let saved: Vec<&BulkMediaRecord> = media_by_src
        .iter()
        .filter_map(|(k, rec)| {
            if k != &rec.src || !is_valid_image_source(&rec.src) {
                return None;
            }
            let name = rec.name.as_deref()?;
            if name.is_empty() {
                return None;
            }
            let mime = rec.mime.as_deref().unwrap_or("").to_ascii_lowercase();
            let ok = if !mime.is_empty() {
                mime.starts_with("image/")
            } else {
                is_image_filename(name)
            };
            ok.then_some(rec)
        })
        .collect();
    let exact: Vec<&BulkMediaRecord> = saved
        .iter()
        .copied()
        .filter(|r| r.name.as_deref() == Some(value))
        .collect();
    let mut matches = if !exact.is_empty() {
        exact
    } else {
        saved
            .iter()
            .copied()
            .filter(|r| {
                r.name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(value))
            })
            .collect()
    };
    if matches.is_empty() {
        return Err(format!("{value}: missing"));
    }
    if matches.len() > 1
        && let Some(orig) = original_src {
            let orig_matches: Vec<&BulkMediaRecord> = matches
                .iter()
                .copied()
                .filter(|r| r.src == orig)
                .collect();
            if orig_matches.len() == 1 {
                matches = orig_matches;
            }
        }
    if matches.len() > 1 {
        let names: Vec<&str> = matches.iter().filter_map(|r| r.name.as_deref()).collect();
        return Err(format!("{value}: ambiguous: {}", names.join(" and ")));
    }
    Ok(Some(matches[0].src.clone()))
}

fn build_row_overrides(
    base: &Scene,
    instance: &Layer,
    columns: &[BulkColumn],
    changes: &[BulkChange],
    media_by_src: &HashMap<String, BulkMediaRecord>,
) -> Result<BTreeMap<String, BTreeMap<String, Value>>, OpsError> {
    let mut overrides = instance.component_overrides.clone().unwrap_or_default();
    for col in columns {
        let keys: &[&str] = if col.kind == BulkColumnKind::Text {
            &["text"]
        } else {
            &["src", "mediaSourceDuration"]
        };
        overrides = component_overrides_without_keys(&overrides, &col.layer_id, keys);
    }

    let mut patch: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
    for change in changes {
        let original = base
            .layers
            .iter()
            .find(|l| l.id == change.layer_id)
            .ok_or_else(|| {
                OpsError::Operation(format!(
                    "Layer {} is no longer in the base scene. Review the CSV again.",
                    change.layer_id
                ))
            })?;
        if change.kind == BulkColumnKind::Text {
            if change.value != original.text {
                let mut entry = BTreeMap::new();
                entry.insert("text".to_string(), Value::String(change.value.clone()));
                patch.insert(change.layer_id.clone(), entry);
            }
        } else {
            let key = change.saved_src.as_deref().unwrap_or(&change.value);
            let src = media_by_src
                .get(key)
                .map(|r| r.src.as_str())
                .unwrap_or(key);
            if !is_valid_image_source(src) {
                return Err(OpsError::Operation(format!(
                    "Image {key} has not finished uploading."
                )));
            }
            if src != original.src {
                let dur = media_by_src
                    .get(key)
                    .and_then(|r| r.duration.or(r.media_source_duration))
                    .filter(|d| d.is_finite() && *d > 0.0)
                    .unwrap_or(0.0);
                let mut entry = BTreeMap::new();
                entry.insert("src".to_string(), Value::String(src.to_string()));
                entry.insert("mediaSourceDuration".to_string(), Value::from(dur));
                patch.insert(change.layer_id.clone(), entry);
            }
        }
    }

    let mut base_as_component = base.clone();
    base_as_component.is_component = true;
    let mut scenes_by_id = HashMap::new();
    scenes_by_id.insert(base.id.as_str(), &base_as_component);
    let mut inst_with_overrides = instance.clone();
    inst_with_overrides.component_overrides = if overrides.is_empty() {
        None
    } else {
        Some(overrides)
    };
    component_overrides_with_patch(&inst_with_overrides, &scenes_by_id, &patch, false)
}

/// Plan a Bulk Create pass from CSV header and rows (`engine/bulkCreate.js planBulkCreate`).
pub fn plan_bulk_create(
    document: &Document,
    base_scene_id: &str,
    header: &[String],
    rows: &[Vec<String>],
    media_by_src: &HashMap<String, BulkMediaRecord>,
) -> Result<BulkCreatePlan, OpsError> {
    check_rows(header, rows)?;
    let base = base_of(document, base_scene_id)?;
    let (avail_cols, avail_skipped) = bulk_create_columns(document, base_scene_id)?;
    let mut skipped = Vec::new();
    let (id_index, matched) = matching_columns(header, &avail_cols, &mut skipped)?;
    for (name, reason) in avail_skipped {
        skipped.push(BulkSkipped {
            column: Some(name),
            row: None,
            key: None,
            message: reason,
        });
    }

    let variants: Vec<&Scene> = document
        .scenes
        .iter()
        .filter(|s| {
            s.bulk_variant
                .as_ref()
                .map(|v| v.base_scene_id.as_str())
                == Some(base_scene_id)
        })
        .collect();
    let by_key: HashMap<&str, &Scene> = variants
        .iter()
        .map(|s| (s.bulk_variant.as_ref().unwrap().key.as_str(), *s))
        .collect();

    let mut key_rows: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, cells) in rows.iter().enumerate() {
        let key = cells.get(id_index).map(|s| s.trim()).unwrap_or("");
        if !key.is_empty() {
            key_rows.entry(key.to_string()).or_default().push(index + 2);
        }
    }

    let mut alloc = IdAllocator::new(document);
    let mut creates = Vec::new();
    let mut updates = Vec::new();
    let mut unchanged = Vec::new();
    let mut errors = Vec::new();
    let mut row_results = Vec::new();

    for (index, cells) in rows.iter().enumerate() {
        let row_num = index + 2;
        let key = cells.get(id_index).map(|s| s.trim()).unwrap_or("").to_string();
        if key.is_empty() {
            let res = BulkRowResult {
                index,
                row: row_num,
                key: String::new(),
                status: "skipped".to_string(),
                message: "no id".to_string(),
                scene_id: None,
            };
            skipped.push(BulkSkipped {
                column: None,
                row: Some(row_num),
                key: Some(String::new()),
                message: "no id".to_string(),
            });
            row_results.push(res);
            continue;
        }

        let mut problems = Vec::new();
        if key.chars().count() > 128 {
            problems.push("id must be 1 to 128 characters".to_string());
        }
        if let Some(dups) = key_rows.get(&key)
            && dups.len() > 1 {
                let others: Vec<String> = dups
                    .iter()
                    .copied()
                    .filter(|&r| r != row_num)
                    .map(|r| r.to_string())
                    .collect();
                problems.push(format!("Repeated id {key}; also on row {}", others.join(", ")));
            }
        if cells.len() > header.len() && cells[header.len()..].iter().any(|c| !c.is_empty()) {
            problems.push("Row has more cells than the header".to_string());
        }
        let existing = by_key.get(key.as_str()).copied();
        let instance = existing.and_then(|s| variant_instance(s, base));
        if existing.is_some() && instance.is_none() {
            problems.push(format!("Variant {key} no longer uses {}; skipped", base.name));
        }

        let mut changes = Vec::new();
        for col in &matched {
            let value = cells.get(col.index).map(String::as_str).unwrap_or("");
            if value.is_empty() {
                continue;
            }
            if col.kind == BulkColumnKind::Text {
                changes.push(BulkChange {
                    layer_id: col.layer_id.clone(),
                    kind: BulkColumnKind::Text,
                    value: value.to_string(),
                    saved_src: None,
                });
            } else {
                let orig_src = base
                    .layers
                    .iter()
                    .find(|l| l.id == col.layer_id)
                    .map(|l| l.src.as_str());
                match match_image_cell(value, media_by_src, orig_src) {
                    Ok(saved_src) => changes.push(BulkChange {
                        layer_id: col.layer_id.clone(),
                        kind: BulkColumnKind::Image,
                        value: value.to_string(),
                        saved_src,
                    }),
                    Err(err) => problems.push(format!("{}: {err}", col.name)),
                }
            }
        }

        if !problems.is_empty() {
            let err = BulkRowResult {
                index,
                row: row_num,
                key,
                status: "error".to_string(),
                message: problems.join("; "),
                scene_id: None,
            };
            errors.push(err.clone());
            row_results.push(err);
            continue;
        }

        let scene_id = existing
            .map(|s| s.id.clone())
            .unwrap_or_else(|| alloc.alloc("scene"));
        let instance_id = instance
            .map(|i| i.id.clone())
            .unwrap_or_else(|| alloc.alloc("instance"));
        let mut bg_map = BTreeMap::new();
        if existing.is_none() {
            for id in animation_tree_ids(&base.background_animations) {
                bg_map.insert(id, alloc.alloc("animation"));
            }
        }

        let entry = BulkRowEntry {
            index,
            row: row_num,
            key: key.clone(),
            changes,
            scene_id: scene_id.clone(),
            instance_id,
            background_animation_id_map: bg_map,
        };

        let status = if existing.is_none() {
            creates.push(entry);
            "created".to_string()
        } else {
            let inst = instance.unwrap();
            let next_ov =
                build_row_overrides(base, inst, &matched, &entry.changes, media_by_src)?;
            let prev_ov = inst.component_overrides.clone().unwrap_or_default();
            let prev_json = serde_json::to_value(&prev_ov).unwrap_or(Value::Null);
            let next_json = serde_json::to_value(&next_ov).unwrap_or(Value::Null);
            if same_json_value(&prev_json, &next_json) {
                unchanged.push(entry);
                "unchanged".to_string()
            } else {
                updates.push(entry);
                "updated".to_string()
            }
        };

        row_results.push(BulkRowResult {
            index,
            row: row_num,
            key,
            status,
            message: String::new(),
            scene_id: Some(scene_id),
        });
    }

    let mut deletes = Vec::new();
    for variant in variants {
        let key = &variant.bulk_variant.as_ref().unwrap().key;
        if key_rows.contains_key(key) {
            continue;
        }
        let error = deletion_problem(document, variant);
        if !error.is_empty() {
            errors.push(BulkRowResult {
                index: 0,
                row: 0,
                key: key.clone(),
                status: "error".to_string(),
                message: error.clone(),
                scene_id: Some(variant.id.clone()),
            });
        }
        deletes.push(BulkDeleteEntry {
            key: key.clone(),
            scene_id: variant.id.clone(),
            instance_id: variant.bulk_variant.as_ref().unwrap().instance_id.clone(),
            error,
        });
    }

    Ok(BulkCreatePlan {
        base_scene_id: base_scene_id.to_string(),
        columns: matched,
        creates,
        updates,
        unchanged,
        deletes,
        skipped,
        errors,
        row_results,
    })
}

/// Apply a planned Bulk Create pass to produce a new `Document` (`engine/bulkCreate.js applyBulkCreate`).
pub fn apply_bulk_create(
    document: &Document,
    plan: &BulkCreatePlan,
    media_by_src: &HashMap<String, BulkMediaRecord>,
    delete_missing: bool,
) -> Result<Document, OpsError> {
    let removed_ids: HashSet<&str> = if delete_missing {
        plan.deletes
            .iter()
            .filter(|d| d.error.is_empty())
            .map(|d| d.scene_id.as_str())
            .collect()
    } else {
        HashSet::new()
    };

    let scene_count = document.scenes.len() + plan.creates.len() - removed_ids.len();
    if scene_count > MAX_SCENES {
        return Err(OpsError::Operation(format!(
            "This would make {scene_count} scenes; the limit is {MAX_SCENES}."
        )));
    }
    let layer_count: usize = document
        .scenes
        .iter()
        .map(|s| {
            if removed_ids.contains(s.id.as_str()) {
                0
            } else {
                s.layers.len()
            }
        })
        .sum::<usize>()
        + plan.creates.len();
    if layer_count > MAX_LAYERS_TOTAL {
        return Err(OpsError::Operation(format!(
            "This would make {layer_count} layers; the limit is {MAX_LAYERS_TOTAL}."
        )));
    }

    let mut next = document.clone();
    let base_index = next
        .scenes
        .iter()
        .position(|s| s.id == plan.base_scene_id)
        .ok_or_else(|| {
            OpsError::Operation("The base scene is no longer in this file.".to_string())
        })?;
    if !plan.creates.is_empty() || !plan.updates.is_empty() {
        next.scenes[base_index].is_component = true;
    }
    let base_snapshot = next.scenes[base_index].clone();

    for entry in &plan.updates {
        let scene = next
            .scenes
            .iter_mut()
            .find(|s| s.id == entry.scene_id)
            .ok_or_else(|| {
                OpsError::Operation(format!(
                    "Variant {} no longer uses {}; skipped",
                    entry.key, base_snapshot.name
                ))
            })?;
        let inst_idx = scene
            .layers
            .iter()
            .position(|l| {
                l.id == entry.instance_id
                    && l.layer_type == LayerType::Component
                    && l.component_scene_id.as_deref() == Some(base_snapshot.id.as_str())
            })
            .ok_or_else(|| {
                OpsError::Operation(format!(
                    "Variant {} no longer uses {}; skipped",
                    entry.key, base_snapshot.name
                ))
            })?;
        let overrides = build_row_overrides(
            &base_snapshot,
            &scene.layers[inst_idx],
            &plan.columns,
            &entry.changes,
            media_by_src,
        )?;
        scene.layers[inst_idx].component_overrides = if overrides.is_empty() {
            None
        } else {
            Some(overrides)
        };
    }

    let after = next
        .scenes
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            s.bulk_variant
                .as_ref()
                .map(|v| v.base_scene_id.as_str())
                == Some(base_snapshot.id.as_str())
        })
        .map(|(i, _)| i)
        .max()
        .map(|m| m.max(base_index))
        .unwrap_or(base_index);

    let mut created = Vec::with_capacity(plan.creates.len());
    for entry in &plan.creates {
        let mut instance = create_layer_with_id(LayerType::Component, &entry.instance_id);
        instance.name = base_snapshot.name.clone();
        instance.component_scene_id = Some(base_snapshot.id.clone());
        instance.x = 0.0;
        instance.y = 0.0;
        instance.width = base_snapshot.width;
        instance.height = base_snapshot.height;
        instance.clip_content = true;
        instance.component_start = Some(0.0);
        instance.component_visibility = Some(ComponentVisibility::Both);
        instance.component_background_enabled = Some(false);

        let overrides = build_row_overrides(
            &base_snapshot,
            &instance,
            &plan.columns,
            &entry.changes,
            media_by_src,
        )?;
        if !overrides.is_empty() {
            instance.component_overrides = Some(overrides);
        }

        let suffix = format!(" - {}", entry.key);
        let max_prefix = 256usize.saturating_sub(suffix.chars().count());
        let prefix: String = base_snapshot.name.chars().take(max_prefix).collect();
        let mut variant_scene = create_scene_with_id(&entry.scene_id);
        variant_scene.name = format!("{prefix}{suffix}");
        variant_scene.width = base_snapshot.width;
        variant_scene.height = base_snapshot.height;
        variant_scene.duration = base_snapshot.duration;
        variant_scene.background = base_snapshot.background.clone();
        variant_scene.background_enabled = base_snapshot.background_enabled;
        variant_scene.background_animations = map_animation_tree_ids(
            &base_snapshot.background_animations,
            &entry.background_animation_id_map,
        );
        variant_scene.layers = vec![instance];
        variant_scene.bulk_variant = Some(BulkVariant {
            base_scene_id: base_snapshot.id.clone(),
            key: entry.key.clone(),
            instance_id: entry.instance_id.clone(),
        });
        created.push(variant_scene);
    }

    let insert_at = after + 1;
    next.scenes.splice(insert_at..insert_at, created);

    if delete_missing {
        let removed_owned: HashSet<String> = plan
            .deletes
            .iter()
            .filter(|d| d.error.is_empty())
            .map(|d| d.scene_id.clone())
            .collect();
        for scene in &next.scenes {
            if removed_owned.contains(&scene.id) {
                let err = deletion_problem(&next, scene);
                if !err.is_empty() {
                    return Err(OpsError::Operation(err));
                }
            }
        }
        next.scenes.retain(|s| !removed_owned.contains(&s.id));
    }

    Ok(next)
}
