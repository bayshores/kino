//! Free 3D models: `library {topic:"footage", kind:"model", search}` lists them by code, and
//! `project {action:"import", file:"<code>"}` brings one in with its credit.
//!
//! The three sources (model_sources.rs) are asked at the same time. One that does not answer is
//! named, and the others still show theirs. A source's answer for the same words is kept for a
//! day with the footage searches, which have a file and a size limit.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::mesh_files::count_text;
use crate::model_files::{MAX_MODEL_BYTES, MODEL_GUIDE};
use crate::model_sources::{self as sources, FoundModel, fit, words_of};
use crate::types::{AgentError, ToolResponse};

/// Words that say a 3D object is wanted, not what it is.
const FILLER: [&str; 16] = [
    "3d", "a", "an", "the", "of", "for", "free", "model", "scan", "scanned", "object", "stl",
    "glb", "obj", "mesh", "file",
];

/// Whether a `library {topic:"footage"}` call is for 3D models.
pub(crate) fn handles(input: &Value) -> bool {
    matches!(input["kind"].as_str(), Some("model" | "models" | "3d"))
}

/// Whether a footage search's words ask for a 3D object, the line that says so and the call that
/// finds one.
pub(crate) fn hint(search: &str) -> Option<(String, String)> {
    let said = format!(" {} ", search.to_lowercase().replace('-', " "));
    let asks = [
        " 3d model",
        " 3d scan",
        " 3d object",
        " 3d print",
        " scan of ",
        " stl ",
        " .stl ",
        " glb ",
        " .glb ",
        " obj file",
    ];
    asks.iter().any(|words| said.contains(words)).then(|| {
        let call = search_call(&thing(search));
        let line = "These are pictures that move. For a 3D object to put in a video:";
        (format!("{line} {call}"), call)
    })
}

/// The search's words without the ones that only say "a 3D model of".
fn thing(search: &str) -> String {
    let words: Vec<&str> = search.split_whitespace().collect();
    let kept: Vec<&str> = words
        .iter()
        .copied()
        .filter(|word| {
            let bare = word
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase();
            !FILLER.contains(&bare.trim_end_matches('s')) && !FILLER.contains(&bare.as_str())
        })
        .collect();
    if kept.is_empty() { words } else { kept }.join(" ")
}

fn search_call(words: &str) -> String {
    crate::footage_finder::call_text(
        "library",
        &[
            ("topic", json!("footage")),
            ("kind", json!("model")),
            ("search", json!(words)),
        ],
    )
}

fn import_call(code: &str) -> String {
    crate::footage_finder::call_text(
        "project",
        &[("action", json!("import")), ("file", json!(code))],
    )
}

fn line_of(model: &FoundModel) -> String {
    let short = |text: &str, most: usize| text.chars().take(most).collect::<String>();
    let triangles = model.triangles.map_or(String::new(), |count| {
        format!(", about {} triangles", count_text(count))
    });
    format!(
        "{} \"{}\" {}, {}, {}, {:.1} MB{triangles}",
        model.code,
        short(&model.title, 60),
        model.source(),
        model.license,
        short(&model.author, 40),
        (model.bytes as f64 / (1024.0 * 1024.0)).max(0.1),
    )
}

/// What one source has for the words, from the day's kept answers when it was asked before.
async fn kept_or_asked<F>(
    svc: &AgentService,
    key: String,
    ask: F,
) -> Result<Vec<FoundModel>, String>
where
    F: Future<Output = Result<Vec<FoundModel>, String>>,
{
    let key = format!("models\n{key}");
    let file = crate::footage_finder::search_cache_file(&svc.config().data_dir, &key);
    let kept = crate::footage_finder::kept_answer(&file);
    if let Some(models) = kept.and_then(|kept| serde_json::from_value(kept).ok()) {
        return Ok(models);
    }
    let models = ask.await?;
    crate::footage_finder::keep_answer(&file, &json!(models));
    Ok(models)
}

