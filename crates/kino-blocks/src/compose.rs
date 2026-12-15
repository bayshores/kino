//! Motion-graphics composition builder (`compose`, `read_composition`, `compose_to_ops`),
//! whole-video format blueprints (`VIDEO_FORMATS`, `expand_video_format`), and deck variant overrides.
//! Ported from `engine/blocks/compose.js`, `engine/blocks/videoFormats.js`, and `engine/blocks/deckVariant.js`.

use std::collections::BTreeMap;

use kino_schema::{Brand, SceneFinish};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::BlocksError;
use crate::formats::{FrameFormat, parse_format};
use crate::looks::{
    ResolvedStyle, backdrop_layers, hash_seed, layers_to_add_ops, round_n, style_for,
};
use crate::recipes::{RecipeContext, apply_transition, run_recipe};

/// One beat inside a motion-graphics composition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeatInput {
    pub recipe: String,
    #[serde(default)]
    pub slot: Option<String>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub transition: Option<String>,
    #[serde(default)]
    pub params: BTreeMap<String, Value>,
}

/// Top-level composition specification passed to `compose`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompositionInput {
    #[serde(default)]
    pub scene_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub look: Option<String>,
    #[serde(default)]
    pub video_format: Option<String>,
    #[serde(default)]
    pub seed: Option<u32>,
    #[serde(default)]
    pub brand: Option<Brand>,
    #[serde(default)]
    pub backdrop: Option<bool>,
    #[serde(default)]
    pub default_transition: Option<String>,
    #[serde(default)]
    pub beats: Vec<BeatInput>,
}

/// Resolved beat timing summary returned by `compose`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposedBeat {
    pub index: usize,
    pub recipe: String,
    pub start: f64,
    pub end: f64,
    pub duration: f64,
    pub layer_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transition: Option<String>,
}

/// Output of `compose`: resolved format, style, beat plan, layers, and `kino_ops` operations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompositionResult {
    pub scene_id: String,
    pub format: FrameFormat,
    pub style: ResolvedStyle,
    pub duration: f64,
    pub beats: Vec<ComposedBeat>,
    pub layers: Vec<Value>,
    pub operations: Vec<Value>,
    pub composition: Value,
}

// ---------------------------------------------------------------------------
// Whole-video format blueprints (`engine/blocks/videoFormats.js`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoFormatBlueprint {
    pub name: &'static str,
    pub default_frame: &'static str,
    pub default_look: &'static str,
    pub recipes: &'static [&'static str],
    pub default_transition: &'static str,
}

pub const VIDEO_FORMATS: [VideoFormatBlueprint; 5] = [
    VideoFormatBlueprint {
        name: "product-launch",
        default_frame: "1920x1080",
        default_look: "crisp",
        recipes: &[
            "logo-sting",
            "headline-reveal",
            "device-slide",
            "feature-callout",
            "cta-end",
        ],
        default_transition: "cut-on-motion",
    },
    VideoFormatBlueprint {
        name: "app-demo",
        default_frame: "1920x1080",
        default_look: "crisp",
        recipes: &["headline-reveal", "screen-detail", "callout", "cta-end"],
        default_transition: "push",
    },
    VideoFormatBlueprint {
        name: "social-promo",
        default_frame: "1080x1920",
        default_look: "bold",
        recipes: &["hook-slam", "tip-card", "caption-pop", "follow-cta"],
        default_transition: "mask-wipe",
    },
    VideoFormatBlueprint {
        name: "feature-announcement",
        default_frame: "1920x1080",
        default_look: "editorial",
        recipes: &["title-type", "feature-callout", "number-counter", "cta-end"],
        default_transition: "cut-on-motion",
    },
    VideoFormatBlueprint {
        name: "testimonial",
        default_frame: "1080x1080",
        default_look: "calm",
        recipes: &["headline-reveal", "callout", "logo-settle"],
        default_transition: "cut-on-motion",
    },
];

