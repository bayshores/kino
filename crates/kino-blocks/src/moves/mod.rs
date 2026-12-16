//! Full catalog and dispatcher for all 63 canonical moves + 1 alias (`kicker-headline` -> `headline-write`)
//! = 64 resolved move names, with deterministic seeds and re-runnable `scene.moves` records.
//! Ported from `engine/blocks/move.js` and `engine/blocks/moves/index.js`.

pub mod content;
pub mod kit;
pub mod recording;
pub mod transitions;

use std::collections::BTreeMap;

use kino_schema::Scene;
use serde_json::{Value, json};

pub use kit::{
    MoveContext, MoveInfo, MoveResult, build_scene_move_record, finalize_move, resolve_seed,
};
pub use recording::{
    ClickEvent, CursorSample, DEFAULT_CLICK_ZOOM, DEFAULT_ZOOM_HOLD, RecordingData, TypingRun,
    ZoomSegment, auto_zooms, clamp_zoom_offset, compact_recording, cursor_hidden, pointer_path,
    smooth_cursor, spring_ease, spring_seconds, thin_path, typing_runs,
};

use crate::BlocksError;

/// Canonical count of distinct moves (63).
pub const CANONICAL_MOVE_COUNT: usize = 63;

/// Total resolved move names including the `kicker-headline` alias (64).
pub const RESOLVED_MOVE_COUNT: usize = 64;

/// All 64 resolvable move names (63 canonical + `kicker-headline` alias).
pub const ALL_MOVE_NAMES: [&str; 64] = [
    "caption-words",
    "zoom-through",
    "whip-pan",
    "push-through-type",
    "logo-match-move",
    "speed-lines-phone",
    "status-line",
    "swipe-cards",
    "rgb-split-hit",
    "parallax-stack",
    "mask-through-shape",
    "tile-ring",
    "window-punch-in",
    "lift-focus",
    "card-into-device",
    "headline-write",
    "kicker-headline",
    "logo-settle",
    "count-up",
    "draw-on",
    "perceive-insert",
    "voice-type",
    "freeze-shutter",
    "masked-type",
    "roll",
    "type-on",
    "stream",
    "rewrite",
    "decode",
    "build-in",
    "carry",
    "ui-plane",
    "accent-hit",
    "light-sweep",
    "impact-accent",
    "cursor",
    "assemble",
    "zoom-blur",
    "flash",
    "light-leak",
    "slice",
    "glitch",
    "blur-dissolve",
    "card-tilt",
    "shape-wipe",
    "screen-recording",
    "speed-ramp",
    "beat-repeat",
    "velocity",
    "split-screen",
    "picture-in-picture",
    "punch-in",
    "shake",
    "split-fields",
    "overexpose",
    "smear",
    "shatter",
    "backdrop-flash",
    "energy-aura",
    "light-shape",
    "mosaic-reveal",
    "word-panel",
    "impact-silhouette",
    "hue-cycle",
];

