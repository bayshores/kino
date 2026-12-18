//! Help for text whose font lacks a character such as "∞" (`agent/font-help.mjs`): fonts that
//! really draw it, and the update_layer op that draws just those characters in such a font with a
//! textStyleRanges range. set_font uses it (`font_catalog::prepare_set_font`).
//!
//! Installed faces (bundled, imported or already downloaded) are looked at glyph by glyph first.
//! Then a few catalog families. The catalog lists each subset's Unicode range, but a range can
//! include a character its file lacks (Noto Sans Symbols 2 lists "∞" and has none), so a range only
//! rules a family out: kino downloads the subset and looks at the real glyph before naming it.

use std::collections::HashMap;
use std::sync::Arc;

use kino_schema::Layer;
use kino_text::{FontRegistry, FontStyle, RegisteredFace, ResolvedFace};
use serde_json::{Map, Value, json};

use crate::font_catalog::{self, Detail};

/// Tried after the renderer's own fallback families for the characters: families with wide symbol
/// coverage.
const WIDE_FAMILIES: [&str; 6] = [
    "roboto",
    "open-sans",
    "lora",
    "onest",
    "noto-sans-symbols",
    "noto-sans-symbols-2",
];
const MAX_DOWNLOADS: usize = 6;
/// How many fonts set_font names (`fontsWithCharacters`' default limit).
pub(crate) const LIMIT: usize = 3;

/// Characters shown only by a Change text or Counter animation are not in the layer's own text,
/// so no textStyleRanges range can hold them.
const NOT_IN_TEXT: &str = "They come from an animation's text (Change text or Counter), which a range cannot hold: choose one of these fonts for the layer, or change that text.";

/// A face that draws the characters, or the face set_font chose.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Found {
    pub family: String,
    pub weight: f64,
    pub style: String,
    pub font_source: String,
}

/// A layer whose chosen face lacks some of its characters.
pub(crate) struct Lacking<'a> {
    pub layer: &'a Layer,
    pub layer_ref: String,
    pub characters: Vec<String>,
    pub choice: Found,
}

/// What set_font says, and the update_layer ops that draw the layers (one per layer, given only
/// when every layer has one).
pub(crate) struct Help {
    pub message: String,
    pub instead: Option<Vec<Value>>,
}

fn quoted(characters: &[String]) -> String {
    characters
        .iter()
        .take(5)
        .map(|c| serde_json::to_string(c).unwrap_or_default())
        .collect::<Vec<_>>()
        .join(", ")
}

/// "Roboto 900", "Lora 400 italic".
pub(crate) fn font_label(font: &Found) -> String {
    let italic = if font.style == "italic" {
        " italic"
    } else {
        ""
    };
    format!("{} {}{italic}", font.family, font.weight)
}

/// "Roboto 400 (fontSource /api/fonts/...)": what a textStyleRanges style needs to use that font.
fn with_source(font: &Found) -> String {
    format!("{} (fontSource {})", font_label(font), font.font_source)
}

/// The kind of face a family is (`kindOf`): "serif", "monospace" or "sans", from the catalog's
/// category, else from the name. None when neither says.
fn kind_of(family: &str, categories: &HashMap<String, String>) -> Option<&'static str> {
    if let Some(category) = categories.get(&family.to_lowercase()) {
        return Some(match category.as_str() {
            "serif" => "serif",
            "monospace" => "monospace",
            _ => "sans",
        });
    }
    let lower = family.to_lowercase();
    if lower.contains("serif") && !lower.contains("sans") {
        return Some("serif");
    }
    if lower
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|word| word == "mono" || word == "code")
    {
        return Some("monospace");
    }
    lower.contains("sans").then_some("sans")
}

/// The catalog id of a `/api/fonts/fs-<id>--<version>--<weight>-<style>.ttf` source.
fn catalog_id(source: &str) -> Option<&str> {
    source
        .strip_prefix("/api/fonts/fs-")?
        .split("--")
        .next()
        .filter(|id| !id.is_empty())
}

fn resolved(face: &Arc<RegisteredFace>) -> ResolvedFace {
    ResolvedFace {
        face: Arc::clone(face),
        variation: None,
        missing_reference: false,
        missing_glyph: false,
        fallback_for: None,
        missing_for: None,
    }
}

/// Whether these faces together draw every wanted character.
fn draws(fonts: &FontRegistry, faces: &[Arc<RegisteredFace>], wanted: &[String]) -> bool {
    wanted.iter().all(|character| {
        faces
            .iter()
            .any(|face| fonts.covers(&resolved(face), character))
    })
}

