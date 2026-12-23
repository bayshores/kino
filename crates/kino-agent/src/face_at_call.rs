//! The face a text is really drawn in, said at the edit that names it. A family
//! or weight that is not loaded draws in another face at the render (Inter, or the family's nearest
//! weight). A face the project's imported fonts, kino's bundled fonts or kino's font cache already
//! hold is set on the layer at once, a face kino's font catalog has at exactly the weight asked is
//! fetched and set (set_font's own load), and any other gets one line: the face drawn now and the
//! one call that loads it.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use kino_schema::{Document, Layer, LayerType};
use kino_store::AgentCodes;
use kino_text::{FontEntry, FontRegistry, FontSpec};
use serde_json::{Value, json};

use crate::AgentService;

/// At most this many lines (`limit`).
const MOST_LINES: usize = 3;

fn key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// `familyKey`: the first family of a list, unquoted, case ignored.
fn family_key(family: &str) -> String {
    let first = family.split(',').next().unwrap_or_default().trim();
    let first = first.strip_prefix(['"', '\'']).unwrap_or(first);
    let first = first.strip_suffix(['"', '\'']).unwrap_or(first);
    first.to_lowercase()
}

fn named(face: &FontEntry, family: &str) -> bool {
    std::iter::once(&face.family)
        .chain(&face.aliases)
        .any(|name| key(name) == key(family))
}

fn supports(face: &FontEntry, weight: f64) -> bool {
    face.weight == weight
        || face
            .variable_axes
            .get("wght")
            .is_some_and(|axis| weight >= axis.min && weight <= axis.max)
}

fn style_word(style: kino_text::FontStyle) -> &'static str {
    match style {
        kino_text::FontStyle::Italic => "italic",
        kino_text::FontStyle::Normal => "normal",
    }
}

/// Formats a finite float cleanly (whole numbers without `.0`, e.g. `800`, `450.5`).
fn js_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn face_name(family: &str, weight: f64, style: &str) -> String {
    let italic = if style == "italic" { " italic" } else { "" };
    format!("{family} {}{italic}", js_number(weight))
}

/// The weight nearest `weight`, the lighter one on a tie.
fn nearest(weights: &[f64], weight: f64) -> f64 {
    let mut sorted = weights.to_vec();
    sorted.sort_by(|a, b| {
        (a - weight)
            .abs()
            .total_cmp(&(b - weight).abs())
            .then(a.total_cmp(b))
    });
    sorted.first().copied().unwrap_or(weight)
}

/// A text layer's face (`faceOff`), when it does not draw as asked.
#[derive(Clone, Debug, PartialEq)]
struct Off {
    asked: String,
    drawn: String,
    family: String,
    weight: f64,
    style: String,
    /// The weights of that family loaded here (empty when the family is not).
    loaded: Vec<f64>,
}

/// The face `layer` draws in with `fonts` when it is not the one asked (`faceOff`, through
/// `fontFacts`): None when it draws as asked (a weight within 100 of the asked one counts).
fn face_off(layer: &Layer, family: &str, source: &str, fonts: &FontRegistry) -> Option<Off> {
    let asked_family = if family.is_empty() { "Inter" } else { family };
    let weight = if layer.font_weight.is_finite() && layer.font_weight != 0.0 {
        layer.font_weight
    } else {
        400.0
    };
    let style = match layer.font_style {
        kino_schema::FontStyle::Italic => kino_text::FontStyle::Italic,
        kino_schema::FontStyle::Normal => kino_text::FontStyle::Normal,
    };
    let spec = FontSpec {
        family: asked_family.to_string(),
        source: Some(source.to_string()).filter(|s| !s.is_empty()),
        weight,
        style,
        axes: layer.axes.clone().unwrap_or_default(),
        animated_axes: false,
    };
    let face = fonts.rendering_face(&spec).ok()?;
    let entry = &face.face.entry;
    let drawn_weight = if entry.variable_axes.contains_key("wght") {
        weight
    } else if entry.weight != 0.0 {
        entry.weight
    } else {
        400.0
    };
    let drawn_style = style_word(entry.style);
    let style = style_word(style);
    let same_family =
        family_key(&entry.family) == family_key(asked_family) && !face.missing_reference;
    if same_family && (drawn_weight - weight).abs() < 100.0 && drawn_style == style {
        return None;
    }
    let mut loaded: Vec<f64> = fonts
        .entries()
        .iter()
        .filter(|face| named(face, asked_family) && style_word(face.style) == style)
        .map(|face| face.weight)
        .collect();
    loaded.sort_by(f64::total_cmp);
    loaded.dedup();
    Some(Off {
        asked: face_name(asked_family, weight, style),
        drawn: face_name(&entry.family, drawn_weight, drawn_style),
        family: asked_family.to_string(),
        weight,
        style: style.to_string(),
        loaded,
    })
}