const MOVE_CATALOG: [MoveInfo; 63] = [
    MoveInfo {
        name: "caption-words",
        category: "type",
        description: "Word-by-word animated captions across the lower safe area",
        tags: &["type", "caption"],
        default_length: "2.4",
    },
    MoveInfo {
        name: "zoom-through",
        category: "transition",
        description: "Portal zoom-through cut transition",
        tags: &["transition", "camera"],
        default_length: "0.45",
    },
    MoveInfo {
        name: "whip-pan",
        category: "transition",
        description: "Directional whip-pan motion blur transition",
        tags: &["transition", "camera"],
        default_length: "0.38",
    },
    MoveInfo {
        name: "push-through-type",
        category: "transition",
        description: "Oversized display word expanding through the camera",
        tags: &["transition", "type"],
        default_length: "0.55",
    },
    MoveInfo {
        name: "logo-match-move",
        category: "setpiece",
        description: "Logo mark match-cut lockup settle",
        tags: &["logo", "setpiece"],
        default_length: "2.0",
    },
    MoveInfo {
        name: "speed-lines-phone",
        category: "product",
        description: "Phone frame entering across kinetic speed streaks",
        tags: &["product", "device"],
        default_length: "2.2",
    },
    MoveInfo {
        name: "status-line",
        category: "type",
        description: "Top-bar persistent monospace status line",
        tags: &["type", "ui"],
        default_length: "2.0",
    },
    MoveInfo {
        name: "swipe-cards",
        category: "product",
        description: "Stacked cards swiping sequentially into view",
        tags: &["product", "cards"],
        default_length: "2.8",
    },
    MoveInfo {
        name: "rgb-split-hit",
        category: "impact",
        description: "Chromatic RGB split impact hit",
        tags: &["impact", "accent"],
        default_length: "0.35",
    },
    MoveInfo {
        name: "parallax-stack",
        category: "setpiece",
        description: "Multi-plane horizontal parallax drift stack",
        tags: &["setpiece", "camera"],
        default_length: "2.6",
    },
    MoveInfo {
        name: "mask-through-shape",
        category: "transition",
        description: "Expanding geometric portal mask transition",
        tags: &["transition", "mask"],
        default_length: "0.5",
    },
    MoveInfo {
        name: "tile-ring",
        category: "setpiece",
        description: "Radial ring of popping geometric tiles",
        tags: &["setpiece", "decor"],
        default_length: "2.0",
    },
    MoveInfo {
        name: "window-punch-in",
        category: "product",
        description: "UI window punching cleanly into focus",
        tags: &["product", "ui"],
        default_length: "2.2",
    },
    MoveInfo {
        name: "lift-focus",
        category: "product",
        description: "Subtle elevation and scale lift on a UI surface",
        tags: &["product", "ui"],
        default_length: "2.0",
    },
    MoveInfo {
        name: "card-into-device",
        category: "product",
        description: "Feature card landing inside a device frame",
        tags: &["product", "device"],
        default_length: "2.2",
    },
    MoveInfo {
        name: "headline-write",
        category: "type",
        description: "Editorial display headline entrance without eyebrow labels",
        tags: &["type", "headline"],
        default_length: "2.4",
    },
    MoveInfo {
        name: "logo-settle",
        category: "setpiece",
        description: "Brand mark and wordmark settling cleanly at rest",
        tags: &["logo", "setpiece"],
        default_length: "2.2",
    },
    MoveInfo {
        name: "count-up",
        category: "type",
        description: "Animated monospace numeric counter",
        tags: &["type", "data"],
        default_length: "2.2",
    },
    MoveInfo {
        name: "draw-on",
        category: "accent",
        description: "Hand-drawn SVG stroke trim animation",
        tags: &["accent", "draw"],
        default_length: "1.2",
    },
    MoveInfo {
        name: "perceive-insert",
        category: "composite",
        description: "Focused callout card rising over footage",
        tags: &["composite", "card"],
        default_length: "2.2",
    },
    MoveInfo {
        name: "voice-type",
        category: "type",
        description: "Word-staggered voice-synced typography entrance",
        tags: &["type", "speech"],
        default_length: "2.4",
    },
    MoveInfo {
        name: "freeze-shutter",
        category: "camera",
        description: "Camera shutter flash holding a frozen video frame",
        tags: &["camera", "footage"],
        default_length: "1.4",
    },
    MoveInfo {
        name: "masked-type",
        category: "type",
        description: "Clean vertical mask reveal for display headlines",
        tags: &["type", "headline"],
        default_length: "2.0",
    },
    MoveInfo {
        name: "roll",
        category: "type",
        description: "Rolling vertical ticker reveal for headlines",
        tags: &["type", "kinetic"],
        default_length: "2.0",
    },
    MoveInfo {
        name: "type-on",
        category: "type",
        description: "Letter-by-letter typing reveal",
        tags: &["type", "typing"],
        default_length: "2.0",
    },
    MoveInfo {
        name: "stream",
        category: "type",
        description: "Fast token-stream typing entrance",
        tags: &["type", "typing"],
        default_length: "2.2",
    },
    MoveInfo {
        name: "rewrite",
        category: "type",
        description: "Live text replacement animation (`change-text`)",
        tags: &["type", "typing"],
        default_length: "2.4",
    },
    MoveInfo {
        name: "decode",
        category: "type",
        description: "Monospace staggered character decode entrance",
        tags: &["type", "typing"],
        default_length: "2.0",
    },
    MoveInfo {
        name: "build-in",
        category: "setpiece",
        description: "Multi-column staggered modular assembly",
        tags: &["setpiece", "layout"],
        default_length: "2.2",
    },
    MoveInfo {
        name: "carry",
        category: "setpiece",
        description: "Horizontal sliding carrier sequence",
        tags: &["setpiece", "motion"],
        default_length: "2.0",
    },
    MoveInfo {
        name: "ui-plane",
        category: "product",
        description: "Clean floating UI plane entrance",
        tags: &["product", "ui"],
        default_length: "2.2",
    },
    MoveInfo {
        name: "accent-hit",
        category: "accent",
        description: "Crisp radial vector burst timed to a beat",
        tags: &["accent", "beat"],
        default_length: "0.4",
    },
    MoveInfo {
        name: "light-sweep",
        category: "accent",
        description: "Diagonal sheen beam sweeping across the frame",
        tags: &["accent", "light"],
        default_length: "0.7",
    },
    MoveInfo {
        name: "impact-accent",
        category: "impact",
        description: "High-energy graphic strike on a beat or cut",
        tags: &["impact", "accent"],
        default_length: "0.35",
    },
    MoveInfo {
        name: "cursor",
        category: "product",
        description: "Animated pointer glide and click ring burst",
        tags: &["product", "cursor"],
        default_length: "1.4",
    },
    MoveInfo {
        name: "assemble",
        category: "setpiece",
        description: "Staggered multi-panel geometric assembly",
        tags: &["setpiece", "layout"],
        default_length: "2.2",
    },
    MoveInfo {
        name: "zoom-blur",
        category: "transition",
        description: "Radial zoom blur pulse across a cut",
        tags: &["transition", "blur"],
        default_length: "0.42",
    },
    MoveInfo {
        name: "flash",
        category: "transition",
        description: "Brief bright flash cut transition",
        tags: &["transition", "impact"],
        default_length: "0.28",
    },
    MoveInfo {
        name: "light-leak",
        category: "transition",
        description: "Warm organic light leak wash across a cut",
        tags: &["transition", "light"],
        default_length: "0.6",
    },
    MoveInfo {
        name: "slice",
        category: "transition",
        description: "Alternating horizontal band slice transition",
        tags: &["transition", "graphic"],
        default_length: "0.45",
    },
    MoveInfo {
        name: "glitch",
        category: "transition",
        description: "Stepped RGB glitch scanline hit",
        tags: &["transition", "impact"],
        default_length: "0.36",
    },
    MoveInfo {
        name: "blur-dissolve",
        category: "transition",
        description: "Soft out-of-focus dissolve bridge",
        tags: &["transition", "blur"],
        default_length: "0.55",
    },
    MoveInfo {
        name: "card-tilt",
        category: "transition",
        description: "Tilted card settle transition",
        tags: &["transition", "ui"],
        default_length: "0.5",
    },
    MoveInfo {
        name: "shape-wipe",
        category: "transition",
        description: "Full-bleed directional accent wipe",
        tags: &["transition", "mask"],
        default_length: "0.45",
    },
    MoveInfo {
        name: "screen-recording",
        category: "recording",
        description: "Screen recording with clamped spring click zooms, smoothed cursor, and click rings",
        tags: &["recording", "product", "cursor"],
        default_length: "4.5",
    },
    MoveInfo {
        name: "speed-ramp",
        category: "footage",
        description: "Ramped playback speed curve over a video clip",
        tags: &["footage", "music-time"],
        default_length: "2.4",
    },
    MoveInfo {
        name: "beat-repeat",
        category: "footage",
        description: "Rhythmic beat-locked repeat pulse on footage",
        tags: &["footage", "music-time"],
        default_length: "1.6",
    },
    MoveInfo {
        name: "velocity",
        category: "footage",
        description: "High-contrast velocity snap synced to song hits",
        tags: &["footage", "music-time"],
        default_length: "1.8",
    },
    MoveInfo {
        name: "split-screen",
        category: "composite",
        description: "Dual side-by-side synchronized video frames",
        tags: &["composite", "footage"],
        default_length: "3.0",
    },
    MoveInfo {
        name: "picture-in-picture",
        category: "composite",
        description: "Main frame with corner inset video overlay",
        tags: &["composite", "footage"],
        default_length: "3.0",
    },
    MoveInfo {
        name: "punch-in",
        category: "camera",
        description: "Crisp editorial scale punch-in",
        tags: &["camera", "footage"],
        default_length: "0.35",
    },
    MoveInfo {
        name: "shake",
        category: "camera",
        description: "Decaying handheld impact camera shake",
        tags: &["camera", "impact"],
        default_length: "0.45",
    },
    MoveInfo {
        name: "split-fields",
        category: "backdrop",
        description: "Two-tone sliding backdrop color fields",
        tags: &["backdrop", "graphic"],
        default_length: "0.5",
    },
    MoveInfo {
        name: "overexpose",
        category: "impact",
        description: "Film overexposure bloom and recovery",
        tags: &["impact", "light"],
        default_length: "0.45",
    },
    MoveInfo {
        name: "smear",
        category: "impact",
        description: "Horizontal motion smear streak",
        tags: &["impact", "motion"],
        default_length: "0.36",
    },
    MoveInfo {
        name: "shatter",
        category: "impact",
        description: "Deterministic radial shard scatter burst",
        tags: &["impact", "breakup"],
        default_length: "0.65",
    },
    MoveInfo {
        name: "backdrop-flash",
        category: "backdrop",
        description: "Beat-synced accent flash behind foreground",
        tags: &["backdrop", "beat"],
        default_length: "0.32",
    },
    MoveInfo {
        name: "energy-aura",
        category: "accent",
        description: "Organic procedural splatter energy pulse",
        tags: &["accent", "energy"],
        default_length: "0.55",
    },
    MoveInfo {
        name: "light-shape",
        category: "accent",
        description: "Soft blurred geometric light bloom",
        tags: &["accent", "light"],
        default_length: "1.4",
    },
    MoveInfo {
        name: "mosaic-reveal",
        category: "transition",
        description: "Staggered 3x2 grid tile reveal",
        tags: &["transition", "mosaic"],
        default_length: "0.7",
    },
    MoveInfo {
        name: "word-panel",
        category: "type",
        description: "Expanding solid accent panel framing bold words",
        tags: &["type", "panel"],
        default_length: "2.0",
    },
    MoveInfo {
        name: "impact-silhouette",
        category: "impact",
        description: "High-contrast graphic silhouette flash hit",
        tags: &["impact", "silhouette"],
        default_length: "0.38",
    },
    MoveInfo {
        name: "hue-cycle",
        category: "accent",
        description: "Subtle ambient color tint wash over a span",
        tags: &["accent", "color"],
        default_length: "2.0",
    },
];