fn style_name(style: FontStyle) -> &'static str {
    if style == FontStyle::Italic {
        "italic"
    } else {
        "normal"
    }
}

/// `fontsWithCharacters`: up to `limit` fonts that draw every one of `characters`, one per
/// family: fonts of the same kind as `family` first, then the weight nearest `weight`, then the
/// order kino tries catalog families in. The catalog's error comes back only when none is found.
/// Catalog faces this fetches are added to `fonts`.
pub(crate) async fn fonts_with_characters(
    svc: &crate::AgentService,
    characters: &[String],
    fonts: &mut FontRegistry,
    family: Option<&str>,
    (weight, style): (f64, &str),
    limit: usize,
) -> (Vec<Found>, Option<String>) {
    let mut wanted: Vec<String> = Vec::new();
    for character in characters {
        if !character.trim().is_empty() && !wanted.contains(character) {
            wanted.push(character.clone());
        }
    }
    if wanted.is_empty() {
        return (Vec::new(), None);
    }
    // The catalog: which families it has (offline, only the families already downloaded) and
    // each one's category.
    let data_dir = &svc.config().data_dir;
    let downloads = font_catalog::downloads_on(svc);
    let (families, list_error) = crate::fontsource::catalog_list(data_dir, downloads).await;
    let mut in_catalog: HashMap<String, String> = HashMap::new();
    let mut categories: HashMap<String, String> = HashMap::new();
    for row in families.iter() {
        let (Some(id), Some(name)) = (row["id"].as_str(), row["family"].as_str()) else {
            continue;
        };
        in_catalog.insert(id.to_string(), name.to_string());
        if let Some(category) = row["category"].as_str().filter(|c| !c.is_empty()) {
            categories.insert(name.to_lowercase(), category.to_string());
        }
    }
    // The foundry families are listed when downloads are on.
    let foundry = font_catalog::foundry(svc.config().repo_root.as_deref());
    if downloads {
        for row in foundry.iter() {
            if !in_catalog.contains_key(&row.id) {
                in_catalog.insert(row.id.clone(), row.family.clone());
                if let Some(category) = row.category.as_ref().filter(|c| !c.is_empty()) {
                    categories.insert(row.family.to_lowercase(), category.clone());
                }
            }
        }
    }
    let mut catalog_error =
        list_error.or_else(|| (!downloads).then(|| "font downloads are off".to_string()));
    let kind = family.and_then(|f| kind_of(f, &categories));
    let same_kind = |name: &str| kind.is_none() || kind_of(name, &categories) == kind;
    // The catalog families tried, in order: the renderer's fallback families for these
    // characters, then WIDE_FAMILIES.
    let mut tried: Vec<String> = Vec::new();
    for id in wanted
        .iter()
        .flat_map(|c| crate::glyph_fallback::fallback_catalog_ids(c, ""))
        .chain(WIDE_FAMILIES)
    {
        if !tried.iter().any(|t| t == id) {
            tried.push(id.to_string());
        }
    }
    let mut found: Vec<Found> = Vec::new();
    let add = |found: &mut Vec<Found>, font: Found| {
        if !found.iter().any(|other| other.family == font.family) {
            found.push(font);
        }
    };
    // The search stops at `limit` fonts once one of them is of the same kind.
    let enough =
        |found: &[Found]| found.len() >= limit && found.iter().any(|f| same_kind(&f.family));

    // Installed: the subset files of one catalog face share its source, so they are looked at
    // together.
    let mut by_source: Vec<(String, Vec<Arc<RegisteredFace>>)> = Vec::new();
    for face in fonts.faces() {
        let Some(source) = face.entry.source.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        if style_name(face.entry.style) != style {
            continue;
        }
        match by_source.iter_mut().find(|(s, _)| s == source) {
            Some((_, faces)) => faces.push(Arc::clone(face)),
            None => by_source.push((source.to_string(), vec![Arc::clone(face)])),
        }
    }
    let mut installed: Vec<Found> = by_source
        .iter()
        .filter(|(_, faces)| draws(fonts, faces, &wanted))
        .map(|(source, faces)| Found {
            family: faces[0].entry.family.clone(),
            weight: faces[0].entry.weight,
            style: style.to_string(),
            font_source: source.clone(),
        })
        .collect();
    installed.sort_by(|a, b| {
        (a.weight - weight)
            .abs()
            .total_cmp(&(b.weight - weight).abs())
    });
    for font in installed {
        add(&mut found, font);
    }

    // Catalog: the families tried, the ones of the same kind first.
    let mut ids: Vec<&String> = tried
        .iter()
        .filter(|id| in_catalog.contains_key(*id))
        .collect();
    ids.sort_by_key(|id| !same_kind(&in_catalog[*id]));
    let mut fetched = 0;
    for id in ids {
        if enough(&found) || fetched >= MAX_DOWNLOADS {
            break;
        }
        let detail = match detail_by_id(svc, &families, &foundry, id, downloads).await {
            Ok(detail) => detail,
            Err(error) => {
                catalog_error = Some(error);
                continue;
            }
        };
        if found.iter().any(|f| f.family == detail.family) {
            continue;
        }
        let Some((face_weight, face_style)) = font_catalog::nearest(&detail, weight, style) else {
            continue;
        };
        let ranges: Vec<Vec<(u32, u32)>> = detail
            .variants
            .iter()
            .filter(|(w, s, _)| *w == face_weight && *s == face_style)
            .flat_map(|(_, _, subsets)| subsets)
            .filter_map(|subset| {
                crate::fontsource::parse_unicode_range(
                    detail.unicode_range.get(subset).map_or("", String::as_str),
                )
            })
            .collect();
        let listed = |character: &String| {
            character.chars().all(|part| {
                let p = part as u32;
                crate::fontsource::ignorable(part)
                    || ranges
                        .iter()
                        .any(|r| r.iter().any(|(a, b)| p >= *a && p <= *b))
            })
        };
        if !wanted.iter().all(listed) {
            continue;
        }
        fetched += 1;
        let kept = match font_catalog::ensure_faces(
            data_dir,
            &detail,
            face_weight,
            &face_style,
            &wanted.concat(),
            downloads,
        )
        .await
        {
            Ok(kept) => kept,
            Err(error) => {
                catalog_error = Some(error);
                continue;
            }
        };
        for face in &kept {
            font_catalog::register_face(fonts, face);
        }
        let Some(source) = kept.first().map(|face| face.src.clone()) else {
            continue;
        };
        let faces: Vec<Arc<RegisteredFace>> = fonts
            .faces()
            .iter()
            .filter(|face| face.entry.source.as_deref() == Some(source.as_str()))
            .cloned()
            .collect();
        if draws(fonts, &faces, &wanted) {
            add(
                &mut found,
                Found {
                    family: kept[0].family.clone(),
                    weight: f64::from(face_weight),
                    style: face_style,
                    font_source: source,
                },
            );
        }
    }
    let tried_index = |font: &Found| {
        catalog_id(&font.font_source)
            .and_then(|id| tried.iter().position(|t| t == id))
            .unwrap_or(tried.len())
    };
    found.sort_by(|a, b| {
        (!same_kind(&a.family))
            .cmp(&!same_kind(&b.family))
            .then(
                (a.weight - weight)
                    .abs()
                    .total_cmp(&(b.weight - weight).abs()),
            )
            .then(tried_index(a).cmp(&tried_index(b)))
    });
    found.truncate(limit);
    let error = if found.is_empty() {
        catalog_error
    } else {
        None
    };
    (found, error)
}

