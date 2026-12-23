//! `manage pieces`: layers or a whole scene saved in the workspace to use again in any project
//! (`edit use_piece`), and passed on as one `.kinopiece` file.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use kino_ops::{ClipboardEnvelope, copy_layers, copy_scene, media_references, selection_start};
use kino_schema::{Layer, PieceCanvas, PieceKind, PieceMedia};
use kino_store::{SavePieceInput, StoredPiece, piece_line};
use serde_json::{Value, json};

use crate::AgentService;
use crate::refs::{RefKind, RefResolver, assign_codes};
use crate::types::{AgentError, ToolResponse};

fn bad(message: impl Into<String>) -> AgentError {
    AgentError::InvalidInput(message.into())
}

/// Allowed media MIME types for a piece and their canonical file extensions.
const PIECE_TYPES: [(&str, &str); 24] = [
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/webp", "webp"),
    ("image/gif", "gif"),
    ("image/svg+xml", "svg"),
    ("video/mp4", "mp4"),
    ("video/webm", "webm"),
    ("audio/mpeg", "mp3"),
    ("audio/wav", "wav"),
    ("audio/x-wav", "wav"),
    ("audio/mp4", "m4a"),
    ("audio/ogg", "ogg"),
    ("audio/webm", "webm"),
    ("audio/flac", "flac"),
    ("audio/aac", "aac"),
    ("font/ttf", "ttf"),
    ("font/otf", "otf"),
    ("font/woff", "woff"),
    ("font/woff2", "woff2"),
    ("application/x-cube-lut", "cube"),
    (crate::model_files::MODEL_MIME, "glb"),
    (crate::model_files::RIVE_MIME, "riv"),
    (crate::mesh_files::STL_MIME, "stl"),
    (crate::mesh_files::OBJ_MIME, "obj"),
];

/// A piece's media file is checked before anything is written (`importPieceMedia` with its
/// validateUploadBytes): its type must be one kino keeps and its ending that type's, it is at
/// most the upload limit, its first bytes must be the container its type promises (fonts, SVG,
/// LUTs, models and Rive files are checked by reading them instead), a font must hold a face and
/// a LUT must parse. A model's and a LUT's facts go on its record; a refusal names the cause.
pub(crate) fn piece_media_check(
    id: &str,
    mime: &str,
    bytes: &[u8],
) -> Result<BTreeMap<String, Value>, String> {
    use crate::mesh_files::{OBJ_MIME, STL_MIME, check_obj, check_stl};
    use crate::model_files::{
        MAX_MODEL_BYTES, MODEL_MIME, RIVE_MIME, check_glb_model, check_rive_file, model_too_large,
    };
    const LUT_MIME: &str = "application/x-cube-lut";
    let ending = id.rsplit('.').next().unwrap_or("");
    if !PIECE_TYPES.iter().any(|(m, e)| *m == mime && *e == ending) {
        let kind: String = mime.chars().take(40).collect();
        return Err(format!(
            "The piece file's media/{id} is not a kind kino accepts ({kind}). Pieces hold images, video, audio, fonts, .cube LUTs, .glb, .stl and .obj models and .riv files."
        ));
    }
    // A clip may be as large as an import keeps it (the archive has its own limit in all).
    let limit = if mime.starts_with("video/") {
        crate::media_import::MAX_CLIP_BYTES as usize
    } else {
        kino_schema::MAX_UPLOAD_BYTES
    };
    if bytes.len() > limit {
        return Err(format!(
            "The piece file's media/{id} is larger than {limit} bytes."
        ));
    }
    let plain = mime.starts_with("font/")
        || matches!(
            mime,
            "image/svg+xml" | LUT_MIME | MODEL_MIME | RIVE_MIME | STL_MIME | OBJ_MIME
        );
    if !plain && !crate::media_import::media_signature_matches(mime, &bytes[..bytes.len().min(64)])
    {
        return Err(format!(
            "The piece file's media/{id} is not really {mime}: its first bytes do not match."
        ));
    }
    match mime {
        _ if mime.starts_with("font/") => {
            let face =
                kino_text::FontRegistry::new().register_bytes(bytes.to_vec(), Default::default());
            face.map(|_| BTreeMap::new()).map_err(|_| {
                format!("The piece file's media/{id} does not contain a supported font face.")
            })
        }
        LUT_MIME => {
            let text = String::from_utf8_lossy(bytes);
            let lut = kino_render_gpu::lut::parse_cube_lut(&text).map_err(|e| e.to_string())?;
            let kind = if lut.kind == kino_render_gpu::lut::CubeLutKind::Lut1D {
                "1d"
            } else {
                "3d"
            };
            let mut facts = json!({ "type": kind, "size": lut.size });
            if !lut.title.is_empty() {
                facts["title"] = json!(lut.title.chars().take(200).collect::<String>());
            }
            Ok(BTreeMap::from([("lut".to_string(), facts)]))
        }
        RIVE_MIME => check_rive_file(bytes).map(|_| BTreeMap::new()),
        MODEL_MIME | STL_MIME | OBJ_MIME => {
            if bytes.len() > MAX_MODEL_BYTES {
                return Err(model_too_large(bytes.len()));
            }
            let facts = match mime {
                STL_MIME => check_stl(bytes)?,
                OBJ_MIME => check_obj(bytes)?,
                _ => check_glb_model(bytes)?,
            };
            Ok(BTreeMap::from([("model".to_string(), facts)]))
        }
        _ => Ok(BTreeMap::new()),
    }
}