/// `library {topic:"footage", kind:"model", search}`.
pub(crate) async fn search(
    svc: &AgentService,
    input: &Value,
    search: &str,
) -> Result<ToolResponse, AgentError> {
    let words = thing(search);
    if words.is_empty() {
        return Err(AgentError::InvalidInput(
            "A search for 3D models needs words, such as search:\"roman bust\".".to_string(),
        ));
    }
    if let Some(offline) = offline(svc) {
        return Ok(offline);
    }
    let limit = crate::footage_finder::number(input.get("limit").or_else(|| input.get("count")))
        .map_or(6, |n| n.clamp(1.0, 15.0) as usize);
    let most = MAX_MODEL_BYTES as u64;
    let lower = words.to_lowercase();
    let last = lower.split(' ').next_back().unwrap_or(&lower).to_string();
    let commons = async {
        let found = sources::commons_search(&lower).await?;
        // It wants every word; without a hit, the thing itself.
        match found.is_empty() && last != lower {
            true => sources::commons_search(&last).await,
            false => Ok(found),
        }
    };
    let poly_haven = async {
        let all = kept_or_asked(svc, "polyhaven".to_string(), sources::poly_haven_all()).await?;
        sources::poly_haven_search(all, &lower, limit).await
    };
    let (commons, smithsonian, poly_haven) = tokio::join!(
        kept_or_asked(svc, format!("commons\n{lower}"), commons),
        kept_or_asked(
            svc,
            format!("smithsonian\n{limit}\n{lower}"),
            sources::smithsonian_search(&lower, limit, most)
        ),
        poly_haven,
    );
    let mut silent = Vec::new();
    let mut ranked = Vec::new();
    let wanted = words_of(&lower);
    for (name, found) in [
        ("Wikimedia Commons", commons),
        ("Smithsonian Open Access", smithsonian),
        ("Poly Haven", poly_haven),
    ] {
        match found {
            // The best title first, then each source's own order, one source after another.
            Ok(models) => ranked.extend(models.into_iter().enumerate().map(|(place, model)| {
                (std::cmp::Reverse(fit(&wanted, &model.title)), place, model)
            })),
            Err(why) => silent.push(format!("{name} gave nothing: {why}.")),
        }
    }
    if silent.len() == 3 {
        return Ok(
            ToolResponse::error("site_error", silent.join(" ")).with_next(search_call(&words))
        );
    }
    ranked.sort_by_key(|(fits, place, _)| (*fits, *place));
    let (models, large): (Vec<FoundModel>, Vec<FoundModel>) = ranked
        .into_iter()
        .map(|(.., model)| model)
        .partition(|model| model.bytes <= most);
    let left_out = match large.len() {
        0 => String::new(),
        n => format!(" {n} over 64 MB left out."),
    };
    let data = |models: &[FoundModel]| {
        let results: Vec<Value> = models
            .iter()
            .map(|model| {
                json!({ "id": model.code, "title": model.title, "source": model.source(),
                    "license": model.license, "author": model.author, "page": model.page,
                    "bytes": model.bytes, "triangles": model.triangles })
            })
            .collect();
        json!({ "topic": "footage", "kind": "model", "query": words, "results": results })
    };
    if models.is_empty() {
        silent.insert(
            0,
            format!(
                "No free 3D model for \"{words}\".{left_out} Try the plain name of the thing in one or two English words (\"skull\", \"car\", \"statue\")."
            ),
        );
        return Ok(ToolResponse::ok(data(&[]), silent.join("\n")));
    }
    let models = &models[..models.len().min(limit)];
    let mut lines = vec![format!(
        "{} free 3D model(s) for \"{words}\".{left_out} Import one by its code (its credit is kept); then it goes into a GPU program with models:{{thing:\"<its src>\"}}, a .glb into a script layer too:",
        models.len()
    )];
    lines.extend(models.iter().map(line_of));
    lines.extend(silent);
    let mut answer =
        ToolResponse::ok(data(models), lines.join("\n")).with_next(import_call(&models[0].code));
    let pictures = models.iter().filter_map(|model| {
        Some(crate::found_sheet::Found {
            code: model.code.clone(),
            pictures: vec![model.picture.clone()?],
        })
    });
    crate::found_sheet::attach_as(svc, input, &mut answer, pictures.collect(), sources::AGENT)
        .await;
    Ok(answer)
}

