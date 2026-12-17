//! kino's font catalog of open-license foundry families (`backend/font-catalog.mjs`, foundry part):
//! `assets/foundry-fonts.json` lists each family with its faces, each one file at a pinned GitHub
//! commit with its SHA-256. A face is fetched the first time an edit names it (set_font, the caption
//! face), checked against that SHA-256 and its style, and kept as `<data>/fonts/faces/<sha256>.ttf`
//! with a face record `<data>/fonts/faces/<face key>.json` in the original's shape, so the original
//! and this app share them. The faces folder stays under 400 MB: past it the oldest font files go
//! first (the one just written stays), each with the record that names it.
//!
//! Downloads are off when kino runs with no outside connections (`no_outside`, KINO_NO_OUTSIDE=1)
//! or MOTION_FONT_DOWNLOADS=off; kept faces still work. Kept faces are registered by
//! `StageMedia::register_fonts` for every renderer, check and edit (`register_kept`).
//!
//! The Google (Fontsource) families of the original's catalog are not here.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use kino_text::{FontRegistrationMetadata, FontRegistry, FontStyle};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The largest font file fetched or kept (`MAX_FONT`).
const MAX_FONT: u64 = 30 * 1024 * 1024;
/// The largest catalog file read (`MAX_FOUNDRY`).
const MAX_FOUNDRY: u64 = 2 * 1024 * 1024;
/// The faces folder's limit (`MAX_FACE_CACHE`).
pub(crate) const MAX_FACE_CACHE: u64 = 400 * 1024 * 1024;
#[cfg_attr(test, allow(dead_code))]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// A foundry face is one subset that covers every character.
const SUBSET: &str = "latin";
const UNICODE_RANGE: &str = "U+0-10FFFF";
const LICENSE: &str = "OFL-1.1";

/// One face of a foundry family: its weight, style, commit-pinned URL and SHA-256.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FoundryFace {
    pub weight: u16,
    pub style: String,
    pub url: String,
    pub sha256: String,
}

/// A foundry family as `readFoundryFile` accepts it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FoundryFamily {
    pub id: String,
    pub family: String,
    pub version: String,
    pub category: Option<String>,
    pub classes: Vec<String>,
    pub license_details: Value,
    pub faces: Vec<FoundryFace>,
}

/// A face kept on this computer.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct KeptFace {
    pub id: String,
    pub family: String,
    pub weight: u16,
    pub style: String,
    /// The catalog source (`/api/fonts/fs-<id>--<version>--<weight>-<style>.ttf`).
    pub src: String,
    pub file: PathBuf,
}

fn valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 100
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// `^\d+\.\d+\.\d+(?:-[a-z0-9.-]+)?$`, with no `..`.
fn valid_version(version: &str) -> bool {
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && pre.is_none_or(|pre| {
            !pre.is_empty()
                && pre
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        })
        && !version.contains("..")
}

fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `[A-Za-z0-9_.-]+`
fn repo_part(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
}

/// JavaScript's encodeURIComponent.
fn encode_component(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `FOUNDRY_URL`: a commit-pinned raw.githubusercontent.com file.
fn foundry_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://raw.githubusercontent.com/") else {
        return false;
    };
    let mut parts = rest.splitn(4, '/');
    let (Some(owner), Some(repo), Some(commit), Some(file)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    repo_part(owner)
        && repo_part(repo)
        && is_hex(commit, 40)
        && !file.is_empty()
        && !file
            .chars()
            .any(|c| c == '?' || c == '#' || c.is_whitespace())
}

fn text_of(value: &Value, most: usize) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty() && t.len() <= most)
        .map(str::to_string)
}