fn brief(stored: &StoredPiece) -> Value {
    let piece = &stored.piece;
    let fonts = piece
        .media
        .iter()
        .filter(|m| m.media_type == "font")
        .count();
    json!({ "name": piece.name, "id": stored.id, "kind": piece.kind, "canvas": piece.canvas,
        "length": piece.length, "layers": piece.layer_count, "fonts": fonts,
        "media": piece.media.len() - fonts })
}

fn answer(data: Value, text: String) -> Result<ToolResponse, AgentError> {
    Ok(ToolResponse::ok(data, text))
}

/// The uploaded files the layers use, fonts included.
fn piece_media(layers: &[Layer], declared: &[kino_ops::ClipboardMediaRef]) -> Vec<PieceMedia> {
    let mut seen = std::collections::HashSet::new();
    media_references(layers)
        .into_iter()
        .chain(declared.iter().cloned())
        .filter(|m| seen.insert(m.id.clone()))
        .map(|m| PieceMedia {
            name: m.name.chars().take(200).collect(),
            id: m.id,
            media_type: m.media_type,
            mime: None,
            extra: Default::default(),
        })
        .take(400)
        .collect()
}

/// From the layers' first Show to their last animation's end.
fn layers_length(layers: &[Layer]) -> f64 {
    let refs: Vec<&Layer> = layers.iter().collect();
    let start = selection_start(&refs).unwrap_or(0.0);
    let mut end = start;
    for layer in layers {
        for animation in kino_anim::flatten_animations(&layer.animations, false).unwrap_or_default()
        {
            let value = serde_json::to_value(&animation).unwrap_or_default();
            if let (Some(s), Some(d)) = (value["start"].as_f64(), value["duration"].as_f64()) {
                end = end.max(s + d);
            }
        }
    }
    ((end - start) * 100.0).round() / 100.0
}

fn file_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || " _.-".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    let clean = clean.trim();
    format!(
        "{}.kinopiece",
        if clean.is_empty() { "piece" } else { clean }
    )
}

