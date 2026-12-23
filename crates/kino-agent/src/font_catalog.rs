//! Open-license foundry font catalog:
//! `assets/foundry-fonts.json` lists each family with its faces, each one file at a pinned GitHub
//! commit with its SHA-256. A face is fetched the first time an edit names it (set_font, the caption
//! face), checked against that SHA-256 and its style, and kept as `<data>/fonts/faces/<sha256>.ttf`
//! with a face metadata record `<data>/fonts/faces/<face key>.json`. The faces folder stays
//! under 400 MB: past it the oldest font files go
//! first (the one just written stays), each with the record that names it.
//!
//! Downloads are off when kino runs with no outside connections (`no_outside`, KINO_NO_OUTSIDE=1)
//! or MOTION_FONT_DOWNLOADS=off; kept faces still work. Kept faces are registered by
//! `StageMedia::register_fonts` for every renderer, check and edit (`register_kept`).
//!
//! The Google (Fontsource) families of the catalog (`crate::fontsource`) are kept the same way,
//! one face file per Unicode subset the layer's text uses.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use kino_text::{FontRegistrationMetadata, FontRegistry, FontStyle};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The largest font file fetched or kept (`MAX_FONT`).
const MAX_FONT: u64 = 30 * 1024 * 1024;
/// The largest catalog file read (`MAX_FOUNDRY`).
const MAX_FOUNDRY: u64 = 2 * 1024 * 1024;
/// The faces folder's limit (`MAX_FACE_CACHE`).
pub(crate) const MAX_FACE_CACHE: u64 = 400 * 1024 * 1024;
/// A foundry face is one subset that covers every character.
const SUBSET: &str = "latin";
const UNICODE_RANGE: &str = "U+0-10FFFF";
const LICENSE: &str = "OFL-1.1";

/// A catalog family's faces (`detail`): a foundry family or a Google one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Detail {
    pub id: String,
    pub family: String,
    pub version: String,
    pub def_subset: String,
    /// Each face: its weight, style and Unicode subsets.
    pub variants: Vec<(u16, String, Vec<String>)>,
    pub unicode_range: BTreeMap<String, String>,
    pub license: String,
    pub license_details: Option<Value>,
    pub category: Option<String>,
    pub classes: Vec<String>,
    /// A foundry family's commit-pinned face files; empty for a Google family.
    pub foundry: Vec<FoundryFace>,
}

impl Detail {
    pub(crate) fn from_foundry(family: &FoundryFamily) -> Self {
        Self {
            id: family.id.clone(),
            family: family.family.clone(),
            version: family.version.clone(),
            def_subset: SUBSET.into(),
            variants: family
                .faces
                .iter()
                .map(|f| (f.weight, f.style.clone(), vec![SUBSET.to_string()]))
                .collect(),
            unicode_range: [(SUBSET.to_string(), UNICODE_RANGE.to_string())].into(),
            license: LICENSE.into(),
            license_details: Some(family.license_details.clone()),
            category: family.category.clone(),
            classes: family.classes.clone(),
            foundry: family.faces.clone(),
        }
    }

