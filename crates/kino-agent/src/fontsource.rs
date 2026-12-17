//! The Google (Fontsource) families of kino's font catalog (`backend/font-catalog.mjs`, Google
//! part). The family list comes from `https://api.fontsource.org/v1/fonts?type=google` (12 MB at
//! most) and is kept in `<data>/fonts/catalog.json` for a day (a failed refresh waits a day too,
//! its error kept in the file); a family's faces and Unicode ranges come from
//! `https://api.fontsource.org/v1/fonts/<id>` (8 MB at most), kept in
//! `<data>/fonts/details/<id>--latest.json` and `<id>--<version>.json`. Its face files
//! (`https://cdn.jsdelivr.net/fontsource/fonts/<id>@<version>/<subset>-<weight>-<style>.ttf`) are
//! fetched, checked and kept by `crate::font_catalog`, one file per Unicode subset the text uses.
//! With downloads off the list is the kept faces' families, and a family's faces are its kept
//! details file or its kept faces.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use serde_json::{Map, Value, json};

use crate::font_catalog::{Detail, KeptFace, valid_id, valid_version};

const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
pub(crate) const MAX_CATALOG: u64 = 12 * 1024 * 1024;
pub(crate) const MAX_METADATA: u64 = 8 * 1024 * 1024;
const MAX_LICENSE: usize = 16_000;
pub(crate) const CATALOG_URL: &str = "https://api.fontsource.org/v1/fonts?type=google";

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_millis() as f64)
}

/// `safeText`: a trimmed string cut to `max` characters, "" otherwise.
pub(crate) fn safe_text(value: &Value, max: usize) -> String {
    value
        .as_str()
        .map(|t| t.trim().chars().take(max).collect())
        .unwrap_or_default()
}

/// `SUBSET`: `^(?:[a-z0-9]+(?:-[a-z0-9]+)*|\[\d+\])$`.
pub(crate) fn valid_subset(subset: &str) -> bool {
    if let Some(inner) = subset.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_digit());
    }
    !subset.is_empty()
        && subset.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

/// `canonicalSubset`: `[12]` is `12`.
fn canonical_subset(subset: &str) -> String {
    subset
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .filter(|inner| !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or(subset)
        .to_string()
}

/// `LICENSES`: `^[A-Za-z0-9.+-]{1,80}$`.
fn valid_license(license: &str) -> bool {
    (1..=80).contains(&license.len())
        && license
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'+' || b == b'-')
}

fn license_id(value: &Value) -> String {
    if value.is_object() {
        safe_text(&value["type"], 80)
    } else {
        safe_text(value, 80)
    }
}

/// `licenseDetails`.
fn license_details(value: &Value, fallback: Option<&Value>) -> Option<Value> {
    let source = if value.is_object() {
        value
    } else {
        fallback.filter(|f| f.is_object())?
    };
    let mut details = Map::new();
    for key in ["type", "url", "attribution", "text", "source"] {
        let most = if key == "attribution" || key == "text" {
            MAX_LICENSE
        } else {
            1_000
        };
        let text = safe_text(&source[key], most);
        if !text.is_empty() {
            details.insert(key.into(), json!(text));
        }
    }
    (!details.is_empty()).then_some(Value::Object(details))
}

const CLASS_TAGS: &[&str] = &[
    "blackletter",
    "brush",
    "caps",
    "condensed",
    "decorative",
    "display",
    "editorial-serif",
    "extended",
    "geometric",
    "grotesk",
    "heavy",
    "humanist",
    "mono",
    "pixel",
    "quirky",
    "rounded",
    "sans",
    "script",
    "serif",
    "slab",
    "stencil",
    "techno",
    "typewriter",
];

const CLASS_ALIASES: &[(&str, &str)] = &[
    ("grotesque", "grotesk"),
    ("grotesk", "grotesk"),
    ("grotezk", "grotesk"),
    ("editorial", "editorial-serif"),
    ("monospace", "mono"),
    ("monospaced", "mono"),
    ("fraktur", "blackletter"),
    ("narrow", "condensed"),
    ("compressed", "condensed"),
    ("wide", "extended"),
    ("expanded", "extended"),
    ("handwriting", "script"),
    ("handwritten", "script"),
    ("futuristic", "techno"),
    ("uppercase", "caps"),
    ("all-caps", "caps"),
    ("round", "rounded"),
];