/// A loaded face of exactly that family, weight and style (`localFace`).
fn local_face(fonts: &FontRegistry, family: &str, weight: f64, style: &str) -> Option<FontEntry> {
    fonts.entries().into_iter().find(|face| {
        named(face, family) && style_word(face.style) == style && supports(face, weight)
    })
}

/// Where a loaded face came from, in words (`faceOrigin`).
fn face_origin(face: &FontEntry) -> &'static str {
    let source = face.source.as_deref().unwrap_or_default();
    if face.id.starts_with("bundled:") {
        "kino's bundled fonts"
    } else if source.starts_with("/api/media/") {
        "the project's imported fonts"
    } else {
        "kino's font cache"
    }
}

/// kino's font catalog's family named `family` (`list` with that search): its name, weights and
/// whether it is variable. None when the catalog lists none (or cannot be read).
async fn catalog_entry(svc: &AgentService, family: &str) -> Option<(String, Vec<f64>, bool)> {
    if let Some(found) = crate::font_catalog::family(svc.config().repo_root.as_deref(), family)
        && key(&found.family) == key(family)
    {
        let mut weights: Vec<f64> = found.faces.iter().map(|f| f64::from(f.weight)).collect();
        weights.sort_by(f64::total_cmp);
        weights.dedup();
        return Some((found.family, weights, false));
    }
    let downloads = crate::font_catalog::downloads_on(svc);
    let listed =
        crate::fontsource::listed_family(&svc.config().data_dir, family, downloads).await?;
    let weights = listed["weights"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_f64)
        .collect();
    Some((
        listed["family"].as_str()?.to_string(),
        weights,
        listed["variable"] == json!(true),
    ))
}

/// The one call that loads the face `off` asks for, for the layers `refs` (`loadCall`).
async fn load_call(svc: &AgentService, off: &Off, refs: &[String]) -> String {
    let layers = format!("layers:{}", json!(refs));
    if let Some((family, weights, variable)) = catalog_entry(svc, &off.family).await {
        let has = variable || weights.contains(&off.weight);
        let weight = if has {
            off.weight
        } else {
            nearest(&weights, off.weight)
        };
        let italic = if off.style == "italic" {
            ", style:\"italic\""
        } else {
            ""
        };
        let call = format!(
            "set_font {{{layers}, family:{}, weight:{}{italic}}}",
            json!(family),
            js_number(weight)
        );
        return if has {
            format!("{call} loads it from kino's font catalog")
        } else {
            let listed: Vec<String> = weights.iter().map(|w| js_number(*w)).collect();
            format!(
                "kino's font catalog has {family} {}: {call} loads the nearest",
                listed.join(", ")
            )
        };
    }
    let file = format!(
        "project {{action:\"import\", file:\"<a {} {} font file>\"}} loads it",
        off.family,
        js_number(off.weight)
    );
    if !off.loaded.is_empty() {
        return format!(
            "kino's font catalog lists no {} {}: weight {} draws as asked, or {file}",
            off.family,
            js_number(off.weight),
            js_number(nearest(&off.loaded, off.weight))
        );
    }
    format!("no font kino has or can fetch is named that: {file}")
}

/// The loaded weights of `off`'s family, in words (`loadedWeights`).
fn loaded_weights(off: &Off) -> String {
    if off.loaded.is_empty() {
        return String::new();
    }
    let weights: Vec<String> = off.loaded.iter().map(|w| js_number(*w)).collect();
    format!(" ({} loaded here: {})", off.family, weights.join(", "))
}

