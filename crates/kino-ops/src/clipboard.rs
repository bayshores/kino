//! Versioned clipboard envelopes for layers, animations, and scenes, with component closure
//! bundling, font/media relinking, animation value rebasing, and paste-and-replace.

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_anim::{
    ExpandComponentsOptions, animation_tree_entries, expand_components, flatten_animations,
    is_animation_compatible,
};
use kino_schema::{
    Animation, DOCUMENT_VERSION, Document, LETTER_SPACING_LIMIT, LINE_HEIGHT_MAX, LINE_HEIGHT_MIN,
    Layer, LayerType, MotionPath, Scene, create_scene_with_id, migrate_layers_value,
    migrate_scene_value, parse_document_value,
};
use kino_text::{FontRegistry, FontSpec};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::OpsError;
use crate::animations::{
    bend_of_copies, fresh_animation_ids, map_animation_tree, selected_animation_entries,
    stand_on_copies,
};
use crate::components::{next_scene_position, override_references, remap_component_overrides};
use crate::grouping::{
    ancestors_of, check_masks, group_effect, group_masks, mask_targets, parent_matrix_of,
    reparent_layer,
};
use crate::programs::relink;
use crate::transform::geometry_of;

/// Clipboard envelope schema version.
pub const CLIPBOARD_VERSION: u32 = 6;
/// Clipboard envelope format identifier.
pub const CLIPBOARD_FORMAT: &str = "kino.clipboard";

const MAX_LAYERS: usize = 5_000;
const MAX_COMPONENTS: usize = 99;
const MAX_ANIMATIONS: usize = 256;

const DRAWING_ONLY_FIELDS: &[&str] = &[
    "componentOwnerId",
    "componentSourceSceneId",
    "componentBackground",
    "componentPath",
    "componentOverridden",
    "_textClips",
];

fn label(layer: &Layer) -> String {
    let name = if layer.name.is_empty() {
        &layer.id
    } else {
        &layer.name
    };
    format!("\u{201C}{name}\u{201D}")
}

fn round3(value: f64) -> f64 {
    let v = (value * 1000.0).round() / 1000.0;
    if v == 0.0 { 0.0 } else { v }
}

fn round6(value: f64) -> f64 {
    let v = (value * 1e6).round() / 1e6;
    if v == 0.0 { 0.0 } else { v }
}

/// Source reference recorded inside a clipboard envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardSource {
    pub document_id: String,
    pub scene_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_id: Option<String>,
}

/// Group effect note recorded on a copied root layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardGroupEffect {
    pub group: String,
    pub effect: String,
}

/// World-space placement snapshot of a copied top layer that sat inside an uncopied group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardRootPlacement {
    pub x: f64,
    pub y: f64,
    pub rotation: f64,
    pub scale_x: f64,
    pub scale_y: f64,
    pub skew_x: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skew_y: Option<f64>,
    #[serde(default)]
    pub animations: Vec<Animation>,
}

/// Root metadata entry in a layer clipboard envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardRoot {
    pub id: String,
    pub parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world: Option<ClipboardRootPlacement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_effect: Option<ClipboardGroupEffect>,
}

/// Media file reference carried in a clipboard envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardMediaRef {
    pub id: String,
    pub src: String,
    #[serde(rename = "type")]
    pub media_type: String,
    pub name: String,
    #[serde(default)]
    pub source_duration: f64,
}

/// Font reference carried in a clipboard envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardFontRef {
    pub family: String,
    pub style: String,
    pub weight: f64,
    pub src: String,
}

/// Versioned clipboard envelope (`format: "kino.clipboard"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ClipboardEnvelope {
    #[serde(rename_all = "camelCase")]
    Layers {
        format: String,
        version: u32,
        source: ClipboardSource,
        layers: Vec<Layer>,
        #[serde(default)]
        roots: Vec<ClipboardRoot>,
        #[serde(default)]
        masks: Vec<(String, String)>,
        #[serde(default)]
        components: Vec<Scene>,
        #[serde(default)]
        media: Vec<ClipboardMediaRef>,
        #[serde(default)]
        fonts: Vec<ClipboardFontRef>,
    },
    #[serde(rename_all = "camelCase")]
    Animations {
        format: String,
        version: u32,
        source: ClipboardSource,
        layer_type: LayerType,
        rest: BTreeMap<String, f64>,
        #[serde(default)]
        rests: Vec<BTreeMap<String, f64>>,
        animations: Vec<Animation>,
    },
    #[serde(rename_all = "camelCase")]
    Scene {
        format: String,
        version: u32,
        source: ClipboardSource,
        scene: Box<Scene>,
        contents: Option<Box<ClipboardEnvelope>>,
    },
}

fn is_media_source(src: &str) -> bool {
    let Some(rest) = src.strip_prefix("/api/media/") else {
        return false;
    };
    let Some((base, ext)) = rest.rsplit_once('.') else {
        return false;
    };
    !base.is_empty()
        && !ext.is_empty()
        && base.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Collect uploaded media & font file references from `layers`.
pub fn media_references(layers: &[Layer]) -> Vec<ClipboardMediaRef> {
    let mut found: BTreeMap<String, ClipboardMediaRef> = BTreeMap::new();
    let mut add = |src: &str, media_type: &str, name: &str, dur: f64| {
        if is_media_source(src) && !found.contains_key(src) {
            found.insert(
                src.to_string(),
                ClipboardMediaRef {
                    id: src["/api/media/".len()..].to_string(),
                    src: src.to_string(),
                    media_type: media_type.to_string(),
                    name: name.to_string(),
                    source_duration: dur,
                },
            );
        }
    };
    for layer in layers {
        add(
            &layer.src,
            layer.layer_type.as_str(),
            &layer.name,
            layer.media_source_duration,
        );
        add(&layer.font_source, "font", &layer.font_family, 0.0);
        if let Some(ref ranges) = layer.text_style_ranges {
            for r in ranges {
                if let Some(ref fs) = r.style.font_source {
                    add(
                        fs,
                        "font",
                        r.style.font_family.as_deref().unwrap_or(&layer.font_family),
                        0.0,
                    );
                }
            }
        }
    }
    found.into_values().collect()
}

fn font_references(layers: &[Layer]) -> Vec<ClipboardFontRef> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for layer in layers {
        if layer.layer_type != LayerType::Text {
            continue;
        }
        let style = match layer.font_style {
            kino_schema::FontStyle::Normal => "normal",
            kino_schema::FontStyle::Italic => "italic",
        };
        let key = format!(
            "{}|{}|{}|{}",
            layer.font_family, style, layer.font_weight, layer.font_source
        );
        if seen.insert(key) {
            out.push(ClipboardFontRef {
                family: layer.font_family.clone(),
                style: style.to_string(),
                weight: layer.font_weight,
                src: layer.font_source.clone(),
            });
        }
    }
    out
}

fn with_descendants(layers: &[Layer], root_ids: &[String]) -> HashSet<String> {
    let mut included: HashSet<String> = root_ids.iter().cloned().collect();
    let mut added = true;
    while added {
        added = false;
        for layer in layers {
            if layer
                .parent_id
                .as_ref()
                .is_some_and(|pid| included.contains(pid))
                && included.insert(layer.id.clone())
            {
                added = true;
            }
        }
    }
    included
}