/// `classWord`: the class tag a word means ("narrow" is condensed), or None.
pub(crate) fn class_word(word: &str) -> Option<&'static str> {
    let lower = word.to_lowercase();
    CLASS_ALIASES
        .iter()
        .find(|(alias, _)| *alias == lower)
        .map(|(_, tag)| *tag)
        .or_else(|| CLASS_TAGS.iter().copied().find(|tag| *tag == lower))
}

/// `NAME_RULES` of `backend/font-classes.mjs`.
const NAME_RULES: &[(&str, &str)] = &[
    (
        "condensed",
        r"condensed|narrow|compressed|bebas|anton|oswald|league gothic|fjalla|pathway extreme|big shoulders|saira (?:extra|semi)? ?condensed",
    ),
    (
        "extended",
        r"expanded|extended|\bwide\b|unbounded|syncopate|krona|michroma|lexend (?:zetta|peta|giga|mega|tera|exa)|zen dots|orbitron|dela gothic",
    ),
    (
        "blackletter",
        r"fraktur|gotisch|pirata|blackletter|jacquard|new rocker|metal mania|unifraktur|grenze gotisch|texturina",
    ),
    (
        "pixel",
        r"pixel|silkscreen|press start|vt323|tiny5|micro 5|jersey|workbench|sixtyfour|bitcount|jacquard|doto|handjet",
    ),
    ("stencil", r"stencil|black ops|allerta stencil"),
    (
        "slab",
        r"\bslab\b|zilla|rokkitt|arvo|roboto slab|bitter|crete|josefin slab|aleo|alfa slab|bree serif|holtwood",
    ),
    (
        "brush",
        r"brush|marker|scrawl|scribble|rock salt|reenie|permanent|kalam|caveat|covered by your grace|nanum pen",
    ),
    ("typewriter", r"typewriter|special elite|courier|cutive"),
    (
        "rounded",
        r"rounded|\bround\b|nunito|quicksand|fredoka|comfortaa|baloo|varela round|dosis|kosugi maru",
    ),
    (
        "geometric",
        r"montserrat|poppins|jost|outfit|urbanist|league spartan|questrial|didact gothic|lexend|sora|figtree|manrope|red hat display|spartan|kumbh|plus jakarta|dm sans|space grotesk",
    ),
    (
        "grotesk",
        r"grotesk|grotesque|archivo|schibsted|bricolage|hanken|instrument sans|familjen|host grotesk|anybody|darker grotesque",
    ),
    (
        "humanist",
        r"humanist|open sans|noto sans|source sans|fira sans|pt sans|lato|merriweather sans|cabin|alegreya sans|ubuntu",
    ),
    (
        "techno",
        r"orbitron|chakra petch|exo|saira|oxanium|tomorrow|rajdhani|audiowide|share tech|aldrich|electrolize|major mono|syne mono|zen dots",
    ),
    (
        "editorial-serif",
        r"playfair|cormorant|fraunces|instrument serif|dm serif|newsreader|libre caslon|bodoni|didot|gloock|young serif|bagnard|abril|italiana|rufina|cinzel|prata|gilda",
    ),
    (
        "heavy",
        r"\bblack\b|heavy|ultra|bowlby|alfa slab|dela gothic|rubik mono|climate crisis",
    ),
];