/// Resolve move aliases (`kicker-headline` -> `headline-write`) to canonical move names.
pub fn resolve_move_name(name: &str) -> Option<&'static str> {
    let lower = name.trim().to_ascii_lowercase();
    if lower == "kicker-headline" {
        return Some("headline-write");
    }
    MOVE_CATALOG
        .iter()
        .find(|m| m.name == lower)
        .map(|m| m.name)
}

/// List all 63 canonical moves in the catalog.
pub fn list_moves() -> &'static [MoveInfo] {
    &MOVE_CATALOG
}

/// Look up metadata for a move by canonical name or alias (`kicker-headline`).
pub fn move_info(name: &str) -> Option<&'static MoveInfo> {
    let canonical = resolve_move_name(name)?;
    MOVE_CATALOG.iter().find(|m| m.name == canonical)
}

/// Run any of the 64 resolved move names (63 canonical + `kicker-headline` alias)
/// with deterministic seeding and full `kino_ops` + re-runnable `SceneMove` output.
pub fn run_move(
    name: &str,
    params: &BTreeMap<String, Value>,
    ctx: &MoveContext,
) -> Result<MoveResult, BlocksError> {
    let canonical = resolve_move_name(name).ok_or_else(|| {
        BlocksError::UnknownMove(format!(
            "unknown move \"{name}\": expected one of {} registered moves",
            RESOLVED_MOVE_COUNT
        ))
    })?;
    let info = MOVE_CATALOG
        .iter()
        .find(|m| m.name == canonical)
        .expect("canonical move exists in catalog");
    let seed = resolve_seed(canonical, params, ctx.seed);

    if canonical == "screen-recording" {
        return Ok(recording::run_screen_recording(
            info, name, params, ctx, seed,
        ));
    }
    if canonical == "cursor" {
        return Ok(recording::run_cursor(info, name, params, ctx, seed));
    }
    if let Some(res) = transitions::run_transition_or_effect_move(info, name, params, ctx, seed) {
        return Ok(res);
    }
    if let Some(res) = content::run_content_move(info, name, params, ctx, seed) {
        return Ok(res);
    }

    Err(BlocksError::UnknownMove(format!(
        "move \"{canonical}\" has no builder wired"
    )))
}