/// Expand a named whole-video format (`product-launch`, `app-demo`, `social-promo`,
/// `feature-announcement`, `testimonial`) into a `CompositionInput`.
pub fn expand_video_format(
    name: &str,
    title: &str,
    cta: Option<&str>,
) -> Result<CompositionInput, BlocksError> {
    let key = name.trim().to_ascii_lowercase();
    let bp = VIDEO_FORMATS
        .iter()
        .find(|v| v.name == key)
        .ok_or_else(|| {
            BlocksError::InvalidInput(format!(
                "unknown video format \"{name}\": expected one of product-launch, app-demo, social-promo, feature-announcement, testimonial"
            ))
        })?;
    let mut beats = Vec::with_capacity(bp.recipes.len());
    for (i, &recipe) in bp.recipes.iter().enumerate() {
        let mut params = BTreeMap::new();
        params.insert("title".to_string(), json!(title));
        if let Some(c) = cta {
            params.insert("label".to_string(), json!(c));
        }
        // Normalize logo-settle (move) to logo-sting (recipe) for blueprint compatibility
        let rcp = if recipe == "logo-settle" {
            "logo-sting"
        } else {
            recipe
        };
        beats.push(BeatInput {
            recipe: rcp.to_string(),
            slot: None,
            duration: None,
            transition: if i + 1 < bp.recipes.len() {
                Some(bp.default_transition.to_string())
            } else {
                None
            },
            params,
        });
    }
    Ok(CompositionInput {
        scene_id: None,
        name: Some(title.to_string()),
        format: Some(bp.default_frame.to_string()),
        look: Some(bp.default_look.to_string()),
        video_format: Some(bp.name.to_string()),
        seed: Some(hash_seed(title, 42)),
        brand: None,
        backdrop: Some(true),
        default_transition: Some(bp.default_transition.to_string()),
        beats,
    })
}

/// Normalize and validate a `CompositionInput` (expanding `video_format` if `beats` is empty).
pub fn read_composition(input: &CompositionInput) -> Result<CompositionInput, BlocksError> {
    let mut out = input.clone();
    if out.beats.is_empty()
        && let Some(vf) = &out.video_format
    {
        let expanded = expand_video_format(vf, out.name.as_deref().unwrap_or("Kino Launch"), None)?;
        out.beats = expanded.beats;
        if out.format.is_none() {
            out.format = expanded.format;
        }
        if out.look.is_none() {
            out.look = expanded.look;
        }
        if out.default_transition.is_none() {
            out.default_transition = expanded.default_transition;
        }
    }
    if out.beats.is_empty() {
        return Err(BlocksError::InvalidInput(
            "compose requires at least one beat or a videoFormat".to_string(),
        ));
    }
    Ok(out)
}