fn component_closure(scenes_by_id: &HashMap<&str, &Scene>, layers: &[Layer]) -> Vec<String> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    fn visit(
        items: &[Layer],
        scenes_by_id: &HashMap<&str, &Scene>,
        seen: &mut HashSet<String>,
        found: &mut Vec<String>,
    ) {
        for layer in items {
            if layer.layer_type != LayerType::Component {
                continue;
            }
            let Some(cid) = layer.component_scene_id.as_deref() else {
                continue;
            };
            if !seen.insert(cid.to_string()) {
                continue;
            }
            if let Some(scene) = scenes_by_id.get(cid).copied() {
                found.push(scene.id.clone());
                visit(&scene.layers, scenes_by_id, seen, found);
            }
        }
    }
    visit(layers, scenes_by_id, &mut seen, &mut found);
    found
}

fn world_placement(
    layer: &Layer,
    layers: &[Layer],
    scenes: &[Scene],
) -> Option<ClipboardRootPlacement> {
    layer.parent_id.as_ref()?;
    let size = geometry_of(layer, scenes, None);
    let mat = parent_matrix_of(&size, layers);
    let rep = reparent_layer(layer, mat, &size).ok()?;
    Some(ClipboardRootPlacement {
        x: rep.x,
        y: rep.y,
        rotation: rep.rotation,
        scale_x: rep.scale_x,
        scale_y: rep.scale_y,
        skew_x: rep.skew_x,
        skew_y: rep.skew_y,
        animations: rep.animations,
    })
}

fn group_effect_around(
    layer: &Layer,
    by_id: &HashMap<&str, &Layer>,
    masked_ids: &HashSet<String>,
) -> Option<ClipboardGroupEffect> {
    for anc in ancestors_of(layer, by_id) {
        if let Some(eff) = group_effect(anc, masked_ids) {
            return Some(ClipboardGroupEffect {
                group: if anc.name.is_empty() {
                    anc.id.clone()
                } else {
                    anc.name.clone()
                },
                effect: eff.to_string(),
            });
        }
    }
    None
}

fn with_mask_partners(
    ids: &HashSet<String>,
    pairs: &BTreeMap<String, Option<String>>,
) -> HashSet<String> {
    let mut out = ids.clone();
    for (mask_id, target_opt) in pairs {
        let Some(target_id) = target_opt else {
            continue;
        };
        if ids.contains(mask_id) {
            out.insert(target_id.clone());
        }
        if ids.contains(target_id) {
            out.insert(mask_id.clone());
        }
    }
    out
}

/// Copy selected layers of `scene_id` into a versioned `kino.clipboard` envelope.
pub fn copy_layers(
    document: &Document,
    scene_id: &str,
    layer_ids: &[String],
) -> Result<ClipboardEnvelope, OpsError> {
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;
    let by_id: HashMap<&str, &Layer> = scene.layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let pairs = mask_targets(&scene.layers);
    let initial: HashSet<String> = layer_ids
        .iter()
        .filter(|id| by_id.contains_key(id.as_str()))
        .cloned()
        .collect();
    let chosen = with_mask_partners(&initial, &pairs);
    if chosen.is_empty() {
        return Err(OpsError::Operation(
            "Select the layers to copy.".to_string(),
        ));
    }

    let roots: Vec<&Layer> = scene
        .layers
        .iter()
        .filter(|l| {
            chosen.contains(&l.id)
                && !ancestors_of(l, &by_id)
                    .iter()
                    .any(|a| chosen.contains(&a.id))
        })
        .collect();
    let root_ids: Vec<String> = roots.iter().map(|r| r.id.clone()).collect();
    let included = with_descendants(&scene.layers, &root_ids);
    let layers: Vec<Layer> = scene
        .layers
        .iter()
        .filter(|l| included.contains(&l.id))
        .cloned()
        .collect();

    let scenes_by_id: HashMap<&str, &Scene> =
        document.scenes.iter().map(|s| (s.id.as_str(), s)).collect();
    let comp_ids = component_closure(&scenes_by_id, &layers);
    let components: Vec<Scene> = comp_ids
        .iter()
        .filter_map(|id| scenes_by_id.get(id.as_str()).copied().cloned())
        .collect();

    let mut everything = layers.clone();
    for c in &components {
        everything.extend(c.layers.iter().cloned());
    }
    let mut referenced = everything.clone();
    referenced.extend(override_references(&everything, &document.scenes));
    let masked_ids: HashSet<String> = pairs.values().flatten().cloned().collect();

    let root_entries: Vec<ClipboardRoot> = roots
        .iter()
        .map(|r| ClipboardRoot {
            id: r.id.clone(),
            parent_id: r.parent_id.clone(),
            world: world_placement(r, &scene.layers, &document.scenes),
            group_effect: group_effect_around(r, &by_id, &masked_ids),
        })
        .collect();

    let masks: Vec<(String, String)> = pairs
        .into_iter()
        .filter_map(|(m, t)| {
            let tid = t?;
            if included.contains(&m) && included.contains(&tid) {
                Some((m, tid))
            } else {
                None
            }
        })
        .collect();

    Ok(ClipboardEnvelope::Layers {
        format: CLIPBOARD_FORMAT.to_string(),
        version: CLIPBOARD_VERSION,
        source: ClipboardSource {
            document_id: document.id.clone(),
            scene_id: scene.id.clone(),
            layer_id: None,
        },
        layers,
        roots: root_entries,
        masks,
        components,
        media: media_references(&referenced),
        fonts: font_references(&referenced),
    })
}

fn relink_font(layer: &Layer, fonts: Option<&FontRegistry>) -> Layer {
    let Some(reg) = fonts else {
        return layer.clone();
    };
    if layer.layer_type != LayerType::Text {
        return layer.clone();
    }
    let relink = |family: &str, weight: f64, style: kino_schema::FontStyle, src: &str| -> String {
        if src.is_empty() {
            return String::new();
        }
        let text_style = match style {
            kino_schema::FontStyle::Normal => kino_text::FontStyle::Normal,
            kino_schema::FontStyle::Italic => kino_text::FontStyle::Italic,
        };
        let exact = FontSpec {
            family: family.to_string(),
            weight,
            style: text_style,
            source: Some(src.to_string()),
            axes: BTreeMap::new(),
            animated_axes: false,
        };
        if reg.resolve(&exact).is_ok() {
            return src.to_string();
        }
        let fallback = FontSpec {
            family: family.to_string(),
            weight,
            style: text_style,
            source: None,
            axes: BTreeMap::new(),
            animated_axes: false,
        };
        if let Ok(resolved) = reg.resolve(&fallback) {
            return resolved.face.entry.source.clone().unwrap_or_default();
        }
        src.to_string()
    };

    let mut next = layer.clone();
    next.font_source = relink(
        &layer.font_family,
        layer.font_weight,
        layer.font_style,
        &layer.font_source,
    );
    if let Some(ref mut ranges) = next.text_style_ranges {
        for r in ranges {
            if let Some(ref fs) = r.style.font_source {
                let fam = r.style.font_family.as_deref().unwrap_or(&layer.font_family);
                let wt = r.style.font_weight.unwrap_or(layer.font_weight);
                let st = r.style.font_style.unwrap_or(layer.font_style);
                r.style.font_source = Some(relink(fam, wt, st, fs));
            }
        }
    }
    next
}

