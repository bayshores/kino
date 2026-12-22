//! The 3D models GPU programs read (`models: {bust: "<name, code or src>"}` in an op): the media
//! file each one names, and that file as the renderer draws it (`kino_render_gpu::BakedModel`).
//!
//! Baking takes seconds, so its result is kept on disk: `<data>/cache/models/<key>.model`, the
//! key being the file's id, size, modified time and the bake version. All of them together stay
//! under BAKED_BYTES; the least recently used go first.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kino_geom::mesh::{MeshKind, read_mesh};
use kino_render_gpu::model_bake::{BAKE_VERSION, BakedModel, CELLS, bake_model};
use kino_store::agent_state::AgentCodes;
use kino_store::{MediaLibrary, MediaRecord, parse_media_source};
use serde_json::{Value, json};

use crate::track_op::{cache_key, file_stamp};

/// All baked models together: a scan is about 12 MB.
const BAKED_BYTES: u64 = 512 * 1024 * 1024;

/// How a baked model is known to the renderer: a number for the file as it is now.
pub(crate) type KnownModel = (u64, Arc<BakedModel>);

fn is_model(record: &MediaRecord) -> bool {
    let ending = record.id.rsplit('.').next().unwrap_or_default();
    MeshKind::of_ending(ending).is_some()
        || (record.mime.as_deref()).is_some_and(|mime| mime.starts_with("model/"))
}

fn src_of(record: &MediaRecord) -> String {
    let own = format!("/api/media/{}", record.id);
    record.src.clone().unwrap_or(own)
}

/// Whether `asked` is the record's file name, with or without its ending.
fn is_called(record: &MediaRecord, asked: &str) -> bool {
    let name = record.name.as_deref().unwrap_or_default();
    let stem = Path::new(name).file_stem().and_then(|stem| stem.to_str());
    name.eq_ignore_ascii_case(asked) || stem.is_some_and(|stem| stem.eq_ignore_ascii_case(asked))
}

fn find(library: &MediaLibrary, codes: &AgentCodes, asked: &str) -> Result<String, String> {
    let asked = asked.trim();
    let coded = (codes.by_id.iter()).find(|(_, code)| code.eq_ignore_ascii_case(asked));
    let id = match coded {
        Some((id, _)) => parse_media_source(id).map_or_else(|| id.clone(), |media| media.id),
        None => parse_media_source(asked).map_or_else(|| asked.to_string(), |media| media.id),
    };
    // A src or a code is one file; only a name looks through the library.
    let known = kino_store::is_valid_media_id(&id)
        .then(|| library.read_record(&id).ok().flatten())
        .flatten();
    let found = match known {
        Some(record) => record,
        None => {
            let records = library.read_all_records().unwrap_or_default();
            let named = |model: bool| {
                (records.iter()).find(|r| is_called(r, asked) && is_model(r) == model)
            };
            match named(true).or_else(|| named(false)) {
                Some(record) => record.clone(),
                None => {
                    let have: Vec<&str> = (records.iter())
                        .filter(|r| is_model(r))
                        .filter_map(|r| r.name.as_deref())
                        .take(6)
                        .collect();
                    let have = match have.is_empty() {
                        true => "no 3D model is imported yet".to_string(),
                        false => format!("imported 3D models: {}", have.join(", ")),
                    };
                    return Err(format!(
                        "no media \"{asked}\"; {have}. Import one with project {{action:\"import\", file:\"<path>\"}} (a .glb, .stl or .obj file)."
                    ));
                }
            }
        }
    };
    if !is_model(&found) {
        return Err(format!(
            "\"{asked}\" is not a 3D model ({}); give a .glb, .stl or .obj file.",
            found.mime.as_deref().unwrap_or("another kind of file")
        ));
    }
    Ok(src_of(&found))
}

