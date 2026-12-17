//! Public fallback faces for characters a text's own face lacks, as the original
//! (`engine/fontFallback.js` `fallbackCatalogIds`, `engine/fontGlyphReferences.js`
//! `fallbackFontRequests`, `backend/font-selection.mjs` `ensureFallbackFonts`).
//!
//! An edit that sets a text layer's font or changes its text looks for graphemes no face here
//! draws, and fetches the Noto family of kino's font catalog that draws their script: only the
//! subsets those graphemes use, and the download asks only for those graphemes, never the
//! surrounding text. A failure leaves the characters as boxes (check names them), as the
//! original's agent calls do. Renders draw kept fallback faces through
//! `StageMedia::register_fonts` (`register_kept`).

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::LazyLock;

use kino_schema::{Document, Layer, LayerType};
use kino_text::{FontRegistry, FontSpec, FontStyle};
use regex::Regex;
use serde_json::Value;

/// The most UTF-16 units one request's grapheme list carries (`fallbackFontRequests`).
const MOST_TEXT: usize = 65_536;

/// A script and its Noto family (`scriptFamilies`).
const SCRIPT_FAMILIES: [(&str, &str); 23] = [
    ("Arabic", "noto-sans-arabic"),
    ("Hebrew", "noto-sans-hebrew"),
    ("Devanagari", "noto-sans-devanagari"),
    ("Bengali", "noto-sans-bengali"),
    ("Gurmukhi", "noto-sans-gurmukhi"),
    ("Gujarati", "noto-sans-gujarati"),
    ("Oriya", "noto-sans-oriya"),
    ("Tamil", "noto-sans-tamil"),
    ("Telugu", "noto-sans-telugu"),
    ("Kannada", "noto-sans-kannada"),
    ("Malayalam", "noto-sans-malayalam"),
    ("Sinhala", "noto-sans-sinhala"),
    ("Thai", "noto-sans-thai"),
    ("Lao", "noto-sans-lao"),
    ("Tibetan", "noto-serif-tibetan"),
    ("Myanmar", "noto-sans-myanmar"),
    ("Khmer", "noto-sans-khmer"),
    ("Ethiopic", "noto-sans-ethiopic"),
    ("Georgian", "noto-sans-georgian"),
    ("Armenian", "noto-sans-armenian"),
    ("Hangul", "noto-sans-kr"),
    ("Hiragana", "noto-sans-jp"),
    ("Katakana", "noto-sans-jp"),
];
const HAN_FAMILIES: [&str; 5] = [
    "noto-sans-sc",
    "noto-sans-tc",
    "noto-sans-hk",
    "noto-sans-jp",
    "noto-sans-kr",
];
const OTHER_FAMILIES: [&str; 4] = [
    "noto-color-emoji",
    "noto-sans",
    "noto-sans-symbols",
    "noto-sans-symbols-2",
];

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("fallback pattern")
}

static SCRIPTS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    SCRIPT_FAMILIES
        .iter()
        .map(|(script, id)| (pattern(&format!(r"\p{{Script_Extensions={script}}}")), *id))
        .collect()
});
static BLANK: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^[\s\p{Default_Ignorable_Code_Point}\p{Control}]+$"));
static PRESENTATION: LazyLock<Regex> = LazyLock::new(|| pattern(r"\p{Emoji_Presentation}"));
static KEYCAP: LazyLock<Regex> = LazyLock::new(|| pattern(r"^[#*0-9]\x{FE0F}?\x{20E3}$"));
static EMOJI: LazyLock<Regex> = LazyLock::new(|| pattern(r"\p{Emoji}"));
static PICTOGRAPHIC: LazyLock<Regex> = LazyLock::new(|| pattern(r"\p{Extended_Pictographic}"));
static KANA: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\p{Script_Extensions=Hiragana}|\p{Script_Extensions=Katakana}"));
static HANGUL: LazyLock<Regex> = LazyLock::new(|| pattern(r"\p{Script_Extensions=Hangul}"));
static HAN: LazyLock<Regex> = LazyLock::new(|| pattern(r"\p{Script_Extensions=Han}"));
static LATIN_GREEK_CYRILLIC: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"[\p{Script_Extensions=Latin}\p{Script_Extensions=Greek}\p{Script_Extensions=Cyrillic}]",
    )
});