fn strip_drawing_fields(layer: &Layer) -> Layer {
    let mut next = layer.clone();
    for key in DRAWING_ONLY_FIELDS {
        next.extra.remove(*key);
    }
    if next.layer_type != LayerType::Component {
        next.component_scene_id = None;
        next.component_start = None;
        next.component_visibility = None;
        next.component_background_enabled = None;
        next.component_overrides = None;
    }
    next
}

fn check_pasted_masks(
    before: &[Layer],
    after: &[Layer],
    pasted_ids: &HashSet<String>,
    expected: &HashMap<String, String>,
) -> Result<(), OpsError> {
    let hint = "Paste into another scene or group instead.";
    let was = mask_targets(before);
    let now = mask_targets(after);
    let now_existing: BTreeMap<String, Option<String>> = now
        .iter()
        .filter(|(id, _)| !pasted_ids.contains(*id))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    check_masks(&was, &now_existing, after, "paste here", hint)?;

    let by_id: HashMap<&str, &Layer> = after.iter().map(|l| (l.id.as_str(), l)).collect();
    let groups_after = group_masks(after);
    for (gid, mid) in group_masks(before) {
        if groups_after.get(&gid) != Some(&mid) {
            let gname = by_id
                .get(gid.as_str())
                .map(|l| label(l))
                .unwrap_or_else(|| format!("\u{201C}{gid}\u{201D}"));
            return Err(OpsError::Operation(format!(
                "Can't paste here: the mask group {gname} would get a different mask. {hint}"
            )));
        }
    }

    for (mask_id, target_opt) in &now {
        if !pasted_ids.contains(mask_id) {
            continue;
        }
        let wanted = expected.get(mask_id).map(String::as_str);
        if wanted.is_some() && target_opt.as_deref() == wanted {
            continue;
        }
        let m_label = by_id
            .get(mask_id.as_str())
            .map(|l| label(l))
            .unwrap_or_else(|| format!("\u{201C}{mask_id}\u{201D}"));
        let msg = match target_opt.as_deref() {
            None => format!(
                "Can't paste here: the copied mask {m_label} would have no layer to mask. Copy it together with the layer it masks."
            ),
            Some(tid) => {
                let t_label = by_id
                    .get(tid)
                    .map(|l| label(l))
                    .unwrap_or_else(|| format!("\u{201C}{tid}\u{201D}"));
                format!(
                    "Can't paste here: the copied mask {m_label} would mask {t_label}, which the original doesn't mask. Copy the mask together with the layer it masks, or copy its whole mask group."
                )
            }
        };
        return Err(OpsError::Operation(msg));
    }
    Ok(())
}

/// Result of `paste_layers`.
#[derive(Debug, Clone)]
pub struct PasteLayersResult {
    pub document: Document,
    pub root_ids: Vec<String>,
    pub id_map: HashMap<String, String>,
    pub added_components: Vec<String>,
    pub notes: Vec<String>,
    pub media: Vec<ClipboardMediaRef>,
    pub text_layers: Vec<Layer>,
}