/// Assemble a complete motion-graphics composition (format + look + backdrop + beats + transitions)
/// into schema-valid layers and `kino_ops` operation batches.
pub fn compose(input: &CompositionInput) -> Result<CompositionResult, BlocksError> {
    let normalized = read_composition(input)?;
    let scene_id = normalized
        .scene_id
        .clone()
        .unwrap_or_else(|| "scene-1".to_string());
    let format = parse_format(normalized.format.as_deref())?;
    let seed = normalized
        .seed
        .unwrap_or_else(|| hash_seed(normalized.name.as_deref().unwrap_or("compose"), 7));
    let style = style_for(
        normalized.look.as_deref(),
        normalized.brand.as_ref(),
        format.width as f64,
        format.height as f64,
        seed,
    )?;

    let mut layers = Vec::new();
    let mut ops = Vec::new();
    let mut beat_summaries = Vec::new();

    // Optional look backdrop
    if normalized.backdrop.unwrap_or(true) {
        let bg_layers = backdrop_layers(
            &style,
            format.width as f64,
            format.height as f64,
            &format!("cmp-{seed:06x}-bg"),
        );
        layers.extend(bg_layers);
    }

    let mut cursor = 0.0f64;
    let total_beats = normalized.beats.len();

    for (idx, beat) in normalized.beats.iter().enumerate() {
        let rctx = RecipeContext {
            scene_id: scene_id.clone(),
            width: format.width as f64,
            height: format.height as f64,
            start: cursor,
            duration: beat.duration,
            slot: beat.slot.clone(),
            style: style.clone(),
            prefix: format!("cmp-{seed:06x}-b{idx}"),
        };
        let res = run_recipe(&beat.recipe, &beat.params, &rctx)?;
        let layer_ids: Vec<String> = res
            .layers
            .iter()
            .filter_map(|l| l.get("id").and_then(Value::as_str).map(String::from))
            .collect();
        layers.extend(res.layers);

        let trans_name = beat
            .transition
            .as_deref()
            .or(normalized.default_transition.as_deref())
            .filter(|_| idx + 1 < total_beats);

        let mut next_cursor = res.end;
        if let Some(tname) = trans_name {
            let mut tparams = BTreeMap::new();
            tparams.insert("targetLayerIds".to_string(), json!(layer_ids));
            let tctx = RecipeContext {
                scene_id: scene_id.clone(),
                width: format.width as f64,
                height: format.height as f64,
                start: round_n((res.end - 0.35).max(cursor + 0.3), 3),
                duration: Some(0.38),
                slot: None,
                style: style.clone(),
                prefix: format!("cmp-{seed:06x}-t{idx}"),
            };
            let tres = apply_transition(tname, &tparams, &tctx)?;
            layers.extend(tres.layers);
            // Overlap next beat slightly on cut-on-motion/push seam
            next_cursor = round_n((res.end - 0.12).max(cursor + 0.6), 3);
        }

        beat_summaries.push(ComposedBeat {
            index: idx,
            recipe: res.name,
            start: res.start,
            end: res.end,
            duration: res.duration,
            layer_ids,
            transition: trans_name.map(String::from),
        });
        cursor = next_cursor;
    }

    let total_duration = round_n(
        beat_summaries.iter().map(|b| b.end).fold(2.0f64, f64::max),
        3,
    );

    let composition_meta = json!({
        "format": format.id,
        "look": style.look,
        "seed": seed,
        "beats": beat_summaries
    });

    // Emit scene setup first so width, height, background, duration, and composition metadata are set
    ops.push(json!({
        "type": "update_scene",
        "sceneId": scene_id,
        "properties": {
            "width": format.width as f64,
            "height": format.height as f64,
            "duration": total_duration,
            "background": style.palette.bg,
            "composition": composition_meta
        }
    }));
    ops.extend(layers_to_add_ops(&scene_id, &layers));

    Ok(CompositionResult {
        scene_id,
        format,
        style,
        duration: total_duration,
        beats: beat_summaries,
        layers,
        operations: ops,
        composition: composition_meta,
    })
}

/// Convenience wrapper returning only the `kino_ops` batch for `compose`.
pub fn compose_to_ops(input: &CompositionInput) -> Result<Vec<Value>, BlocksError> {
    Ok(compose(input)?.operations)
}

// ---------------------------------------------------------------------------
// Deck variant helpers (`engine/blocks/deckVariant.js`)
// ---------------------------------------------------------------------------

/// Derive a variant `CompositionInput` with a deck look/seed override.
pub fn deck_composition(
    base: &CompositionInput,
    look_override: Option<&str>,
    seed_offset: u32,
) -> CompositionInput {
    let mut out = base.clone();
    if let Some(l) = look_override {
        out.look = Some(l.to_string());
    }
    let cur_seed = out.seed.unwrap_or(1);
    out.seed = Some(cur_seed.wrapping_add(seed_offset));
    out
}

/// Return a filmic `SceneFinish` tailored to a deck finish card (`grain`, `halation`, `vignette`, `clean`).
pub fn deck_finish(card_name: &str) -> Option<SceneFinish> {
    match card_name.trim().to_ascii_lowercase().as_str() {
        "film-grain" | "grain" => Some(SceneFinish {
            grain: Some(0.18),
            black_lift: Some(0.03),
            halation: Some(0.12),
            vignette: Some(0.22),
            soften: None,
            haze: None,
            extra: BTreeMap::new(),
        }),
        "halation" | "glow" => Some(SceneFinish {
            grain: Some(0.08),
            black_lift: Some(0.02),
            halation: Some(0.32),
            vignette: Some(0.18),
            soften: Some(0.35),
            haze: Some(0.12),
            extra: BTreeMap::new(),
        }),
        "vintage" | "warm-film" => Some(SceneFinish::start_preset()),
        _ => None,
    }
}