/// The foundry file read into families (`readFoundryFile`); a refused row is left out.
fn read_foundry(raw: &Value) -> Vec<FoundryFamily> {
    let mut families = Vec::new();
    for row in raw["families"].as_array().into_iter().flatten() {
        let (Some(id), Some(version), Some(family)) = (
            row["id"].as_str().filter(|id| valid_id(id)),
            row["version"].as_str().filter(|v| valid_version(v)),
            text_of(&row["family"], 200),
        ) else {
            continue;
        };
        let license = &row["license"];
        let Some(text) = text_of(&license["text"], 200_000) else {
            continue;
        };
        if license["type"].as_str() != Some(LICENSE) {
            continue;
        }
        let source = row["source"].as_str().unwrap_or_default();
        let Some(repo) = source.strip_prefix("https://github.com/").filter(
            |repo| matches!(repo.split_once('/'), Some((o, r)) if repo_part(o) && repo_part(r)),
        ) else {
            continue;
        };
        let Some(commit) = row["commit"].as_str().filter(|c| is_hex(c, 40)) else {
            continue;
        };
        let mut faces: Vec<FoundryFace> = Vec::new();
        for face in row["faces"].as_array().into_iter().flatten() {
            let weight = face["weight"].as_f64().unwrap_or(0.0);
            let style = face["style"].as_str().unwrap_or_default();
            let bytes = face["bytes"].as_f64().unwrap_or(0.0);
            if weight.fract() != 0.0
                || !(1.0..=1000.0).contains(&weight)
                || !["normal", "italic"].contains(&style)
                || !(bytes > 0.0 && bytes <= MAX_FONT as f64)
            {
                continue;
            }
            let file: Vec<String> = face["file"]
                .as_str()
                .unwrap_or_default()
                .split('/')
                .map(encode_component)
                .collect();
            let url = format!(
                "https://raw.githubusercontent.com/{repo}/{commit}/{}",
                file.join("/")
            );
            let Some(sha256) = face["sha256"].as_str().filter(|s| is_hex(s, 64)) else {
                continue;
            };
            if !foundry_url(&url) {
                continue;
            }
            let weight = weight as u16;
            faces.retain(|f| !(f.weight == weight && f.style == style));
            faces.push(FoundryFace {
                weight,
                style: style.to_string(),
                url,
                sha256: sha256.to_string(),
            });
        }
        if faces.is_empty() {
            continue;
        }
        let classes = row["classes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| text_of(c, 24))
            .collect();
        families.push(FoundryFamily {
            id: id.to_string(),
            family,
            version: version.to_string(),
            category: text_of(&row["category"], 40),
            classes,
            license_details: json!({
                "type": LICENSE,
                "url": text_of(&license["url"], 1000),
                "attribution": text_of(&license["attribution"], 12_000),
                "text": text,
                "source": source,
            }),
            faces,
        });
    }
    families
}

type Stamp = (PathBuf, u64, Option<SystemTime>);

/// The foundry families, read once and again only when the file's size or modified time changes.
pub(crate) fn foundry(repo_root: Option<&Path>) -> Arc<Vec<FoundryFamily>> {
    static READ: Mutex<Option<(Stamp, Arc<Vec<FoundryFamily>>)>> = Mutex::new(None);
    let Some(file) = kino_platform::discover_asset("foundry-fonts.json", repo_root) else {
        return Arc::default();
    };
    let Ok(meta) = std::fs::metadata(&file) else {
        return Arc::default();
    };
    let stamp = (file.clone(), meta.len(), meta.modified().ok());
    let mut read = READ
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((seen, families)) = read.as_ref()
        && *seen == stamp
    {
        return Arc::clone(families);
    }
    let families = Arc::new(if meta.len() <= MAX_FOUNDRY {
        std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .map(|raw| read_foundry(&raw))
            .unwrap_or_default()
    } else {
        Vec::new()
    });
    *read = Some((stamp, Arc::clone(&families)));
    families
}

/// The foundry family with this name or id (case ignored).
pub(crate) fn family(repo_root: Option<&Path>, name: &str) -> Option<FoundryFamily> {
    let needle = name.trim().to_lowercase();
    foundry(repo_root)
        .iter()
        .find(|f| f.family.to_lowercase() == needle || f.id == needle)
        .cloned()
}

/// The face a request takes (`prepareFontPatches`): the style asked when the family has it, else
/// normal; then the nearest weight, the lighter one on a tie.
pub(crate) fn nearest(family: &FoundryFamily, weight: f64, style: &str) -> Option<(u16, String)> {
    let style = if family.faces.iter().any(|f| f.style == style) {
        style
    } else if family.faces.iter().any(|f| f.style == "normal") {
        "normal"
    } else {
        family.faces.first()?.style.as_str()
    };
    family
        .faces
        .iter()
        .filter(|f| f.style == style)
        .min_by(|a, b| {
            (f64::from(a.weight) - weight)
                .abs()
                .total_cmp(&(f64::from(b.weight) - weight).abs())
                .then(a.weight.cmp(&b.weight))
        })
        .map(|f| (f.weight, f.style.clone()))
}

/// `catalogFontSource`.
fn catalog_source(id: &str, version: &str, weight: u16, style: &str) -> String {
    format!("/api/fonts/fs-{id}--{version}--{weight}-{style}.ttf")
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn faces_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("fonts").join("faces")
}

/// The record's file name (`faceKey`): the SHA-256 of `JSON.stringify({id, version, weight,
/// style, subset})`.
fn face_key(id: &str, version: &str, weight: u16, style: &str) -> String {
    let text = |s: &str| serde_json::to_string(s).unwrap_or_default();
    sha256_hex(
        format!(
            "{{\"id\":{},\"version\":{},\"weight\":{weight},\"style\":{},\"subset\":{}}}",
            text(id),
            text(version),
            text(style),
            text(SUBSET)
        )
        .as_bytes(),
    )
}

/// A face record as `verifyCachedRecord` accepts it, with its font file; the file's SHA-256 is
/// checked once per size and modified time in this process.
fn kept_from(dir: &Path, record: &Value) -> Option<KeptFace> {
    let catalog_id = record["catalogId"].as_str().filter(|id| valid_id(id))?;
    let version = record["version"].as_str().filter(|v| valid_version(v))?;
    let weight = record["weight"]
        .as_u64()
        .filter(|w| (1..=1000).contains(w))? as u16;
    let style = record["style"]
        .as_str()
        .filter(|s| ["normal", "italic"].contains(s))?;
    let subset = record["subset"].as_str()?;
    let family = text_of(&record["family"], 200)?;
    let hash = record["hash"].as_str().filter(|h| is_hex(h, 64))?;
    let id = record["id"].as_str()?;
    if id != format!("{catalog_id}/{version}/{weight}/{style}/{subset}") {
        return None;
    }
    let file = dir.join(format!("{hash}.ttf"));
    let meta = std::fs::metadata(&file).ok().filter(|m| m.is_file())?;
    if meta.len() == 0 || meta.len() > MAX_FONT {
        return None;
    }
    static CHECKED: OnceLock<Mutex<HashSet<Stamp>>> = OnceLock::new();
    let stamp = (file.clone(), meta.len(), meta.modified().ok());
    let checked = CHECKED.get_or_init(Mutex::default);
    let seen = checked
        .lock()
        .map(|set| set.contains(&stamp))
        .unwrap_or(false);
    if !seen {
        if sha256_hex(&std::fs::read(&file).ok()?) != hash {
            return None;
        }
        if let Ok(mut set) = checked.lock() {
            if set.len() >= 4096 {
                set.clear();
            }
            set.insert(stamp);
        }
    }
    Some(KeptFace {
        id: id.to_string(),
        family,
        weight,
        style: style.to_string(),
        src: catalog_source(catalog_id, version, weight, style),
        file,
    })
}

/// A faces folder's listing, keyed by the folder's modified time.
type Listing = (Option<SystemTime>, Arc<Vec<KeptFace>>);

/// Every kept face (`cachedEntries`), listed again only when the folder changes.
fn kept_faces(data_dir: &Path) -> Arc<Vec<KeptFace>> {
    static LISTED: OnceLock<Mutex<HashMap<PathBuf, Listing>>> = OnceLock::new();
    let dir = faces_dir(data_dir);
    let Ok(meta) = std::fs::metadata(&dir) else {
        return Arc::default();
    };
    let modified = meta.modified().ok();
    let listed = LISTED.get_or_init(Mutex::default);
    if let Some((seen, faces)) = listed.lock().ok().and_then(|l| l.get(&dir).cloned())
        && seen == modified
    {
        return faces;
    }
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            name.strip_suffix(".json")
                .is_some_and(|stem| is_hex(stem, 64))
        })
        .collect();
    names.sort();
    let faces: Arc<Vec<KeptFace>> = Arc::new(
        names
            .iter()
            .filter_map(|name| {
                let record: Value =
                    serde_json::from_slice(&std::fs::read(dir.join(name)).ok()?).ok()?;
                kept_from(&dir, &record)
            })
            .collect(),
    );
    if let Ok(mut l) = listed.lock() {
        if l.len() >= 16 {
            l.clear();
        }
        l.insert(dir, (modified, Arc::clone(&faces)));
    }
    faces
}