fn face_fields(layer: &Layer) -> String {
    let style = match layer.font_style {
        kino_schema::FontStyle::Italic => "italic",
        kino_schema::FontStyle::Normal => "normal",
    };
    format!(
        "{}|{}|{style}|{}",
        layer.font_family, layer.font_weight, layer.font_source
    )
}

/// Text layers of `after` whose face the edit made or changed, read before any font is.
fn changed_faces<'a>(
    before: &Document,
    after: &'a Document,
) -> Vec<(&'a kino_schema::Scene, &'a Layer)> {
    let was: HashMap<&str, String> = before
        .scenes
        .iter()
        .flat_map(|s| &s.layers)
        .filter(|layer| layer.layer_type == LayerType::Text)
        .map(|layer| (layer.id.as_str(), face_fields(layer)))
        .collect();
    after
        .scenes
        .iter()
        .flat_map(|scene| scene.layers.iter().map(move |layer| (scene, layer)))
        .filter(|(_, layer)| {
            layer.layer_type == LayerType::Text
                && !layer.text.trim().is_empty()
                && was.get(layer.id.as_str()) != Some(&face_fields(layer))
        })
        .collect()
}

/// Whether the edit made or changed a text layer's face.
pub(crate) fn text_faces_changed(before: &Document, after: &Document) -> bool {
    !changed_faces(before, after).is_empty()
}

/// The receipt lines and the `update_layer` ops that set faces.
type NotesAndPatches = (Vec<String>, Vec<Value>);

/// The receipt lines for the text layers of `after` whose face (family, weight, style or font
/// source) the edit made or changed (`faceAtCallNotes`), at most three, one per asked face, and
/// the `update_layer` ops that set a face loaded here or fetched from kino's font catalog. The
/// fonts are the kept base fonts plus the ones `after` names (`fontsFor`).
pub(crate) fn face_at_call_notes<'a>(
    svc: &'a AgentService,
    before: &'a Document,
    after: &'a Document,
    codes: &'a AgentCodes,
) -> Pin<Box<dyn Future<Output = NotesAndPatches> + Send + 'a>> {
    Box::pin(async move {
        let mut fonts = svc.base_fonts();
        crate::stage_media::StageMedia::new(svc.media()).register_fonts(&mut fonts, after);
        notes_with(svc, before, after, &mut fonts, codes).await
    })
}

/// A sketch's document with the faces its edits name, fetched and set as a saved edit does, so an
/// idea is judged in its own type.
pub(crate) async fn with_faces(svc: &AgentService, before: &Document, after: Document) -> Document {
    if !text_faces_changed(before, &after) {
        return after;
    }
    let mut fonts = svc.base_fonts();
    crate::stage_media::StageMedia::new(svc.media()).register_fonts(&mut fonts, &after);
    let codes = AgentCodes::default();
    let patches = Box::pin(load_faces(svc, before, &after, &mut fonts, &codes))
        .await
        .patches;
    if patches.is_empty() {
        return after;
    }
    let context = kino_ops::OperationContext::default();
    kino_ops::apply_operations(&after, &patches, &context).map_or(after, |set| set.document)
}

/// The faces the sketches name that no font here draws, in one line, or None when all are here.
pub(crate) fn missing_line<'a>(
    svc: &AgentService,
    before: &Document,
    sketches: impl Iterator<Item = &'a Document>,
) -> Option<String> {
    let mut missing: Vec<String> = Vec::new();
    for after in sketches.filter(|after| text_faces_changed(before, after)) {
        let mut fonts = svc.base_fonts();
        crate::stage_media::StageMedia::new(svc.media()).register_fonts(&mut fonts, after);
        for (_, layer) in changed_faces(before, after) {
            if let Some(off) = face_off(layer, &layer.font_family, &layer.font_source, &fonts) {
                let one = format!("{} (drawn in {})", off.asked, off.drawn);
                if !missing.contains(&one) {
                    missing.push(one);
                }
            }
        }
    }
    (!missing.is_empty())
        .then(|| format!("Fonts that could not be loaded: {}.", missing.join(", ")))
}

