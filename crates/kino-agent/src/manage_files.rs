//! `manage` resources that move whole files in and out (`reach-workspace.mjs`): starter
//! templates, a project as a JSON document, a scene as a Bulk Create CSV, and a media file's
//! original or waveform peaks.

use std::collections::HashMap;
use std::path::PathBuf;

use kino_ops::{
    BulkCreatePlan, BulkMediaRecord, bulk_create_columns, bulk_create_template, parse_csv,
    plan_bulk_create, write_csv,
};
use kino_schema::{Document, parse_document_value};
use serde_json::{Value, json};

use crate::AgentService;
use crate::refs::{RefKind, RefResolver, assign_codes};
use crate::types::{AgentError, ToolResponse};

/// Original motion template artwork by the kino project contributors (AGPL-3.0-only), made by
/// `engine/templates.js createTemplateDocument`. Each create gives every id a fresh one.
const TEMPLATES: &str = include_str!("templates.json");

/// The Bulk Create input limit, bytes (`engine/csv.js MAX_CSV_BYTES`).
const MAX_CSV_BYTES: usize = 2 * 1024 * 1024;

fn bad(message: impl Into<String>) -> AgentError {
    AgentError::InvalidInput(message.into())
}

fn text(options: &Value, key: &str) -> Option<String> {
    options.get(key).and_then(Value::as_str).map(str::to_string)
}

fn ok(data: Value, words: impl Into<String>) -> Result<ToolResponse, AgentError> {
    Ok(ToolResponse::ok(data, words))
}

fn templates() -> Vec<Value> {
    serde_json::from_str(TEMPLATES).unwrap_or_default()
}