/// `classTagsOf`: a Google family's class tags from its category and name.
pub(crate) fn class_tags_of(family: &str, category: &str) -> Vec<String> {
    static RULES: OnceLock<Vec<(&'static str, regex_lite::Regex)>> = OnceLock::new();
    let rules = RULES.get_or_init(|| {
        let mut rules: Vec<(&'static str, regex_lite::Regex)> = NAME_RULES
            .iter()
            .filter_map(|(tag, pattern)| {
                regex_lite::Regex::new(&format!("(?i){pattern}"))
                    .ok()
                    .map(|re| (*tag, re))
            })
            .collect();
        if let Ok(mono) = regex_lite::Regex::new(r"(?i)\bmono\b|\bcode\b") {
            rules.insert(0, ("mono", mono));
        }
        rules
    });
    let mut tags = std::collections::BTreeSet::new();
    match category {
        "serif" => tags.insert("serif"),
        "sans-serif" => tags.insert("sans"),
        "monospace" => tags.insert("mono"),
        "display" => tags.insert("display"),
        "handwriting" => tags.insert("script"),
        _ => false,
    };
    for (tag, re) in rules {
        if re.is_match(family) {
            tags.insert(tag);
        }
    }
    if tags.contains("slab") || tags.contains("editorial-serif") {
        tags.insert("serif");
    }
    if ["blackletter", "stencil", "pixel", "brush"]
        .iter()
        .any(|t| tags.contains(t))
    {
        tags.insert("display");
    }
    tags.into_iter().map(str::to_string).collect()
}

fn sorted_unique(mut values: Vec<String>) -> Vec<String> {
    values.sort();
    values.dedup();
    values
}

/// `familyRecord`: a catalog list row in the original's shape, or None.
pub(crate) fn family_record(raw: &Value) -> Option<Value> {
    let id = raw["id"].as_str().filter(|id| valid_id(id))?;
    raw["family"].as_str()?;
    let family = safe_text(&raw["family"], 200);
    let strings = |key: &str| -> Vec<String> {
        raw[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect()
    };
    let subsets = sorted_unique(
        strings("subsets")
            .into_iter()
            .filter(|s| valid_subset(s))
            .collect(),
    );
    let mut weights: Vec<u64> = raw["weights"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| w.as_f64().or_else(|| w.as_str()?.trim().parse().ok()))
        .filter(|w| w.fract() == 0.0 && (1.0..=1000.0).contains(w))
        .map(|w| w as u64)
        .collect();
    weights.sort_unstable();
    weights.dedup();
    let styles = sorted_unique(
        strings("styles")
            .into_iter()
            .filter(|s| s == "normal" || s == "italic")
            .collect(),
    );
    let license = Some(license_id(&raw["license"]))
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| safe_text(&raw["licenseId"], 80));
    let details = if raw["licenseDetails"].is_null() {
        license_details(&raw["license"], None)
    } else {
        license_details(&raw["licenseDetails"], None)
    };
    if family.is_empty() || subsets.is_empty() || weights.is_empty() || styles.is_empty() {
        return None;
    }
    let def_subset = raw["defSubset"]
        .as_str()
        .filter(|d| valid_subset(d) && subsets.iter().any(|s| s == d))
        .map_or_else(|| subsets[0].clone(), str::to_string);
    let category = safe_text(&raw["category"], 50);
    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert("family".into(), json!(family));
    out.insert("subsets".into(), json!(subsets));
    out.insert("weights".into(), json!(weights));
    out.insert("styles".into(), json!(styles));
    out.insert("defSubset".into(), json!(def_subset));
    if !license.is_empty() && valid_license(&license) {
        out.insert("license".into(), json!(license));
        if let Some(details) = details {
            out.insert("licenseDetails".into(), details);
        }
    }
    if !category.is_empty() {
        out.insert("category".into(), json!(category));
    }
    let classes = match raw["classes"].as_array() {
        Some(list) => sorted_unique(
            list.iter()
                .filter_map(Value::as_str)
                .filter(|t| {
                    (2..=25).contains(&t.len())
                        && t.as_bytes()[0].is_ascii_lowercase()
                        && t.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
                })
                .map(str::to_string)
                .collect(),
        ),
        None => class_tags_of(&family, &category),
    };
    out.insert("classes".into(), json!(classes));
    let foundry = safe_text(&raw["foundry"], 80);
    if !foundry.is_empty() {
        out.insert("foundry".into(), json!(foundry));
    }
    out.insert("variable".into(), json!(raw["variable"] == json!(true)));
    Some(Value::Object(out))
}

/// `normalizeApiDetail`: a family's detail from the Fontsource API, in the original's shape.
pub(crate) fn normalize_api_detail(raw: &Value, listed: Option<&Value>) -> Result<Value, String> {
    let id = raw["id"].as_str().filter(|id| valid_id(id));
    if !raw.is_object() || id.is_none() || raw["type"].as_str().is_some_and(|t| t != "google") {
        return Err("Fontsource returned invalid family metadata.".into());
    }
    let listed_license = listed.and_then(|l| l["license"].as_str()).unwrap_or("");
    let resolved = Some(license_id(&raw["license"]))
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| listed_license.to_string());
    let mut with = raw.clone();
    with["license"] = json!(resolved);
    with["licenseDetails"] = license_details(&raw["license"], listed.map(|l| &l["licenseDetails"]))
        .unwrap_or(Value::Null);
    let Some(mut base) = family_record(&with) else {
        return Err("Fontsource returned incomplete family metadata.".into());
    };
    let Some(raw_variants) = raw["variants"].as_object() else {
        return Err("Fontsource returned no face metadata.".into());
    };
    // weight -> [(style, subsets)]
    let mut variants: BTreeMap<u16, Vec<(String, Vec<String>)>> = BTreeMap::new();
    let mut variant_subsets: Vec<String> = Vec::new();
    for (weight_text, styles) in raw_variants {
        let Ok(weight) = weight_text.parse::<u16>() else {
            continue;
        };
        if !(1..=1000).contains(&weight) || !styles.is_object() {
            continue;
        }
        for style in ["normal", "italic"] {
            let Some(subsets) = styles[style].as_object() else {
                continue;
            };
            for raw_subset in subsets.keys() {
                let subset = canonical_subset(raw_subset);
                if !valid_subset(&subset) {
                    continue;
                }
                if !variant_subsets.contains(&subset) {
                    variant_subsets.push(subset.clone());
                }
                let faces = variants.entry(weight).or_default();
                match faces.iter_mut().find(|(s, _)| s == style) {
                    Some((_, list)) if !list.contains(&subset) => list.push(subset),
                    Some(_) => {}
                    None => faces.push((style.to_string(), vec![subset])),
                }
            }
        }
    }
    let ranges = unicode_ranges(raw, &variant_subsets);
    for faces in variants.values_mut() {
        for (_, subsets) in faces.iter_mut() {
            subsets.retain(|s| ranges.contains_key(s));
            subsets.sort();
        }
        faces.retain(|(_, subsets)| !subsets.is_empty());
    }
    variants.retain(|_, faces| !faces.is_empty());
    if variants.is_empty() {
        return Err("Fontsource returned no usable font faces.".into());
    }
    let version = safe_text(&raw["npmVersion"], 80);
    if !valid_version(&version) {
        return Err("Fontsource returned an invalid package version.".into());
    }
    if resolved.is_empty() || !valid_license(&resolved) {
        return Err("Fontsource did not provide a usable font license.".into());
    }
    let mut available: Vec<String> = Vec::new();
    for faces in variants.values() {
        for (_, subsets) in faces {
            for subset in subsets {
                if !available.contains(subset) {
                    available.push(subset.clone());
                }
            }
        }
    }
    let base_def = base["defSubset"].as_str().unwrap_or_default().to_string();
    let def_subset = if ranges.contains_key(&base_def) {
        base_def
    } else {
        available[0].clone()
    };
    let mut variant_map = Map::new();
    for (weight, faces) in &variants {
        let mut styles = Map::new();
        for (style, subsets) in faces {
            styles.insert(style.clone(), json!(subsets));
        }
        variant_map.insert(weight.to_string(), Value::Object(styles));
    }
    let range_map: Map<String, Value> = available
        .iter()
        .map(|s| (s.clone(), json!(ranges[s])))
        .collect();
    base["subsets"] = json!(available);
    base["defSubset"] = json!(def_subset);
    base["unicodeRange"] = Value::Object(range_map);
    base["variants"] = Value::Object(variant_map);
    base["version"] = json!(version);
    let source_version = safe_text(&raw["version"], 80);
    base["sourceVersion"] = json!(if source_version.is_empty() {
        version.clone()
    } else {
        source_version
    });
    base["license"] = json!(resolved);
    let modified = safe_text(&raw["lastModified"], 40);
    if !modified.is_empty() {
        base["lastModified"] = json!(modified);
    }
    Ok(base)
}

/// `unicodeRanges` (not required): the range of each subset, under its name or `[n]`.
fn unicode_ranges(raw: &Value, subsets: &[String]) -> HashMap<String, String> {
    let source = if raw["unicodeRange"].is_object() {
        &raw["unicodeRange"]
    } else {
        raw
    };
    let mut out = HashMap::new();
    for subset in subsets {
        let numeric = !subset.is_empty() && subset.bytes().all(|b| b.is_ascii_digit());
        let mut range = safe_text(&source[subset.as_str()], 100_000);
        if range.is_empty() && numeric {
            range = safe_text(&source[format!("[{subset}]").as_str()], 100_000);
        }
        if !range.is_empty() {
            out.insert(subset.clone(), range);
        }
    }
    out
}

/// `parseUnicodeRange`.
pub(crate) fn parse_unicode_range(value: &str) -> Option<Vec<(u32, u32)>> {
    if value.len() > 100_000 {
        return None;
    }
    value
        .split(',')
        .map(|part| {
            let part = part.trim();
            let body = part
                .strip_prefix("U+")
                .or_else(|| part.strip_prefix("u+"))?;
            let (first, second) = match body.split_once('-') {
                Some((a, b)) => (a, Some(b)),
                None => (body, None),
            };
            let hex =
                |s: &str| !s.is_empty() && s.len() <= 6 && s.bytes().all(|b| b.is_ascii_hexdigit());
            let wild = first.contains('?');
            if first.is_empty()
                || first.len() > 6
                || !first.bytes().all(|b| b.is_ascii_hexdigit() || b == b'?')
                || second.is_some_and(|s| !hex(s))
            {
                return None;
            }
            if wild {
                let digits = first.trim_end_matches('?');
                if second.is_some() || digits.contains('?') {
                    return None;
                }
            }
            let start = u32::from_str_radix(&first.replace('?', "0"), 16).ok()?;
            let end = match second {
                Some(s) => u32::from_str_radix(s, 16).ok()?,
                None => u32::from_str_radix(&first.replace('?', "F"), 16).ok()?,
            };
            (start <= end && end <= 0x10ffff).then_some((start, end))
        })
        .collect()
}

/// `fontIgnorableCharacter`: a Default_Ignorable_Code_Point or a control character.
pub(crate) fn ignorable(c: char) -> bool {
    let p = c as u32;
    c.is_control()
        || matches!(p,
            0x00AD | 0x034F | 0x061C | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x180B..=0x180F
            | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0F
            | 0xFEFF | 0xFFA0 | 0xFFF0..=0xFFF8 | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF)
}

/// `fontSubsetsForText`: the default subset first, then only the extra subsets this text uses.
/// Text with characters no subset has is refused with the original's sentence.
pub(crate) fn subsets_for_text(
    subsets: &[String],
    def_subset: &str,
    ranges: &BTreeMap<String, String>,
    text: &str,
) -> Result<Vec<String>, String> {
    let mut names: Vec<&String> = Vec::new();
    for s in subsets {
        if !names.contains(&s) {
            names.push(s);
        }
    }
    let Some(first) = names
        .iter()
        .find(|n| n.as_str() == def_subset)
        .or_else(|| names.first())
        .map(|s| s.to_string())
    else {
        return Err("This font has no subsets.".into());
    };
    let ordered: Vec<String> = std::iter::once(first.clone())
        .chain(
            names
                .iter()
                .filter(|n| **n != &first)
                .map(|s| s.to_string()),
        )
        .collect();
    let parsed: HashMap<&str, Vec<(u32, u32)>> = ordered
        .iter()
        .map(|name| {
            let range = ranges.get(name).map_or("", String::as_str);
            parse_unicode_range(range)
                .map(|r| (name.as_str(), r))
                .ok_or_else(|| "Invalid font Unicode range.".to_string())
        })
        .collect::<Result<_, _>>()?;
    let contains = |name: &str, p: u32| {
        parsed
            .get(name)
            .is_some_and(|r| r.iter().any(|(a, b)| p >= *a && p <= *b))
    };
    let mut chosen = vec![first];
    let mut missing: Vec<char> = Vec::new();
    for c in text.chars() {
        if ignorable(c) {
            continue;
        }
        let p = c as u32;
        if chosen.iter().any(|n| contains(n, p)) {
            continue;
        }
        match ordered.iter().find(|n| contains(n, p)) {
            Some(name) => chosen.push(name.clone()),
            None if !missing.contains(&c) => missing.push(c),
            None => {}
        }
    }
    if !missing.is_empty() {
        let listed: Vec<String> = missing
            .iter()
            .take(5)
            .map(|c| serde_json::to_string(&c.to_string()).unwrap_or_default())
            .collect();
        return Err(format!(
            "This font does not include {}. Choose a family that supports this text.",
            listed.join(", ")
        ));
    }
    Ok(chosen)
}

/// The characters of `text` (NFC, each code point once) that none of `subsets` lists in its
/// Unicode range (`fontSubsetsForText`'s FONT_MISSING_CHARACTERS list), ignorable ones skipped.
/// Empty when a range does not parse: `subsets_for_text` refuses that itself.
pub(crate) fn missing_characters(
    subsets: &[String],
    ranges: &BTreeMap<String, String>,
    text: &str,
) -> Vec<String> {
    let Some(parsed) = subsets
        .iter()
        .map(|name| parse_unicode_range(ranges.get(name).map_or("", String::as_str)))
        .collect::<Option<Vec<_>>>()
    else {
        return Vec::new();
    };
    let mut missing: Vec<String> = Vec::new();
    for c in kino_text::nfc_normalize(text).chars() {
        let p = c as u32;
        if ignorable(c)
            || parsed
                .iter()
                .any(|r| r.iter().any(|(a, b)| p >= *a && p <= *b))
        {
            continue;
        }
        let c = c.to_string();
        if !missing.contains(&c) {
            missing.push(c);
        }
    }
    missing
}

/// The parsed catalog list, keyed by the file's size and modified time.
struct CatalogCache {
    fetched_at: f64,
    last_attempt_at: Option<f64>,
    last_error: Option<String>,
    families: Arc<Vec<Value>>,
}

type Stamp = (PathBuf, u64, Option<SystemTime>);

fn catalog_file(data_dir: &Path) -> PathBuf {
    data_dir.join("fonts").join("catalog.json")
}

/// `readCatalogCache`: the kept list when every row passes `familyRecord`.
fn read_catalog_cache(file: &Path) -> Option<Arc<CatalogCache>> {
    static READ: Mutex<Option<(Stamp, Option<Arc<CatalogCache>>)>> = Mutex::new(None);
    let meta = std::fs::metadata(file).ok().filter(|m| m.is_file())?;
    let stamp = (file.to_path_buf(), meta.len(), meta.modified().ok());
    let mut read = READ
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((seen, parsed)) = read.as_ref()
        && *seen == stamp
    {
        return parsed.clone();
    }
    let parsed = (meta.len() <= MAX_CATALOG + MAX_METADATA)
        .then(|| std::fs::read(file).ok())
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|value| {
            let fetched_at = value["fetchedAt"].as_f64()?;
            let rows = value["families"].as_array()?;
            let families: Vec<Value> = rows.iter().filter_map(family_record).collect();
            (families.len() == rows.len()).then(|| {
                Arc::new(CatalogCache {
                    fetched_at,
                    last_attempt_at: value["lastAttemptAt"].as_f64(),
                    last_error: Some(safe_text(&value["lastError"], 240)).filter(|e| !e.is_empty()),
                    families: Arc::new(families),
                })
            })
        });
    *read = Some((stamp, parsed.clone()));
    parsed
}

