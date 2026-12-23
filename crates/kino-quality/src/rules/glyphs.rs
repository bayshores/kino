//! `missing_glyphs`: text with characters no font here draws, which the renderer shows as boxes.

use kino_schema::{Layer, LayerType};
use kino_text::{FontRegistry, FontSpec, FontStyle};
use serde_json::{Value, json};

use crate::check_view::CheckView;
use crate::types::{CheckContext, Finding, FixSpec, Severity};

/// The rule's code.
pub const GLYPHS_RULE: &str = "missing_glyphs";
/// Its fix until fonts that have the characters are looked up.
pub const GLYPHS_FIX: &str =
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
pub fn layer_glyph_problems(layer: &Layer, fonts: &FontRegistry) -> Vec<String> {
    if layer.layer_type != LayerType::Text {
        return Vec::new();
    }
    let base = spec_of(layer);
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
                    let blank = kino_text::registry::is_whitespace_or_ignorable(&part.text);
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

/// The face a text layer asks for, as the renderer resolves it.
pub fn spec_of(layer: &Layer) -> FontSpec {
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

/// One warning per text layer of the scene, visible or not. The caller names the fonts that have
/// the characters. Without fonts to look in, there is nothing to say.
pub fn missing_glyphs(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let Some(fonts) = ctx.fonts else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for layer in &view.scene.layers {
        let glyphs = layer_glyph_problems(layer, fonts);
        if glyphs.is_empty() {
            continue;
        }
        let shown: Vec<String> = (glyphs.iter().take(5))
            .map(|text| json!(text).to_string())
            .collect();
        out.push(
            Finding::new(
                GLYPHS_RULE,
                Severity::Warn,
                format!(
                    "{} has characters its font lacks ({}); they render as boxes.",
                    layer.id,
                    shown.join(", ")
                ),
            )
            .with_item(layer.id.clone())
            .with_fix(FixSpec::hint(GLYPHS_FIX)),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_problems_read_the_texts_a_layer_draws_as_the_original() {
        // layerGlyphProblems: the layer's own text, then an enabled change-text animation's other
        // text; a disabled one and blank characters are not looked at.
        let mut title = kino_schema::create_layer_with_id(LayerType::Text, "title");
        title.text = "A \u{e000}".to_string();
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
}