/// Paste a layer clipboard envelope into `scene_id`.
pub fn paste_layers(
    document: &Document,
    scene_id: &str,
    envelope: &ClipboardEnvelope,
    fonts: Option<&FontRegistry>,
    chosen_ids: Option<&HashMap<String, String>>,
) -> Result<PasteLayersResult, OpsError> {
    let envelope = &*crate::code_pieces::with_free_names(document, envelope)?;
    let target = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;

    let ClipboardEnvelope::Layers {
        version,
        layers: env_layers,
        roots: env_roots,
        masks: env_masks,
        components: env_components,
        ..
    } = envelope
    else {
        return Err(OpsError::Operation(
            "The clipboard holds an animation. Select a layer to paste it onto.".to_string(),
        ));
    };

    if env_layers.is_empty() {
        return Err(OpsError::Operation(
            "The clipboard holds no layers to paste.".to_string(),
        ));
    }
    if env_layers.len() > MAX_LAYERS {
        return Err(OpsError::Operation(format!(
            "The clipboard holds more than {MAX_LAYERS} layers, which is more than one paste can add."
        )));
    }
    if env_components.len() > MAX_COMPONENTS {
        return Err(OpsError::Operation(format!(
            "The clipboard holds more than {MAX_COMPONENTS} components, which is more than one paste can add."
        )));
    }

    // Migrate older clipboard envelopes if version < DOCUMENT_VERSION.
    let copied: Vec<Layer> = if *version < DOCUMENT_VERSION {
        let raw =
            serde_json::to_value(env_layers).map_err(|e| OpsError::Operation(e.to_string()))?;
        let migrated = migrate_layers_value(raw, *version);
        serde_json::from_value(migrated).map_err(|e| OpsError::Operation(e.to_string()))?
    } else {
        env_layers.clone()
    };

    let components: Vec<Scene> = if *version < DOCUMENT_VERSION {
        env_components
            .iter()
            .map(|c| {
                let raw =
                    serde_json::to_value(c).map_err(|e| OpsError::Operation(e.to_string()))?;
                let migrated = migrate_scene_value(raw, *version);
                serde_json::from_value(migrated).map_err(|e| OpsError::Operation(e.to_string()))
            })
            .collect::<Result<Vec<_>, OpsError>>()?
    } else {
        env_components.clone()
    };

    let worlds: HashMap<&str, &ClipboardRootPlacement> = env_roots
        .iter()
        .filter_map(|r| r.world.as_ref().map(|w| (r.id.as_str(), w)))
        .collect();
    let effects: HashMap<&str, &ClipboardGroupEffect> = env_roots
        .iter()
        .filter_map(|r| r.group_effect.as_ref().map(|e| (r.id.as_str(), e)))
        .collect();

    let copied_ids: HashSet<&str> = copied.iter().map(|l| l.id.as_str()).collect();
    let target_by_id: HashMap<&str, &Layer> =
        target.layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let mut parent_for: Vec<(String, Option<String>)> = Vec::new();
    let mut notes = Vec::new();

    let placed: Vec<Layer> = copied
        .iter()
        .map(|layer| {
            let pid = layer.parent_id.as_deref();
            if pid.is_some_and(|p| copied_ids.contains(p)) {
                return layer.clone();
            }
            if let Some(p) = pid
                && target_by_id
                    .get(p)
                    .is_some_and(|g| g.layer_type == LayerType::Group)
                {
                    parent_for.push((layer.id.clone(), Some(p.to_string())));
                    let mut c = layer.clone();
                    c.parent_id = None;
                    return c;
                }
            parent_for.push((layer.id.clone(), None));
            if pid.is_none() {
                return layer.clone();
            }
            if let Some(eff) = effects.get(layer.id.as_str()) {
                notes.push(format!(
                    "{} was pasted outside its group \u{201C}{}\u{201D}, so it doesn't get what that group does to it: the group {}.",
                    label(layer),
                    eff.group,
                    eff.effect
                ));
            }
            let mut c = layer.clone();
            c.parent_id = None;
            if let Some(w) = worlds.get(layer.id.as_str()) {
                c.x = w.x;
                c.y = w.y;
                c.rotation = w.rotation;
                c.scale_x = w.scale_x;
                c.scale_y = w.scale_y;
                c.skew_x = w.skew_x;
                c.skew_y = w.skew_y;
                c.animations = w.animations.clone();
            } else {
                notes.push(format!(
                    "{} couldn't keep its exact place outside its group, so it uses its position inside that group.",
                    label(layer)
                ));
            }
            c
        })
        .collect();

    // Validate pasted layers & component scenes in isolation.
    let mut temp_scene = create_scene_with_id("clipboard-0");
    temp_scene.name = "Clipboard".to_string();
    temp_scene.layers = placed;
    let mut temp_scenes = vec![temp_scene];
    temp_scenes.extend(components.clone());
    let temp_doc = Document {
        version: DOCUMENT_VERSION,
        id: "clipboard".to_string(),
        name: "Clipboard".to_string(),
        scenes: temp_scenes,
        fps: None,
        shutter_angle: None,
        video_type: None,
        rhythm: None,
        check_waivers: None,
        cues: None,
        clip_links: None,
        data_lists: None,
        code_pieces: None,
        brands: None,
        board: None,
        sources: None,
        extra: BTreeMap::new(),
    };
    let checked = parse_document_value(
        serde_json::to_value(&temp_doc).map_err(|e| OpsError::Operation(e.to_string()))?,
    )
    .map_err(|e| OpsError::Operation(format!("The clipboard's layers can't be pasted: {e}")))?;

    let pasted_source = checked.scenes[0].layers.clone();
    let copied_scenes_map: HashMap<String, Scene> = checked.scenes[1..]
        .iter()
        .map(|s| (s.id.clone(), s.clone()))
        .collect();
    let copied_scenes_ref: HashMap<&str, &Scene> = copied_scenes_map
        .iter()
        .map(|(k, v)| (k.as_str(), v))
        .collect();

    // Link existing main components or add bundled ones once.
    let target_scenes_map: HashMap<&str, &Scene> =
        document.scenes.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut used_scene_ids: HashSet<String> =
        document.scenes.iter().map(|s| s.id.clone()).collect();
    let mut scene_id_map: HashMap<String, String> = HashMap::new();
    let mut added_sources: Vec<Scene> = Vec::new();

    fn link_components(
        layers: &[Layer],
        target_scenes_map: &HashMap<&str, &Scene>,
        copied_scenes_map: &HashMap<String, Scene>,
        used_scene_ids: &mut HashSet<String>,
        scene_id_map: &mut HashMap<String, String>,
        added_sources: &mut Vec<Scene>,
    ) {
        for layer in layers {
            if layer.layer_type != LayerType::Component {
                continue;
            }
            let Some(cid) = layer.component_scene_id.as_deref() else {
                continue;
            };
            if scene_id_map.contains_key(cid) {
                continue;
            }
            if target_scenes_map.get(cid).is_some_and(|s| s.is_component) {
                scene_id_map.insert(cid.to_string(), cid.to_string());
                continue;
            }
            let mut next_id = cid.to_string();
            while used_scene_ids.contains(&next_id) {
                next_id = Uuid::new_v4().to_string();
            }
            used_scene_ids.insert(next_id.clone());
            scene_id_map.insert(cid.to_string(), next_id);
            if let Some(src) = copied_scenes_map.get(cid) {
                added_sources.push(src.clone());
                link_components(
                    &src.layers,
                    target_scenes_map,
                    copied_scenes_map,
                    used_scene_ids,
                    scene_id_map,
                    added_sources,
                );
            }
        }
    }
    link_components(
        &pasted_source,
        &target_scenes_map,
        &copied_scenes_map,
        &mut used_scene_ids,
        &mut scene_id_map,
        &mut added_sources,
    );

    let used_layer_ids: HashSet<String> = document
        .scenes
        .iter()
        .flat_map(|s| s.layers.iter().map(|l| l.id.clone()))
        .collect();

    let mut new_pasted_ids: HashMap<String, String> = pasted_source
        .iter()
        .map(|l| (l.id.clone(), Uuid::new_v4().to_string()))
        .collect();
    if let Some(chosen) = chosen_ids {
        for (from, wanted) in chosen {
            if new_pasted_ids.contains_key(from) && !used_layer_ids.contains(wanted) {
                new_pasted_ids.insert(from.clone(), wanted.clone());
            }
        }
    }

    let scene_layer_maps: HashMap<String, HashMap<String, String>> = added_sources
        .iter()
        .map(|s| {
            let m = s
                .layers
                .iter()
                .map(|l| (l.id.clone(), Uuid::new_v4().to_string()))
                .collect();
            (s.id.clone(), m)
        })
        .collect();

    let parent_for_map: HashMap<&str, Option<&str>> = parent_for
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_deref()))
        .collect();

    let remap_layers = |layers: &[Layer],
                        ids: &HashMap<String, String>,
                        top_parent: &dyn Fn(&Layer) -> Option<String>|
     -> Vec<Layer> {
        layers
            .iter()
            .map(|layer| {
                let mut next = relink_font(&strip_drawing_fields(layer), fonts);
                next.id = ids[&layer.id].clone();
                next.parent_id = layer
                    .parent_id
                    .as_ref()
                    .and_then(|pid| ids.get(pid).cloned())
                    .or_else(|| top_parent(layer));
                stand_on_copies(&mut next, ids);
                next.animations = relink(
                    layer.animations.iter().map(fresh_animation_ids).collect(),
                    ids,
                );
                if next.layer_type == LayerType::Component
                    && let Some(ref cid) = layer.component_scene_id
                {
                    next.component_scene_id = Some(
                        scene_id_map
                            .get(cid)
                            .cloned()
                            .unwrap_or_else(|| cid.clone()),
                    );
                    if let Some(ref ov) = layer.component_overrides {
                        next.component_overrides = Some(remap_component_overrides(
                            ov,
                            cid,
                            &copied_scenes_ref,
                            &scene_layer_maps,
                        ));
                    }
                }
                next
            })
            .collect()
    };

    let pasted_layers = remap_layers(&pasted_source, &new_pasted_ids, &|l| {
        parent_for_map
            .get(l.id.as_str())
            .and_then(|opt| opt.map(String::from))
    });

    let mut added_scenes: Vec<Scene> = Vec::with_capacity(added_sources.len());
    let mut layout_scenes = document.scenes.clone();
    for src in &added_sources {
        let mut s = src.clone();
        s.id = scene_id_map[&src.id].clone();
        s.layers = remap_layers(&src.layers, &scene_layer_maps[&src.id], &|_| None);
        s.background_animations = src
            .background_animations
            .iter()
            .map(fresh_animation_ids)
            .collect();
        let (cx, cy) = next_scene_position(&layout_scenes);
        s.canvas_x = Some(cx);
        s.canvas_y = Some(cy);
        layout_scenes.push(s.clone());
        added_scenes.push(s);
    }

    // Splice pasted layers directly above originals if present, else on top.
    let mut next_doc = document.clone();
    let target_idx = next_doc
        .scenes
        .iter()
        .position(|s| s.id == target.id)
        .unwrap();
    let anchor_max = parent_for
        .iter()
        .filter_map(|(id, _)| {
            next_doc.scenes[target_idx]
                .layers
                .iter()
                .position(|l| &l.id == id)
        })
        .max();
    let insert_at = anchor_max
        .map(|m| m + 1)
        .unwrap_or(next_doc.scenes[target_idx].layers.len());
    next_doc.scenes[target_idx]
        .layers
        .splice(insert_at..insert_at, pasted_layers.clone());
    next_doc.scenes.extend(added_scenes.iter().cloned());

    let next_scenes_ref: HashMap<&str, &Scene> =
        next_doc.scenes.iter().map(|s| (s.id.as_str(), s)).collect();
    if component_closure(&next_scenes_ref, &pasted_layers).contains(&target.id) {
        return Err(OpsError::Operation(format!(
            "Can't paste an instance of \u{201C}{}\u{201D} inside that main component.",
            target.name
        )));
    }

    let validated = parse_document_value(
        serde_json::to_value(&next_doc).map_err(|e| OpsError::Operation(e.to_string()))?,
    )
    .map_err(|e| OpsError::Operation(format!("These layers can't be pasted here: {e}")))?;

    let pasted_id_set: HashSet<String> = pasted_layers.iter().map(|l| l.id.clone()).collect();
    let mut expected_masks = HashMap::new();
    for (m, t) in env_masks {
        if let (Some(nm), Some(nt)) = (new_pasted_ids.get(m), new_pasted_ids.get(t)) {
            expected_masks.insert(nm.clone(), nt.clone());
        }
    }
    let validated_target = validated.scenes.iter().find(|s| s.id == target.id).unwrap();
    check_pasted_masks(
        &target.layers,
        &validated_target.layers,
        &pasted_id_set,
        &expected_masks,
    )?;

    let added_scene_ids: HashSet<&str> = added_scenes.iter().map(|s| s.id.as_str()).collect();
    let mut result_layers: Vec<Layer> = validated_target
        .layers
        .iter()
        .filter(|l| pasted_id_set.contains(&l.id))
        .cloned()
        .collect();
    for s in validated
        .scenes
        .iter()
        .filter(|s| added_scene_ids.contains(s.id.as_str()))
    {
        result_layers.extend(s.layers.iter().cloned());
    }
    let overridden = override_references(&result_layers, &validated.scenes);
    let mut all_refs = result_layers.clone();
    all_refs.extend(overridden);

    let root_ids = parent_for
        .iter()
        .map(|(id, _)| new_pasted_ids[id].clone())
        .collect();
    let added_components = added_scenes.iter().map(|s| s.name.clone()).collect();
    let media = media_references(&all_refs);
    let text_layers = all_refs
        .into_iter()
        .filter(|l| l.layer_type == LayerType::Text)
        .collect();

    Ok(PasteLayersResult {
        document: validated,
        root_ids,
        id_map: new_pasted_ids,
        added_components,
        notes,
        media,
        text_layers,
    })
}