/// `fetchCatalog`: the Google list, sorted by family, written to catalog.json.
async fn fetch_catalog(file: &Path, last_attempt_at: f64) -> Result<(), String> {
    let bytes = crate::font_catalog::request(CATALOG_URL, MAX_CATALOG, "Font catalog").await?;
    let raw: Value = serde_json::from_slice(&bytes)
        .map_err(|_| "Font catalog response was not valid JSON.".to_string())?;
    let Some(rows) = raw.as_array() else {
        return Err("Fontsource returned an invalid catalog.".into());
    };
    let mut unique: Vec<Value> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for record in rows
        .iter()
        .filter(|r| r["type"].as_str() == Some("google"))
        .filter_map(family_record)
    {
        let id = record["id"].as_str().unwrap_or_default().to_string();
        match at.get(&id) {
            Some(&i) => unique[i] = record,
            None => {
                at.insert(id, unique.len());
                unique.push(record);
            }
        }
    }
    if unique.is_empty() {
        return Err("Fontsource returned an empty Google Fonts catalog.".into());
    }
    unique.sort_by(|a, b| {
        let name = |v: &Value| v["family"].as_str().unwrap_or_default().to_lowercase();
        name(a).cmp(&name(b))
    });
    let value =
        json!({ "fetchedAt": now_ms(), "lastAttemptAt": last_attempt_at, "families": unique });
    write_json(file, &value)
}