/// `catalog.detail(id)`: a Google family of the list, else a foundry family.
async fn detail_by_id(
    svc: &crate::AgentService,
    families: &[Value],
    foundry: &[font_catalog::FoundryFamily],
    id: &str,
    downloads: bool,
) -> Result<Detail, String> {
    if let Some(row) = families.iter().find(|row| row["id"].as_str() == Some(id)) {
        return crate::fontsource::detail(&svc.config().data_dir, row, downloads).await;
    }
    foundry
        .iter()
        .find(|row| row.id == id)
        .map(Detail::from_foundry)
        .ok_or_else(|| format!("Font {id} is not in kino's font catalog."))
}

/// A textStyleRanges range: UTF-16 start and end, and its style keys.
type Range = (usize, usize, Map<String, Value>);

fn ranges_of(layer: &Layer) -> Vec<Range> {
    layer
        .text_style_ranges
        .iter()
        .flatten()
        .filter_map(|range| {
            let style = serde_json::to_value(&range.style).ok()?;
            Some((range.start, range.end, style.as_object()?.clone()))
        })
        .collect()
}

/// `mergeAdjacent`: empty ranges dropped, touching ranges of the same style joined.
fn merge_adjacent(ranges: Vec<Range>) -> Vec<Range> {
    let mut merged: Vec<Range> = Vec::new();
    for (start, end, style) in ranges {
        if start == end || style.is_empty() {
            continue;
        }
        match merged.last_mut() {
            Some(previous) if previous.1 == start && previous.2 == style => previous.1 = end,
            _ => merged.push((start, end, style)),
        }
    }
    merged
}