/// Duplicate layers in place via copy + paste.
pub fn duplicate_layers(
    document: &Document,
    scene_id: &str,
    layer_ids: &[String],
    chosen_ids: Option<&HashMap<String, String>>,
) -> Result<PasteLayersResult, OpsError> {
    let envelope = copy_layers(document, scene_id, layer_ids)?;
    paste_layers(document, scene_id, &envelope, None, chosen_ids)
}

// ---------------------------------------------------------------------------
// Animation clipboard & value rebasing
// ---------------------------------------------------------------------------

fn shifted_range(key: &str) -> Option<(f64, f64)> {
    match key {
        "x" | "y" => Some((-1_000_000.0, 1_000_000.0)),
        "rotation" => Some((-360_000.0, 360_000.0)),
        "blur" => Some((0.0, 1_000.0)),
        "letterSpacing" => Some((-LETTER_SPACING_LIMIT, LETTER_SPACING_LIMIT)),
        "lineHeight" => Some((LINE_HEIGHT_MIN, LINE_HEIGHT_MAX)),
        _ => None,
    }
}

fn scaled_range(key: &str) -> Option<(f64, f64)> {
    match key {
        "scaleX" | "scaleY" => Some((-1_000.0, 1_000.0)),
        "opacity" => Some((0.0, 1.0)),
        _ => None,
    }
}

fn rest_values(layer: &Layer) -> BTreeMap<String, f64> {
    let mut map = BTreeMap::new();
    map.insert("x".to_string(), layer.x);
    map.insert("y".to_string(), layer.y);
    map.insert("rotation".to_string(), layer.rotation);
    map.insert("blur".to_string(), layer.blur);
    map.insert("letterSpacing".to_string(), layer.letter_spacing);
    map.insert("lineHeight".to_string(), layer.line_height);
    map.insert("scaleX".to_string(), layer.scale_x);
    map.insert("scaleY".to_string(), layer.scale_y);
    map.insert("opacity".to_string(), layer.opacity);
    map
}

/// Rebase animation `from`/`to` values from `source` resting values to `target` resting values.
pub fn rebase_values(
    values: &BTreeMap<String, Value>,
    source: &BTreeMap<String, f64>,
    target: &BTreeMap<String, f64>,
) -> BTreeMap<String, Value> {
    let mut next = values.clone();
    for (key, val) in values {
        let Some(v) = val.as_f64().filter(|n| n.is_finite()) else {
            continue;
        };
        let (Some(&from), Some(&to)) = (source.get(key), target.get(key)) else {
            continue;
        };
        if !from.is_finite() || !to.is_finite() || from == to {
            continue;
        }
        if let Some((min, max)) = shifted_range(key) {
            let moved = round6(v + to - from).clamp(min, max);
            next.insert(key.clone(), Value::from(moved));
        } else if let Some((min, max)) = scaled_range(key) {
            if from == 0.0 {
                continue;
            }
            let moved = round6((v * to) / from).clamp(min, max);
            next.insert(key.clone(), Value::from(moved));
        }
    }
    next
}

/// Copy one or more selected animations into a versioned `kino.clipboard` envelope.
pub fn copy_animations(
    document: &Document,
    scene_id: &str,
    animation_ids: &[String],
) -> Result<ClipboardEnvelope, OpsError> {
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;
    let copied = selected_animation_entries(&scene.layers, animation_ids);
    if copied.is_empty() {
        return Err(OpsError::Operation(
            "Select the animation to copy.".to_string(),
        ));
    }
    let first = copied[0].0;
    Ok(ClipboardEnvelope::Animations {
        format: CLIPBOARD_FORMAT.to_string(),
        version: CLIPBOARD_VERSION,
        source: ClipboardSource {
            document_id: document.id.clone(),
            scene_id: scene.id.clone(),
            layer_id: Some(first.id.clone()),
        },
        layer_type: first.layer_type,
        rest: rest_values(first),
        rests: copied.iter().map(|(l, _)| rest_values(l)).collect(),
        animations: copied.iter().map(|(_, a)| (*a).clone()).collect(),
    })
}

/// Copy a single animation on `layer_id`.
pub fn copy_animation(
    document: &Document,
    scene_id: &str,
    layer_id: &str,
    animation_id: &str,
) -> Result<ClipboardEnvelope, OpsError> {
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;
    let layer = scene
        .layers
        .iter()
        .find(|l| l.id == layer_id)
        .ok_or_else(|| OpsError::Operation("Select the animation to copy.".to_string()))?;
    let entries = animation_tree_entries(&layer.animations, false, true).unwrap_or_default();
    if !entries.iter().any(|e| e.animation.id() == animation_id) {
        return Err(OpsError::Operation(
            "Select the animation to copy.".to_string(),
        ));
    }
    copy_animations(document, scene_id, &[animation_id.to_string()])
}

/// Summary of animations pasted onto one layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastedLayerAnimations {
    pub layer_id: String,
    pub animation_ids: Vec<String>,
}

/// Summary of an animation skipped during `paste_animations`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedLayerAnimation {
    pub layer_id: String,
    pub name: String,
    pub animation: String,
    pub reason: String,
}