fn write_json(file: &Path, value: &Value) -> Result<(), String> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("kino could not keep the font: {e}"))?;
    }
    crate::font_catalog::atomic_write(file, &serde_json::to_vec(value).map_err(|e| e.to_string())?)
}

/// `list` for one family: the Google family whose name is `name` (case ignored), refreshing the
/// day-old list first when downloads are on. With no list (downloads off, offline with nothing
/// kept) the kept faces' families are searched.
pub(crate) async fn listed_family(data_dir: &Path, name: &str, downloads: bool) -> Option<Value> {
    let key = name.trim().to_lowercase();
    listed(data_dir, downloads, |f| {
        f["family"]
            .as_str()
            .is_some_and(|n| n.trim().to_lowercase() == key)
    })
    .await
}

/// The Google family with this catalog id (`byId` of `list`), as `listed_family` finds a name.
pub(crate) async fn listed_by_id(data_dir: &Path, id: &str, downloads: bool) -> Option<Value> {
    listed(data_dir, downloads, |f| f["id"].as_str() == Some(id)).await
}

async fn listed(
    data_dir: &Path,
    downloads: bool,
    matches: impl Fn(&Value) -> bool,
) -> Option<Value> {
    let (families, _) = catalog_list(data_dir, downloads).await;
    families.iter().find(|f| matches(f)).cloned()
}