/// `isEmojiGrapheme`: presentation selectors and whole emoji sequences stay with their grapheme.
fn is_emoji_grapheme(text: &str) -> bool {
    if text.contains('\u{FE0E}') {
        return false;
    }
    PRESENTATION.is_match(text)
        || KEYCAP.is_match(text)
        || (text.contains('\u{FE0F}') && EMOJI.is_match(text))
        || (text.contains('\u{200D}') && PICTOGRAPHIC.is_match(text))
}

/// `hanFamilies`: the line's own other script picks the Han form tried first (kana: Japanese,
/// Hangul: Korean, neither: Simplified Chinese); the other CJK families follow.
fn han_families(context: &str) -> Vec<&'static str> {
    let first = if KANA.is_match(context) {
        "noto-sans-jp"
    } else if HANGUL.is_match(context) {
        "noto-sans-kr"
    } else {
        "noto-sans-sc"
    };
    std::iter::once(first)
        .chain(HAN_FAMILIES.into_iter().filter(|id| *id != first))
        .collect()
}

/// `fallbackCatalogIds`: the catalog families tried for `grapheme`, in order. Their subsets'
/// coverage is checked before use.
pub(crate) fn fallback_catalog_ids(grapheme: &str, context: &str) -> Vec<&'static str> {
    if grapheme.is_empty() || BLANK.is_match(grapheme) {
        return Vec::new();
    }
    if is_emoji_grapheme(grapheme) {
        return vec!["noto-color-emoji"];
    }
    if let Some((_, id)) = SCRIPTS.iter().find(|(test, _)| test.is_match(grapheme)) {
        return vec![id, "noto-sans"];
    }
    if HAN.is_match(grapheme) {
        return han_families(context);
    }
    if LATIN_GREEK_CYRILLIC.is_match(grapheme) {
        return vec!["noto-sans"];
    }
    vec!["noto-sans-symbols-2", "noto-sans-symbols", "noto-sans"]
}