/// Result of `paste_animations`.
#[derive(Debug, Clone)]
pub struct PasteAnimationsResult {
    pub document: Document,
    pub pasted: Vec<PastedLayerAnimations>,
    pub skipped: Vec<SkippedLayerAnimation>,
}

/// Paste an animation clipboard envelope onto target layers.
pub fn paste_animations(
    document: &Document,
    scene_id: &str,
    layer_ids: &[String],
    envelope: &ClipboardEnvelope,
    time: Option<f64>,
) -> Result<PasteAnimationsResult, OpsError> {
    let envelope = &*crate::code_pieces::with_free_names(document, envelope)?;
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;
    let ClipboardEnvelope::Animations {
        rest: fallback_rest,
        rests,
        animations,
        ..
    } = envelope
    else {
        return Err(OpsError::Operation(
            "The clipboard holds layers, not an animation.".to_string(),
        ));
    };
    if animations.is_empty() {
        return Err(OpsError::Operation(
            "The clipboard's kino data is damaged. Copy it again.".to_string(),
        ));
    }
    if animations.len() > MAX_ANIMATIONS {
        return Err(OpsError::Operation(format!(
            "The clipboard holds more than {MAX_ANIMATIONS} animations, which is more than one paste can add."
        )));
    }
    let targets: Vec<&Layer> = scene
        .layers
        .iter()
        .filter(|l| layer_ids.iter().any(|id| id == &l.id))
        .collect();
    if targets.is_empty() {
        return Err(OpsError::Operation(
            "Select a layer, then paste to add the copied animation to it.".to_string(),
        ));
    }

    let earliest = animations
        .iter()
        .map(Animation::start)
        .fold(f64::INFINITY, f64::min);
    let at = time
        .filter(|t| t.is_finite())
        .map(|t| t.max(0.0))
        .unwrap_or(earliest);

    let mut next_doc = document.clone();
    let target_scene_idx = next_doc
        .scenes
        .iter()
        .position(|s| s.id == scene.id)
        .unwrap();

    let mut pasted = Vec::new();
    let mut skipped = Vec::new();

    for target in targets {
        let rest = rest_values(target);
        let mut copies = Vec::new();
        for (idx, anim) in animations.iter().enumerate() {
            let source = rests.get(idx).unwrap_or(fallback_rest);
            let mut copy = fresh_animation_ids(anim);
            let new_start = round3(at + anim.start() - earliest);
            match &mut copy {
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t.start = new_start,
                Animation::Hide(v) | Animation::Show(v) => v.start = new_start,
                Animation::ChangeText(t) => t.start = new_start,
                Animation::Counter(c) => c.start = new_start,
                Animation::Composed(c) => c.start = new_start,
                Animation::Effect(e) => e.start = new_start,
            }

            let dx = match (source.get("x"), rest.get("x")) {
                (Some(&sx), Some(&rx)) => rx - sx,
                _ => 0.0,
            };
            let dy = match (source.get("y"), rest.get("y")) {
                (Some(&sy), Some(&ry)) => ry - sy,
                _ => 0.0,
            };

            let rebased = map_animation_tree(std::slice::from_ref(&copy), &|item| match item {
                Animation::Effect(_) => item.clone(),
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                    let mut nt = t.clone();
                    nt.from = rebase_values(&t.from, source, &rest);
                    nt.to = rebase_values(&t.to, source, &rest);
                    if let Some(ref mp) = t.motion_path {
                        let mut shifted_mp: MotionPath = mp.clone();
                        for pt in &mut shifted_mp.points {
                            pt.x = round6(pt.x + dx);
                            pt.y = round6(pt.y + dy);
                        }
                        nt.motion_path = Some(shifted_mp);
                    }
                    if (nt.from.contains_key("path") || nt.to.contains_key("path"))
                        && target.layer_type == LayerType::Path
                    {
                        nt.from
                            .insert("path".to_string(), Value::String(target.path.clone()));
                    }
                    match item {
                        Animation::In(_) => Animation::In(nt),
                        Animation::Out(_) => Animation::Out(nt),
                        Animation::Custom(_) => Animation::Custom(nt),
                        _ => unreachable!(),
                    }
                }
                other => other.clone(),
            })
            .into_iter()
            .next()
            .unwrap();

            // Check compatibility and scene bounds.
            let mut reason: Option<String> = None;
            if !is_animation_compatible(target, &rebased) {
                reason = Some(format!(
                    "it is not compatible with a {} layer",
                    target.layer_type.as_str()
                ));
            }
            if reason.is_none()
                && let Ok(flat) = flatten_animations(std::slice::from_ref(&rebased), false)
            {
                for leaf in &flat {
                    match leaf {
                        Animation::Hide(v) | Animation::Show(v) if v.start > scene.duration => {
                            reason = Some(format!(
                                "Hide/Show at {} s is past scene end ({} s)",
                                v.start, scene.duration
                            ));
                            break;
                        }
                        Animation::ChangeText(t) if t.start > scene.duration => {
                            reason = Some(format!(
                                "Change text at {} s is past scene end ({} s)",
                                t.start, scene.duration
                            ));
                            break;
                        }
                        _ => {}
                    }
                }
            }

            if let Some(r) = reason {
                skipped.push(SkippedLayerAnimation {
                    layer_id: target.id.clone(),
                    name: target.name.clone(),
                    animation: anim.name().to_string(),
                    reason: r,
                });
            } else {
                copies.push(rebased);
            }
        }

        if copies.is_empty() {
            continue;
        }
        let ids: Vec<String> = copies.iter().map(|c| c.id().to_string()).collect();
        if let Some(slot) = next_doc.scenes[target_scene_idx]
            .layers
            .iter_mut()
            .find(|l| l.id == target.id)
        {
            slot.animations.extend(copies);
        }
        pasted.push(PastedLayerAnimations {
            layer_id: target.id.clone(),
            animation_ids: ids,
        });
    }

    if pasted.is_empty() {
        let msg = skipped
            .first()
            .map(|s| s.reason.clone())
            .unwrap_or_else(|| {
                "None of the selected layers can take the copied animations.".to_string()
            });
        return Err(OpsError::Operation(msg));
    }

    let validated = parse_document_value(
        serde_json::to_value(&next_doc).map_err(|e| OpsError::Operation(e.to_string()))?,
    )?;
    Ok(PasteAnimationsResult {
        document: validated,
        pasted,
        skipped,
    })
}

// ---------------------------------------------------------------------------
// Scene clipboard
// ---------------------------------------------------------------------------

/// Copy one scene and its layer contents into a `kino.clipboard` scene envelope.
pub fn copy_scene(document: &Document, scene_id: &str) -> Result<ClipboardEnvelope, OpsError> {
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation("Select the scene to copy.".to_string()))?;
    let contents = if scene.layers.is_empty() {
        None
    } else {
        let all_ids: Vec<String> = scene.layers.iter().map(|l| l.id.clone()).collect();
        Some(Box::new(copy_layers(document, scene_id, &all_ids)?))
    };
    let mut meta_scene = scene.clone();
    meta_scene.layers = Vec::new();
    Ok(ClipboardEnvelope::Scene {
        format: CLIPBOARD_FORMAT.to_string(),
        version: CLIPBOARD_VERSION,
        source: ClipboardSource {
            document_id: document.id.clone(),
            scene_id: scene.id.clone(),
            layer_id: None,
        },
        scene: Box::new(meta_scene),
        contents,
    })
}