/// `list` (every family): the Google list, refreshing the day-old list first when downloads are
/// on, and the refresh's error while the list is stale; with no list (downloads off, offline with
/// nothing kept) the kept faces' families.
pub(crate) async fn catalog_list(
    data_dir: &Path,
    downloads: bool,
) -> (Arc<Vec<Value>>, Option<String>) {
    let file = catalog_file(data_dir);
    let mut families: Arc<Vec<Value>> = Arc::default();
    let mut error = None;
    if downloads {
        static REFRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let mut cached = read_catalog_cache(&file);
        let now = now_ms();
        let stale =
            |c: &Option<Arc<CatalogCache>>| c.as_ref().is_none_or(|c| now - c.fetched_at >= DAY_MS);
        let cooling = |c: &Option<Arc<CatalogCache>>| {
            c.as_ref()
                .and_then(|c| c.last_attempt_at)
                .is_some_and(|at| now - at < DAY_MS)
        };
        if stale(&cached) && !cooling(&cached) {
            let _one = REFRESH.lock().await;
            cached = read_catalog_cache(&file);
            if stale(&cached) && !cooling(&cached) {
                if let Err(error) = fetch_catalog(&file, now).await {
                    let fallback = json!({
                        "fetchedAt": cached.as_ref().map_or(0.0, |c| c.fetched_at),
                        "lastAttemptAt": now,
                        "lastError": error.chars().take(240).collect::<String>(),
                        "families": cached.as_ref().map(|c| c.families.as_ref().clone()).unwrap_or_default(),
                    });
                    let _ = write_json(&file, &fallback);
                }
                cached = read_catalog_cache(&file);
            }
        }
        if let Some(cached) = cached {
            if stale(&Some(Arc::clone(&cached))) {
                error.clone_from(&cached.last_error);
            }
            families = Arc::clone(&cached.families);
        }
    }
    if families.is_empty() {
        families = Arc::new(crate::font_catalog::kept_families(data_dir));
    }
    (families, error)
}