pub async fn manage(
    svc: &AgentService,
    options: &Value,
    action: &str,
    project: Option<String>,
) -> Result<ToolResponse, AgentError> {
    let pieces = svc.pieces();
    let text = |key: &str| options.get(key).and_then(Value::as_str).map(str::to_string);
    let reference = || {
        text("piece")
            .or_else(|| text("id"))
            .ok_or_else(|| bad(format!("pieces {action} needs piece: its name or id.")))
    };
    let replace = options.get("replace").and_then(Value::as_bool) == Some(true);
    match action {
        "list" => {
            let saved = pieces.list()?;
            let words = if saved.is_empty() {
                "No pieces saved yet. Save one: options:{resource:\"pieces\", action:\"save\", name, layers:[\"title\"]} (or scene:\"s1\").".to_string()
            } else {
                saved
                    .iter()
                    .map(|p| piece_line(&p.piece))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            answer(
                json!({ "pieces": saved.iter().map(brief).collect::<Vec<_>>() }),
                words,
            )
        }
        "save" => {
            let project_id =
                project.ok_or_else(|| bad("Choose a project with id or open one first."))?;
            let name = text("name").ok_or_else(|| bad("pieces save needs name."))?;
            let entry = svc.store().get_project(&project_id).await?.ok_or_else(|| {
                AgentError::NotFound(format!("Project \"{project_id}\" not found."))
            })?;
            let doc = &entry.document;
            let state = svc.agent_state().read(&project_id).await?;
            let codes = assign_codes(&state.codes, doc, &Default::default());
            let mut resolver = RefResolver::new(doc, &codes);
            let scene_ref = text("scene");
            let from = scene_ref
                .as_deref()
                .map(|raw| resolver.resolve(raw, RefKind::Scene));
            resolver.look_in(from.and_then(Result::ok));
            let resolve = |raw: &str, kind| resolver.resolve(raw, kind).map_err(|e| bad(e.message));
            let (envelope, scene) = if let Some(list) = options.get("layers") {
                let raws: Vec<&str> = list
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                if raws.is_empty() {
                    return Err(bad("layers must list the layer names or codes to save."));
                }
                let ids = raws
                    .iter()
                    .map(|raw| resolve(raw, RefKind::Layer))
                    .collect::<Result<Vec<_>, _>>()?;
                let scene_id = match &scene_ref {
                    Some(raw) => resolve(raw, RefKind::Scene)?,
                    None => resolver
                        .scene_of_layer(&ids[0])
                        .map(str::to_string)
                        .ok_or_else(|| bad("The layers to save must belong to one scene."))?,
                };
                let scene = doc
                    .scenes
                    .iter()
                    .find(|s| s.id == scene_id)
                    .filter(|s| ids.iter().all(|id| s.layers.iter().any(|l| &l.id == id)))
                    .ok_or_else(|| bad("The layers to save must belong to one scene."))?;
                let envelope = copy_layers(doc, &scene_id, &ids).map_err(|e| bad(e.to_string()))?;
                (envelope, scene)
            } else if let Some(raw) = &scene_ref {
                let scene_id = resolve(raw, RefKind::Scene)?;
                let scene = doc
                    .scenes
                    .iter()
                    .find(|s| s.id == scene_id)
                    .ok_or_else(|| bad(format!("No scene {raw}.")))?;
                (
                    copy_scene(doc, &scene_id).map_err(|e| bad(e.to_string()))?,
                    scene,
                )
            } else {
                return Err(bad(
                    "Name what to save: layers:[\"title\",\"card\"] (one scene) or scene:\"s1\".",
                ));
            };
            let (kind, parts) = match &envelope {
                ClipboardEnvelope::Scene { contents, .. } => {
                    (PieceKind::Scene, contents.as_deref())
                }
                other => (PieceKind::Layers, Some(other)),
            };
            let (layers, roots, components, declared) = match parts {
                Some(ClipboardEnvelope::Layers {
                    layers,
                    roots,
                    components,
                    media,
                    ..
                }) => (
                    layers.clone(),
                    roots.clone(),
                    components.clone(),
                    media.clone(),
                ),
                _ => Default::default(),
            };
            let all: Vec<Layer> = layers
                .iter()
                .cloned()
                .chain(components.iter().flat_map(|c| c.layers.clone()))
                .collect();
            let root_names = layers
                .iter()
                .filter(|l| roots.iter().any(|r| r.id == l.id))
                .map(|l| l.name.clone())
                .collect();
            let length = match kind {
                PieceKind::Scene => scene.duration,
                PieceKind::Layers => layers_length(&layers),
            };
            let saved = pieces.save(SavePieceInput {
                name,
                description: text("description").unwrap_or_default(),
                kind,
                envelope: serde_json::to_value(&envelope).map_err(|e| bad(e.to_string()))?,
                canvas: PieceCanvas {
                    width: scene.width,
                    height: scene.height,
                },
                length,
                layer_names: root_names,
                layer_count: layers.len(),
                media: piece_media(&all, &declared),
                replace,
            })?;
            let words = format!(
                "Saved piece {}. Use it in any project: edit {{op:\"use_piece\", piece:\"{}\"}}.",
                piece_line(&saved.piece),
                saved.piece.name
            );
            answer(brief(&saved), words)
        }
        "rename" => {
            let name = text("name").ok_or_else(|| bad("pieces rename needs name."))?;
            let renamed = pieces.rename(&reference()?, &name)?;
            let words = format!("Piece is now \"{}\".", renamed.piece.name);
            answer(brief(&renamed), words)
        }
        "delete" => {
            let gone = pieces.delete(&reference()?)?;
            let words = format!(
                "Deleted piece \"{}\". Projects that already used it keep their copy.",
                gone.piece.name
            );
            answer(brief(&gone), words)
        }
        "export" => {
            let piece = pieces.find(&reference()?)?;
            let default = svc
                .config()
                .data_dir
                .join("agent")
                .join("out")
                .join("pieces");
            let mut out = match text("out") {
                None => default.join(file_name(&piece.piece.name)),
                Some(raw) if Path::new(&raw).is_absolute() => PathBuf::from(raw),
                Some(_) => {
                    return Err(bad(
                        "out must be an absolute path to the .kinopiece file or its folder.",
                    ));
                }
            };
            if out.extension().is_none_or(|e| e != "kinopiece") {
                out = out.join(file_name(&piece.piece.name));
            }
            if let Some(folder) = out.parent() {
                std::fs::create_dir_all(folder)?;
            }
            let made = pieces.export_to(&piece.id, &out)?;
            let missing = if made.missing.is_empty() {
                String::new()
            } else {
                format!(
                    " Missing from the library and left out: {}.",
                    made.missing.join(", ")
                )
            };
            let words = format!(
                "Wrote {} ({} bytes, {} media file{}).{missing} Import it elsewhere: project import {}",
                made.path.display(),
                made.bytes,
                made.media,
                if made.media == 1 { "" } else { "s" },
                made.path.display()
            );
            answer(serde_json::to_value(&made).unwrap_or_default(), words)
        }
        "import" => {
            let file = text("file")
                .filter(|f| Path::new(f).is_absolute())
                .ok_or_else(|| bad("file must be the absolute path of a .kinopiece file."))?;
            let made = pieces
                .import_checked(
                    Path::new(&file),
                    replace,
                    Some(svc.media()),
                    Some(&piece_media_check),
                )
                .await?;
            let words = format!(
                "Imported piece {}. Use it: edit {{op:\"use_piece\", piece:\"{}\"}}.",
                made.line, made.piece
            );
            answer(serde_json::to_value(&made).unwrap_or_default(), words)
        }
        other => Err(bad(format!(
            "pieces has no {other}: list, save, rename, delete, export, import."
        ))),
    }
}