fn offline(svc: &AgentService) -> Option<ToolResponse> {
    (crate::inspire::is_offline(svc) && !cfg!(test)).then(|| {
        ToolResponse::error(
            "offline",
            "kino is offline, so it gets no 3D models. Use the person's own files.",
        )
    })
}

/// The source and its own id for a code, or for the model's page.
fn asked(value: &str) -> Option<(&'static str, String)> {
    let value = value.trim();
    let after = |start: &str| value.strip_prefix(start);
    let (source, id) = if let Some(id) =
        after("polyhaven:").or_else(|| after("https://polyhaven.com/a/"))
    {
        ("polyhaven", id)
    } else if let Some(id) = after("smithsonian:") {
        ("smithsonian", id)
    } else if after("https://3d.si.edu/").is_some() || after("https://3d-api.si.edu/").is_some() {
        ("smithsonian", value.rsplit(':').next()?)
    } else {
        return None;
    };
    let known = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    (!id.is_empty() && id.len() <= 80 && id.chars().all(known)).then(|| (source, id.to_string()))
}

/// Whether `project import` should get this file from a source of 3D models. Commons models have
/// the codes of every other Commons file: commons.rs hands them over ([`import_commons`]).
pub(crate) fn is_file(value: &str) -> bool {
    asked(value).is_some()
}

/// `project {action:"import", file:"smithsonian:<id>" | "polyhaven:<name>"}`.
pub(crate) async fn import(
    svc: &AgentService,
    value: &str,
    project_id: Option<String>,
) -> Result<ToolResponse, AgentError> {
    let (source, id) = asked(value).unwrap_or_default();
    if let Some(offline) = offline(svc) {
        return Ok(offline);
    }
    let found = match source {
        "smithsonian" => sources::smithsonian_one(&id, MAX_MODEL_BYTES as u64).await,
        _ => sources::poly_haven_one(&id).await,
    };
    bring(svc, value, found, project_id).await
}

/// A Commons `.stl`, by its page id.
pub(crate) async fn import_commons(
    svc: &AgentService,
    page_id: u64,
    project_id: Option<String>,
) -> Result<ToolResponse, AgentError> {
    let found = sources::commons_one(&page_id.to_string()).await;
    bring(svc, &format!("commons:{page_id}"), found, project_id).await
}

/// The model's bytes, as one file.
async fn download(model: &FoundModel) -> Result<Vec<u8>, String> {
    let main = sources::get(&model.url, MAX_MODEL_BYTES).await?;
    if model.parts.is_empty() {
        return Ok(main);
    }
    let mut files = HashMap::new();
    let mut left = MAX_MODEL_BYTES;
    for (path, address) in &model.parts {
        let bytes = sources::get(address, left).await?;
        left -= bytes.len();
        files.insert(path.clone(), bytes);
    }
    crate::model_pack::pack_glb(&main, &files)
}