/// `withWholeTextStyle` for a face: the ranges without their own face keys.
fn without_face(ranges: Vec<Range>) -> Vec<Range> {
    merge_adjacent(
        ranges
            .into_iter()
            .map(|(start, end, mut style)| {
                for key in ["fontFamily", "fontWeight", "fontStyle", "fontSource"] {
                    style.remove(key);
                }
                (start, end, style)
            })
            .collect(),
    )
}

/// `withCharactersInFont`: the ranges with only the graphemes of `text` that hold `characters`
/// drawn in `font` (one range per run, other ranges kept). None when the text has none of them.
fn with_characters_in_font(
    text: &str,
    ranges: Vec<Range>,
    characters: &[String],
    font: &Found,
    layer_style: &str,
) -> Option<Vec<Range>> {
    let mut style = Map::new();
    style.insert("fontFamily".into(), json!(font.family));
    style.insert("fontWeight".into(), json!(font.weight));
    style.insert("fontSource".into(), json!(font.font_source));
    if font.style != layer_style {
        style.insert("fontStyle".into(), json!(font.style));
    }
    // `graphemesWith`: the graphemes that are, or hold, one of the characters.
    let mut patches: Vec<(usize, usize)> = Vec::new();
    for part in kino_text::grapheme_spans(text) {
        let holds = characters.contains(&part.text)
            || part
                .text
                .chars()
                .any(|point| characters.contains(&point.to_string()));
        if !holds {
            continue;
        }
        match patches.last_mut() {
            Some(previous) if previous.1 == part.utf16_start => previous.1 = part.utf16_end,
            _ => patches.push((part.utf16_start, part.utf16_end)),
        }
    }
    if patches.is_empty() {
        return None;
    }
    // `withTextStylePatches`: every boundary of the ranges and patches, each piece styled.
    let mut bounds: Vec<usize> = ranges
        .iter()
        .flat_map(|(s, e, _)| [*s, *e])
        .chain(patches.iter().flat_map(|(s, e)| [*s, *e]))
        .collect();
    bounds.sort_unstable();
    bounds.dedup();
    let mut out: Vec<Range> = Vec::new();
    for pair in bounds.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        let mut piece = ranges
            .iter()
            .find(|(s, e, _)| *s <= start && *e >= end)
            .map(|(_, _, style)| style.clone())
            .unwrap_or_default();
        if patches.iter().any(|(s, e)| *s <= start && *e >= end) {
            for (key, value) in &style {
                piece.insert(key.clone(), value.clone());
            }
        }
        out.push((start, end, piece));
    }
    Some(merge_adjacent(out))
}

fn ranges_value(ranges: Vec<Range>) -> Value {
    Value::Array(
        ranges
            .into_iter()
            .map(|(start, end, style)| json!({ "start": start, "end": end, "style": style }))
            .collect(),
    )
}

/// The update_layer properties that set the chosen face and draw only `characters` in `font`.
fn face_with_range(
    layer: &Layer,
    characters: &[String],
    choice: &Found,
    font: &Found,
) -> Option<Value> {
    let ranges = without_face(ranges_of(layer));
    let ranges = with_characters_in_font(&layer.text, ranges, characters, font, &choice.style)?;
    Some(json!({
        "fontFamily": choice.family,
        "fontWeight": choice.weight,
        "fontStyle": choice.style,
        "fontSource": choice.font_source,
        "textStyleRanges": ranges_value(ranges),
    }))
}