/// What loading the changed faces came to: a line and an op for each one set, and the faces that
/// are still missing with the layers that ask for them.
#[derive(Default)]
struct Loaded {
    lines: Vec<String>,
    patches: Vec<Value>,
    missing: Vec<(String, Off, Vec<String>)>,
}

async fn notes_with(
    svc: &AgentService,
    before: &Document,
    after: &Document,
    fonts: &mut FontRegistry,
    codes: &AgentCodes,
) -> NotesAndPatches {
    let Loaded {
        mut lines,
        patches,
        missing,
    } = load_faces(svc, before, after, fonts, codes).await;
    for (_, off, refs) in missing {
        let mut whose = refs.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
        if refs.len() > 4 {
            whose.push_str(&format!(" and {} more", refs.len() - 4));
        }
        let verb = if refs.len() == 1 { "asks" } else { "ask" };
        lines.push(format!(
            "font: {whose} {verb} {}, not loaded: drawn in {} now{}; {}",
            off.asked,
            off.drawn,
            loaded_weights(&off),
            load_call(svc, &off, &refs).await
        ));
    }
    lines.truncate(MOST_LINES);
    (lines, patches)
}

async fn load_faces(
    svc: &AgentService,
    before: &Document,
    after: &Document,
    fonts: &mut FontRegistry,
    codes: &AgentCodes,
) -> Loaded {
    let Loaded {
        mut lines,
        mut patches,
        missing: mut by_face,
    } = Loaded::default();
    for (scene, layer) in changed_faces(before, after) {
        let Some(off) = face_off(layer, &layer.font_family, &layer.font_source, fonts) else {
            continue;
        };
        let name = crate::refs::ref_name(&layer.id, codes);
        let local = local_face(fonts, &off.family, off.weight, &off.style);
        if let Some(local) = local
            && let Some(source) = local.source.as_deref().filter(|s| !s.is_empty())
            && source != layer.font_source
            && face_off(layer, &local.family, source, fonts).is_none()
        {
            patches.push(json!({
                "type": "update_layer",
                "sceneId": scene.id,
                "layerId": layer.id,
                "properties": { "fontFamily": local.family, "fontSource": source },
            }));
            lines.push(format!(
                    "font: {name} {} loaded from {} (its fontSource named another face, so it drew in {})",
                    off.asked,
                    face_origin(&local),
                    off.drawn
                ));
            continue;
        }
        // A face kino's font catalog has at exactly this weight is loaded now (set_font's own
        // load), so a heavy weight named on the layer draws without a second call.
        let ask = json!({
            "family": off.family,
            "weight": off.weight,
            "style": off.style,
            "layerId": layer.id,
        });
        let loaded = crate::font_catalog::prepare_set_font(svc, after, &ask, fonts, None)
            .await
            .ok()
            .flatten();
        let face = loaded
            .as_ref()
            .map(|op| (op["family"].as_str(), &op["catalogFaces"][&layer.id]));
        if let Some((Some(family), face)) = face
            && face["fontWeight"].as_f64() == Some(off.weight)
            && key(family) == key(&off.family)
            && face["fontStyle"].as_str().unwrap_or("normal") == off.style
        {
            patches.push(json!({
                "type": "update_layer",
                "sceneId": scene.id,
                "layerId": layer.id,
                "properties": {
                    "fontFamily": family,
                    "fontSource": face["fontSource"],
                    "fontWeight": face["fontWeight"],
                    "fontStyle": face["fontStyle"],
                },
            }));
            lines.push(format!(
                "font: {name} {} loaded from kino's font catalog (it drew in {} until now)",
                off.asked, off.drawn
            ));
            continue;
        }
        let face_key = format!("{}|{}|{}", key(&off.family), off.weight, off.style);
        match by_face.iter_mut().find(|(k, ..)| *k == face_key) {
            Some((_, _, refs)) => refs.push(name),
            None => by_face.push((face_key, off, vec![name])),
        }
    }
    Loaded {
        lines,
        patches,
        missing: by_face,
    }
}
