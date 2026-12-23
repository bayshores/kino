//! Ops that keep the project's own kit: brand kits
//! (`set_brand`, `remove_brand`), saved source material (`source`), and `split_image`, which cuts
//! a picture layer into clipping groups of its real pixels.

use std::path::Path;

use kino_schema::{Document, LayerType, create_layer_with_id, parse_document_value};
use serde_json::{Map, Value, json};

use crate::reach_ops::Reached;
use crate::refs::RefResolver;

pub const KIT_OP_TYPES: &[&str] = &[
    "set_brand",
    "remove_brand",
    "source",
    "split_image",
    "frame",
    "mark_subject",
    "frame_shot",
    "lift_dark",
    "deblock_upscaled",
    "match_references",
    "board",
    "match_color",
    "match_cut",
    "isolate_voice",
];

/// Maximum source count and size limits for project brand kits.
const SOURCE_COUNT: usize = 12;
const SOURCE_NAME: usize = 60;
const SOURCE_TEXT: usize = 8000;
/// Above this many screen pixels per picture pixel, a piece looks soft.
const SOFT_SCALE: f64 = 1.3;

pub fn help(op_type: &str) -> Option<&'static str> {
    Some(match op_type {
        "set_brand" => {
            "set_brand {name, colors?: {bg, surface, text, accent, accent2}, fonts?: [{family, weight?}] (headlines, then body), logos?: [{media}|{text}], motion?: snappy|smooth|calm}: makes or replaces a brand kit. compose and recipe take brand (the only kit when there is one)."
        }
        "frame" => crate::frame_op::help(),
        "mark_subject" => crate::subject_op::help(),
        "frame_shot" => crate::frame_shot_op::HELP,
        "board" => crate::board_op::help(),
        "match_color" => crate::color_match::HELP,
        "match_cut" => crate::match_cut_op::HELP,
        "isolate_voice" => crate::voice_op::HELP,
        "remove_brand" => "remove_brand {name}: removes a brand kit (scenes keep their colors).",
        "source" => {
            "source {name, text}: saves material the person gave you (their message, a README, a script, a transcript), word for word: up to 8000 characters each, 12 in all; the same name replaces it, text:null removes it."
        }
        "split_image" => {
            "split_image {layer, boxes:[{name, rect:[x, y, w, h]}]}: cuts a picture layer (a screenshot, a still of a screen recording) into pieces in place, real pixels: each piece <layer>-<name> is a clipping group (rect in % of the picture's box) holding the whole picture, so nothing moves until a piece is animated."
        }
        other => return crate::shot_fix_ops::help(other),
    })
}

fn round(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// split_image: chooses each piece's id and declares "<layer>-<part>" and "<layer>-<part>-px",
/// so later ops of the same edit can animate a piece.
pub fn prepare(obj: &mut Map<String, Value>, resolver: &mut RefResolver) {
    match obj.get("type").and_then(Value::as_str) {
        Some("split_image") => {}
        Some("match_cut") => return crate::match_cut_op::prepare(obj, resolver),
        Some("match_color") => {
            // to: the reference layer, by name or code (a ref that does not resolve is kept, so
            // apply says which layer is missing).
            if let Some(raw) = obj
                .remove("to")
                .or_else(|| obj.get("toId").cloned())
                .and_then(|v| v.as_str().map(str::to_string))
            {
                let id = resolver
                    .resolve(&raw, crate::refs::RefKind::Layer)
                    .unwrap_or(raw);
                obj.insert("toId".into(), json!(id));
            }
            return;
        }
        Some("isolate_voice") => {
            // keep "both" declares the background layer, so later ops of the edit can name it.
            let (Some(layer), Some(scene)) = (
                obj.get("layerId").and_then(Value::as_str),
                obj.get("sceneId").and_then(Value::as_str),
            ) else {
                return;
            };
            if obj.get("keep").and_then(Value::as_str) != Some("both") {
                return;
            }
            let Some(base) = resolver.layer_name(layer) else {
                return;
            };
            let name = crate::voice_op::background_name(base);
            let (id, scene) = (uuid::Uuid::new_v4().to_string(), scene.to_string());
            resolver.declare_layer(id.clone(), scene, name.clone());
            obj.insert("backgroundId".into(), json!(id));
            obj.insert("backgroundName".into(), json!(name));
            return;
        }
        _ => return,
    }
    let (Some(layer), Some(scene)) = (
        obj.get("layerId")
            .and_then(Value::as_str)
            .map(str::to_string),
        obj.get("sceneId")
            .and_then(Value::as_str)
            .map(str::to_string),
    ) else {
        return;
    };
    let Some(base) = resolver.layer_name(&layer).map(str::to_string) else {
        return;
    };
    let mut ids = Vec::new();
    for item in obj
        .get("boxes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let part = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let (group, pixels) = (
            uuid::Uuid::new_v4().to_string(),
            uuid::Uuid::new_v4().to_string(),
        );
        resolver.declare_layer(group.clone(), scene.clone(), format!("{base}-{part}"));
        resolver.declare_layer(pixels.clone(), scene.clone(), format!("{base}-{part}-px"));
        ids.push(json!({ "group": group, "pixels": pixels }));
    }
    obj.insert("pieceIds".into(), json!(ids));
}