async fn bring(
    svc: &AgentService,
    value: &str,
    found: Result<Option<FoundModel>, String>,
    project_id: Option<String>,
) -> Result<ToolResponse, AgentError> {
    let again = |why: String| {
        ToolResponse::error("failed", format!("{value} was not imported: {why}."))
            .with_next(import_call(value))
    };
    let refused = |why: &str| {
        ToolResponse::error("refused", format!("kino does not import {value}: {why}."))
            .with_next(search_call("<one or two plain words>"))
    };
    let model = match found {
        Ok(Some(model)) => model,
        Ok(None) => {
            return Ok(refused(
                "its source has no free 3D file of it that kino can read",
            ));
        }
        Err(why) => return Ok(again(why)),
    };
    if model.bytes > MAX_MODEL_BYTES as u64 {
        return Ok(refused(&format!(
            "it is {} MB, and a model may be at most 64 MB",
            model.bytes.div_ceil(1024 * 1024)
        )));
    }
    let bytes = match download(&model).await {
        Ok(bytes) => bytes,
        Err(why) => return Ok(again(why)),
    };
    let ending = match model.code.starts_with("commons:") {
        true => "stl",
        false => "glb",
    };
    let kept = match model.parts.is_empty() {
        true => format!("{ending} from {}", model.source()),
        false => format!("glb kino packed from {}'s 1k glTF", model.source()),
    };
    let line = format!(
        "\"{}\" by {}, {} ({})",
        model.title, model.author, model.license, model.page
    );
    let mut fields = Map::new();
    fields.insert(
        "credit".into(),
        json!({ "source": model.code.split(':').next(), "id": model.code, "title": model.title,
            "creator": model.author, "page": model.page, "license": model.license,
            "licenseUrl": model.license_url, "line": line, "file": kept }),
    );
    let folder = std::env::temp_dir().join(format!("kino-model-{}", uuid::Uuid::new_v4()));
    let path = folder.join(format!("model.{ending}"));
    let title: String = model.title.chars().take(190).collect();
    let made = async {
        std::fs::create_dir_all(&folder)?;
        std::fs::write(&path, &bytes)?;
        let name = format!("{title}.{ending}");
        Box::pin(crate::media_import::import_media_file_with(
            svc.media(),
            &path,
            Some(&name),
            project_id.clone(),
            fields,
        ))
        .await
    }
    .await;
    let _ = std::fs::remove_dir_all(&folder);
    let made = made?;
    svc.emit_event(
        json!({ "type": "media_imported", "projectId": project_id, "media": &made.record }),
    );
    let text = format!(
        "{}\ncredit kept with the file: {line} ({kept}).",
        crate::media_import::imported_text(&made, None)
    );
    Ok(ToolResponse::ok(json!({ "media": &made.record }), text).with_next(MODEL_GUIDE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_for_a_3d_object_names_the_model_kind_and_the_thing() {
        for (search, words) in [
            ("3D model of a human skull", "human skull"),
            ("scan of a roman bust", "roman bust"),
            ("free STL chess knight", "chess knight"),
            ("3d-scan statues", "3d-scan statues"),
        ] {
            let (said, call) = hint(search).expect(search);
            assert!(
                said.ends_with(&call)
                    && call.contains(&format!(r#""kind":"model","search":"{words}""#)),
                "{said}"
            );
        }
        for search in ["ocean waves", "model walking in paris", "scanning electron"] {
            assert_eq!(hint(search), None, "{search}");
        }
        assert_eq!(thing("3d models"), "3d models");
        for (value, source) in [
            ("polyhaven:marble_bust_01", Some("polyhaven")),
            ("https://polyhaven.com/a/marble_bust_01", Some("polyhaven")),
            ("smithsonian:1f3700e8-6d01", Some("smithsonian")),
            (
                "https://3d.si.edu/object/3d/hayes:1f3700e8-6d01",
                Some("smithsonian"),
            ),
            ("commons:12", None),
            ("polyhaven:../x", None),
        ] {
            assert_eq!(asked(value).map(|(source, _)| source), source, "{value}");
        }
    }

    /// Answers every request from `pages` (`/<host>/<path>`, or its start before a `?`), and
    /// keeps what was asked.
    async fn stub(
        pages: Vec<(&'static str, Vec<u8>)>,
    ) -> (String, std::sync::Arc<std::sync::Mutex<String>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let asked = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let seen = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    match socket.read_u8().await {
                        Ok(byte) => head.push(byte),
                        Err(_) => break,
                    }
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let path = head.split(' ').nth(1).unwrap_or_default().to_string();
                seen.lock().unwrap().push_str(&head);
                let found = pages.iter().find(|(start, _)| path.starts_with(start));
                let (status, body) = match found {
                    Some((_, body)) => ("200 OK", body.clone()),
                    None => ("404 Not Found", Vec::new()),
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            }
        });
        (base, asked)
    }

    #[tokio::test]
    async fn models_are_listed_by_code_and_brought_in_with_their_credit() {
        let dir = std::env::temp_dir().join(format!("kino-models-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut config = crate::ServiceConfig::new(&dir);
        config.no_outside = true;
        let svc = AgentService::open(config).unwrap();
        let page = |id: u64, title: &str, size: u64| {
            json!({ "pageid": id, "index": id, "title": title, "imageinfo": [{ "size": size,
                "url": "https://upload.wikimedia.org/bust.stl", "descriptionurl": "https://c.org/B",
                "extmetadata": { "LicenseShortName": { "value": "CC0" }, "Artist": { "value": "Ann" } } }] })
        };
        let commons = json!({ "query": { "pages": { "5": page(5, "File:Roman bust.stl", 684),
            "6": page(6, "File:Roman bust large.stl", 70 << 20) } } });
        let asset = json!({ "type": 2, "name": "Marble Bust", "authors": { "Rico": "All" },
            "polycount": 12, "tags": ["statue"], "categories": [] });
        let all =
            json!({ "marble_bust": asset, "covered_car": { "type": 2, "name": "Covered Car" } });
        let gltf = json!({ "asset": { "version": "2.0" }, "nodes": [{ "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 } }] }],
            "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" }],
            "bufferViews": [{ "buffer": 0, "byteLength": 36 }],
            "buffers": [{ "uri": "b.bin", "byteLength": 36 }] });
        let files = json!({ "gltf": { "1k": { "gltf": { "size": 400,
            "url": "https://dl.polyhaven.org/b.gltf", "include": { "b.bin": { "size": 36,
                "url": "https://dl.polyhaven.org/b.bin" } } } } } });
        let data = |value: &Value| value.to_string().into_bytes();
        // The Smithsonian does not answer (404).
        let (base, seen) = stub(vec![
            ("/commons.wikimedia.org/w/api.php?", data(&commons)),
            (
                "/upload.wikimedia.org/bust.stl",
                crate::mesh_files::box_stl(),
            ),
            ("/api.polyhaven.com/assets?", data(&all)),
            ("/api.polyhaven.com/info/marble_bust", data(&asset)),
            ("/api.polyhaven.com/files/marble_bust", data(&files)),
            ("/dl.polyhaven.org/b.gltf", data(&gltf)),
            ("/dl.polyhaven.org/b.bin", vec![1; 36]),
        ])
        .await;
        *sources::STUB.lock().unwrap() = Some(base);

        let input =
            json!({ "topic": "footage", "kind": "model", "search": "3d model of a roman bust" });
        let found = search(&svc, &input, "3d model of a roman bust")
            .await
            .unwrap();
        for said in [
            "2 free 3D model(s) for \"roman bust\". 1 over 64 MB left out.",
            "\ncommons:5 \"Roman bust\" Wikimedia Commons, CC0, Ann, 0.1 MB, about 12 triangles\n\
             polyhaven:marble_bust \"Marble Bust\" Poly Haven, CC0, Rico, 0.1 MB, about 12 triangles\n",
            "Smithsonian Open Access gave nothing: 3d-api.si.edu answered HTTP 404.",
        ] {
            assert!(found.text.contains(said), "{said}\n{}", found.text);
        }
        assert_eq!(
            found.next.as_deref(),
            Some(r#"project {"action":"import","file":"commons:5"}"#)
        );
        let asked = |words: &str| seen.lock().unwrap().matches(words).count();
        search(&svc, &input, "roman bust").await.unwrap();
        assert_eq!(asked("filetype"), 1, "a full answer is kept");

        let bust = import_commons(&svc, 5, None).await.unwrap();
        assert_eq!(bust.data["media"]["mime"], "model/stl", "{}", bust.text);
        let car = import(&svc, "polyhaven:marble_bust", None).await.unwrap();
        assert_eq!(car.data["media"]["model"]["triangles"], 1, "{}", car.text);
        assert!(
            car.text.ends_with("credit kept with the file: \"Marble Bust\" by Rico, CC0 (https://polyhaven.com/a/marble_bust) (glb kino packed from Poly Haven's 1k glTF).")
                && car.text.contains("models:{thing:")
                && car.next.as_deref() == Some(MODEL_GUIDE),
            "{}",
            car.text
        );
        let none = import(&svc, "polyhaven:nothing", None).await.unwrap();
        assert!(!none.ok && none.text.contains("HTTP 404"), "{}", none.text);
        assert_eq!(asked("user-agent: video-research/1.0\r\n"), asked("GET "));
        *sources::STUB.lock().unwrap() = None;
        drop(svc);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