/// Adds the kept catalog faces of `families` (case ignored) and of the catalog `sources` a
/// project's layers name (`loadInto`). A face the registry holds already stays as it is.
pub(crate) fn register_kept(
    fonts: &mut FontRegistry,
    data_dir: &Path,
    families: &BTreeSet<String>,
    sources: &BTreeSet<String>,
) {
    if families.is_empty() && sources.is_empty() {
        return;
    }
    let faces = kept_faces(data_dir);
    if faces.is_empty() {
        return;
    }
    let held: HashSet<String> = fonts.entries().into_iter().map(|e| e.id).collect();
    for face in faces.iter() {
        let wanted = sources.contains(&face.src)
            || families
                .iter()
                .any(|f| f.eq_ignore_ascii_case(&face.family));
        if wanted && !held.contains(&face.id) {
            let _ = fonts.register_file(&face.file, metadata_of(face));
        }
    }
}

fn metadata_of(face: &KeptFace) -> FontRegistrationMetadata {
    FontRegistrationMetadata {
        id: Some(face.id.clone()),
        family: Some(face.family.clone()),
        weight: Some(f64::from(face.weight)),
        style: Some(if face.style == "italic" {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        }),
        source: Some(face.src.clone()),
        subset: Some(SUBSET.to_string()),
        default_subset: Some(SUBSET.to_string()),
        ..FontRegistrationMetadata::default()
    }
}