pub fn apply(svc: &crate::AgentService, doc: &Document, op: &Value) -> Result<Reached, String> {
    let media_root = svc.media().media_path("");
    let media_root = media_root.as_path();
    match op.get("type").and_then(Value::as_str).unwrap_or("") {
        "set_brand" => {
            let records: Vec<(String, Option<String>)> = svc
                .media()
                .read_all_records()
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|r| (r.id, r.name))
                .collect();
            set_brand(&records, doc, op)
        }
        "remove_brand" => remove_brand(doc, op),
        "source" => source(doc, op),
        "split_image" => split_image(media_root, doc, op),
        other => Err(format!("Unknown operation {other}.")),
    }
}

fn name_of(op: &Value, what: &str) -> Result<String, String> {
    op.get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("{what} needs name."))
}

fn closest_names(names: &[String]) -> String {
    if names.is_empty() {
        String::new()
    } else {
        format!(" Known: {}.", names.join(", "))
    }
}

fn set_brand(
    records: &[(String, Option<String>)],
    doc: &Document,
    op: &Value,
) -> Result<Reached, String> {
    let name = name_of(op, "set_brand")?;
    let mut brand = Map::new();
    brand.insert("name".into(), json!(name));
    if let Some(colors) = op.get("colors") {
        let map = colors
            .as_object()
            .ok_or("colors is {bg, surface, text, accent, accent2}.")?;
        let mut out = Map::new();
        for (role, value) in map {
            let raw = value.as_str().unwrap_or("");
            let short = raw
                .strip_prefix('#')
                .filter(|h| h.len() == 3 && h.chars().all(|c| c.is_ascii_hexdigit()));
            let full = match short {
                Some(h) => json!(h.chars().flat_map(|c| [c, c]).fold(
                    String::from("#"),
                    |mut s, c| {
                        s.push(c);
                        s
                    }
                )),
                None => value.clone(),
            };
            out.insert(role.clone(), full);
        }
        brand.insert("colors".into(), Value::Object(out));
    }
    if let Some(fonts) = op.get("fonts") {
        let list = fonts
            .as_array()
            .ok_or("fonts is a list of {family, weight?}.")?;
        let fonts: Vec<Value> = list
            .iter()
            .map(|f| match f {
                Value::String(family) => json!({ "family": family }),
                other => other.clone(),
            })
            .collect();
        brand.insert("fonts".into(), json!(fonts));
    }
    if let Some(logos) = op.get("logos") {
        let list = logos
            .as_array()
            .ok_or("logos is a list of {media} or {text}.")?;
        let mut out = Vec::new();
        for logo in list {
            let entry = match logo {
                Value::String(s) => json!({ "media": s }),
                Value::Object(_) => logo.clone(),
                _ => {
                    return Err(
                        "Each logo is {media} (an uploaded picture's ID or name) or {text}.".into(),
                    );
                }
            };
            let wanted = entry
                .get("media")
                .or_else(|| entry.get("src"))
                .and_then(Value::as_str);
            match wanted {
                Some(raw) => {
                    let raw = raw.trim_start_matches("/api/media/");
                    let found = records
                        .iter()
                        .find(|(id, _)| id == raw)
                        .or_else(|| {
                            let named: Vec<_> = records.iter().filter(|(_, n)| n.as_deref() == Some(raw)).collect();
                            (named.len() == 1).then(|| named[0])
                        })
                        .ok_or_else(|| format!("No uploaded picture \"{raw}\" for the logo; import it with project {{action:\"import\", file}}."))?;
                    let mut logo = json!({ "media": found.0 });
                    if let Some(label) = entry.get("name") {
                        logo["name"] = label.clone();
                    }
                    out.push(logo);
                }
                None => out.push(entry),
            }
        }
        brand.insert("logos".into(), json!(out));
    }
    if let Some(motion) = op.get("motion") {
        brand.insert("motion".into(), motion.clone());
    }
    let existed = doc.brands.iter().flatten().any(|b| b.name == name);
    let mut value = serde_json::to_value(doc).map_err(|e| e.to_string())?;
    let mut brands: Vec<Value> = value["brands"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|b| b["name"] != json!(name))
        .collect();
    brands.push(Value::Object(brand.clone()));
    value["brands"] = json!(brands);
    let next = parse_document_value(value).map_err(|e| {
        let message = e.to_string();
        match message.find("document.brands[") {
            Some(at) => {
                let rest = &message[at..];
                let cut = rest.find("].").map_or(0, |i| i + 2);
                format!("{}{}", &message[..at], &rest[cut..])
            }
            None => message,
        }
    })?;
    let fonts = brand.get("fonts").and_then(Value::as_array).map(|list| {
        list.iter()
            .map(|f| {
                let family = f["family"].as_str().unwrap_or("");
                match f["weight"].as_u64() {
                    Some(w) => format!("{family} {w}"),
                    None => family.to_string(),
                }
            })
            .collect::<Vec<_>>()
            .join(" / ")
    });
    Ok(Reached {
        document: next,
        notes: vec![format!(
            "brand {name} {}{}",
            if existed { "replaced" } else { "saved" },
            fonts.map(|f| format!(": fonts {f}")).unwrap_or_default()
        )],
    })
}