/// Whether `id` is one of the fallback families (their kept faces draw any text that needs them).
pub(crate) fn is_fallback_id(id: &str) -> bool {
    SCRIPT_FAMILIES.iter().any(|(_, family)| *family == id)
        || HAN_FAMILIES.contains(&id)
        || OTHER_FAMILIES.contains(&id)
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The face a text layer asks for, as the renderer resolves it.
pub(crate) fn spec_of(layer: &Layer) -> FontSpec {
    let weight = if layer.font_weight > 0.0 && layer.font_weight.is_finite() {
        layer.font_weight
    } else {
        400.0
    };
    FontSpec {
        family: layer.font_family.clone(),
        source: (!layer.font_source.is_empty()).then(|| layer.font_source.clone()),
        weight,
        style: if layer.font_style == kino_schema::FontStyle::Italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
        axes: Default::default(),
        animated_axes: false,
    }
}

/// The text layers of `after` whose text or face this edit set (new ones too), each with the
/// text it draws (`fontGlyphReferences` for those layers: its text, change-text texts and a
/// counter's digits) and its face.
pub(crate) fn changed_references(before: &Document, after: &Document) -> Vec<(String, FontSpec)> {
    let earlier: HashMap<&str, &Layer> = before
        .scenes
        .iter()
        .flat_map(|s| &s.layers)
        .filter(|l| l.layer_type == LayerType::Text)
        .map(|l| (l.id.as_str(), l))
        .collect();
    let same = |a: &Layer, b: &Layer| {
        a.text == b.text
            && a.font_family == b.font_family
            && a.font_source == b.font_source
            && a.font_weight == b.font_weight
            && a.font_style == b.font_style
            && a.animations == b.animations
    };
    after
        .scenes
        .iter()
        .flat_map(|s| &s.layers)
        .filter(|l| l.layer_type == LayerType::Text)
        .filter(|l| earlier.get(l.id.as_str()).is_none_or(|was| !same(was, l)))
        .map(|l| (crate::font_catalog::layer_text(l), spec_of(l)))
        .filter(|(text, _)| !text.is_empty())
        .collect()
}

/// One download's candidates, its graphemes joined by new lines, and a face to test them with.
type Request = (Vec<&'static str>, String, FontSpec);

/// `fallbackFontRequests`: the graphemes no face here draws, grouped by their candidate families,
/// split so no request carries more than `MOST_TEXT`.
fn requests(references: &[(String, FontSpec)], fonts: &FontRegistry) -> Vec<Request> {
    let mut groups: Vec<(Vec<&'static str>, Vec<String>, FontSpec)> = Vec::new();
    for (text, spec) in references {
        let Ok(runs) = fonts.text_runs(text, spec) else {
            continue;
        };
        for run in runs.iter().filter(|run| run.face.missing_glyph) {
            for grapheme in kino_text::grapheme_spans(&run.text) {
                let candidates = fallback_catalog_ids(&grapheme.text, text);
                if candidates.is_empty() || utf16_len(&grapheme.text) > MOST_TEXT {
                    continue;
                }
                match groups.iter_mut().find(|(ids, _, _)| *ids == candidates) {
                    Some((_, graphemes, _)) => {
                        if !graphemes.contains(&grapheme.text) {
                            graphemes.push(grapheme.text);
                        }
                    }
                    None => groups.push((candidates, vec![grapheme.text], spec.clone())),
                }
            }
        }
    }
    let mut out = Vec::new();
    for (candidates, graphemes, spec) in groups {
        let mut text = String::new();
        for grapheme in graphemes {
            if !text.is_empty() && utf16_len(&text) + utf16_len(&grapheme) + 1 > MOST_TEXT {
                out.push((candidates.clone(), std::mem::take(&mut text), spec.clone()));
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&grapheme);
        }
        if !text.is_empty() {
            out.push((candidates, text, spec));
        }
    }
    out
}

/// The graphemes of `graphemes` some face of `fonts` still lacks.
fn unresolved(fonts: &FontRegistry, graphemes: &[String], spec: &FontSpec) -> Vec<String> {
    graphemes
        .iter()
        .filter(|g| {
            fonts
                .text_runs(g, spec)
                .map_or(true, |runs| runs.iter().any(|run| run.face.missing_glyph))
        })
        .cloned()
        .collect()
}

/// `ensureFallbackFonts` for the text layers this edit changed: each request's candidate
/// families in order, a normal face at the weight kept for that family or else its weight
/// nearest 400, until every grapheme is drawn. The fetched faces join `fonts`; a failure is
/// left unsaid (the characters show as boxes).
pub(crate) async fn ensure(
    svc: &crate::AgentService,
    references: &[(String, FontSpec)],
    fonts: &mut FontRegistry,
) {
    let requests = requests(references, fonts);
    if requests.is_empty() {
        return;
    }
    let data_dir = svc.config().data_dir.clone();
    fetch(
        &data_dir,
        crate::font_catalog::downloads_on(svc),
        requests,
        fonts,
    )
    .await;
}

async fn fetch(data_dir: &Path, downloads: bool, requests: Vec<Request>, fonts: &mut FontRegistry) {
    for (candidates, text, spec) in requests {
        let graphemes: Vec<String> = kino_text::grapheme_spans(&text)
            .into_iter()
            .map(|g| g.text)
            .filter(|g| g != "\n")
            .collect();
        let mut remaining = unresolved(fonts, &graphemes, &spec);
        for id in candidates {
            if remaining.is_empty() {
                break;
            }
            let Some(row) = crate::fontsource::listed_by_id(data_dir, id, downloads).await else {
                continue;
            };
            let listed = |key: &str| row[key].as_array().cloned().unwrap_or_default();
            if !listed("styles").contains(&Value::from("normal")) {
                continue;
            }
            let kept = crate::font_catalog::kept_faces(data_dir)
                .iter()
                .filter(|face| face.catalog_id == id && face.style == "normal")
                .min_by(|a, b| natural(&a.version, &b.version))
                .map(|face| face.weight);
            let nearest = || {
                listed("weights")
                    .iter()
                    .filter_map(Value::as_u64)
                    .filter_map(|w| u16::try_from(w).ok())
                    .min_by_key(|w| (i32::from(*w) - 400).abs())
            };
            let Some(weight) = kept.or_else(nearest) else {
                continue;
            };
            let Ok(detail) = crate::fontsource::detail(data_dir, &row, downloads).await else {
                continue;
            };
            let asked = remaining.join("\n");
            let Ok(faces) = crate::font_catalog::ensure_faces(
                data_dir, &detail, weight, "normal", &asked, downloads,
            )
            .await
            else {
                continue;
            };
            for face in &faces {
                crate::font_catalog::register_face(fonts, face);
            }
            remaining = unresolved(fonts, &graphemes, &spec);
        }
    }
}

/// `localeCompare(…, {numeric: true})` for version strings: digit runs compare as numbers.
fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let parts = |s: &str| -> Vec<(u64, String)> {
        s.split('.')
            .map(|p| (p.parse().unwrap_or(0), p.to_string()))
            .collect()
    };
    parts(a).cmp(&parts(b))
}

/// The kept fallback faces `doc`'s text needs: normal faces of the fallback families whose
/// subset holds one of its characters past ASCII. A document of ASCII text reads nothing.
pub(crate) fn register_kept(fonts: &mut FontRegistry, data_dir: &Path, doc: &Document) {
    let mut wide: BTreeSet<u32> = BTreeSet::new();
    for layer in doc.scenes.iter().flat_map(|s| &s.layers) {
        if layer.layer_type != LayerType::Text {
            continue;
        }
        if layer.text.is_ascii() && layer.animations.is_empty() {
            continue;
        }
        wide.extend(
            crate::font_catalog::layer_text(layer)
                .chars()
                .filter(|c| !c.is_ascii())
                .map(u32::from),
        );
    }
    if wide.is_empty() {
        return;
    }
    let kept = crate::font_catalog::kept_faces(data_dir);
    for face in kept.iter() {
        if face.style != "normal" || !is_fallback_id(&face.catalog_id) {
            continue;
        }
        let Some(ranges) = crate::fontsource::parse_unicode_range(&face.unicode_range) else {
            continue;
        };
        if wide
            .iter()
            .any(|p| ranges.iter().any(|(a, b)| p >= a && p <= b))
        {
            crate::font_catalog::register_face(fonts, face);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_families_follow_the_originals_script_order() {
        assert_eq!(
            fallback_catalog_ids("\u{645}", "\u{645}"),
            ["noto-sans-arabic", "noto-sans"]
        );
        assert_eq!(fallback_catalog_ids("\u{1F600}", ""), ["noto-color-emoji"]);
        assert_eq!(
            fallback_catalog_ids("1\u{FE0F}\u{20E3}", ""),
            ["noto-color-emoji"]
        );
        // Han takes the line's other script: kana first Japanese, Hangul Korean, else Chinese.
        assert_eq!(
            fallback_catalog_ids("\u{6F22}", "\u{3072}\u{6F22}")[0],
            "noto-sans-jp"
        );
        assert_eq!(
            fallback_catalog_ids("\u{6F22}", "\u{D55C}\u{6F22}")[0],
            "noto-sans-kr"
        );
        assert_eq!(
            fallback_catalog_ids("\u{6F22}", "\u{6F22}"),
            [
                "noto-sans-sc",
                "noto-sans-tc",
                "noto-sans-hk",
                "noto-sans-jp",
                "noto-sans-kr"
            ]
        );
        assert_eq!(fallback_catalog_ids("\u{1E9E}", ""), ["noto-sans"]);
        assert_eq!(
            fallback_catalog_ids("\u{2B9E}", ""),
            ["noto-sans-symbols-2", "noto-sans-symbols", "noto-sans"]
        );
        assert!(fallback_catalog_ids(" \u{200B}", "").is_empty());
        assert!(is_fallback_id("noto-sans-thai") && !is_fallback_id("inter"));
    }
}