/// Paste a scene clipboard envelope as a new scene (or replacing `target_scene_id`).
pub fn paste_scene(
    document: &Document,
    target_scene_id: Option<&str>,
    envelope: &ClipboardEnvelope,
    replace: bool,
    fonts: Option<&FontRegistry>,
) -> Result<(Document, String), OpsError> {
    let envelope = &*crate::code_pieces::with_free_names(document, envelope)?;
    let ClipboardEnvelope::Scene {
        scene: env_scene,
        contents,
        ..
    } = envelope
    else {
        return Err(OpsError::Operation(
            "The clipboard has no scene to paste.".to_string(),
        ));
    };

    let target = target_scene_id.and_then(|id| document.scenes.iter().find(|s| s.id == id));
    if replace && target.is_none() {
        return Err(OpsError::Operation(
            "Select the scene to replace.".to_string(),
        ));
    }

    let mut new_scene = env_scene.as_ref().clone();
    new_scene.layers = Vec::new();
    new_scene.background_animations = env_scene
        .background_animations
        .iter()
        .map(fresh_animation_ids)
        .collect();
    if replace {
        let t = target.unwrap();
        new_scene.id = t.id.clone();
        new_scene.canvas_x = t.canvas_x;
        new_scene.canvas_y = t.canvas_y;
        new_scene.is_component = t.is_component;
    } else {
        new_scene.id = Uuid::new_v4().to_string();
        let (cx, cy) = next_scene_position(&document.scenes);
        new_scene.canvas_x = Some(cx);
        new_scene.canvas_y = Some(cy);
    }
    let new_scene_id = new_scene.id.clone();

    let mut base = document.clone();
    if replace {
        if let Some(slot) = base.scenes.iter_mut().find(|s| s.id == new_scene_id) {
            *slot = new_scene;
        }
    } else {
        base.scenes.push(new_scene);
    }

    let mut next_doc = match contents {
        None => base,
        Some(inner) => {
            let mut pasted = paste_layers(&base, &new_scene_id, inner, fonts, None)?;
            let scenes = pasted.document.scenes.iter_mut();
            for bend in scenes
                .filter(|s| s.id == new_scene_id)
                .filter_map(|s| s.time_bend.as_mut())
            {
                bend_of_copies(bend, &pasted.id_map);
            }
            pasted.document
        }
    };

    let (w, h) = next_doc
        .scenes
        .iter()
        .find(|s| s.id == new_scene_id)
        .map(|s| (s.width, s.height))
        .unwrap_or((640.0, 360.0));
    for scene in &mut next_doc.scenes {
        for layer in &mut scene.layers {
            if layer.layer_type == LayerType::Component
                && layer.component_scene_id.as_deref() == Some(new_scene_id.as_str())
            {
                layer.width = w;
                layer.height = h;
            }
        }
    }

    let validated = parse_document_value(
        serde_json::to_value(&next_doc).map_err(|e| OpsError::Operation(e.to_string()))?,
    )
    .map_err(|e| OpsError::Operation(format!("The scene could not be pasted: {e}")))?;
    Ok((validated, new_scene_id))
}

// ---------------------------------------------------------------------------
// Paste and Replace
// ---------------------------------------------------------------------------

/// Result of `paste_replace_layers`.
#[derive(Debug, Clone)]
pub struct PasteReplaceResult {
    pub document: Document,
    pub root_ids: Vec<String>,
    pub notes: Vec<String>,
    pub added_components: Vec<String>,
}