/// Adds one kept face to a registry built before it was fetched.
pub(crate) fn register_face(fonts: &mut FontRegistry, face: &KeptFace) {
    if !fonts.entries().iter().any(|e| e.id == face.id) {
        let _ = fonts.register_file(&face.file, metadata_of(face));
    }
}

/// Whether this app may fetch fonts: not with no outside connections, nor MOTION_FONT_DOWNLOADS=off.
pub(crate) fn downloads_on(svc: &crate::AgentService) -> bool {
    !crate::inspire::is_offline(svc)
        && std::env::var("MOTION_FONT_DOWNLOADS").as_deref() != Ok("off")
}

/// The face kept for this family, weight and style, when its record and file check out.
fn kept_face(
    data_dir: &Path,
    family: &FoundryFamily,
    weight: u16,
    style: &str,
) -> Option<KeptFace> {
    let dir = faces_dir(data_dir);
    let key = face_key(&family.id, &family.version, weight, style);
    let record: Value =
        serde_json::from_slice(&std::fs::read(dir.join(format!("{key}.json"))).ok()?).ok()?;
    kept_from(&dir, &record)
        .filter(|face| face.src == catalog_source(&family.id, &family.version, weight, style))
}

/// The face of `family` at exactly `weight` and `style` (`ensureFace`): the kept one, else fetched
/// from its commit-pinned file when downloads are on.
pub(crate) async fn ensure_face(
    data_dir: &Path,
    family: &FoundryFamily,
    weight: u16,
    style: &str,
    downloads: bool,
) -> Result<KeptFace, String> {
    let Some(face) = family
        .faces
        .iter()
        .find(|f| f.weight == weight && f.style == style)
    else {
        return Err(format!(
            "Font {} does not have weight {weight} {style}.",
            family.family
        ));
    };
    if let Some(kept) = kept_face(data_dir, family, weight, style) {
        return Ok(kept);
    }
    if !downloads {
        return Err(format!(
            "Font {} needs an uncached subset and downloads are disabled.",
            family.family
        ));
    }
    let bytes = request(&face.url, MAX_FONT, "Font download").await?;
    let data_dir = data_dir.to_path_buf();
    let family = family.clone();
    let face = face.clone();
    tokio::task::spawn_blocking(move || write_face(&data_dir, &family, &face, bytes))
        .await
        .map_err(|e| e.to_string())?
}