    /// A Google family's detail as the original keeps it (`details/<id>--<version>.json`).
    pub(crate) fn from_value(value: &Value) -> Result<Self, String> {
        let invalid = || "Fontsource returned incomplete family metadata.".to_string();
        let id = value["id"]
            .as_str()
            .filter(|id| valid_id(id))
            .ok_or_else(invalid)?;
        let version = value["version"]
            .as_str()
            .filter(|v| valid_version(v))
            .ok_or_else(invalid)?;
        let mut variants = Vec::new();
        for (weight, styles) in value["variants"].as_object().ok_or_else(invalid)? {
            let Ok(weight) = weight.parse::<u16>() else {
                continue;
            };
            for style in ["normal", "italic"] {
                let subsets: Vec<String> = styles[style]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                if !subsets.is_empty() {
                    variants.push((weight, style.to_string(), subsets));
                }
            }
        }
        variants.sort_by_key(|(w, s, _)| (*w, s != "normal"));
        let unicode_range = value["unicodeRange"]
            .as_object()
            .ok_or_else(invalid)?
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
            .collect();
        Ok(Self {
            id: id.into(),
            family: crate::fontsource::safe_text(&value["family"], 200),
            version: version.into(),
            def_subset: value["defSubset"].as_str().unwrap_or_default().into(),
            variants,
            unicode_range,
            license: value["license"].as_str().unwrap_or_default().into(),
            license_details: Some(value["licenseDetails"].clone()).filter(Value::is_object),
            category: value["category"].as_str().map(str::to_string),
            classes: value["classes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            foundry: Vec::new(),
        })
    }
}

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

/// A face kept on this computer (one Unicode subset of it).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct KeptFace {
    pub id: String,
    pub catalog_id: String,
    pub version: String,
    pub family: String,
    pub weight: u16,
    pub style: String,
    pub subset: String,
    pub default_subset: String,
    pub unicode_range: String,
    /// "OFL-1.1", "Apache-2.0", or "" when the catalog named none.
    pub license: String,
    /// The catalog source (`/api/fonts/fs-<id>--<version>--<weight>-<style>.ttf`).
    pub src: String,
    pub file: PathBuf,
}