/// Replace each target layer with a single-root layer clipboard subtree while preserving IDs,
/// names, hierarchy slots, centers, and compatible animations.
pub fn paste_replace_layers(
    document: &Document,
    scene_id: &str,
    target_ids: &[String],
    envelope: &ClipboardEnvelope,
    fonts: Option<&FontRegistry>,
) -> Result<PasteReplaceResult, OpsError> {
    let envelope = &*crate::code_pieces::with_free_names(document, envelope)?;
    if target_ids.is_empty() {
        return Err(OpsError::Operation(
            "Select one or more layers to replace.".to_string(),
        ));
    }
    let ClipboardEnvelope::Layers {
        layers: env_layers, ..
    } = envelope
    else {
        return Err(OpsError::Operation(
            "The clipboard holds an animation. Copy a layer to use Paste and Replace.".to_string(),
        ));
    };
    if env_layers.is_empty() {
        return Err(OpsError::Operation(
            "The clipboard holds no layers to replace with.".to_string(),
        ));
    }
    let env_id_set: HashSet<&str> = env_layers.iter().map(|l| l.id.as_str()).collect();
    let env_roots: Vec<&Layer> = env_layers
        .iter()
        .filter(|l| {
            l.parent_id
                .as_deref()
                .is_none_or(|pid| !env_id_set.contains(pid))
        })
        .collect();
    if env_roots.len() != 1 {
        return Err(OpsError::Operation(
            "Paste and Replace needs a clipboard with exactly one root layer.".to_string(),
        ));
    }
    if env_layers.iter().any(|l| l.is_mask || l.is_mask_group) {
        return Err(OpsError::Operation(
            "Paste and Replace can't safely change layers that include a mask or mask group."
                .to_string(),
        ));
    }
    let copied_root_id = env_roots[0].id.clone();
    let copied_root_type = env_roots[0].layer_type;

    let mut normalized_env = envelope.clone();
    if let ClipboardEnvelope::Layers {
        layers,
        roots,
        masks,
        ..
    } = &mut normalized_env
    {
        if let Some(r) = layers.iter_mut().find(|l| l.id == copied_root_id) {
            r.parent_id = None;
        }
        *roots = vec![ClipboardRoot {
            id: copied_root_id.clone(),
            parent_id: None,
            world: None,
            group_effect: None,
        }];
        masks.clear();
    }

    let initial_scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;
    let by_id: HashMap<&str, &Layer> = initial_scene
        .layers
        .iter()
        .map(|l| (l.id.as_str(), l))
        .collect();
    let expanded_layers = expand_components(
        document,
        scene_id,
        &ExpandComponentsOptions {
            camera: false,
            ..Default::default()
        },
    )
    .map(|s| s.layers)
    .unwrap_or_default();

    let mut unique_targets = Vec::new();
    let mut seen = HashSet::new();
    for id in target_ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        if !by_id.contains_key(id.as_str()) {
            if let Some(inh) = expanded_layers
                .iter()
                .find(|l| &l.id == id && l.extra.contains_key("componentOwnerId"))
            {
                return Err(OpsError::Operation(format!(
                    "Can't replace {}: it is part of a component instance. Edit the main component, or detach the instance first.",
                    label(inh)
                )));
            }
            return Err(OpsError::Operation(format!(
                "Layer {id} was not found in this scene."
            )));
        }
        unique_targets.push(id.clone());
    }
    let selected_set: HashSet<String> = unique_targets.iter().cloned().collect();
    let targets: Vec<String> = unique_targets
        .into_iter()
        .filter(|id| {
            !ancestors_of(by_id[id.as_str()], &by_id)
                .iter()
                .any(|a| selected_set.contains(&a.id))
        })
        .collect();

    let mut next_doc = document.clone();
    let mut notes = Vec::new();
    let mut added_components = Vec::new();

    for target_id in &targets {
        let cur_scene = next_doc
            .scenes
            .iter()
            .find(|s| s.id == scene_id)
            .unwrap()
            .clone();
        let cur_by_id: HashMap<&str, &Layer> = cur_scene
            .layers
            .iter()
            .map(|l| (l.id.as_str(), l))
            .collect();
        let target = cur_by_id[target_id.as_str()].clone();
        let removed_ids = with_descendants(&cur_scene.layers, std::slice::from_ref(target_id));
        let members: Vec<&Layer> = cur_scene
            .layers
            .iter()
            .filter(|l| removed_ids.contains(&l.id))
            .collect();
        for item in ancestors_of(&target, &cur_by_id)
            .into_iter()
            .chain(members.iter().copied())
        {
            if item.locked {
                return Err(OpsError::Operation(format!(
                    "Can't replace {} because {} is locked.",
                    label(&target),
                    label(item)
                )));
            }
        }
        let pairs = mask_targets(&cur_scene.layers);
        let mut paired = HashSet::new();
        for (m, t) in &pairs {
            paired.insert(m.as_str());
            if let Some(tid) = t.as_deref() {
                paired.insert(tid);
            }
        }
        let mask_involved = members.iter().any(|m| {
            m.is_mask
                || m.is_mask_group
                || paired.contains(m.id.as_str())
                || ancestors_of(m, &cur_by_id).iter().any(|a| a.is_mask_group)
        });
        if mask_involved {
            return Err(OpsError::Operation(format!(
                "Can't replace {} because it participates in a mask or mask group. Change the mask pairing first.",
                label(&target)
            )));
        }

        let target_idx = cur_scene
            .layers
            .iter()
            .position(|l| l.id == target.id)
            .unwrap();
        let insertion_idx = cur_scene.layers[..target_idx]
            .iter()
            .filter(|l| !removed_ids.contains(&l.id))
            .count();
        let old_box = geometry_of(&target, &next_doc.scenes, fonts);
        let old_cx = old_box.x + old_box.width / 2.0;
        let old_cy = old_box.y + old_box.height / 2.0;

        let mut probe_new = target.clone();
        probe_new.layer_type = copied_root_type;
        let mut eligible = Vec::new();
        for anim in &target.animations {
            if is_animation_compatible(&probe_new, anim) {
                if let Ok(a_env) = copy_animations(&next_doc, scene_id, &[anim.id().to_string()]) {
                    eligible.push((anim.clone(), a_env));
                }
            } else {
                notes.push(format!(
                    "Skipped {} on {}: it isn't compatible with a {} layer.",
                    anim.name(),
                    label(&target),
                    copied_root_type.as_str()
                ));
            }
        }

        let temp_scene_id = Uuid::new_v4().to_string();
        let mut with_scratch = next_doc.clone();
        let mut scratch = create_scene_with_id(&temp_scene_id);
        scratch.name = "Clipboard".to_string();
        scratch.width = 1.0;
        scratch.height = 1.0;
        scratch.background_enabled = false;
        with_scratch.scenes.push(scratch);

        let pasted = paste_layers(&with_scratch, &temp_scene_id, &normalized_env, fonts, None)?;
        let pasted_root_id = pasted.root_ids[0].clone();
        let pasted_scratch = pasted
            .document
            .scenes
            .iter()
            .find(|s| s.id == temp_scene_id)
            .unwrap();
        let copied_desc = with_descendants(
            &pasted_scratch.layers,
            std::slice::from_ref(&pasted_root_id),
        );
        let mut replacement_layers: Vec<Layer> = pasted_scratch
            .layers
            .iter()
            .filter(|l| copied_desc.contains(&l.id))
            .cloned()
            .collect();

        let mut working = pasted.document.clone();
        working.scenes.retain(|s| s.id != temp_scene_id);

        if let Some(root) = replacement_layers
            .iter_mut()
            .find(|l| l.id == pasted_root_id)
        {
            let rep_box = geometry_of(root, &working.scenes, fonts);
            root.id = target.id.clone();
            root.name = target.name.clone();
            root.parent_id = target.parent_id.clone();
            root.x += old_cx - (rep_box.x + rep_box.width / 2.0);
            root.y += old_cy - (rep_box.y + rep_box.height / 2.0);
            root.animations.clear();
        }
        for l in &mut replacement_layers {
            if l.parent_id.as_deref() == Some(pasted_root_id.as_str()) {
                l.parent_id = Some(target.id.clone());
            }
        }

        if let Some(s) = working.scenes.iter_mut().find(|s| s.id == scene_id) {
            let mut remaining: Vec<Layer> = s
                .layers
                .iter()
                .filter(|l| !removed_ids.contains(&l.id))
                .cloned()
                .collect();
            remaining.splice(insertion_idx..insertion_idx, replacement_layers);
            s.layers = remaining;
        }

        let mut with_anims = working;
        for (orig_anim, anim_env) in eligible {
            match paste_animations(
                &with_anims,
                scene_id,
                std::slice::from_ref(&target.id),
                &anim_env,
                Some(orig_anim.start()),
            ) {
                Ok(mut res) => {
                    if let Some(s) = res.document.scenes.iter_mut().find(|s| s.id == scene_id)
                        && let Some(root) = s.layers.iter_mut().find(|l| l.id == target.id)
                        && let Some(last) = root.animations.last_mut()
                    {
                        restore_anim_id(last, &orig_anim);
                    }
                    with_anims = res.document;
                }
                Err(e) => {
                    notes.push(format!(
                        "Skipped {} on {}: {e}.",
                        orig_anim.name(),
                        label(&target)
                    ));
                }
            }
        }

        next_doc = parse_document_value(
            serde_json::to_value(&with_anims).map_err(|e| OpsError::Operation(e.to_string()))?,
        )?;
        notes.extend(pasted.notes);
        for name in pasted.added_components {
            if !added_components.contains(&name) {
                added_components.push(name);
            }
        }
    }

    let validated = parse_document_value(
        serde_json::to_value(&next_doc).map_err(|e| OpsError::Operation(e.to_string()))?,
    )?;
    Ok(PasteReplaceResult {
        document: validated,
        root_ids: targets,
        notes,
        added_components,
    })
}

fn restore_anim_id(target: &mut Animation, source: &Animation) {
    match (target, source) {
        (Animation::In(t), Animation::In(s))
        | (Animation::Out(t), Animation::Out(s))
        | (Animation::Custom(t), Animation::Custom(s)) => {
            t.id = s.id.clone();
            t.start = s.start;
        }
        (Animation::Hide(t), Animation::Hide(s)) | (Animation::Show(t), Animation::Show(s)) => {
            t.id = s.id.clone();
            t.start = s.start;
        }
        (Animation::ChangeText(t), Animation::ChangeText(s)) => {
            t.id = s.id.clone();
            t.start = s.start;
        }
        (Animation::Counter(t), Animation::Counter(s)) => {
            t.id = s.id.clone();
            t.start = s.start;
        }
        (Animation::Effect(t), Animation::Effect(s)) => {
            t.id = s.id.clone();
            t.start = s.start;
        }
        (Animation::Composed(t), Animation::Composed(s)) => {
            t.id = s.id.clone();
            t.start = s.start;
            for (tc, sc) in t.animations.iter_mut().zip(s.animations.iter()) {
                restore_anim_id(tc, sc);
            }
        }
        _ => {}
    }
}