/// set_font naming a family of the catalog that no face here has (`prepareFontPatches`): each
/// named layer's face (the op's weight and style, else the layer's, else 400 normal; the style
/// asked when the family has it, then the nearest weight) is kept or fetched and added to `fonts`.
/// The op comes back with the catalog's family name and the face's catalog source
/// (`catalogSource`, set as the layers' fontSource), or None when this is not a catalog family.
pub(crate) async fn prepare_set_font(
    svc: &crate::AgentService,
    doc: &kino_schema::Document,
    op: &Value,
    fonts: &mut FontRegistry,
) -> Result<Option<Value>, String> {
    let Some(name) = ["family", "fontFamily", "font"]
        .iter()
        .find_map(|key| op.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return Ok(None);
    };
    let here = fonts.entries().iter().any(|entry| {
        std::iter::once(&entry.family)
            .chain(&entry.aliases)
            .any(|n| n.eq_ignore_ascii_case(name))
    });
    if here {
        return Ok(None);
    }
    let Some(family) = family(svc.config().repo_root.as_deref(), name) else {
        return Ok(None);
    };
    let mut ids: Vec<&str> = op
        .get("layerIds")
        .and_then(Value::as_array)
        .map(|ids| ids.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if let Some(id) = op.get("layerId").and_then(Value::as_str) {
        ids.push(id);
    }
    let layers = doc.scenes.iter().flat_map(|s| &s.layers);
    let mut wanted: Vec<(f64, String)> = Vec::new();
    for id in ids {
        let layer = layers.clone().find(|l| l.id == id);
        let weight = op
            .get("weight")
            .and_then(Value::as_f64)
            .or_else(|| layer.map(|l| l.font_weight).filter(|w| *w > 0.0))
            .unwrap_or(400.0);
        let style = op
            .get("style")
            .and_then(Value::as_str)
            .map(str::to_ascii_lowercase)
            .or_else(|| {
                layer.map(|l| {
                    serde_json::to_value(l.font_style)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_else(|| "normal".into())
                })
            })
            .unwrap_or_else(|| "normal".into());
        wanted.push((weight, style));
    }
    if wanted.is_empty() {
        wanted.push((400.0, "normal".into()));
    }
    let mut source = None;
    for (weight, style) in wanted {
        let Some((weight, style)) = nearest(&family, weight, &style) else {
            continue;
        };
        let face = ensure_face(
            &svc.config().data_dir,
            &family,
            weight,
            &style,
            downloads_on(svc),
        )
        .await?;
        register_face(fonts, &face);
        source.get_or_insert(face.src);
    }
    let mut op = op.clone();
    op["family"] = json!(family.family);
    if let Some(source) = source {
        op["catalogSource"] = json!(source);
    }
    Ok(Some(op))
}

/// Checks a fetched face and keeps it (`fetchSubset`, `verifyFont`, `writeFace`, `pruneFaces`).
fn write_face(
    data_dir: &Path,
    family: &FoundryFamily,
    face: &FoundryFace,
    bytes: Vec<u8>,
) -> Result<KeptFace, String> {
    let hash = sha256_hex(&bytes);
    if hash != face.sha256 {
        return Err("Font download did not match the catalog's checksum.".into());
    }
    // The weight class written inside the file is not checked: the catalog's weight is used.
    let entry = FontRegistry::new()
        .register_bytes(
            bytes.clone(),
            FontRegistrationMetadata {
                id: Some("catalog-validation".into()),
                family: Some(family.family.clone()),
                weight: Some(f64::from(face.weight)),
                ..FontRegistrationMetadata::default()
            },
        )
        .map_err(|e| format!("Downloaded font could not be read: {e}"))?;
    let read_style = if entry.style == FontStyle::Italic {
        "italic"
    } else {
        "normal"
    };
    if read_style != face.style {
        return Err("Downloaded font style did not match the requested face.".into());
    }
    let dir = faces_dir(data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("kino could not keep the font: {e}"))?;
    let file = dir.join(format!("{hash}.ttf"));
    let same = std::fs::read(&file).is_ok_and(|old| sha256_hex(&old) == hash);
    if !same {
        atomic_write(&file, &bytes)?;
    }
    let src = catalog_source(&family.id, &family.version, face.weight, &face.style);
    let id = format!(
        "{}/{}/{}/{}/{SUBSET}",
        family.id, family.version, face.weight, face.style
    );
    let mut record = json!({
        "id": id,
        "catalogId": family.id,
        "family": family.family,
        "weight": face.weight,
        "style": face.style,
        "src": src,
        "url": format!("/api/fonts/fs-cache-{hash}.ttf"),
        "subset": SUBSET,
        "defaultSubset": SUBSET,
        "unicodeRange": UNICODE_RANGE,
        "license": LICENSE,
        "licenseDetails": family.license_details,
        "version": family.version,
        "hash": hash,
    });
    if let Some(category) = &family.category {
        record["category"] = json!(category);
    }
    if !family.classes.is_empty() {
        record["classes"] = json!(family.classes);
    }
    let key = face_key(&family.id, &family.version, face.weight, &face.style);
    atomic_write(
        &dir.join(format!("{key}.json")),
        &serde_json::to_vec(&record).map_err(|e| e.to_string())?,
    )?;
    prune_faces(&dir, &hash, MAX_FACE_CACHE);
    Ok(KeptFace {
        id,
        family: family.family.clone(),
        weight: face.weight,
        style: face.style.clone(),
        src,
        file,
    })
}

/// Written whole to a temporary file, readable only by this user, then renamed.
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write as _;
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let written = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut out = options.open(&temp)?;
        out.write_all(bytes)?;
        out.sync_all()?;
        std::fs::rename(&temp, path)
    })();
    written.map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        format!("kino could not keep the font: {e}")
    })
}