pub(crate) fn valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 100
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// `^\d+\.\d+\.\d+(?:-[a-z0-9.-]+)?$`, with no `..`.
pub(crate) fn valid_version(version: &str) -> bool {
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

/// Percent-encodes a URI component string.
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
pub(crate) fn nearest(family: &Detail, weight: f64, style: &str) -> Option<(u16, String)> {
    let faces = || family.variants.iter().filter(|(_, _, s)| !s.is_empty());
    let style = if faces().any(|(_, s, _)| s == style) {
        style
    } else if faces().any(|(_, s, _)| s == "normal") {
        "normal"
    } else {
        faces().next()?.1.as_str()
    };
    faces()
        .filter(|(_, s, _)| s == style)
        .min_by(|a, b| {
            (f64::from(a.0) - weight)
                .abs()
                .total_cmp(&(f64::from(b.0) - weight).abs())
                .then(a.0.cmp(&b.0))
        })
        .map(|(w, s, _)| (*w, s.clone()))
}

/// The catalog family named `name` (case ignored): a foundry family, else a Google family of the
/// Fontsource list (its faces fetched or read from what is kept). None when neither has it.
pub(crate) async fn find_family(
    svc: &crate::AgentService,
    name: &str,
) -> Result<Option<Detail>, String> {
    if let Some(found) = family(svc.config().repo_root.as_deref(), name) {
        return Ok(Some(Detail::from_foundry(&found)));
    }
    let data_dir = &svc.config().data_dir;
    let downloads = downloads_on(svc);
    let Some(listed) = crate::fontsource::listed_family(data_dir, name, downloads).await else {
        return Ok(None);
    };
    crate::fontsource::detail(data_dir, &listed, downloads)
        .await
        .map(Some)
}

/// `catalogFontSource`.
pub(crate) fn catalog_source(id: &str, version: &str, weight: u16, style: &str) -> String {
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
fn face_key(id: &str, version: &str, weight: u16, style: &str, subset: &str) -> String {
    let text = |s: &str| serde_json::to_string(s).unwrap_or_default();
    sha256_hex(
        format!(
            "{{\"id\":{},\"version\":{},\"weight\":{weight},\"style\":{},\"subset\":{}}}",
            text(id),
            text(version),
            text(style),
            text(subset)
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
    let subset = record["subset"]
        .as_str()
        .filter(|s| crate::fontsource::valid_subset(s))?;
    let default_subset = record["defaultSubset"]
        .as_str()
        .filter(|s| crate::fontsource::valid_subset(s))?;
    let unicode_range = record["unicodeRange"]
        .as_str()
        .filter(|r| crate::fontsource::parse_unicode_range(r).is_some())?;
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
        catalog_id: catalog_id.to_string(),
        version: version.to_string(),
        family,
        weight,
        style: style.to_string(),
        subset: subset.to_string(),
        default_subset: default_subset.to_string(),
        unicode_range: unicode_range.to_string(),
        license: record["license"].as_str().unwrap_or_default().into(),
        src: catalog_source(catalog_id, version, weight, style),
        file,
    })
}

/// The kept faces' families as catalog list rows (`familiesFromCache`).
pub(crate) fn kept_families(data_dir: &Path) -> Vec<Value> {
    crate::fontsource::families_of(&kept_faces(data_dir))
}

/// A family's faces read from its kept faces alone (downloads off, no kept details file).
pub(crate) fn detail_from_kept(data_dir: &Path, id: &str) -> Option<Detail> {
    let faces = kept_faces(data_dir);
    let first = faces.iter().find(|f| f.catalog_id == id)?;
    let mut variants: Vec<(u16, String, Vec<String>)> = Vec::new();
    let mut unicode_range = BTreeMap::new();
    for face in faces
        .iter()
        .filter(|f| f.catalog_id == id && f.version == first.version)
    {
        unicode_range.insert(face.subset.clone(), face.unicode_range.clone());
        match variants
            .iter_mut()
            .find(|(w, s, _)| *w == face.weight && *s == face.style)
        {
            Some((_, _, subsets)) => subsets.push(face.subset.clone()),
            None => variants.push((face.weight, face.style.clone(), vec![face.subset.clone()])),
        }
    }
    Some(Detail {
        id: id.to_string(),
        family: first.family.clone(),
        version: first.version.clone(),
        def_subset: first.default_subset.clone(),
        variants,
        unicode_range,
        license: String::new(),
        license_details: None,
        category: None,
        classes: Vec::new(),
        foundry: Vec::new(),
    })
}

/// A faces folder's listing, keyed by the folder's modified time.
type Listing = (Option<SystemTime>, Arc<Vec<KeptFace>>);

/// Every kept face (`cachedEntries`), listed again only when the folder changes.
pub(crate) fn kept_faces(data_dir: &Path) -> Arc<Vec<KeptFace>> {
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

/// Each catalog family kept here with its license ("OFL-1.1", "Apache-2.0").
pub(crate) fn kept_licenses(data_dir: &Path) -> Vec<(String, String)> {
    let faces = kept_faces(data_dir);
    let mut kept: Vec<(String, String)> = faces
        .iter()
        .map(|f| (f.family.clone(), f.license.clone()))
        .collect();
    kept.sort();
    kept.dedup();
    kept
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
        subset: Some(face.subset.clone()),
        default_subset: Some(face.default_subset.clone()),
        ..FontRegistrationMetadata::default()
    }
}

/// Adds every kept face (`loadFonts`' cached entries) the registry does not hold yet.
pub(crate) fn register_all_kept(fonts: &mut FontRegistry, data_dir: &Path) {
    let faces = kept_faces(data_dir);
    if faces.is_empty() {
        return;
    }
    let held: HashSet<String> = fonts.entries().into_iter().map(|e| e.id).collect();
    for face in faces.iter().filter(|face| !held.contains(&face.id)) {
        let _ = fonts.register_file(&face.file, metadata_of(face));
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

/// The face kept for this family, weight, style and subset, when its record and file check out.
fn kept_face(
    data_dir: &Path,
    family: &Detail,
    weight: u16,
    style: &str,
    subset: &str,
) -> Option<KeptFace> {
    let dir = faces_dir(data_dir);
    let key = face_key(&family.id, &family.version, weight, style, subset);
    let record: Value =
        serde_json::from_slice(&std::fs::read(dir.join(format!("{key}.json"))).ok()?).ok()?;
    kept_from(&dir, &record)
        .filter(|face| face.src == catalog_source(&family.id, &family.version, weight, style))
}

/// The faces of `family` at exactly `weight` and `style` that `text` needs (`ensureFace`): the
/// default subset and each other subset the text uses, each the kept one, else fetched when
/// downloads are on (a foundry face from its commit-pinned file, checked against its SHA-256; a
/// Google face from its pinned jsDelivr file).
pub(crate) async fn ensure_faces(
    data_dir: &Path,
    family: &Detail,
    weight: u16,
    style: &str,
    text: &str,
    downloads: bool,
) -> Result<Vec<KeptFace>, String> {
    let Some((_, _, available)) = family
        .variants
        .iter()
        .find(|(w, s, subsets)| *w == weight && s == style && !subsets.is_empty())
    else {
        return Err(format!(
            "Font {} does not have weight {weight} {style}.",
            family.family
        ));
    };
    let default_subset = if available.contains(&family.def_subset) {
        family.def_subset.clone()
    } else {
        available[0].clone()
    };
    let needed = crate::fontsource::subsets_for_text(
        available,
        &default_subset,
        &family.unicode_range,
        text,
    )?;
    let mut faces = Vec::new();
    for subset in needed {
        if let Some(kept) = kept_face(data_dir, family, weight, style, &subset) {
            faces.push(kept);
            continue;
        }
        if !downloads {
            return Err(format!(
                "Font {} needs an uncached subset and downloads are disabled.",
                family.family
            ));
        }
        let pinned = family
            .foundry
            .iter()
            .find(|f| f.weight == weight && f.style == style);
        let url = pinned.map_or_else(
            || {
                format!(
                    "https://cdn.jsdelivr.net/fontsource/fonts/{}@{}/{}-{weight}-{style}.ttf",
                    family.id,
                    family.version,
                    encode_component(&subset)
                )
            },
            |f| f.url.clone(),
        );
        let bytes = request(&url, MAX_FONT, "Font download").await?;
        if let Some(face) = pinned
            && sha256_hex(&bytes) != face.sha256
        {
            return Err("Font download did not match the catalog's checksum.".into());
        }
        let data_dir = data_dir.to_path_buf();
        let family = family.clone();
        let style = style.to_string();
        let default_subset = default_subset.clone();
        let kept = tokio::task::spawn_blocking(move || {
            write_face(
                &data_dir,
                &family,
                (weight, &style),
                (&subset, &default_subset),
                bytes,
            )
        })
        .await
        .map_err(|e| e.to_string())??;
        faces.push(kept);
    }
    Ok(faces)
}

/// The text a layer draws, for its face's subsets (`fontTextCharacters`): its text, each
/// change-text animation's text, and digits for a counter.
pub(crate) fn layer_text(layer: &kino_schema::Layer) -> String {
    fn walk(value: &Value, out: &mut String) {
        match value {
            Value::Object(map) => {
                match map.get("kind").and_then(Value::as_str) {
                    Some("change-text") if map.get("enabled") != Some(&json!(false)) => {
                        if let Some(text) = map.get("text").and_then(Value::as_str) {
                            out.push_str(text);
                        }
                    }
                    Some("counter") if map.get("enabled") != Some(&json!(false)) => {
                        out.push_str("0123456789-., ");
                    }
                    _ => {}
                }
                map.values().for_each(|v| walk(v, out));
            }
            Value::Array(list) => list.iter().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    let mut text = layer.text.clone();
    if !layer.animations.is_empty()
        && let Ok(animations) = serde_json::to_value(&layer.animations)
    {
        walk(&animations, &mut text);
    }
    let mut seen = HashSet::new();
    text.chars().filter(|c| seen.insert(*c)).collect()
}

/// Loads the catalog font a scene op writes its text in, when this app lacks it: a move measures
/// its words before any layer names the font. One that cannot be loaded is the move's to refuse.
pub(crate) async fn load_named_font(
    svc: &crate::AgentService,
    doc: &kino_schema::Document,
    op: &Value,
    fonts: &mut FontRegistry,
) {
    // The weights `move_op` asks for: a display face at 700, body text at 600.
    let named = |key: &str| op.get(key).and_then(Value::as_str);
    let (family, usual) = match (named("font"), named("fontFamily")) {
        (Some(font), _) => (font, 700.0),
        (None, Some(family)) => (family, 600.0),
        (None, None) => return,
    };
    let weight = op.get("fontWeight").and_then(Value::as_f64);
    let ask = json!({ "family": family, "weight": weight.unwrap_or(usual), "layerId": "new text" });
    let _ = prepare_set_font(svc, doc, &ask, fonts, None).await;
}

/// One layer's face as set_font asks it: the op's weight and style, else the layer's, else 400
/// normal.
fn asked_face(op: &Value, layer: Option<&kino_schema::Layer>) -> (f64, String) {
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
            layer.and_then(|l| {
                serde_json::to_value(l.font_style)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
            })
        })
        .unwrap_or_else(|| "normal".into());
    (weight, style)
}

/// A registry face of `family` that draws `weight` (`supports`: its weight, or within its
/// variable weight axis).
fn supports(entry: &kino_text::FontEntry, weight: f64) -> bool {
    entry.weight == weight
        || entry
            .variable_axes
            .get("wght")
            .is_some_and(|axis| weight >= axis.min && weight <= axis.max)
}

/// set_font naming a face no font here has (`prepareFontPatches`): each named text layer's face
/// (the op's weight and style, else the layer's, else 400 normal; the style asked when the family
/// has it, then the nearest weight) is kept or fetched from kino's font catalog with the subsets
/// its text needs, and added to `fonts`. The op comes back with the catalog's family name, each
/// layer's face (`catalogFaces`: layer id to fontSource, fontWeight, fontStyle) and the receipt's
/// weight notes (`catalogNotes`); None when the faces here draw it (doc_ops takes the nearest
/// local weight). A family neither here nor in the catalog is refused, as is a class word.
///
/// With `asked` (the op's number and the edit's references), a face that lacks some of a layer's
/// characters is set anyway with only those characters drawn in the first font that has them (a
/// textStyleRanges range, `catalogRanges`), and the receipt says so (`missingCharactersHelp`);
/// refused with the fonts it found when some layer has no such range. Without it (a face loaded
/// for a text edit) the lack is refused with the catalog's sentence.
pub(crate) async fn prepare_set_font(
    svc: &crate::AgentService,
    doc: &kino_schema::Document,
    op: &Value,
    fonts: &mut FontRegistry,
    asked: Option<(usize, &crate::refs::RefResolver)>,
) -> Result<Option<Value>, String> {
    let Some(name) = ["family", "fontFamily", "font"]
        .iter()
        .find_map(|key| op.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return Ok(None);
    };
    // An out-of-range weight or an unknown style is refused by the op itself (doc_ops).
    if op
        .get("weight")
        .is_some_and(|w| !w.is_null() && !w.as_f64().is_some_and(|w| (1.0..=1000.0).contains(&w)))
        || op
            .get("style")
            .and_then(Value::as_str)
            .is_some_and(|s| !["normal", "italic"].contains(&s.to_ascii_lowercase().as_str()))
    {
        return Ok(None);
    }
    let named = |fonts: &FontRegistry| -> Vec<kino_text::FontEntry> {
        fonts
            .entries()
            .into_iter()
            .filter(|entry| {
                std::iter::once(&entry.family)
                    .chain(&entry.aliases)
                    .any(|n| n.trim().eq_ignore_ascii_case(name))
            })
            .collect()
    };
    let mut local = named(fonts);
    if local.is_empty() {
        // A font file of the project's media library with this family.
        crate::stage_media::StageMedia::new(svc.media())
            .register_families(fonts, std::iter::once(name.to_string()).collect());
        local = named(fonts);
    }
    let mut ids: Vec<&str> = op
        .get("layerIds")
        .and_then(Value::as_array)
        .map(|ids| ids.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if let Some(id) = op.get("layerId").and_then(Value::as_str) {
        ids.push(id);
    }
    let layers = doc.scenes.iter().flat_map(|s| &s.layers);
    // Each text layer (or one made in this edit) with the face it asks.
    let mut wanted: Vec<(&str, Option<&kino_schema::Layer>, f64, String)> = Vec::new();
    for id in ids {
        let layer = layers.clone().find(|l| l.id == id);
        if layer.is_some_and(|l| l.layer_type != kino_schema::LayerType::Text) {
            continue;
        }
        let (weight, style) = asked_face(op, layer);
        wanted.push((id, layer, weight, style));
    }
    let exact = |weight: f64, style: &str| {
        local.iter().any(|entry| {
            let entry_style = if entry.style == FontStyle::Italic {
                "italic"
            } else {
                "normal"
            };
            entry_style == style && supports(entry, weight)
        })
    };
    // A kept catalog face here is still checked against an edit's layer text (`ensureLayerFace`).
    let kept_here = |layer: Option<&kino_schema::Layer>, weight: f64, style: &str| {
        asked.is_some()
            && layer.is_some()
            && local.iter().any(|entry| {
                (entry.style == FontStyle::Italic) == (style == "italic")
                    && supports(entry, weight)
                    && entry
                        .source
                        .as_deref()
                        .is_some_and(|s| s.starts_with("/api/fonts/fs-"))
            })
    };
    let all_exact = wanted.iter().all(|(_, _, w, s)| exact(*w, s));
    if wanted.is_empty()
        || wanted
            .iter()
            .all(|(_, l, w, s)| exact(*w, s) && !kept_here(*l, *w, s))
    {
        return Ok(None);
    }
    let found = find_family(svc, name).await;
    if all_exact && !matches!(found, Ok(Some(_))) {
        return Ok(None);
    }
    let Some(family) = found? else {
        if !local.is_empty() {
            // The family's nearest local face is taken (doc_ops says which).
            return Ok(None);
        }
        if crate::fontsource::class_word(name).is_some() {
            return Err(format!(
                "\u{201c}{name}\u{201d} is a kind of font, not a family name. library {{topic:\"fonts\", search:\"{name}\"}} lists the families of that class; set_font takes one of their names."
            ));
        }
        return Err(format!(
            "Font \u{201c}{name}\u{201d} is unavailable. Connect to download it, upload it, or choose a local font."
        ));
    };
    let asked_weight = op.get("weight").and_then(Value::as_f64);
    let mut faces = serde_json::Map::new();
    let mut notes: Vec<String> = Vec::new();
    // The layers whose face lacks some of their characters.
    let mut lacking: Vec<crate::font_help::Lacking> = Vec::new();
    for (id, layer, weight, style) in wanted {
        let here = exact(weight, &style);
        if here && !kept_here(layer, weight, &style) {
            continue;
        }
        let Some((weight, style)) = nearest(&family, weight, &style) else {
            if here {
                continue;
            }
            return Err(format!(
                "Font \u{201c}{name}\u{201d} has no usable static faces."
            ));
        };
        let text = layer.map(layer_text).unwrap_or_default();
        if let (Some((_, refs)), Some(layer)) = (asked, layer) {
            let subsets = family
                .variants
                .iter()
                .find(|(w, s, subsets)| *w == weight && *s == style && !subsets.is_empty())
                .map(|(_, _, subsets)| subsets.as_slice())
                .unwrap_or_default();
            let missing =
                crate::fontsource::missing_characters(subsets, &family.unicode_range, &text);
            if !missing.is_empty() {
                // The face is kept for the characters it has, so it draws as soon as it is set.
                let rest: String = kino_text::nfc_normalize(&text)
                    .chars()
                    .filter(|c| !missing.contains(&c.to_string()))
                    .collect();
                if let Ok(kept) = ensure_faces(
                    &svc.config().data_dir,
                    &family,
                    weight,
                    &style,
                    &rest,
                    downloads_on(svc),
                )
                .await
                {
                    for face in &kept {
                        register_face(fonts, face);
                    }
                }
                lacking.push(crate::font_help::Lacking {
                    layer,
                    layer_ref: refs.display_id(id),
                    characters: missing,
                    choice: crate::font_help::Found {
                        family: family.family.clone(),
                        weight: f64::from(weight),
                        font_source: catalog_source(&family.id, &family.version, weight, &style),
                        style,
                    },
                });
                continue;
            }
        }
        if here {
            continue;
        }
        let kept = ensure_faces(
            &svc.config().data_dir,
            &family,
            weight,
            &style,
            &text,
            downloads_on(svc),
        )
        .await?;
        for face in &kept {
            register_face(fonts, face);
        }
        let Some(first) = kept.first() else {
            continue;
        };
        faces.insert(
            id.to_string(),
            json!({ "fontSource": first.src, "fontWeight": weight, "fontStyle": style }),
        );
        if let Some(asked) = asked_weight
            && (asked - f64::from(weight)).abs() > f64::EPSILON
        {
            let line = format!(
                "set_font: {} has no weight {asked}: set {weight}, its nearest",
                family.family
            );
            if !notes.contains(&line) {
                notes.push(line);
            }
        }
    }
    if all_exact && lacking.is_empty() {
        // Every face is here and draws its layer's text (doc_ops takes the local weights).
        return Ok(None);
    }
    let mut ranges = serde_json::Map::new();
    if let (Some((number, _)), false) = (asked, lacking.is_empty()) {
        // The face is set anyway: only the characters it lacks are drawn in the first font that
        // has them. Refused only when no font kino can find has them.
        let help = crate::font_help::missing_characters_help(svc, &lacking, fonts, number).await;
        let Some(instead) = help.instead else {
            return Err(help.message);
        };
        let said = help
            .message
            .find(" \"instead\" keeps")
            .map_or(help.message.as_str(), |at| &help.message[..at]);
        let mut refs: Vec<&str> = Vec::new();
        for (entry, op) in lacking.iter().zip(&instead) {
            let properties = &op["properties"];
            faces.insert(
                entry.layer.id.clone(),
                json!({ "fontSource": properties["fontSource"], "fontWeight": properties["fontWeight"],
                    "fontStyle": properties["fontStyle"] }),
            );
            ranges.insert(
                entry.layer.id.clone(),
                properties["textStyleRanges"].clone(),
            );
            refs.push(&entry.layer_ref);
        }
        notes.insert(0, format!(
            "op {number} set_font set {}. {said} Only those characters are drawn in the first font named (a textStyleRanges range on {}); update_layer textStyleRanges changes it.",
            family.family,
            refs.join(", ")
        ));
    }
    let mut op = op.clone();
    op["family"] = json!(family.family);
    op["catalogFaces"] = Value::Object(faces);
    op["catalogRanges"] = Value::Object(ranges);
    op["catalogNotes"] = json!(notes);
    Ok(Some(op))
}

/// Checks a fetched face and keeps it (`fetchSubset`, `verifyFont`, `writeFace`, `pruneFaces`).
fn write_face(
    data_dir: &Path,
    family: &Detail,
    (weight, style): (u16, &str),
    (subset, default_subset): (&str, &str),
    bytes: Vec<u8>,
) -> Result<KeptFace, String> {
    let hash = sha256_hex(&bytes);
    // The weight class written inside the file is not checked: the catalog's weight is used.
    let entry = FontRegistry::new()
        .register_bytes(
            bytes.clone(),
            FontRegistrationMetadata {
                id: Some("catalog-validation".into()),
                family: Some(family.family.clone()),
                weight: Some(f64::from(weight)),
                ..FontRegistrationMetadata::default()
            },
        )
        .map_err(|e| format!("Downloaded font could not be read: {e}"))?;
    let read_style = if entry.style == FontStyle::Italic {
        "italic"
    } else {
        "normal"
    };
    if read_style != style {
        return Err("Downloaded font style did not match the requested face.".into());
    }
    let dir = faces_dir(data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("kino could not keep the font: {e}"))?;
    let file = dir.join(format!("{hash}.ttf"));
    let same = std::fs::read(&file).is_ok_and(|old| sha256_hex(&old) == hash);
    if !same {
        atomic_write(&file, &bytes)?;
    }
    let src = catalog_source(&family.id, &family.version, weight, style);
    let id = format!("{}/{}/{weight}/{style}/{subset}", family.id, family.version);
    let unicode_range = family
        .unicode_range
        .get(subset)
        .cloned()
        .unwrap_or_default();
    let mut record = json!({
        "id": id,
        "catalogId": family.id,
        "family": family.family,
        "weight": weight,
        "style": style,
        "src": src,
        "url": format!("/api/fonts/fs-cache-{hash}.ttf"),
        "subset": subset,
        "defaultSubset": default_subset,
        "unicodeRange": unicode_range,
        "license": family.license,
    });
    if let Some(details) = &family.license_details {
        record["licenseDetails"] = details.clone();
    }
    if let Some(category) = &family.category {
        record["category"] = json!(category);
    }
    if !family.classes.is_empty() {
        record["classes"] = json!(family.classes);
    }
    record["version"] = json!(family.version);
    record["hash"] = json!(hash);
    let key = face_key(&family.id, &family.version, weight, style, subset);
    atomic_write(
        &dir.join(format!("{key}.json")),
        &serde_json::to_vec(&record).map_err(|e| e.to_string())?,
    )?;
    prune_faces(&dir, &hash, MAX_FACE_CACHE);
    Ok(KeptFace {
        id,
        catalog_id: family.id.clone(),
        version: family.version.clone(),
        family: family.family.clone(),
        weight,
        style: style.to_string(),
        subset: subset.to_string(),
        default_subset: default_subset.to_string(),
        unicode_range,
        license: family.license.clone(),
        src,
        file,
    })
}

/// Saves a font file or its record for good, readable only by this user.
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    kino_store::write_atomic(path, bytes)
        .map(drop)
        .map_err(|e| format!("kino could not keep the font: {e}"))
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

/// The bytes at a catalog URL (`request`): https to api.fontsource.org, cdn.jsdelivr.net or
/// data.jsdelivr.com, or to raw.githubusercontent.com only for a commit-pinned file; 15 s, no
/// redirects, at most `most` bytes.
pub(crate) async fn request(url: &str, most: u64, label: &str) -> Result<Vec<u8>, String> {
    let host = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .unwrap_or_default();
    let allowed = [
        "api.fontsource.org",
        "cdn.jsdelivr.net",
        "data.jsdelivr.com",
    ]
    .contains(&host)
        || foundry_url(url);
    if !allowed {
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
            .timeout(std::time::Duration::from_secs(15))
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
            face_key("absans", "1.0.0", 400, "normal", "latin"),
            sha256_hex(
                br#"{"id":"absans","version":"1.0.0","weight":400,"style":"normal","subset":"latin"}"#
            )
        );
        assert_eq!(
            nearest(&Detail::from_foundry(&families[0]), 700.0, "italic"),
            Some((400, "normal".into()))
        );
    }

    #[test]
    fn fontsource_details_take_the_originals_shape_and_subsets() {
        // A Google family's detail (`normalizeApiDetail`): faces with Unicode ranges only, the
        // license from the list when the detail has none, the npm version.
        let listed = crate::fontsource::family_record(&json!({
            "id": "syne", "family": "Syne", "subsets": ["latin", "greek"], "weights": [400, 800],
            "styles": ["normal"], "defSubset": "latin", "category": "sans-serif", "license": "OFL-1.1", "type": "google"
        }))
        .expect("a list row");
        assert_eq!(listed["classes"], json!(["sans"]));
        let raw = json!({
            "id": "syne", "family": "Syne", "subsets": ["latin", "greek"], "weights": [400, 800],
            "styles": ["normal"], "defSubset": "latin", "npmVersion": "5.2.1", "type": "google",
            "variants": { "400": { "normal": { "latin": {}, "greek": {}, "[7]": {} } }, "800": { "normal": { "latin": {} } } },
            "unicodeRange": { "latin": "U+0000-00FF", "greek": "U+0370-03FF" }
        });
        let value = crate::fontsource::normalize_api_detail(&raw, Some(&listed)).unwrap();
        assert_eq!(value["license"], "OFL-1.1");
        assert_eq!(
            value["variants"]["400"]["normal"],
            json!(["greek", "latin"])
        );
        let detail = Detail::from_value(&value).unwrap();
        assert_eq!(
            nearest(&detail, 700.0, "italic"),
            Some((800, "normal".into()))
        );
        // The default subset, plus only the subsets the text uses; a character none has is refused.
        let ranges = &detail.unicode_range;
        let subsets = ["greek".to_string(), "latin".to_string()];
        assert_eq!(
            crate::fontsource::subsets_for_text(&subsets, "latin", ranges, "Hi \u{3a9}"),
            Ok(vec!["latin".to_string(), "greek".to_string()])
        );
        assert_eq!(
            crate::fontsource::subsets_for_text(&subsets, "latin", ranges, "\u{221e}"),
            Err(
                "This font does not include \"\u{221e}\". Choose a family that supports this text."
                    .into()
            )
        );
        assert_eq!(crate::fontsource::class_word("Narrow"), Some("condensed"));
        assert_eq!(crate::fontsource::class_word("Syne"), None);
    }
}