/// Every id in a template, swapped for a new one wherever it appears (parents and masks too).
fn fresh_ids(document: &Value) -> Result<Document, AgentError> {
    fn ids(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (key, item) in map {
                    if key == "id"
                        && let Some(id) = item.as_str()
                        && id.len() >= 8
                    {
                        out.push(id.to_string());
                    }
                    ids(item, out);
                }
            }
            Value::Array(items) => items.iter().for_each(|item| ids(item, out)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    ids(document, &mut found);
    let mut raw = document.to_string();
    for id in found {
        raw = raw.replace(
            &format!("\"{id}\""),
            &format!("\"{}\"", uuid::Uuid::new_v4()),
        );
    }
    let value: Value =
        serde_json::from_str(&raw).map_err(|e| AgentError::Internal(e.to_string()))?;
    parse_document_value(value).map_err(|e| AgentError::Internal(e.to_string()))
}

async fn create(svc: &AgentService, document: Document) -> Result<Value, AgentError> {
    let created = svc.store().create_project(document, None).await?;
    Ok(
        json!({ "project": created.document.id, "name": created.document.name,
        "revision": created.revision }),
    )
}

pub async fn templates_action(
    svc: &AgentService,
    options: &Value,
    action: &str,
) -> Result<ToolResponse, AgentError> {
    let all = templates();
    match action {
        "list" => {
            let catalog: Vec<Value> = all
                .iter()
                .map(|t| {
                    let mut entry = t.clone();
                    if let Some(map) = entry.as_object_mut() {
                        map.remove("document");
                    }
                    entry
                })
                .collect();
            let words = catalog
                .iter()
                .map(|t| {
                    format!(
                        "{}: {}",
                        t["id"].as_str().unwrap_or(""),
                        t["description"].as_str().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            ok(json!({ "templates": catalog }), words)
        }
        "create" => {
            let id = text(options, "id").ok_or_else(|| bad("templates create needs id."))?;
            let template = all.iter().find(|t| t["id"] == json!(id)).ok_or_else(|| {
                let ids: Vec<&str> = all.iter().filter_map(|t| t["id"].as_str()).collect();
                bad(format!(
                    "No template \"{id}\". Templates: {}.",
                    ids.join(", ")
                ))
            })?;
            let made = create(svc, fresh_ids(&template["document"])?).await?;
            let words = format!(
                "Made project {} from template {id}. Open it: project {{action:\"open\", id:\"{}\"}}.",
                made["name"].as_str().unwrap_or(""),
                made["project"].as_str().unwrap_or("")
            );
            ok(made, words)
        }
        other => Err(bad(format!("templates has no {other}: list, create."))),
    }
}

pub async fn document_action(
    svc: &AgentService,
    options: &Value,
    action: &str,
    project: Option<String>,
) -> Result<ToolResponse, AgentError> {
    match action {
        "import" => {
            let raw = options
                .get("document")
                .cloned()
                .ok_or_else(|| bad("document import needs document: a kino document object."))?;
            let raw = match raw {
                Value::String(s) => serde_json::from_str(&s).map_err(|e| bad(e.to_string()))?,
                other => other,
            };
            let mut document = parse_document_value(raw).map_err(|e| bad(e.to_string()))?;
            // A copy of a project kino already has comes in as a new project beside it.
            if svc
                .store()
                .get_project_readonly(&document.id)
                .await?
                .is_some()
            {
                document.id = uuid::Uuid::new_v4().to_string();
            }
            let made = create(svc, document).await?;
            let words = format!(
                "Imported project {}.",
                made["project"].as_str().unwrap_or("")
            );
            ok(made, words)
        }
        "export" => {
            let id = project.ok_or_else(|| bad("Choose a project with id or open one first."))?;
            let entry = svc
                .store()
                .get_project_readonly(&id)
                .await?
                .ok_or_else(|| AgentError::NotFound(format!("Project \"{id}\" not found.")))?;
            let folder = svc.config().data_dir.join("agent").join("out").join(&id);
            std::fs::create_dir_all(&folder)?;
            let file = folder.join(format!("{id}-r{}.json", entry.revision));
            let body = serde_json::to_string_pretty(&entry.document)
                .map_err(|e| AgentError::Internal(e.to_string()))?;
            std::fs::write(&file, body)?;
            let words = format!("Wrote {} (revision {}).", file.display(), entry.revision);
            ok(
                json!({ "document": entry.document, "revision": entry.revision, "path": file }),
                words,
            )
        }
        other => Err(bad(format!("document has no {other}: import, export."))),
    }
}

fn media_map(svc: &AgentService) -> Result<HashMap<String, BulkMediaRecord>, AgentError> {
    Ok(svc
        .media()
        .read_all_records()?
        .into_iter()
        .filter_map(|record| {
            let mut value = serde_json::to_value(&record).ok()?;
            let src = record
                .src
                .clone()
                .unwrap_or_else(|| format!("/api/media/{}", record.id));
            value["src"] = json!(src);
            let parsed: BulkMediaRecord = serde_json::from_value(value).ok()?;
            Some((src, parsed))
        })
        .collect())
}

/// A one-row template of the scene (`engine/sceneCsv.js sceneCsvRows`).
fn scene_rows(
    document: &Document,
    scene_id: &str,
    media: &HashMap<String, BulkMediaRecord>,
) -> Result<Vec<Vec<String>>, AgentError> {
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| bad("This scene is no longer in the file."))?;
    let (columns, _) = bulk_create_columns(document, scene_id).map_err(|e| bad(e.to_string()))?;
    if columns.is_empty() {
        return Err(bad(
            "This scene has no uniquely named text or image layers that Bulk Create can fill.",
        ));
    }
    if columns.len() > 254 {
        return Err(bad(
            "The CSV template supports at most 254 uniquely named text and image layers.",
        ));
    }
    let mut values = Vec::new();
    for column in &columns {
        let layer = scene
            .layers
            .iter()
            .find(|l| l.id == column.layer_id)
            .ok_or_else(|| bad(format!("Layer {} is no longer in this scene.", column.name)))?;
        if column.kind == kino_ops::BulkColumnKind::Text {
            values.push(layer.text.clone());
        } else if layer.src.is_empty() {
            values.push(String::new());
        } else {
            let key = layer.src.split('#').next().unwrap_or(&layer.src);
            let name = media
                .get(key)
                .and_then(|m| m.name.clone())
                .filter(|n| !n.is_empty());
            values.push(name.ok_or_else(|| {
                bad(format!(
                    "The original filename for {} is unavailable; this scene was not exported.",
                    column.name
                ))
            })?);
        }
    }
    let used: Vec<&str> = document
        .scenes
        .iter()
        .filter_map(|s| s.bulk_variant.as_ref())
        .filter(|v| v.base_scene_id == scene_id)
        .map(|v| v.key.as_str())
        .collect();
    let key = (1..)
        .map(|n| {
            if n == 1 {
                "copy".to_string()
            } else {
                format!("copy-{n}")
            }
        })
        .find(|k| !used.contains(&k.as_str()))
        .unwrap_or_default();
    let mut header = vec!["id".to_string()];
    header.extend(columns.iter().map(|c| c.name.clone()));
    header.push("info_log".into());
    let mut row = vec![key];
    row.extend(values);
    row.push(String::new());
    let rows = vec![header, row];
    if write_csv(&rows, true).len() > MAX_CSV_BYTES {
        return Err(bad(
            "This scene's CSV exceeds the 2 MiB Bulk Create input limit. Shorten its text or use fewer fillable layers.",
        ));
    }
    Ok(rows)
}

/// Every original row with info_log filled in (`engine/bulkCreate.js bulkCreateSummary`).
fn summary(header: &[String], rows: &[Vec<String>], plan: &BulkCreatePlan) -> Vec<Vec<String>> {
    let info = header
        .iter()
        .position(|h| h.eq_ignore_ascii_case("info_log"));
    let mut result_header = header.to_vec();
    if info.is_none() {
        result_header.push("info_log".into());
    }
    let log = info.unwrap_or(header.len());
    let mut out = vec![result_header.clone()];
    for (index, cells) in rows.iter().enumerate() {
        let mut row: Vec<String> = (0..result_header.len())
            .map(|c| cells.get(c).cloned().unwrap_or_default())
            .collect();
        let status = plan.row_results.get(index);
        row[log] = match status.map(|s| s.status.as_str()) {
            Some("error") => format!("Error: {}", status.map_or("", |s| &s.message)),
            Some("skipped") => format!("Skipped: {}", status.map_or("", |s| &s.message)),
            Some("created") => "Created".into(),
            Some("updated") => "Updated".into(),
            Some("unchanged") => "Unchanged".into(),
            _ => "Skipped".into(),
        };
        out.push(row);
    }
    for entry in plan.skipped.iter().filter(|e| e.row.is_none()) {
        let mut row = vec![String::new(); result_header.len()];
        row[log] = format!("Skipped: {}", entry.message);
        out.push(row);
    }
    out
}

pub async fn csv_action(
    svc: &AgentService,
    options: &Value,
    action: &str,
    project: Option<String>,
) -> Result<ToolResponse, AgentError> {
    let id = project.ok_or_else(|| bad("Choose a project with id or open one first."))?;
    let entry = svc
        .store()
        .get_project_readonly(&id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{id}\" not found.")))?;
    let doc = &entry.document;
    let state = svc.agent_state().read(&id).await?;
    let codes = assign_codes(&state.codes, doc, &Default::default());
    let scene = match text(options, "scene") {
        Some(raw) => RefResolver::new(doc, &codes)
            .resolve(&raw, RefKind::Scene)
            .map_err(|e| bad(e.message))?,
        None => doc.scenes.first().map(|s| s.id.clone()).unwrap_or_default(),
    };
    let media = media_map(svc)?;
    match action {
        "template" => {
            let rows = if options.get("variants").and_then(Value::as_bool) == Some(true) {
                bulk_create_template(doc, &scene).map_err(|e| bad(e.to_string()))?
            } else {
                scene_rows(doc, &scene, &media)?
            };
            let csv = write_csv(&rows, false);
            ok(json!({ "csv": csv }), csv.clone())
        }
        "review" => {
            let input =
                text(options, "csv").ok_or_else(|| bad("csv review needs csv: the CSV text."))?;
            let parsed = parse_csv(&input, None).map_err(|e| bad(e.to_string()))?;
            let plan = plan_bulk_create(doc, &scene, &parsed.header, &parsed.rows, &media)
                .map_err(|e| bad(e.to_string()))?;
            // A preview must not claim a write occurred.
            let rows: Vec<Vec<String>> = summary(&parsed.header, &parsed.rows, &plan)
                .into_iter()
                .enumerate()
                .map(|(index, mut row)| {
                    if index > 0
                        && let Some(last) = row.last_mut()
                    {
                        *last = format!("Preview: {last}");
                    }
                    row
                })
                .collect();
            let csv = write_csv(&rows, false);
            let words = format!(
                "{} to create, {} to update, {} unchanged, {} errors. Nothing was written.\n{csv}",
                plan.creates.len(),
                plan.updates.len(),
                plan.unchanged.len(),
                plan.errors.len()
            );
            ok(json!({ "csv": csv, "plan": plan }), words)
        }
        other => Err(bad(format!("csv has no {other}: template, review."))),
    }
}

/// `media original` copies the file out for a person to open; `media peaks` measures its
/// waveform.
pub async fn media_file_action(
    svc: &AgentService,
    options: &Value,
    action: &str,
) -> Result<ToolResponse, AgentError> {
    let wanted = text(options, "id")
        .ok_or_else(|| bad(format!("media {action} needs id (the media file).")))?
        .trim_start_matches("/api/media/")
        .to_string();
    let all = svc.media().read_all_records()?;
    let item = all
        .iter()
        .find(|m| m.id == wanted)
        .or_else(|| {
            let named: Vec<_> = all
                .iter()
                .filter(|m| m.name.as_deref() == Some(&wanted))
                .collect();
            (named.len() == 1).then(|| named[0])
        })
        .ok_or_else(|| {
            bad(format!(
                "No media \"{wanted}\" (or more than one has that name; use its id)."
            ))
        })?;
    let name = item.name.clone().unwrap_or_else(|| item.id.clone());
    if action == "peaks" {
        let heard = crate::look::hear_media(svc, &item.id)
            .await
            .ok_or_else(|| bad(format!("{name} has no sound to measure.")))?;
        let words = format!(
            "{name}: {:.2} s, {} peaks.",
            heard.duration,
            heard.peaks.len()
        );
        return ok(
            json!({ "id": item.id, "name": name, "duration": heard.duration,
            "peaks": heard.peaks, "bpm": heard.bpm }),
            words,
        );
    }
    let source = svc.media().media_path(&item.id);
    let file_name = PathBuf::from(&item.id)
        .file_name()
        .map(|f| f.to_owned())
        .ok_or_else(|| bad("That media id is not a file name."))?;
    let folder = svc
        .config()
        .data_dir
        .join("agent")
        .join("out")
        .join("originals");
    std::fs::create_dir_all(&folder)?;
    let target = folder.join(file_name);
    std::fs::copy(&source, &target)?;
    let words = format!("Copied {name} to {}.", target.display());
    let mut data = serde_json::to_value(item).unwrap_or_default();
    data["path"] = json!(target);
    ok(data, words)
}