/// Writes every model an op names, at any depth, as its media src.
pub(crate) fn resolve_models(
    library: &MediaLibrary,
    codes: &AgentCodes,
    op: &mut Value,
) -> Result<(), String> {
    match op {
        Value::Array(list) => {
            (list.iter_mut()).try_for_each(|one| resolve_models(library, codes, one))
        }
        Value::Object(fields) => {
            for (key, value) in fields {
                match value {
                    Value::Object(files) if key == "models" => {
                        for (name, file) in files {
                            if let Some(asked) = file.as_str() {
                                let src = find(library, codes, asked)
                                    .map_err(|why| format!("models.{name}: {why}"))?;
                                *file = json!(src);
                            }
                        }
                    }
                    _ => resolve_models(library, codes, value)?,
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The number that stands for the media file `src` as it is now.
pub(crate) fn model_id(library: &MediaLibrary, src: &str) -> Result<(u64, PathBuf), String> {
    let media = parse_media_source(src)
        .ok_or_else(|| format!("\"{src}\" is not a file in kino's media library"))?;
    let path = library.media_path(&media.id);
    let (size, modified) = file_stamp(&path);
    if size == 0 {
        return Err(format!("{src} is missing from kino's media library"));
    }
    let key = cache_key(&json!([media.id, size, modified.to_string(), BAKE_VERSION]));
    let number = u64::from_str_radix(&key[..16], 16).map_err(|e| e.to_string())?;
    let data_dir = library.media_root().parent().unwrap_or(Path::new("."));
    let kept = data_dir
        .join("cache/models")
        .join(key)
        .with_extension("model");
    Ok((number, kept))
}

/// The model file `src` ready to draw: kept from before, or read and baked now.
pub(crate) fn baked_model(library: &MediaLibrary, src: &str) -> Result<KnownModel, String> {
    let (number, kept) = model_id(library, src)?;
    let known = std::fs::read(&kept)
        .ok()
        .and_then(|bytes| BakedModel::from_bytes(&bytes));
    if let Some(model) = known {
        // Its use is what decides which file goes first.
        let _ = std::fs::File::options()
            .append(true)
            .open(&kept)
            .and_then(|file| file.set_modified(std::time::SystemTime::now()));
        return Ok((number, Arc::new(model)));
    }
    let id = parse_media_source(src)
        .map(|media| media.id)
        .unwrap_or_default();
    let unreadable = |why: String| format!("{src} could not be read as a 3D model: {why}");
    let bytes = std::fs::read(library.media_path(&id)).map_err(|e| unreadable(e.to_string()))?;
    let kind = MeshKind::of_ending(id.rsplit('.').next().unwrap_or_default())
        .ok_or_else(|| unreadable("it is not a .glb, .stl or .obj file".into()))?;
    let mesh = read_mesh(&bytes, kind).map_err(unreadable)?;
    let model = bake_model(&mesh, CELLS).map_err(unreadable)?;
    // A model that cannot be kept is baked again next time; it still draws now.
    let _ = keep(&kept, &model.to_bytes());
    Ok((number, Arc::new(model)))
}

fn keep(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let partial = path.with_extension(format!("{}.part", std::process::id()));
    std::fs::write(&partial, bytes)?;
    std::fs::rename(&partial, path)?;
    trim(folder, path, BAKED_BYTES);
    Ok(())
}

/// Deletes the files used longest ago until the rest fit in `limit`.
fn trim(folder: &Path, keep: &Path, limit: u64) {
    let mut files: Vec<_> = (std::fs::read_dir(folder).into_iter().flatten().flatten())
        .filter_map(|entry| {
            let facts = entry.metadata().ok()?;
            Some((facts.modified().ok()?, entry.path(), facts.len()))
        })
        .collect();
    files.sort();
    let mut total: u64 = files.iter().map(|file| file.2).sum();
    for (_, path, size) in files {
        if total <= limit {
            break;
        }
        if path != keep && std::fs::remove_file(&path).is_ok() {
            total -= size;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The agent's path: import a model, name it in an edit, and see it stand there.
    #[tokio::test]
    async fn an_agent_puts_a_model_in_a_program() {
        use crate::types::{CallerContext, ServiceConfig, ToolVerb};
        use base64::Engine;

        let _perf = crate::tests::perf_gate().read().await;
        let dir = std::env::temp_dir().join(format!("kino-model-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let svc =
            crate::AgentService::open(ServiceConfig::new(dir.join("data"))).expect("a service");
        let call = async |verb, input: Value| {
            Box::pin(svc.call(verb, input, CallerContext::default()))
                .await
                .expect("an answer")
        };
        let made = call(
            ToolVerb::Project,
            json!({ "action": "create", "name": "model" }),
        );
        let project = made.await.data["project"].as_str().expect("id").to_string();
        let [cube, note] = ["cube.glb", "note.png"].map(|name| dir.join(name));
        std::fs::write(&cube, crate::model_files::cube_glb(None, None)).expect("a model");
        image::RgbaImage::new(8, 8).save(&note).expect("a picture");
        let mut src = String::new();
        for file in [&note, &cube] {
            let input = json!({ "action": "import", "project": project, "file": file });
            let answer = call(ToolVerb::Project, input).await;
            src = answer.data["media"]["src"].as_str().expect("a src").into();
        }
        let edit = async |op: Value| {
            let input = json!({ "project": project, "ops": [op] });
            call(ToolVerb::Edit, input).await
        };
        let card = json!({ "op": "add_layer", "layerType": "rectangle", "name": "card",
            "properties": { "x": 0, "y": 0, "width": 1920, "height": 1080 } });
        edit(card).await;

        let code = "//! model thing\n//! param tall 0..1000 = 400\nfn solid(p: vec3f) -> f32 { return thing_solid(p - vec3f(960.0, 540.0, 300.0), tall); }\nfn look(s: Spot) -> vec4f { return vec4f(thing_color(s.pos - vec3f(960.0, 540.0, 300.0), tall), 1.0); }\nfn sky(dir: vec3f) -> vec4f { return vec4f(0.0, 0.0, 0.0, 1.0); }";
        let program = |models: Value| {
            json!({ "op": "add_animation", "layer": "card", "effect": "program", "start": 0,
                "duration": 2, "name": "stands", "code": code, "models": models })
        };
        for (models, says) in [
            (json!({}), "reads the 3D model `thing`"),
            (json!({ "thing": "moon" }), "(a .glb, .stl or .obj file)"),
            (json!({ "thing": "note.png" }), "is not a 3D model"),
            (
                json!({ "thing": "cube", "extra": "cube" }),
                "//! model extra",
            ),
        ] {
            let answer = edit(program(models)).await;
            assert!(!answer.ok && answer.text.contains(says), "{}", answer.text);
        }
        let saved = edit(program(json!({ "thing": "Cube" }))).await;
        assert!(saved.ok, "{}", saved.text);
        let entry = svc.store().get_project_readonly(&project).await;
        let doc = &entry.expect("read").expect("kept").document;
        let kept = serde_json::to_value(&doc.scenes[0].layers[0].animations[0]).expect("json");
        assert_eq!(kept["models"], json!({ "thing": src }));
        let id = parse_media_source(&src).expect("an id").id;
        assert!(kino_store::document_media_ids(doc).contains(&id));

        // How many pixels of a small frame are the cube's own red.
        let red = async || {
            let input = json!({ "project": project, "mode": "frame", "t": 0.5, "width": 320 });
            let look = call(ToolVerb::Look, input).await;
            let png = (base64::engine::general_purpose::STANDARD)
                .decode(look.data["images"][0]["data"].as_str().expect("a picture"))
                .expect("base64");
            let picture = image::load_from_memory(&png).expect("png").to_rgba8();
            (picture.pixels())
                .filter(|p| p[0] > 120 && p[1] < 60 && p[2] < 60)
                .count() as f64
        };
        let small = red().await;
        assert!(small > 500.0, "the cube is there: {small}");
        let taller = json!({ "op": "update_animation", "layer": "card", "animation": "stands",
            "properties": { "params": { "tall": 800 } } });
        assert!(edit(taller).await.ok);
        let grown = red().await / small;
        assert!(
            (4.0..7.0).contains(&grown),
            "twice as tall, and its front nearer: {grown}"
        );

        // A file that no longer reads is a program error with its reason, not a blank.
        std::fs::write(svc.media().media_path(&id), "not a model").expect("spoiled");
        let check = call(ToolVerb::Check, json!({ "project": project })).await;
        assert!(
            check.text.contains("program_error") && check.text.contains("could not be read"),
            "{}",
            check.text
        );
        std::fs::remove_dir_all(&dir).expect("removed");
    }

    #[test]
    fn the_oldest_baked_models_go_first() {
        let folder =
            std::env::temp_dir().join(format!("kino-models-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&folder).expect("folder");
        let file = |name: &str| folder.join(name);
        for (age, name) in ["c.model", "b.model", "a.model"].iter().enumerate() {
            std::fs::write(file(name), [0; 100]).expect("written");
            let then = std::time::SystemTime::now() - std::time::Duration::from_secs(age as u64);
            let opened = std::fs::File::options().append(true).open(file(name));
            (opened.expect("opened").set_modified(then)).expect("dated");
        }
        trim(&folder, &file("a.model"), 200);
        assert!(file("a.model").exists() && file("c.model").exists());
        assert!(!file("b.model").exists());
        std::fs::remove_dir_all(&folder).expect("removed");
    }
}