/// Build `delete_layer` operations for every layer owned by `move_id`, plus an updated `scene.moves` list.
pub fn remove_move_ops(scene: &Scene, move_id: &str) -> Vec<Value> {
    let mut ops = Vec::new();
    for layer in &scene.layers {
        if layer
            .move_ref
            .as_ref()
            .is_some_and(|m| m.instance == move_id)
        {
            ops.push(json!({
                "type": "delete_layer",
                "sceneId": scene.id,
                "layerId": layer.id
            }));
        }
    }
    if let Some(moves) = &scene.moves {
        let kept: Vec<_> = moves.iter().filter(|m| m.id != move_id).cloned().collect();
        if kept.len() != moves.len() {
            ops.push(json!({
                "type": "update_scene",
                "sceneId": scene.id,
                "properties": { "moves": kept }
            }));
        }
    }
    ops
}

/// Build an operation batch that places/re-runs a move on `scene` (removing any prior layers with
/// the same `move_id` first) and persists the re-runnable `SceneMove` entry in `scene.moves`.
pub fn place_move_ops(
    scene: &Scene,
    name: &str,
    params: &BTreeMap<String, Value>,
    ctx: &MoveContext,
) -> Result<(MoveResult, Vec<Value>), BlocksError> {
    let result = run_move(name, params, ctx)?;
    let mut ops = remove_move_ops(scene, &result.id);
    ops.extend(result.operations.clone());

    let mut next_moves = scene.moves.clone().unwrap_or_default();
    next_moves.retain(|m| m.id != result.id);
    next_moves.push(result.record.clone());
    ops.push(json!({
        "type": "update_scene",
        "sceneId": scene.id,
        "properties": { "moves": next_moves }
    }));

    Ok((result, ops))
}