fn remove_brand(doc: &Document, op: &Value) -> Result<Reached, String> {
    let name = name_of(op, "remove_brand")?;
    let brands = doc.brands.clone().unwrap_or_default();
    if !brands.iter().any(|b| b.name == name) {
        let names: Vec<String> = brands.iter().map(|b| b.name.clone()).collect();
        return Err(format!("No brand kit \"{name}\".{}", closest_names(&names)));
    }
    let mut next = doc.clone();
    next.brands = Some(brands.into_iter().filter(|b| b.name != name).collect());
    Ok(Reached {
        document: next,
        notes: vec![format!("removed brand {name}")],
    })
}

fn source(doc: &Document, op: &Value) -> Result<Reached, String> {
    let name = op
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if name.is_empty() || name.chars().count() > SOURCE_NAME {
        return Err(format!(
            "source name is 1 to {SOURCE_NAME} characters: what the material is, such as \"README\" or \"their message\"."
        ));
    }
    let mut list = doc.sources.clone().unwrap_or_default();
    let at = list
        .iter()
        .position(|e| e.name.to_lowercase() == name.to_lowercase());
    let names: Vec<String> = list.iter().map(|e| e.name.clone()).collect();
    let mut next = doc.clone();
    if op.get("text") == Some(&Value::Null) {
        let at = at.ok_or_else(|| {
            format!(
                "There is no source \"{name}\" to remove.{}",
                closest_names(&names)
            )
        })?;
        list.remove(at);
        let left = list.len();
        next.sources = Some(list);
        return Ok(Reached {
            document: next,
            notes: vec![format!("source \"{name}\" removed, {left} left")],
        });
    }
    let text = op
        .get("text")
        .and_then(Value::as_str)
        .filter(|t| !t.trim().is_empty())
        .ok_or(
            "source text is the material itself, copied word for word (null removes the source).",
        )?;
    let length = text.encode_utf16().count();
    if length > SOURCE_TEXT {
        return Err(format!(
            "source text is at most {SOURCE_TEXT} characters (it has {length}): save the parts the video uses, or split it into two sources."
        ));
    }
    if at.is_none() && list.len() >= SOURCE_COUNT {
        return Err(format!(
            "At most {SOURCE_COUNT} sources: replace one (same name) or remove one (text:null).{}",
            closest_names(&names)
        ));
    }
    match at {
        None => list.push(kino_schema::SourceEntry {
            name: name.clone(),
            text: text.to_string(),
        }),
        Some(i) => list[i].text = text.to_string(),
    }
    let count = list.len();
    next.sources = Some(list);
    Ok(Reached {
        document: next,
        notes: vec![format!(
            "source \"{name}\" {}: {length} characters, {count} source{}",
            if at.is_none() { "saved" } else { "replaced" },
            if count == 1 { "" } else { "s" }
        )],
    })
}