/// The faces folder stays under `limit`: past it the oldest font files (by modified time) go,
/// each with the face record that names it; `keep` (the face just written) stays (`pruneFaces`).
fn prune_faces(dir: &Path, keep: &str, limit: u64) {
    let names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    let mut files: Vec<(SystemTime, u64, String)> = names
        .iter()
        .filter_map(|name| {
            let hash = name.strip_suffix(".ttf").filter(|h| is_hex(h, 64))?;
            let meta = std::fs::metadata(dir.join(name))
                .ok()
                .filter(|m| m.is_file())?;
            Some((meta.modified().ok()?, meta.len(), hash.to_string()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
    if total <= limit {
        return;
    }
    files.sort_by_key(|(time, _, _)| *time);
    let mut doomed = HashSet::new();
    for (_, size, hash) in files {
        if total <= limit {
            break;
        }
        if hash != keep {
            total = total.saturating_sub(size);
            doomed.insert(hash);
        }
    }
    for name in names
        .iter()
        .filter(|n| n.strip_suffix(".json").is_some_and(|stem| is_hex(stem, 64)))
    {
        let record: Option<Value> = std::fs::read(dir.join(name))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        if record.is_some_and(|r| r["hash"].as_str().is_some_and(|h| doomed.contains(h))) {
            let _ = std::fs::remove_file(dir.join(name));
        }
    }
    for hash in doomed {
        let _ = std::fs::remove_file(dir.join(format!("{hash}.ttf")));
    }
}

/// The bytes at a catalog URL (`request`): https to raw.githubusercontent.com only for a
/// commit-pinned file, 15 s, no redirects, at most `most` bytes.
async fn request(url: &str, most: u64, label: &str) -> Result<Vec<u8>, String> {
    if !foundry_url(url) {
        return Err("The font catalog request target is not allowed.".into());
    }
    fetch(url, most, label).await
}

/// Tests reach the stub font host only.
#[cfg(test)]
async fn fetch(url: &str, _most: u64, label: &str) -> Result<Vec<u8>, String> {
    tests::FONT_HOST
        .lock()
        .ok()
        .and_then(|host| host.as_ref()?.get(url).cloned())
        .ok_or_else(|| format!("{label} request failed (404)."))
}

#[cfg(not(test))]
async fn fetch(url: &str, most: u64, label: &str) -> Result<Vec<u8>, String> {
    {
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("{label} request failed: {e}"))?;
        let timed_out = |e: &reqwest::Error| {
            if e.is_timeout() {
                format!("{label} request timed out.")
            } else {
                format!("{label} request failed: {e}")
            }
        };
        let mut response = client
            .get(url)
            .header(
                "accept",
                "application/json, font/ttf, application/octet-stream",
            )
            .send()
            .await
            .map_err(|e| timed_out(&e))?;
        if !response.status().is_success() {
            return Err(format!(
                "{label} request failed ({}).",
                response.status().as_u16()
            ));
        }
        if response.content_length().is_some_and(|n| n > most) {
            return Err(format!("{label} response exceeded the size limit."));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| timed_out(&e))? {
            bytes.extend_from_slice(&chunk);
            if bytes.len() as u64 > most {
                return Err(format!("{label} response exceeded the size limit."));
            }
        }
        Ok(bytes)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The stub font host: URL to bytes. Tests never reach the network.
    pub(crate) static FONT_HOST: Mutex<Option<HashMap<String, Vec<u8>>>> = Mutex::new(None);

    #[test]
    fn foundry_rows_take_the_originals_checks_and_url() {
        let raw = json!({ "families": [
            { "id": "absans", "family": "Absans", "version": "1.0.0", "source": "https://github.com/o/r",
              "commit": "e1ba5d9a00000000000000000000000000000000", "category": "sans-serif",
              "license": { "type": "OFL-1.1", "text": "OFL", "url": "https://x" },
              "faces": [
                { "weight": 400, "style": "normal", "file": "fonts/Absans Regular.otf", "bytes": 10, "sha256": "a".repeat(64) },
                { "weight": 700, "style": "oblique", "file": "b.otf", "bytes": 10, "sha256": "a".repeat(64) }
              ] },
            { "id": "closed", "family": "Closed", "version": "1.0.0", "source": "https://github.com/o/r",
              "commit": "e1ba5d9a00000000000000000000000000000000",
              "license": { "type": "Proprietary", "text": "no" },
              "faces": [{ "weight": 400, "style": "normal", "file": "c.otf", "bytes": 10, "sha256": "a".repeat(64) }] }
        ] });
        let families = read_foundry(&raw);
        assert_eq!(families.len(), 1);
        assert_eq!(families[0].faces.len(), 1);
        assert_eq!(
            families[0].faces[0].url,
            "https://raw.githubusercontent.com/o/r/e1ba5d9a00000000000000000000000000000000/fonts/Absans%20Regular.otf"
        );
        // The record name the original writes for this face.
        assert_eq!(
            face_key("absans", "1.0.0", 400, "normal"),
            sha256_hex(
                br#"{"id":"absans","version":"1.0.0","weight":400,"style":"normal","subset":"latin"}"#
            )
        );
        assert_eq!(
            nearest(&families[0], 700.0, "italic"),
            Some((400, "normal".into()))
        );
    }
}