fn details_file(data_dir: &Path, id: &str, version: &str) -> PathBuf {
    data_dir
        .join("fonts")
        .join("details")
        .join(format!("{id}--{version}.json"))
}

/// `readDetailsCache`.
fn read_details(data_dir: &Path, id: &str, version: &str) -> Option<Value> {
    let file = details_file(data_dir, id, version);
    let meta = std::fs::metadata(&file).ok().filter(|m| m.is_file())?;
    if meta.len() > MAX_METADATA {
        return None;
    }
    let value: Value = serde_json::from_slice(&std::fs::read(&file).ok()?).ok()?;
    (value["id"].as_str() == Some(id)
        && value["version"].as_str().is_some_and(valid_version)
        && value["variants"].is_object()
        && value["unicodeRange"].is_object())
    .then_some(value)
}

/// `detail` (latest): the kept detail when under a day old, else fetched and kept; the kept one
/// when the fetch fails or downloads are off.
pub(crate) async fn detail(
    data_dir: &Path,
    listed: &Value,
    downloads: bool,
) -> Result<Detail, String> {
    let id = listed["id"].as_str().unwrap_or_default().to_string();
    if !valid_id(&id) {
        return Err("The font catalog family ID is invalid.".into());
    }
    let cached = read_details(data_dir, &id, "latest");
    if let Some(cached) = &cached
        && now_ms() - cached["cachedAt"].as_f64().unwrap_or(0.0) < DAY_MS
    {
        return Detail::from_value(cached);
    }
    if !downloads {
        return match cached {
            Some(cached) => Detail::from_value(&cached),
            None => crate::font_catalog::detail_from_kept(data_dir, &id)
                .ok_or_else(|| format!("Font {id} is not cached and downloads are disabled.")),
        };
    }
    let fetched = async {
        let url = format!("https://api.fontsource.org/v1/fonts/{id}");
        let bytes =
            crate::font_catalog::request(&url, MAX_METADATA, "Font family metadata").await?;
        let raw: Value = serde_json::from_slice(&bytes)
            .map_err(|_| "Font family metadata response was not valid JSON.".to_string())?;
        if raw["id"].as_str() != Some(id.as_str()) {
            return Err("Fontsource returned a different family than requested.".to_string());
        }
        let mut value = normalize_api_detail(&raw, Some(listed))?;
        value["cachedAt"] = json!(now_ms());
        write_json(&details_file(data_dir, &id, "latest"), &value)?;
        let version = value["version"].as_str().unwrap_or_default().to_string();
        write_json(&details_file(data_dir, &id, &version), &value)?;
        Ok(value)
    }
    .await;
    match (fetched, cached) {
        (Ok(value), _) => Detail::from_value(&value),
        (Err(_), Some(cached)) => Detail::from_value(&cached),
        (Err(error), None) => Err(error),
    }
}

/// The kept faces' families as list rows (`familiesFromCache`).
pub(crate) fn families_of(faces: &[KeptFace]) -> Vec<Value> {
    let mut by: BTreeMap<String, Value> = BTreeMap::new();
    for face in faces {
        let row = by.entry(face.catalog_id.clone()).or_insert_with(|| {
            json!({ "id": face.catalog_id, "family": face.family, "weights": [], "styles": [],
                "subsets": [], "defSubset": face.default_subset, "variable": false })
        });
        for (key, value) in [
            ("weights", json!(face.weight)),
            ("styles", json!(face.style)),
            ("subsets", json!(face.subset)),
        ] {
            if let Some(list) = row[key].as_array_mut()
                && !list.contains(&value)
            {
                list.push(value);
            }
        }
    }
    by.into_values().collect()
}