fn split_image(media_root: &Path, doc: &Document, op: &Value) -> Result<Reached, String> {
    let layer_id = op
        .get("layerId")
        .and_then(Value::as_str)
        .ok_or("split_image needs layer.")?;
    let scene_index = doc
        .scenes
        .iter()
        .position(|s| s.layers.iter().any(|l| l.id == layer_id))
        .ok_or_else(|| format!("No layer \"{layer_id}\"."))?;
    let scene = &doc.scenes[scene_index];
    let layer = scene
        .layers
        .iter()
        .find(|l| l.id == layer_id)
        .ok_or("No layer.")?;
    let label = layer.name.clone();
    if layer.layer_type == LayerType::Video {
        return Err(format!(
            "split_image: {label} is a video. Save the frame as a picture: render {{action:\"start\", quality:\"final\", format:\"png\", options:{{time}}}}, import it (project {{action:\"import\"}}), and split that."
        ));
    }
    if layer.layer_type != LayerType::Image {
        let kind = serde_json::to_value(layer.layer_type)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        return Err(format!(
            "split_image: {label} is a {kind}; give a picture layer (a screenshot or a still)."
        ));
    }
    if layer.is_mask {
        return Err(format!(
            "split_image: {label} is a mask; split a picture that is drawn."
        ));
    }
    if layer.rotation != 0.0 || layer.scale_x != 1.0 || layer.scale_y != 1.0 || layer.skew_x != 0.0
    {
        return Err(format!(
            "split_image: {label} is turned or scaled; split it first, then group the pieces and move the group."
        ));
    }
    if !layer.animations.is_empty() {
        return Err(format!(
            "split_image: {label} has animations; split it before animating, then animate the pieces (move build-in) or their group."
        ));
    }
    let boxes = op
        .get("boxes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if boxes.is_empty() || boxes.len() > 40 {
        return Err("split_image boxes is a list of 1 to 40 {name, rect}.".into());
    }
    let ids = op
        .get("pieceIds")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let taken: std::collections::HashSet<&str> = doc
        .scenes
        .iter()
        .flat_map(|s| s.layers.iter().map(|l| l.name.as_str()))
        .collect();
    let mut parts = std::collections::HashSet::new();
    let mut pieces = Vec::new();
    let mut names = Vec::new();
    for (index, item) in boxes.iter().enumerate() {
        let at = format!("split_image boxes[{index}]");
        let map = item.as_object().filter(|m| m.keys().all(|k| k == "name" || k == "rect")).ok_or_else(|| {
            format!("{at} is {{name, rect: [x, y, w, h]}} (% of the picture's box), such as {{name: \"row1\", rect: [5, 20, 90, 8]}}.")
        })?;
        let part = map
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let good = part.len() <= 41
            && part
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !good {
            return Err(format!(
                "{at}.name is 1 to 41 lowercase letters, digits or dashes, such as \"row1\"."
            ));
        }
        if !parts.insert(part.clone()) {
            return Err(format!("{at}.name \"{part}\" is used twice."));
        }
        let rect: Vec<f64> = map
            .get("rect")
            .and_then(Value::as_array)
            .map(|r| r.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default();
        let fits = rect.len() == 4
            && rect[0] >= 0.0
            && rect[1] >= 0.0
            && rect[2] > 0.0
            && rect[3] > 0.0
            && rect[0] + rect[2] <= 100.01
            && rect[1] + rect[3] <= 100.01;
        if !fits {
            return Err(format!(
                "{at}.rect is [x, y, w, h] in % of the picture's box, inside 0 to 100 (x, y the top-left corner)."
            ));
        }
        let name = format!("{label}-{part}");
        if taken.contains(name.as_str()) || taken.contains(format!("{name}-px").as_str()) {
            return Err(format!(
                "{at}: the name {name} is already used; pick another name."
            ));
        }
        let id_of = |key: &str| {
            ids.get(index)
                .and_then(|v| v[key].as_str())
                .map(str::to_string)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
        };
        let (x, y) = (
            round(layer.x + layer.width * rect[0] / 100.0),
            round(layer.y + layer.height * rect[1] / 100.0),
        );
        let mut group = create_layer_with_id(LayerType::Group, id_of("group"));
        group.name = name.clone();
        group.parent_id = layer.parent_id.clone();
        (group.x, group.y) = (x, y);
        group.width = round(layer.width * rect[2] / 100.0);
        group.height = round(layer.height * rect[3] / 100.0);
        group.clip_content = true;
        group.fill_enabled = false;
        group.opacity = layer.opacity;
        group.blur = layer.blur;
        group.blend_mode = layer.blend_mode.clone();
        // The whole picture, its corner at the old corner: the group's box clips it to the piece.
        let mut pixels = layer.clone();
        pixels.id = id_of("pixels");
        pixels.name = format!("{name}-px");
        pixels.parent_id = Some(group.id.clone());
        (pixels.x, pixels.y) = (round(layer.x - x), round(layer.y - y));
        pixels.opacity = 1.0;
        pixels.blur = 0.0;
        pixels.shadow = None;
        pixels.animations = Vec::new();
        names.push(name);
        pieces.push(group);
        pieces.push(pixels);
    }
    let mut notes = vec![format!(
        "split_image {label} into {} pieces: {} (real pixels; nothing moves until animated)",
        boxes.len(),
        names.join(", ")
    )];
    if layer.shadow.is_some() {
        notes.push(format!(
            "split_image: {label}'s shadow is not on the pieces (each would cast its own)"
        ));
    }
    let file = layer
        .src
        .strip_prefix("/api/media/")
        .filter(|id| !id.contains("..") && !id.is_empty())
        .map(|id| media_root.join(id));
    if let Some((w, h)) = file
        .and_then(|f| image::image_dimensions(f).ok())
        .filter(|(w, h)| *w > 0 && *h > 0)
    {
        let mut scale = (layer.width / w as f64).max(layer.height / h as f64);
        let mut parent = layer.parent_id.clone();
        while let Some(id) = parent {
            let Some(group) = scene.layers.iter().find(|l| l.id == id) else {
                break;
            };
            scale *= group.scale_x.abs().max(group.scale_y.abs());
            parent = group.parent_id.clone();
        }
        if scale > SOFT_SCALE {
            notes.push(format!(
                "split_image: warning, {label} is shown at {}x its pixels ({w}x{h} file), above {SOFT_SCALE}x, so its pieces look soft. Use a sharper capture (2x) or show it smaller.",
                round(scale)
            ));
        }
    }
    let mut next = doc.clone();
    let layers = &mut next.scenes[scene_index].layers;
    let at = layers
        .iter()
        .position(|l| l.id == layer_id)
        .unwrap_or(layers.len());
    layers.splice(at..=at.min(layers.len().saturating_sub(1)), pieces);
    Ok(Reached {
        document: next,
        notes,
    })
}