/// "noto-sans-sc" to "Noto Sans SC", "noto-sans-arabic" to "Noto Sans Arabic".
fn font_name_of_id(id: &str) -> String {
    id.split('-')
        .map(|part| {
            if part.chars().count() <= 2 {
                part.to_uppercase()
            } else {
                let mut chars = part.chars();
                chars.next().map_or_else(String::new, |first| {
                    first.to_uppercase().chain(chars).collect()
                })
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The font file to import for characters no font here has: the Noto family for their script,
/// named with its usual file name. Empty for characters with no single script.
fn file_to_import(characters: &[String]) -> String {
    let id = characters.iter().find_map(|c| {
        crate::glyph_fallback::fallback_catalog_ids(c, "")
            .first()
            .copied()
            .filter(|id| {
                *id != "noto-sans"
                    && !id.starts_with("noto-sans-symbols")
                    && *id != "noto-color-emoji"
            })
    });
    id.map_or_else(String::new, |id| {
        let name = font_name_of_id(id);
        format!(
            " A free one is {name} (a file named like {}-Regular.ttf).",
            name.replace(' ', "")
        )
    })
}

fn nothing_found(characters: &[String], catalog_error: Option<&str>) -> String {
    let error = catalog_error.map_or_else(String::new, |e| {
        format!(" (the catalog could not be searched: {e})")
    });
    let it = if characters.len() == 1 { "it" } else { "them" };
    format!(
        "No installed font and no catalog font kino looked at has {}{error}. Change the text, or project import a font file that has {it}.{}",
        quoted(characters),
        file_to_import(characters)
    )
}

/// `missingCharactersHelp`: set_font cannot give some layers the face it chose, each lacks some of
/// its characters. The message names fonts that have them (glyphs checked); `instead` holds one
/// update_layer op per layer that sets the face and draws just those characters in the first font
/// that has them, given only when every layer has such an op.
pub(crate) async fn missing_characters_help(
    svc: &crate::AgentService,
    lacking: &[Lacking<'_>],
    fonts: &mut FontRegistry,
    op_number: usize,
) -> Help {
    // Layers that lack the same characters share one search.
    let mut searches: HashMap<String, (Vec<Found>, Option<String>)> = HashMap::new();
    // What a layer lacks and the fonts that have it, with the layers it is true of.
    let mut notes: Vec<(String, Vec<String>)> = Vec::new();
    let mut note = |text: String, layer_ref: &str| match notes.iter_mut().find(|(t, _)| *t == text)
    {
        Some((_, refs)) => refs.push(layer_ref.to_string()),
        None => notes.push((text, vec![layer_ref.to_string()])),
    };
    let mut instead: Vec<Value> = Vec::new();
    let mut first_font: Option<Found> = None;
    for entry in lacking {
        let searched: Vec<String> = kino_text::grapheme_spans(&entry.layer.text)
            .into_iter()
            .map(|part| part.text)
            .filter(|part| {
                entry.characters.contains(part)
                    || part
                        .chars()
                        .any(|point| entry.characters.contains(&point.to_string()))
            })
            .collect();
        let wanted = if searched.is_empty() {
            entry.characters.clone()
        } else {
            searched
        };
        let key = json!([wanted, entry.choice.weight, entry.choice.style]).to_string();
        if !searches.contains_key(&key) {
            let result = fonts_with_characters(
                svc,
                &wanted,
                fonts,
                Some(&entry.choice.family),
                (entry.choice.weight, &entry.choice.style),
                LIMIT,
            )
            .await;
            searches.insert(key.clone(), result);
        }
        let (found, catalog_error) = &searches[&key];
        let lacks = format!(
            "{} does not include {}.",
            entry.choice.family,
            quoted(&entry.characters)
        );
        let Some(first) = found.first() else {
            note(
                format!(
                    "{lacks} {}",
                    nothing_found(&entry.characters, catalog_error.as_deref())
                ),
                &entry.layer_ref,
            );
            continue;
        };
        let it = if entry.characters.len() == 1 {
            "it"
        } else {
            "them"
        };
        let named = format!(
            "Fonts with {it} (glyphs checked): {}.",
            found.iter().map(with_source).collect::<Vec<_>>().join(", ")
        );
        let Some(properties) =
            face_with_range(entry.layer, &entry.characters, &entry.choice, first)
        else {
            note(format!("{lacks} {named} {NOT_IN_TEXT}"), &entry.layer_ref);
            continue;
        };
        note(format!("{lacks} {named}"), &entry.layer_ref);
        first_font.get_or_insert_with(|| first.clone());
        instead.push(
            json!({ "op": "update_layer", "layerId": entry.layer_ref, "properties": properties }),
        );
    }
    let said = notes
        .iter()
        .map(|(text, refs)| {
            if lacking.len() > 1 {
                format!("{}: {text}", refs.join(", "))
            } else {
                text.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let (Some(first), Some(font)) = (lacking.first(), first_font) else {
        return Help {
            message: said,
            instead: None,
        };
    };
    if instead.len() < lacking.len() {
        return Help {
            message: said,
            instead: None,
        };
    }
    let drawn = if lacking.len() > 1 {
        "the characters each layer lacks in the first font named for it".to_string()
    } else {
        format!("{} in {}", quoted(&first.characters), font_label(&font))
    };
    Help {
        message: format!(
            "{said} \"instead\" keeps {} and draws only {drawn} (a textStyleRanges range); edit {{retry, fix:{{\"{op_number}\": instead}}}} sends it in place of this op.",
            first.choice.family
        ),
        instead: Some(instead),
    }
}

/// `fontsLibraryText` for a search of one character: library {topic:"fonts", search:"∞"} names
/// up to 5 fonts that really draw it (glyphs checked), each with its fontSource.
pub(crate) async fn one_character_fonts(
    svc: &crate::AgentService,
    term: &str,
) -> crate::ToolResponse {
    let characters = vec![term.to_string()];
    let mut fonts = FontRegistry::with_bundled();
    let (found, catalog_error) =
        fonts_with_characters(svc, &characters, &mut fonts, None, (400.0, "normal"), 5).await;
    let listed: Vec<Value> = found
        .iter()
        .map(|font| {
            json!({ "family": font.family, "weight": font.weight,
            "style": font.style, "fontSource": font.font_source })
        })
        .collect();
    let text = if found.is_empty() {
        nothing_found(&characters, catalog_error.as_deref())
    } else {
        let term = quoted(&characters);
        format!(
            "fonts with {term} (glyphs checked): {}\nTo draw only {term} in one, give it a textStyleRanges range {{start, end, style:{{fontFamily, fontWeight, fontSource}}}} with update_layer; check's missing_glyphs fix is that op.",
            found
                .iter()
                .map(|font| format!("{} {}", font_label(font), font.font_source))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    crate::ToolResponse::ok(json!({ "topic": "fonts", "fonts": listed }), text)
}

/// check's render check for characters no face here draws (checks.mjs `checkDocument`).
pub(crate) const GLYPHS_RULE: &str = "missing_glyphs";
/// Its fix until fonts that have the characters are looked up.
pub(crate) const GLYPHS_FIX: &str =
    "Choose a font that has these characters (set_font), or change the text.";

/// The texts a text layer draws (`variants`): its own text with its ranges, and without ranges
/// each enabled change-text animation's other text and a counter's digits.
fn variants(layer: &Layer) -> Vec<(String, bool)> {
    fn walk(value: &Value, own: &str, out: &mut Vec<(String, bool)>) {
        match value {
            Value::Object(map) => {
                let enabled = map.get("enabled") != Some(&json!(false));
                let text = match map.get("kind").and_then(Value::as_str) {
                    Some("change-text") if enabled => map
                        .get("text")
                        .and_then(Value::as_str)
                        .filter(|text| *text != own),
                    Some("counter") if enabled => Some("0123456789-., "),
                    _ => None,
                };
                if let Some(text) = text
                    && !out.iter().any(|(t, ranged)| t == text && !ranged)
                {
                    out.push((text.to_string(), false));
                }
                map.values().for_each(|v| walk(v, own, out));
            }
            Value::Array(list) => list.iter().for_each(|v| walk(v, own, out)),
            _ => {}
        }
    }
    let mut out = vec![(layer.text.clone(), true)];
    if !layer.animations.is_empty()
        && let Ok(animations) = serde_json::to_value(&layer.animations)
    {
        walk(&animations, &layer.text, &mut out);
    }
    out
}

/// `layerGlyphProblems`: the graphemes of a text layer's texts that no face here draws (each
/// once per family that lacks it), read from the faces already in `fonts` (nothing is fetched).
pub(crate) fn layer_glyph_problems(layer: &Layer, fonts: &FontRegistry) -> Vec<String> {
    if layer.layer_type != kino_schema::LayerType::Text {
        return Vec::new();
    }
    let base = crate::glyph_fallback::spec_of(layer);
    let ranges: Vec<_> = layer.text_style_ranges.iter().flatten().collect();
    let mut problems: Vec<(String, String)> = Vec::new();
    for (text, ranged) in variants(layer) {
        let length = kino_text::utf16_len(&text);
        let mut bounds = vec![0, length];
        if ranged {
            bounds.extend(
                ranges
                    .iter()
                    .flat_map(|r| [r.start.min(length), r.end.min(length)]),
            );
        }
        bounds.sort_unstable();
        bounds.dedup();
        for pair in bounds.windows(2) {
            let (start, end) = (pair[0], pair[1]);
            let mut spec = base.clone();
            if let Some(range) = ranges
                .iter()
                .filter(|_| ranged)
                .find(|r| r.start <= start && r.end >= end)
            {
                let style = &range.style;
                if let Some(family) = &style.font_family {
                    spec.family.clone_from(family);
                }
                if let Some(source) = &style.font_source {
                    spec.source = (!source.is_empty()).then(|| source.clone());
                }
                if let Some(weight) = style.font_weight.filter(|w| w.is_finite() && *w > 0.0) {
                    spec.weight = weight;
                }
                if let Some(slant) = style.font_style {
                    spec.style = if slant == kino_schema::FontStyle::Italic {
                        FontStyle::Italic
                    } else {
                        FontStyle::Normal
                    };
                }
            }
            let piece = &text[kino_text::utf16_to_utf8_offset_lossy(&text, start)
                ..kino_text::utf16_to_utf8_offset_lossy(&text, end)];
            let piece = match layer.text_case {
                kino_schema::TextCase::Upper => piece.to_uppercase(),
                kino_schema::TextCase::Lower => piece.to_lowercase(),
                kino_schema::TextCase::Normal => piece.to_string(),
            };
            // A face that is not here is the missing_font warning's.
            let Ok(runs) = fonts.text_runs(&piece, &spec) else {
                continue;
            };
            for run in runs.iter().filter(|run| run.face.missing_glyph) {
                let family = run.face.missing_for.clone().unwrap_or_default();
                for part in kino_text::grapheme_spans(&run.text) {
                    let blank = part.text.trim().is_empty()
                        || part.text.chars().all(crate::fontsource::ignorable);
                    let key = (family.clone(), part.text);
                    if !blank && !problems.contains(&key) {
                        problems.push(key);
                    }
                }
            }
        }
    }
    problems.into_iter().map(|(_, text)| text).collect()
}

/// The missing_glyphs warnings of one scene's text layers, put before the quality findings as
/// the original's `mergeFindings` does (a waiver `{code, target}` silences one; `codes` limits
/// the check to some rules). Kept with the report, so a check of the same revision costs nothing.
pub(crate) fn add_glyph_findings(
    report: &mut kino_quality::CheckReport,
    doc: &kino_schema::Document,
    scene: &kino_schema::Scene,
    fonts: &FontRegistry,
    (codes, real): (Option<&[String]>, bool),
) {
    if codes.is_some_and(|codes| !codes.iter().any(|code| code == GLYPHS_RULE)) {
        return;
    }
    let mut findings = Vec::new();
    let mut fixes = Vec::new();
    for layer in &scene.layers {
        let glyphs = layer_glyph_problems(layer, fonts);
        if glyphs.is_empty() {
            continue;
        }
        let shown: Vec<String> = glyphs.iter().take(5).cloned().collect();
        let mut finding = kino_quality::Finding::new(
            GLYPHS_RULE,
            kino_quality::Severity::Warn,
            format!(
                "{} has characters its font lacks ({}); they render as boxes.",
                layer.id,
                quoted(&shown)
            ),
        )
        .with_item(layer.id.clone())
        .with_fix(kino_quality::FixSpec::Hint {
            text: GLYPHS_FIX.to_string(),
            call: None,
        });
        let waiver = doc.check_waivers.iter().flatten().find(|w| {
            w.code == GLYPHS_RULE
                && (w.target == "*" || w.target == layer.id || w.target == scene.id)
        });
        if let Some(waiver) = waiver {
            finding.waived = true;
            finding.waiver_reason = Some(waiver.reason.clone());
            report.counts.waived += 1;
            report.waived.push(finding);
            continue;
        }
        report.counts.warn += 1;
        report.final_render_blocked |= kino_quality::blocks_final(&finding, real);
        fixes.push(kino_quality::AutoFixSuggestion {
            rule: GLYPHS_RULE.to_string(),
            item_id: Some(layer.id.clone()),
            auto: false,
            ops: Vec::new(),
            hint: Some(GLYPHS_FIX.to_string()),
        });
        findings.push(finding);
    }
    if findings.is_empty() {
        return;
    }
    report.top_findings.splice(0..0, findings.iter().cloned());
    report.top_findings.truncate(10);
    report.findings.splice(0..0, findings);
    report.auto_fixes.splice(0..0, fixes);
}

/// What `missingGlyphsHelp` adds to a missing_glyphs warning: the fonts that have the characters
/// (glyphs checked), and its fix: the update_layer op that draws just those characters in the
/// first of them, or the words that say what to do instead.
pub(crate) struct GlyphHelp {
    pub message: String,
    pub fix: Result<Value, String>,
}

/// `missingGlyphsHelp` for one layer and the characters it lacks.
pub(crate) async fn missing_glyphs_help(
    svc: &crate::AgentService,
    layer: &Layer,
    characters: &[String],
    fonts: &mut FontRegistry,
) -> GlyphHelp {
    let weight = if layer.font_weight > 0.0 && layer.font_weight.is_finite() {
        layer.font_weight
    } else {
        400.0
    };
    let style = if layer.font_style == kino_schema::FontStyle::Italic {
        "italic"
    } else {
        "normal"
    };
    let (found, catalog_error) = fonts_with_characters(
        svc,
        characters,
        fonts,
        Some(&layer.font_family),
        (weight, style),
        LIMIT,
    )
    .await;
    let Some(first) = found.first() else {
        return GlyphHelp {
            message: String::new(),
            fix: Err(nothing_found(characters, catalog_error.as_deref())),
        };
    };
    let message = format!(
        "{} {} them (glyphs checked)",
        found.iter().map(with_source).collect::<Vec<_>>().join(", "),
        if found.len() == 1 { "has" } else { "have" }
    );
    let Some(ranges) =
        with_characters_in_font(&layer.text, ranges_of(layer), characters, first, style)
    else {
        return GlyphHelp {
            message: format!("{message}."),
            fix: Err(NOT_IN_TEXT.to_string()),
        };
    };
    GlyphHelp {
        message: format!(
            "{message}; the fix draws only those characters in {}.",
            font_label(first)
        ),
        fix: Ok(json!({ "op": "update_layer", "layerId": layer.id,
            "properties": { "textStyleRanges": ranges_value(ranges) } })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(text: &str, ranges: Value) -> Layer {
        let mut layer = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, "title");
        layer.text = text.to_string();
        layer.text_style_ranges = serde_json::from_value(ranges).expect("ranges");
        layer
    }

    #[test]
    fn glyph_problems_read_the_texts_a_layer_draws_as_the_original() {
        // layerGlyphProblems: the layer's own text, then an enabled change-text animation's other
        // text; a disabled one and blank characters are not looked at.
        let mut title = layer("A \u{e000}", json!([]));
        title.animations = serde_json::from_value(json!([
            { "id": "a1", "name": "a1", "kind": "change-text", "text": "B\u{e001}", "start": 0,
              "duration": 1 },
            { "id": "a2", "name": "a2", "kind": "change-text", "text": "\u{e002}", "start": 0,
              "duration": 1, "enabled": false }
        ]))
        .expect("animations");
        let fonts = FontRegistry::with_bundled();
        assert_eq!(
            layer_glyph_problems(&title, &fonts),
            vec!["\u{e000}".to_string(), "\u{e001}".to_string()]
        );
    }

    #[test]
    fn the_range_draws_only_the_lacking_characters_as_the_original() {
        let anton = Found {
            family: "Anton".into(),
            weight: 400.0,
            style: "normal".into(),
            font_source: "/api/fonts/fs-anton--1.0.0--400-normal.ttf".into(),
        };
        let roboto = Found {
            family: "Roboto".into(),
            weight: 400.0,
            style: "normal".into(),
            font_source: "/api/fonts/fs-roboto--1.0.0--400-normal.ttf".into(),
        };
        let infinity = vec!["\u{221e}".to_string()];
        // "GLOW +∞": the face is set, its own face keys leave the ranges, and one range draws "∞".
        let props = face_with_range(
            &layer(
                "GLOW +\u{221e}",
                json!([{ "start": 0, "end": 4, "style": { "fontFamily": "Inter", "fontSize": 90 } }]),
            ),
            &infinity,
            &anton,
            &roboto,
        )
        .expect("a range");
        assert_eq!(
            props,
            json!({ "fontFamily": "Anton", "fontWeight": 400.0, "fontStyle": "normal",
                "fontSource": anton.font_source,
                "textStyleRanges": [
                    { "start": 0, "end": 4, "style": { "fontSize": 90.0 } },
                    { "start": 6, "end": 7, "style": { "fontFamily": "Roboto", "fontWeight": 400.0,
                        "fontSource": roboto.font_source } }
                ] })
        );
        // Only in an animation's text: no range can hold it.
        assert!(face_with_range(&layer("GLOW", json!([])), &infinity, &anton, &roboto).is_none());
        // Names and wording of the original.
        assert_eq!(font_name_of_id("noto-sans-sc"), "Noto Sans SC");
        assert_eq!(font_label(&roboto), "Roboto 400");
        assert_eq!(
            nothing_found(&infinity, Some("font downloads are off")),
            "No installed font and no catalog font kino looked at has \"\u{221e}\" (the catalog could not be searched: font downloads are off). Change the text, or project import a font file that has it."
        );
        assert!(
            nothing_found(&["\u{e2a}".to_string()], None).ends_with(
                "has it. A free one is Noto Sans Thai (a file named like NotoSansThai-Regular.ttf)."
            ),
            "{}",
            nothing_found(&["\u{e2a}".to_string()], None)
        );
        let none = HashMap::new();
        assert_eq!(kind_of("Roboto Mono", &none), Some("monospace"));
        assert_eq!(kind_of("Noto Serif", &none), Some("serif"));
        assert_eq!(kind_of("Anton", &none), None);
    }
}
