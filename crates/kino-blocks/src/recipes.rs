//! All 24 beat recipes + 3 transitions = 27 recipes (`run_recipe`, `list_recipes`, `recipe_info`,
//! `apply_transition`, `recipe_to_ops`).
//! Ported from `engine/blocks/recipe.js` and `engine/blocks/recipes/{index,common,promo,vertical,explainer,kinetic,transitions}.js`.
//! Zero eyebrow/kicker labels are emitted (the retired `kicker` field is ignored cleanly).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::BlocksError;
use crate::formats::{RectBox, safe_area, slot_box, split_columns, split_rows};
use crate::looks::{
    ResolvedStyle, align_in, custom_anim, entrance_anim, exit_anim, f64_param, hash_seed,
    hold_motion, image_layer_val, kv_map, layers_to_add_ops, path_layer_val, read_seconds, round_n,
    screen_push, seeded_rng, shape_layer_val, str_list_param, str_param, style_for, text_layer_val,
};

/// All 24 beat recipe names.
pub const BEAT_RECIPE_NAMES: [&str; 24] = [
    // Promo (8)
    "logo-sting",
    "headline-reveal",
    "device-slide",
    "feature-callout",
    "screen-detail",
    "callout",
    "price-pop",
    "cta-end",
    // Vertical (5)
    "hook-slam",
    "caption-pop",
    "tip-card",
    "progress-bar",
    "follow-cta",
    // Explainer (6)
    "step-list",
    "diagram-build",
    "connector-draw",
    "bar-chart-grow",
    "line-chart-draw",
    "number-counter",
    // Kinetic (5)
    "logo-build",
    "wordmark-type",
    "word-stack",
    "split-reveal",
    "title-type",
];

/// All 3 transition recipe names.
pub const TRANSITION_NAMES: [&str; 3] = ["cut-on-motion", "push", "mask-wipe"];

/// All 27 recipes (24 beat recipes + 3 transitions).
pub const ALL_RECIPE_NAMES: [&str; 27] = [
    "logo-sting",
    "headline-reveal",
    "device-slide",
    "feature-callout",
    "screen-detail",
    "callout",
    "price-pop",
    "cta-end",
    "hook-slam",
    "caption-pop",
    "tip-card",
    "progress-bar",
    "follow-cta",
    "step-list",
    "diagram-build",
    "connector-draw",
    "bar-chart-grow",
    "line-chart-draw",
    "number-counter",
    "logo-build",
    "wordmark-type",
    "word-stack",
    "split-reveal",
    "title-type",
    "cut-on-motion",
    "push",
    "mask-wipe",
];

/// Recipe category metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipeInfo {
    pub name: &'static str,
    pub category: &'static str,
    pub kind: &'static str,
    pub description: &'static str,
    pub default_slot: &'static str,
    pub default_duration: &'static str,
}

const RECIPE_CATALOG: [RecipeInfo; 27] = [
    // Promo (8)
    RecipeInfo {
        name: "logo-sting",
        category: "promo",
        kind: "beat",
        description: "Brand mark entrance with crisp lockup and subtitle",
        default_slot: "center",
        default_duration: "2.4",
    },
    RecipeInfo {
        name: "headline-reveal",
        category: "promo",
        kind: "beat",
        description: "Hero headline with supporting body line and subtle drift",
        default_slot: "center",
        default_duration: "2.8",
    },
    RecipeInfo {
        name: "device-slide",
        category: "promo",
        kind: "beat",
        description: "Device frame sliding in alongside headline and description",
        default_slot: "full",
        default_duration: "3.2",
    },
    RecipeInfo {
        name: "feature-callout",
        category: "promo",
        kind: "beat",
        description: "Numbered feature highlight card with accent marker",
        default_slot: "full",
        default_duration: "3.0",
    },
    RecipeInfo {
        name: "screen-detail",
        category: "promo",
        kind: "beat",
        description: "UI screenshot with automated push toward busiest region",
        default_slot: "full",
        default_duration: "3.2",
    },
    RecipeInfo {
        name: "callout",
        category: "promo",
        kind: "beat",
        description: "Focused callout box pointing to a detail with label",
        default_slot: "center",
        default_duration: "2.6",
    },
    RecipeInfo {
        name: "price-pop",
        category: "promo",
        kind: "beat",
        description: "Bold price figure pop with plan title and cadence note",
        default_slot: "center",
        default_duration: "2.8",
    },
    RecipeInfo {
        name: "cta-end",
        category: "promo",
        kind: "beat",
        description: "Closing call-to-action button, headline, and URL",
        default_slot: "center",
        default_duration: "3.0",
    },
    // Vertical (5)
    RecipeInfo {
        name: "hook-slam",
        category: "vertical",
        kind: "beat",
        description: "High-impact vertical opener headline slamming into safe zone",
        default_slot: "center",
        default_duration: "2.2",
    },
    RecipeInfo {
        name: "caption-pop",
        category: "vertical",
        kind: "beat",
        description: "Lower-third pill caption pop sized for vertical feeds",
        default_slot: "caption",
        default_duration: "2.2",
    },
    RecipeInfo {
        name: "tip-card",
        category: "vertical",
        kind: "beat",
        description: "Vertical tip card with large numeral badge and takeaway",
        default_slot: "center",
        default_duration: "2.8",
    },
    RecipeInfo {
        name: "progress-bar",
        category: "vertical",
        kind: "beat",
        description: "Top-bar linear progress indicator tracking beat span",
        default_slot: "top-bar",
        default_duration: "3.0",
    },
    RecipeInfo {
        name: "follow-cta",
        category: "vertical",
        kind: "beat",
        description: "Vertical handle and follow button closing card",
        default_slot: "lower",
        default_duration: "2.6",
    },
    // Explainer (6)
    RecipeInfo {
        name: "step-list",
        category: "explainer",
        kind: "beat",
        description: "Staggered numbered step rows entering top to bottom",
        default_slot: "full",
        default_duration: "3.6",
    },
    RecipeInfo {
        name: "diagram-build",
        category: "explainer",
        kind: "beat",
        description: "Connected node boxes assembling across a horizontal flow",
        default_slot: "full",
        default_duration: "3.4",
    },
    RecipeInfo {
        name: "connector-draw",
        category: "explainer",
        kind: "beat",
        description: "Animated trim-path arrow connecting two labeled nodes",
        default_slot: "full",
        default_duration: "2.8",
    },
    RecipeInfo {
        name: "bar-chart-grow",
        category: "explainer",
        kind: "beat",
        description: "Vertical data bars growing from baseline with labels",
        default_slot: "full",
        default_duration: "3.4",
    },
    RecipeInfo {
        name: "line-chart-draw",
        category: "explainer",
        kind: "beat",
        description: "Animated SVG trend line drawing from left to right",
        default_slot: "full",
        default_duration: "3.4",
    },
    RecipeInfo {
        name: "number-counter",
        category: "explainer",
        kind: "beat",
        description: "Large animated numeric KPI counter with caption",
        default_slot: "center",
        default_duration: "2.8",
    },
    // Kinetic (5)
    RecipeInfo {
        name: "logo-build",
        category: "kinetic",
        kind: "beat",
        description: "Geometric emblem pieces assembling into brand mark",
        default_slot: "center",
        default_duration: "2.6",
    },
    RecipeInfo {
        name: "wordmark-type",
        category: "kinetic",
        kind: "beat",
        description: "Wide tracked kinetic wordmark settling cleanly",
        default_slot: "center",
        default_duration: "2.4",
    },
    RecipeInfo {
        name: "word-stack",
        category: "kinetic",
        kind: "beat",
        description: "Stacked display words entering on tight rhythmic staggers",
        default_slot: "center",
        default_duration: "2.8",
    },
    RecipeInfo {
        name: "split-reveal",
        category: "kinetic",
        kind: "beat",
        description: "Two-tone horizontal rule wiping open a bold headline",
        default_slot: "full",
        default_duration: "2.6",
    },
    RecipeInfo {
        name: "title-type",
        category: "kinetic",
        kind: "beat",
        description: "Display title and supporting subtitle with editorial balance",
        default_slot: "center",
        default_duration: "2.8",
    },
    // Transitions (3)
    RecipeInfo {
        name: "cut-on-motion",
        category: "transition",
        kind: "transition",
        description: "Exit outgoing layers on motion momentum into incoming beat",
        default_slot: "full",
        default_duration: "0.35",
    },
    RecipeInfo {
        name: "push",
        category: "transition",
        kind: "transition",
        description: "Directional slide push carrying outgoing beat off frame",
        default_slot: "full",
        default_duration: "0.45",
    },
    RecipeInfo {
        name: "mask-wipe",
        category: "transition",
        kind: "transition",
        description: "Accent wipe band sweeping across the cut seam",
        default_slot: "full",
        default_duration: "0.42",
    },
];

/// List all 27 recipes (24 beat recipes + 3 transitions).
pub fn list_recipes() -> &'static [RecipeInfo] {
    &RECIPE_CATALOG
}

/// Look up metadata for one recipe by name.
pub fn recipe_info(name: &str) -> Option<&'static RecipeInfo> {
    let key = name.trim().to_ascii_lowercase();
    RECIPE_CATALOG.iter().find(|r| r.name == key)
}

/// Context passed into `run_recipe`.
#[derive(Debug, Clone)]
pub struct RecipeContext {
    pub scene_id: String,
    pub width: f64,
    pub height: f64,
    pub start: f64,
    pub duration: Option<f64>,
    pub slot: Option<String>,
    pub style: ResolvedStyle,
    pub prefix: String,
}

impl RecipeContext {
    pub fn default_for(
        scene_id: &str,
        width: f64,
        height: f64,
        look: Option<&str>,
        seed: u32,
    ) -> Result<Self, BlocksError> {
        let style = style_for(look, None, width, height, seed)?;
        Ok(Self {
            scene_id: scene_id.to_string(),
            width,
            height,
            start: 0.0,
            duration: None,
            slot: None,
            style,
            prefix: format!("rcp-{seed}"),
        })
    }
}

/// Output of `run_recipe`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipeResult {
    pub name: String,
    pub kind: String,
    pub start: f64,
    pub end: f64,
    pub duration: f64,
    pub layers: Vec<Value>,
    pub operations: Vec<Value>,
}

fn resolve_recipe_box(ctx: &RecipeContext, default_slot: &str) -> RectBox {
    let slot_name = ctx.slot.as_deref().unwrap_or(default_slot);
    slot_box(ctx.width, ctx.height, slot_name, ctx.style.spacing.gap)
        .unwrap_or_else(|_| safe_area(ctx.width, ctx.height))
}

fn attach_recipe_tag(layer: &mut Value, recipe: &str, instance: &str, part: &str) {
    if let Some(obj) = layer.as_object_mut() {
        obj.insert(
            "recipe".into(),
            json!({ "name": recipe, "instance": instance, "part": part }),
        );
    }
}

/// Execute any of the 27 recipes (24 beat recipes + 3 transitions) and return both
/// the constructed layers and ready-to-apply `kino_ops` operations.
pub fn run_recipe(
    name: &str,
    params: &BTreeMap<String, Value>,
    ctx: &RecipeContext,
) -> Result<RecipeResult, BlocksError> {
    let info = recipe_info(name).ok_or_else(|| {
        BlocksError::UnknownRecipe(format!(
            "unknown recipe \"{name}\": expected one of {}",
            ALL_RECIPE_NAMES.join(", ")
        ))
    })?;

    if info.kind == "transition" {
        return apply_transition(info.name, params, ctx);
    }

    let s = &ctx.style;
    let pfx = format!("{}-{}", ctx.prefix, info.name);
    let box_rect = resolve_recipe_box(ctx, info.default_slot);
    let t0 = round_n(ctx.start.max(0.0), 3);
    let enter_d = s.motion.enter_duration;
    let ease = s.motion.enter_ease.as_str();
    let pop = s.motion.pop_ease.as_str();
    let mut rng = seeded_rng(hash_seed(&pfx, s.seed));
    let _jitter = rng.next_f64();

    // Note: `kicker` is intentionally never drawn (zero eyebrow labels rule).
    let title = str_param(
        params,
        "title",
        str_param(
            params,
            "headline",
            str_param(params, "text", "Design in Motion"),
        ),
    );
    let body = str_param(params, "body", str_param(params, "subtitle", ""));
    let label = str_param(params, "label", str_param(params, "cta", "Learn more"));
    let default_dur = info.default_duration.parse::<f64>().unwrap_or(2.8);
    let read_dur = read_seconds(&[title, body, label]);
    let dur = round_n(
        ctx.duration
            .unwrap_or_else(|| default_dur.max(read_dur).min(6.0))
            .max(0.8),
        3,
    );
    let t_end = round_n(t0 + dur, 3);
    let hold_start = round_n(t0 + enter_d, 3);
    let hold_dur = (dur - enter_d).max(0.4);

    let mut layers: Vec<Value> = Vec::new();

    match info.name {
        // ----------------- PROMO (8) -----------------
        "logo-sting" => {
            let mark_size = (box_rect.width.min(box_rect.height) * 0.28)
                .round()
                .max(72.0);
            let mark_box = align_in(
                RectBox::new(
                    box_rect.x,
                    box_rect.y,
                    box_rect.width,
                    box_rect.height * 0.56,
                ),
                mark_size,
                mark_size,
                "center",
                "bottom",
            );
            let title_box = RectBox::new(
                box_rect.x,
                mark_box.bottom() + s.spacing.gap,
                box_rect.width,
                s.typography.display_size * 1.25,
            );
            layers.push(shape_layer_val(
                &format!("{pfx}-mark"),
                "rectangle",
                "Logo Mark",
                mark_box,
                &s.palette.accent,
                Some(s.spacing.radius * 1.4),
                "logo",
                vec![
                    entrance_anim(
                        &format!("{pfx}-mark-in"),
                        "Mark Pop",
                        t0,
                        enter_d,
                        pop,
                        kv_map(&[
                            ("opacity", json!(0.0)),
                            ("scaleX", json!(0.65)),
                            ("scaleY", json!(0.65)),
                        ]),
                        kv_map(&[
                            ("opacity", json!(1.0)),
                            ("scaleX", json!(1.0)),
                            ("scaleY", json!(1.0)),
                        ]),
                    ),
                    hold_motion(
                        &format!("{pfx}-mark-hold"),
                        hold_start,
                        hold_dur,
                        1.0,
                        s.motion.hold_drift,
                    ),
                ],
            ));
            layers.push(text_layer_val(
                &format!("{pfx}-title"),
                "Brand Name",
                title,
                title_box,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.headline_size,
                &s.palette.text,
                "center",
                "logo",
                vec![entrance_anim(
                    &format!("{pfx}-title-in"),
                    "Wordmark Rise",
                    t0 + s.motion.stagger,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0)), ("y", json!(title_box.y + 28.0))]),
                    kv_map(&[("opacity", json!(1.0)), ("y", json!(title_box.y))]),
                )],
            ));
        }

        "headline-reveal" => {
            let rows = if body.is_empty() {
                vec![box_rect]
            } else {
                split_rows(box_rect, &[0.62, 0.38], s.spacing.gap)
            };
            layers.push(text_layer_val(
                &format!("{pfx}-headline"),
                "Headline",
                title,
                rows[0],
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.display_size,
                &s.palette.text,
                "center",
                "headline",
                vec![
                    entrance_anim(
                        &format!("{pfx}-hl-in"),
                        "Headline Rise",
                        t0,
                        enter_d,
                        ease,
                        kv_map(&[("opacity", json!(0.0)), ("y", json!(rows[0].y + 40.0))]),
                        kv_map(&[("opacity", json!(1.0)), ("y", json!(rows[0].y))]),
                    ),
                    hold_motion(
                        &format!("{pfx}-hl-hold"),
                        hold_start,
                        hold_dur,
                        1.0,
                        s.motion.hold_drift,
                    ),
                ],
            ));
            if !body.is_empty() && rows.len() > 1 {
                layers.push(text_layer_val(
                    &format!("{pfx}-body"),
                    "Subhead",
                    body,
                    rows[1],
                    &s.typography.body_family,
                    s.typography.body_weight,
                    s.typography.subhead_size,
                    &s.palette.muted,
                    "center",
                    "subhead",
                    vec![entrance_anim(
                        &format!("{pfx}-body-in"),
                        "Subhead Fade",
                        t0 + s.motion.stagger * 2.0,
                        enter_d,
                        ease,
                        kv_map(&[("opacity", json!(0.0)), ("y", json!(rows[1].y + 22.0))]),
                        kv_map(&[("opacity", json!(1.0)), ("y", json!(rows[1].y))]),
                    )],
                ));
            }
        }

        "device-slide" => {
            let cols = split_columns(box_rect, &[0.45, 0.55], s.spacing.gap * 1.5);
            let text_col = cols[0];
            let dev_col = cols[1];
            let text_rows = split_rows(text_col, &[0.55, 0.45], s.spacing.gap);
            layers.push(text_layer_val(
                &format!("{pfx}-title"),
                "Device Headline",
                title,
                text_rows[0],
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.headline_size,
                &s.palette.text,
                "left",
                "headline",
                vec![entrance_anim(
                    &format!("{pfx}-title-in"),
                    "Title Enter",
                    t0,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0)), ("x", json!(text_rows[0].x - 36.0))]),
                    kv_map(&[("opacity", json!(1.0)), ("x", json!(text_rows[0].x))]),
                )],
            ));
            if !body.is_empty() {
                layers.push(text_layer_val(
                    &format!("{pfx}-body"),
                    "Device Copy",
                    body,
                    text_rows[1],
                    &s.typography.body_family,
                    s.typography.body_weight,
                    s.typography.body_size,
                    &s.palette.muted,
                    "left",
                    "body",
                    vec![entrance_anim(
                        &format!("{pfx}-body-in"),
                        "Body Enter",
                        t0 + s.motion.stagger * 2.0,
                        enter_d,
                        ease,
                        kv_map(&[("opacity", json!(0.0))]),
                        kv_map(&[("opacity", json!(1.0))]),
                    )],
                ));
            }
            layers.push(shape_layer_val(
                &format!("{pfx}-bezel"),
                "rectangle",
                "Device Bezel",
                dev_col,
                &s.palette.surface,
                Some(s.spacing.radius * 1.5),
                "ui",
                vec![entrance_anim(
                    &format!("{pfx}-bezel-in"),
                    "Device Slide",
                    t0 + s.motion.stagger,
                    enter_d * 1.15,
                    ease,
                    kv_map(&[("opacity", json!(0.0)), ("x", json!(dev_col.x + 80.0))]),
                    kv_map(&[("opacity", json!(1.0)), ("x", json!(dev_col.x))]),
                )],
            ));
            let inset = (s.spacing.pad * 0.5).round();
            let screen_box = RectBox::new(
                dev_col.x + inset,
                dev_col.y + inset,
                (dev_col.width - inset * 2.0).max(20.0),
                (dev_col.height - inset * 2.0).max(20.0),
            );
            let src = str_param(params, "src", str_param(params, "media", ""));
            if !src.is_empty() {
                layers.push(image_layer_val(
                    &format!("{pfx}-screen"),
                    "Device Screen",
                    src,
                    screen_box,
                    s.spacing.radius,
                    "hero",
                    vec![entrance_anim(
                        &format!("{pfx}-scr-in"),
                        "Screen Slide",
                        t0 + s.motion.stagger,
                        enter_d * 1.15,
                        ease,
                        kv_map(&[("opacity", json!(0.0)), ("x", json!(screen_box.x + 80.0))]),
                        kv_map(&[("opacity", json!(1.0)), ("x", json!(screen_box.x))]),
                    )],
                ));
            } else {
                layers.push(shape_layer_val(
                    &format!("{pfx}-screen"),
                    "rectangle",
                    "Device Screen",
                    screen_box,
                    &s.palette.border,
                    Some(s.spacing.radius),
                    "hero",
                    vec![entrance_anim(
                        &format!("{pfx}-scr-in"),
                        "Screen Slide",
                        t0 + s.motion.stagger,
                        enter_d * 1.15,
                        ease,
                        kv_map(&[("opacity", json!(0.0)), ("x", json!(screen_box.x + 80.0))]),
                        kv_map(&[("opacity", json!(1.0)), ("x", json!(screen_box.x))]),
                    )],
                ));
            }
        }

        "feature-callout" => {
            let card = align_in(
                box_rect,
                box_rect.width * 0.84,
                box_rect.height * 0.62,
                "center",
                "center",
            );
            layers.push(shape_layer_val(
                &format!("{pfx}-card"),
                "rectangle",
                "Feature Card",
                card,
                &s.palette.surface,
                Some(s.spacing.radius),
                "ui",
                vec![entrance_anim(
                    &format!("{pfx}-card-in"),
                    "Card Rise",
                    t0,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0)), ("y", json!(card.y + 32.0))]),
                    kv_map(&[("opacity", json!(1.0)), ("y", json!(card.y))]),
                )],
            ));
            let badge_w = 10.0 * s.scale;
            let bar = RectBox::new(
                card.x + s.spacing.pad,
                card.y + s.spacing.pad,
                badge_w.max(6.0),
                card.height - s.spacing.pad * 2.0,
            );
            layers.push(shape_layer_val(
                &format!("{pfx}-bar"),
                "rectangle",
                "Accent Bar",
                bar,
                &s.palette.accent,
                Some(4.0),
                "decor",
                vec![entrance_anim(
                    &format!("{pfx}-bar-in"),
                    "Accent Reveal",
                    t0 + s.motion.stagger,
                    enter_d,
                    ease,
                    kv_map(&[("scaleY", json!(0.0))]),
                    kv_map(&[("scaleY", json!(1.0))]),
                )],
            ));
            let inner = RectBox::new(
                bar.right() + s.spacing.gap,
                card.y + s.spacing.pad,
                (card.width - s.spacing.pad * 2.0 - bar.width - s.spacing.gap).max(40.0),
                (card.height - s.spacing.pad * 2.0).max(40.0),
            );
            let rows = split_rows(inner, &[0.55, 0.45], s.spacing.gap * 0.5);
            layers.push(text_layer_val(
                &format!("{pfx}-title"),
                "Feature Title",
                title,
                rows[0],
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.headline_size * 0.85,
                &s.palette.text,
                "left",
                "headline",
                vec![entrance_anim(
                    &format!("{pfx}-title-in"),
                    "Title Enter",
                    t0 + s.motion.stagger,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0)), ("x", json!(rows[0].x + 24.0))]),
                    kv_map(&[("opacity", json!(1.0)), ("x", json!(rows[0].x))]),
                )],
            ));
            let desc = if body.is_empty() {
                "Fast, predictable workflow built for teams"
            } else {
                body
            };
            layers.push(text_layer_val(
                &format!("{pfx}-body"),
                "Feature Body",
                desc,
                rows[1],
                &s.typography.body_family,
                s.typography.body_weight,
                s.typography.body_size,
                &s.palette.muted,
                "left",
                "body",
                vec![entrance_anim(
                    &format!("{pfx}-body-in"),
                    "Body Enter",
                    t0 + s.motion.stagger * 2.0,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
                )],
            ));
        }

        "screen-detail" => {
            let src = str_param(params, "src", str_param(params, "media", ""));
            let busy = [
                f64_param(params, "focusX", 30.0),
                f64_param(params, "focusY", 30.0),
                40.0,
                40.0,
            ];
            let push_anim = screen_push(
                &format!("{pfx}-push"),
                hold_start,
                hold_dur,
                box_rect,
                busy,
                1.18,
            );
            let enter = entrance_anim(
                &format!("{pfx}-in"),
                "Screen Enter",
                t0,
                enter_d,
                ease,
                kv_map(&[
                    ("opacity", json!(0.0)),
                    ("scaleX", json!(0.96)),
                    ("scaleY", json!(0.96)),
                ]),
                kv_map(&[
                    ("opacity", json!(1.0)),
                    ("scaleX", json!(1.0)),
                    ("scaleY", json!(1.0)),
                ]),
            );
            if !src.is_empty() {
                layers.push(image_layer_val(
                    &format!("{pfx}-screen"),
                    "Screen Detail",
                    src,
                    box_rect,
                    s.spacing.radius,
                    "hero",
                    vec![enter, push_anim],
                ));
            } else {
                layers.push(shape_layer_val(
                    &format!("{pfx}-screen"),
                    "rectangle",
                    "Screen Detail",
                    box_rect,
                    &s.palette.surface,
                    Some(s.spacing.radius),
                    "hero",
                    vec![enter, push_anim],
                ));
            }
        }

        "callout" => {
            let pill_w = (box_rect.width * 0.72).clamp(260.0, 720.0);
            let pill_h = (s.typography.subhead_size * 2.6).max(88.0);
            let pill = align_in(box_rect, pill_w, pill_h, "center", "center");
            layers.push(shape_layer_val(
                &format!("{pfx}-box"),
                "rectangle",
                "Callout Box",
                pill,
                &s.palette.surface,
                Some(s.spacing.radius),
                "ui",
                vec![entrance_anim(
                    &format!("{pfx}-box-in"),
                    "Callout Pop",
                    t0,
                    enter_d,
                    pop,
                    kv_map(&[
                        ("opacity", json!(0.0)),
                        ("scaleX", json!(0.85)),
                        ("scaleY", json!(0.85)),
                    ]),
                    kv_map(&[
                        ("opacity", json!(1.0)),
                        ("scaleX", json!(1.0)),
                        ("scaleY", json!(1.0)),
                    ]),
                )],
            ));
            layers.push(text_layer_val(
                &format!("{pfx}-text"),
                "Callout Text",
                title,
                pill,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.subhead_size,
                &s.palette.text,
                "center",
                "subhead",
                vec![entrance_anim(
                    &format!("{pfx}-txt-in"),
                    "Callout Text",
                    t0 + s.motion.stagger,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
                )],
            ));
        }

        "price-pop" => {
            let price = str_param(params, "price", str_param(params, "amount", "$29"));
            let cadence = str_param(
                params,
                "cadence",
                if body.is_empty() { "per month" } else { body },
            );
            let rows = split_rows(box_rect, &[0.24, 0.52, 0.24], s.spacing.gap * 0.5);
            layers.push(text_layer_val(
                &format!("{pfx}-plan"),
                "Plan Title",
                title,
                rows[0],
                &s.typography.body_family,
                s.typography.body_weight,
                s.typography.subhead_size,
                &s.palette.muted,
                "center",
                "subhead",
                vec![entrance_anim(
                    &format!("{pfx}-plan-in"),
                    "Plan Fade",
                    t0,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
                )],
            ));
            layers.push(text_layer_val(
                &format!("{pfx}-price"),
                "Price Figure",
                price,
                rows[1],
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.display_size * 1.25,
                &s.palette.accent,
                "center",
                "headline",
                vec![entrance_anim(
                    &format!("{pfx}-price-in"),
                    "Price Pop",
                    t0 + s.motion.stagger,
                    enter_d,
                    pop,
                    kv_map(&[
                        ("opacity", json!(0.0)),
                        ("scaleX", json!(0.7)),
                        ("scaleY", json!(0.7)),
                    ]),
                    kv_map(&[
                        ("opacity", json!(1.0)),
                        ("scaleX", json!(1.0)),
                        ("scaleY", json!(1.0)),
                    ]),
                )],
            ));
            layers.push(text_layer_val(
                &format!("{pfx}-cadence"),
                "Cadence",
                cadence,
                rows[2],
                &s.typography.body_family,
                s.typography.body_weight,
                s.typography.body_size,
                &s.palette.text,
                "center",
                "body",
                vec![entrance_anim(
                    &format!("{pfx}-cad-in"),
                    "Cadence Fade",
                    t0 + s.motion.stagger * 2.0,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
                )],
            ));
        }

        "cta-end" => {
            let url = str_param(params, "url", body);
            let rows = split_rows(box_rect, &[0.46, 0.3, 0.24], s.spacing.gap);
            layers.push(text_layer_val(
                &format!("{pfx}-headline"),
                "CTA Headline",
                title,
                rows[0],
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.headline_size,
                &s.palette.text,
                "center",
                "headline",
                vec![entrance_anim(
                    &format!("{pfx}-hl-in"),
                    "Headline Enter",
                    t0,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0)), ("y", json!(rows[0].y + 30.0))]),
                    kv_map(&[("opacity", json!(1.0)), ("y", json!(rows[0].y))]),
                )],
            ));
            let btn_w = (rows[1].width * 0.44).clamp(240.0, 480.0);
            let btn_h = (rows[1].height * 0.72).clamp(64.0, 108.0);
            let btn = align_in(rows[1], btn_w, btn_h, "center", "center");
            layers.push(shape_layer_val(
                &format!("{pfx}-btn-bg"),
                "rectangle",
                "CTA Button",
                btn,
                &s.palette.accent,
                Some(btn_h * 0.5),
                "cta",
                vec![entrance_anim(
                    &format!("{pfx}-btn-in"),
                    "Button Pop",
                    t0 + s.motion.stagger * 2.0,
                    enter_d,
                    pop,
                    kv_map(&[
                        ("opacity", json!(0.0)),
                        ("scaleX", json!(0.82)),
                        ("scaleY", json!(0.82)),
                    ]),
                    kv_map(&[
                        ("opacity", json!(1.0)),
                        ("scaleX", json!(1.0)),
                        ("scaleY", json!(1.0)),
                    ]),
                )],
            ));
            layers.push(text_layer_val(
                &format!("{pfx}-btn-label"),
                "CTA Label",
                label,
                btn,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.body_size * 1.1,
                &s.palette.bg,
                "center",
                "cta",
                vec![entrance_anim(
                    &format!("{pfx}-lbl-in"),
                    "Label Fade",
                    t0 + s.motion.stagger * 2.0,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
                )],
            ));
            if !url.is_empty() {
                layers.push(text_layer_val(
                    &format!("{pfx}-url"),
                    "URL",
                    url,
                    rows[2],
                    &s.typography.mono_family,
                    500,
                    s.typography.caption_size,
                    &s.palette.muted,
                    "center",
                    "caption",
                    vec![entrance_anim(
                        &format!("{pfx}-url-in"),
                        "URL Fade",
                        t0 + s.motion.stagger * 3.0,
                        enter_d,
                        ease,
                        kv_map(&[("opacity", json!(0.0))]),
                        kv_map(&[("opacity", json!(1.0))]),
                    )],
                ));
            }
        }

        // ----------------- VERTICAL (5) -----------------
        "hook-slam" => {
            layers.push(text_layer_val(
                &format!("{pfx}-hook"),
                "Hook Headline",
                title,
                box_rect,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.display_size * 1.08,
                &s.palette.text,
                "center",
                "headline",
                vec![
                    entrance_anim(
                        &format!("{pfx}-slam-in"),
                        "Hook Slam",
                        t0,
                        (enter_d * 0.72).max(0.18),
                        "expo-out",
                        kv_map(&[
                            ("opacity", json!(0.0)),
                            ("scaleX", json!(1.32)),
                            ("scaleY", json!(1.32)),
                        ]),
                        kv_map(&[
                            ("opacity", json!(1.0)),
                            ("scaleX", json!(1.0)),
                            ("scaleY", json!(1.0)),
                        ]),
                    ),
                    hold_motion(
                        &format!("{pfx}-hold"),
                        hold_start,
                        hold_dur,
                        1.0,
                        s.motion.hold_drift,
                    ),
                ],
            ));
        }

        "caption-pop" => {
            let pill_h = (s.typography.subhead_size * 2.2).max(74.0);
            let pill = align_in(box_rect, box_rect.width * 0.92, pill_h, "center", "center");
            layers.push(shape_layer_val(
                &format!("{pfx}-pill"),
                "rectangle",
                "Caption Pill",
                pill,
                &s.palette.surface,
                Some(s.spacing.radius),
                "ui",
                vec![entrance_anim(
                    &format!("{pfx}-pill-in"),
                    "Caption Pop",
                    t0,
                    (enter_d * 0.65).max(0.16),
                    pop,
                    kv_map(&[
                        ("opacity", json!(0.0)),
                        ("scaleX", json!(0.86)),
                        ("scaleY", json!(0.86)),
                    ]),
                    kv_map(&[
                        ("opacity", json!(1.0)),
                        ("scaleX", json!(1.0)),
                        ("scaleY", json!(1.0)),
                    ]),
                )],
            ));
            layers.push(text_layer_val(
                &format!("{pfx}-caption"),
                "Caption Text",
                title,
                pill,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.subhead_size,
                &s.palette.text,
                "center",
                "caption",
                vec![entrance_anim(
                    &format!("{pfx}-cap-in"),
                    "Caption Text",
                    t0,
                    (enter_d * 0.65).max(0.16),
                    ease,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
                )],
            ));
        }

        "tip-card" => {
            let number = str_param(params, "number", "01");
            let card = align_in(
                box_rect,
                box_rect.width * 0.9,
                box_rect.height * 0.72,
                "center",
                "center",
            );
            layers.push(shape_layer_val(
                &format!("{pfx}-card"),
                "rectangle",
                "Tip Card",
                card,
                &s.palette.surface,
                Some(s.spacing.radius * 1.25),
                "ui",
                vec![entrance_anim(
                    &format!("{pfx}-card-in"),
                    "Card Rise",
                    t0,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0)), ("y", json!(card.y + 44.0))]),
                    kv_map(&[("opacity", json!(1.0)), ("y", json!(card.y))]),
                )],
            ));
            let inner = RectBox::new(
                card.x + s.spacing.pad,
                card.y + s.spacing.pad,
                (card.width - s.spacing.pad * 2.0).max(40.0),
                (card.height - s.spacing.pad * 2.0).max(40.0),
            );
            let rows = split_rows(inner, &[0.3, 0.4, 0.3], s.spacing.gap * 0.6);
            layers.push(text_layer_val(
                &format!("{pfx}-num"),
                "Tip Number",
                number,
                rows[0],
                &s.typography.mono_family,
                700,
                s.typography.headline_size,
                &s.palette.accent,
                "left",
                "label",
                vec![entrance_anim(
                    &format!("{pfx}-num-in"),
                    "Num Pop",
                    t0 + s.motion.stagger,
                    enter_d,
                    pop,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
                )],
            ));
            layers.push(text_layer_val(
                &format!("{pfx}-title"),
                "Tip Title",
                title,
                rows[1],
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.headline_size * 0.82,
                &s.palette.text,
                "left",
                "headline",
                vec![entrance_anim(
                    &format!("{pfx}-title-in"),
                    "Title Enter",
                    t0 + s.motion.stagger * 2.0,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
                )],
            ));
            if !body.is_empty() {
                layers.push(text_layer_val(
                    &format!("{pfx}-body"),
                    "Tip Body",
                    body,
                    rows[2],
                    &s.typography.body_family,
                    s.typography.body_weight,
                    s.typography.body_size,
                    &s.palette.muted,
                    "left",
                    "body",
                    vec![entrance_anim(
                        &format!("{pfx}-body-in"),
                        "Body Fade",
                        t0 + s.motion.stagger * 3.0,
                        enter_d,
                        ease,
                        kv_map(&[("opacity", json!(0.0))]),
                        kv_map(&[("opacity", json!(1.0))]),
                    )],
                ));
            }
        }

        "progress-bar" => {
            let bar_h = (10.0 * s.scale).round().max(6.0);
            let track = RectBox::new(box_rect.x, box_rect.y + 8.0, box_rect.width, bar_h);
            layers.push(shape_layer_val(
                &format!("{pfx}-track"),
                "rectangle",
                "Progress Track",
                track,
                &s.palette.surface,
                Some(bar_h * 0.5),
                "ui",
                vec![],
            ));
            layers.push(shape_layer_val(
                &format!("{pfx}-fill"),
                "rectangle",
                "Progress Fill",
                track,
                &s.palette.accent,
                Some(bar_h * 0.5),
                "ui",
                vec![custom_anim(
                    &format!("{pfx}-grow"),
                    "Progress Advance",
                    t0,
                    dur,
                    "linear",
                    kv_map(&[("width", json!(bar_h))]),
                    kv_map(&[("width", json!(track.width))]),
                )],
            ));
        }

        "follow-cta" => {
            let handle = str_param(params, "handle", "@kino");
            let rows = split_rows(box_rect, &[0.45, 0.55], s.spacing.gap);
            layers.push(text_layer_val(
                &format!("{pfx}-handle"),
                "Handle",
                handle,
                rows[0],
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.headline_size * 0.9,
                &s.palette.text,
                "center",
                "headline",
                vec![entrance_anim(
                    &format!("{pfx}-h-in"),
                    "Handle Rise",
                    t0,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0)), ("y", json!(rows[0].y + 24.0))]),
                    kv_map(&[("opacity", json!(1.0)), ("y", json!(rows[0].y))]),
                )],
            ));
            let btn = align_in(
                rows[1],
                (rows[1].width * 0.56).clamp(220.0, 420.0),
                76.0 * s.scale,
                "center",
                "center",
            );
            layers.push(shape_layer_val(
                &format!("{pfx}-btn"),
                "rectangle",
                "Follow Button",
                btn,
                &s.palette.accent,
                Some(btn.height * 0.5),
                "cta",
                vec![entrance_anim(
                    &format!("{pfx}-btn-in"),
                    "Follow Pop",
                    t0 + s.motion.stagger,
                    enter_d,
                    pop,
                    kv_map(&[
                        ("opacity", json!(0.0)),
                        ("scaleX", json!(0.8)),
                        ("scaleY", json!(0.8)),
                    ]),
                    kv_map(&[
                        ("opacity", json!(1.0)),
                        ("scaleX", json!(1.0)),
                        ("scaleY", json!(1.0)),
                    ]),
                )],
            ));
            layers.push(text_layer_val(
                &format!("{pfx}-cta"),
                "Follow Label",
                label,
                btn,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.body_size * 1.1,
                &s.palette.bg,
                "center",
                "cta",
                vec![entrance_anim(
                    &format!("{pfx}-cta-in"),
                    "Follow Label",
                    t0 + s.motion.stagger,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
                )],
            ));
        }

        // ----------------- EXPLAINER (6) -----------------
        "step-list" => {
            let mut items = str_list_param(params, "steps");
            if items.is_empty() {
                items = vec![
                    "Capture".to_string(),
                    "Arrange".to_string(),
                    "Ship".to_string(),
                ];
            }
            let weights = vec![1.0; items.len()];
            let rows = split_rows(box_rect, &weights, s.spacing.gap);
            for (i, (item, row)) in items.iter().zip(rows.iter()).enumerate() {
                let st = round_n(t0 + (i as f64) * (s.motion.stagger * 2.5), 3);
                let cols = split_columns(*row, &[0.14, 0.86], s.spacing.gap);
                layers.push(shape_layer_val(
                    &format!("{pfx}-bg-{i}"),
                    "rectangle",
                    &format!("Step {} Card", i + 1),
                    *row,
                    &s.palette.surface,
                    Some(s.spacing.radius),
                    "ui",
                    vec![entrance_anim(
                        &format!("{pfx}-bg-in-{i}"),
                        "Step Enter",
                        st,
                        enter_d,
                        ease,
                        kv_map(&[("opacity", json!(0.0)), ("x", json!(row.x - 32.0))]),
                        kv_map(&[("opacity", json!(1.0)), ("x", json!(row.x))]),
                    )],
                ));
                layers.push(text_layer_val(
                    &format!("{pfx}-num-{i}"),
                    &format!("Step {} Number", i + 1),
                    &format!("{:02}", i + 1),
                    cols[0],
                    &s.typography.mono_family,
                    700,
                    s.typography.subhead_size,
                    &s.palette.accent,
                    "center",
                    "label",
                    vec![entrance_anim(
                        &format!("{pfx}-num-in-{i}"),
                        "Num Enter",
                        st,
                        enter_d,
                        ease,
                        kv_map(&[("opacity", json!(0.0))]),
                        kv_map(&[("opacity", json!(1.0))]),
                    )],
                ));
                layers.push(text_layer_val(
                    &format!("{pfx}-txt-{i}"),
                    &format!("Step {} Label", i + 1),
                    item,
                    cols[1],
                    &s.typography.display_family,
                    s.typography.display_weight,
                    s.typography.subhead_size,
                    &s.palette.text,
                    "left",
                    "body",
                    vec![entrance_anim(
                        &format!("{pfx}-txt-in-{i}"),
                        "Text Enter",
                        st + s.motion.stagger * 0.5,
                        enter_d,
                        ease,
                        kv_map(&[("opacity", json!(0.0))]),
                        kv_map(&[("opacity", json!(1.0))]),
                    )],
                ));
            }
        }

        "diagram-build" => {
            let mut nodes = str_list_param(params, "nodes");
            if nodes.is_empty() {
                nodes = vec![
                    "Input".to_string(),
                    "Engine".to_string(),
                    "Output".to_string(),
                ];
            }
            let weights = vec![1.0; nodes.len()];
            let cols = split_columns(box_rect, &weights, s.spacing.gap * 2.0);
            for (i, (node, col)) in nodes.iter().zip(cols.iter()).enumerate() {
                let st = round_n(t0 + (i as f64) * (s.motion.stagger * 2.5), 3);
                let node_box = align_in(
                    *col,
                    col.width,
                    (col.height * 0.42).clamp(96.0, 220.0),
                    "center",
                    "center",
                );
                layers.push(shape_layer_val(
                    &format!("{pfx}-node-{i}"),
                    "rectangle",
                    &format!("Node {}", i + 1),
                    node_box,
                    &s.palette.surface,
                    Some(s.spacing.radius),
                    "ui",
                    vec![entrance_anim(
                        &format!("{pfx}-node-in-{i}"),
                        "Node Pop",
                        st,
                        enter_d,
                        pop,
                        kv_map(&[
                            ("opacity", json!(0.0)),
                            ("scaleX", json!(0.82)),
                            ("scaleY", json!(0.82)),
                        ]),
                        kv_map(&[
                            ("opacity", json!(1.0)),
                            ("scaleX", json!(1.0)),
                            ("scaleY", json!(1.0)),
                        ]),
                    )],
                ));
                layers.push(text_layer_val(
                    &format!("{pfx}-lbl-{i}"),
                    &format!("Node {} Label", i + 1),
                    node,
                    node_box,
                    &s.typography.display_family,
                    s.typography.display_weight,
                    s.typography.subhead_size,
                    &s.palette.text,
                    "center",
                    "label",
                    vec![entrance_anim(
                        &format!("{pfx}-lbl-in-{i}"),
                        "Label Fade",
                        st + s.motion.stagger * 0.5,
                        enter_d,
                        ease,
                        kv_map(&[("opacity", json!(0.0))]),
                        kv_map(&[("opacity", json!(1.0))]),
                    )],
                ));
            }
        }

        "connector-draw" => {
            let from_label = str_param(params, "from", "Source");
            let to_label = str_param(params, "to", "Target");
            let cols = split_columns(box_rect, &[0.32, 0.36, 0.32], s.spacing.gap);
            let left_box = align_in(cols[0], cols[0].width, 120.0 * s.scale, "center", "center");
            let right_box = align_in(cols[2], cols[2].width, 120.0 * s.scale, "center", "center");
            layers.push(shape_layer_val(
                &format!("{pfx}-from"),
                "rectangle",
                "From Node",
                left_box,
                &s.palette.surface,
                Some(s.spacing.radius),
                "ui",
                vec![entrance_anim(
                    &format!("{pfx}-from-in"),
                    "From Pop",
                    t0,
                    enter_d,
                    pop,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
                )],
            ));
            layers.push(text_layer_val(
                &format!("{pfx}-from-t"),
                "From Label",
                from_label,
                left_box,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.body_size,
                &s.palette.text,
                "center",
                "label",
                vec![],
            ));
            let line_box = RectBox::new(cols[1].x, left_box.cy() - 12.0, cols[1].width, 24.0);
            let d = format!("M0 12 L{:.1} 12", line_box.width);
            layers.push(path_layer_val(
                &format!("{pfx}-arrow"),
                "Connector Line",
                line_box,
                &d,
                "transparent",
                Some(&s.palette.accent),
                4.0 * s.scale,
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-trim"),
                    "Connector Draw",
                    t0 + s.motion.stagger * 2.0,
                    enter_d * 1.2,
                    ease,
                    kv_map(&[("trimEnd", json!(0.0))]),
                    kv_map(&[("trimEnd", json!(1.0))]),
                )],
            ));
            layers.push(shape_layer_val(
                &format!("{pfx}-to"),
                "rectangle",
                "To Node",
                right_box,
                &s.palette.surface,
                Some(s.spacing.radius),
                "ui",
                vec![entrance_anim(
                    &format!("{pfx}-to-in"),
                    "To Pop",
                    t0 + enter_d,
                    enter_d,
                    pop,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
                )],
            ));
            layers.push(text_layer_val(
                &format!("{pfx}-to-t"),
                "To Label",
                to_label,
                right_box,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.body_size,
                &s.palette.text,
                "center",
                "label",
                vec![],
            ));
        }

        "bar-chart-grow" => {
            let values: Vec<f64> = params
                .get("values")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_f64).collect())
                .filter(|v: &Vec<f64>| !v.is_empty())
                .unwrap_or_else(|| vec![42.0, 68.0, 95.0, 81.0]);
            let labels = str_list_param(params, "labels");
            let max_v = values.iter().copied().fold(1.0f64, f64::max);
            let rows = split_rows(box_rect, &[0.8, 0.2], s.spacing.gap * 0.5);
            let cols = split_columns(rows[0], &vec![1.0; values.len()], s.spacing.gap);
            let lbl_cols = split_columns(rows[1], &vec![1.0; values.len()], s.spacing.gap);
            for (i, (&val, col)) in values.iter().zip(cols.iter()).enumerate() {
                let frac = (val / max_v).clamp(0.08, 1.0);
                let bar_h = (col.height * frac).round().max(16.0);
                let bar = RectBox::new(col.x, col.bottom() - bar_h, col.width, bar_h);
                let st = round_n(t0 + (i as f64) * s.motion.stagger * 1.8, 3);
                let color = if i == values.len() - 1 {
                    &s.palette.accent
                } else {
                    &s.palette.accent2
                };
                layers.push(shape_layer_val(
                    &format!("{pfx}-bar-{i}"),
                    "rectangle",
                    &format!("Bar {}", i + 1),
                    bar,
                    color,
                    Some(s.spacing.radius * 0.5),
                    "hero",
                    vec![entrance_anim(
                        &format!("{pfx}-bar-in-{i}"),
                        "Bar Grow",
                        st,
                        enter_d * 1.1,
                        ease,
                        kv_map(&[("height", json!(8.0)), ("y", json!(col.bottom() - 8.0))]),
                        kv_map(&[("height", json!(bar.height)), ("y", json!(bar.y))]),
                    )],
                ));
                let ltxt = labels.get(i).map(String::as_str).unwrap_or("Q");
                layers.push(text_layer_val(
                    &format!("{pfx}-lbl-{i}"),
                    &format!("Bar {} Label", i + 1),
                    ltxt,
                    lbl_cols[i],
                    &s.typography.mono_family,
                    600,
                    s.typography.caption_size,
                    &s.palette.muted,
                    "center",
                    "caption",
                    vec![],
                ));
            }
        }

        "line-chart-draw" => {
            let values: Vec<f64> = params
                .get("values")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_f64).collect())
                .filter(|v: &Vec<f64>| v.len() >= 2)
                .unwrap_or_else(|| vec![18.0, 34.0, 29.0, 58.0, 74.0, 92.0]);
            let min_v = values.iter().copied().fold(f64::INFINITY, f64::min);
            let max_v = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let span = (max_v - min_v).max(1.0);
            let mut d = String::new();
            for (i, &v) in values.iter().enumerate() {
                let x = (i as f64) / ((values.len() - 1) as f64) * box_rect.width;
                let y = box_rect.height
                    - ((v - min_v) / span) * (box_rect.height * 0.85)
                    - box_rect.height * 0.08;
                if i == 0 {
                    d.push_str(&format!("M{x:.1} {y:.1}"));
                } else {
                    d.push_str(&format!(" L{x:.1} {y:.1}"));
                }
            }
            layers.push(path_layer_val(
                &format!("{pfx}-line"),
                "Trend Line",
                box_rect,
                &d,
                "transparent",
                Some(&s.palette.accent),
                5.0 * s.scale,
                "hero",
                vec![custom_anim(
                    &format!("{pfx}-draw"),
                    "Line Draw",
                    t0,
                    (dur * 0.62).clamp(0.45, 1.8),
                    ease,
                    kv_map(&[("trimEnd", json!(0.0))]),
                    kv_map(&[("trimEnd", json!(1.0))]),
                )],
            ));
        }

        "number-counter" => {
            let from_v = f64_param(params, "from", 0.0);
            let to_v = f64_param(params, "to", 100.0);
            let rows = split_rows(box_rect, &[0.65, 0.35], s.spacing.gap * 0.5);
            let counter_anim = json!({
                "id": format!("{pfx}-count"),
                "name": "Counter",
                "kind": "counter",
                "start": t0,
                "duration": round_n((dur * 0.58).clamp(0.5, 2.0), 3),
                "easing": ease,
                "from": from_v,
                "to": to_v,
                "step": 1.0
            });
            layers.push(text_layer_val(
                &format!("{pfx}-num"),
                "Counter Number",
                &format!("{to_v:.0}"),
                rows[0],
                &s.typography.mono_family,
                700,
                s.typography.display_size * 1.2,
                &s.palette.accent,
                "center",
                "headline",
                vec![counter_anim],
            ));
            layers.push(text_layer_val(
                &format!("{pfx}-label"),
                "Counter Label",
                title,
                rows[1],
                &s.typography.body_family,
                s.typography.body_weight,
                s.typography.subhead_size,
                &s.palette.text,
                "center",
                "subhead",
                vec![entrance_anim(
                    &format!("{pfx}-lbl-in"),
                    "Label Fade",
                    t0 + s.motion.stagger,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
                )],
            ));
        }

        // ----------------- KINETIC (5) -----------------
        "logo-build" => {
            let sz = (box_rect.width.min(box_rect.height) * 0.24)
                .round()
                .max(64.0);
            let gap = (sz * 0.16).round();
            let total = sz * 2.0 + gap;
            let ox = box_rect.cx() - total * 0.5;
            let oy = box_rect.cy() - total * 0.5;
            let tiles = [
                (ox, oy, -40.0, -40.0, &s.palette.accent),
                (ox + sz + gap, oy, 40.0, -40.0, &s.palette.accent2),
                (ox, oy + sz + gap, -40.0, 40.0, &s.palette.text),
                (ox + sz + gap, oy + sz + gap, 40.0, 40.0, &s.palette.accent),
            ];
            for (i, (x, y, dx, dy, col)) in tiles.iter().enumerate() {
                let st = round_n(t0 + (i as f64) * s.motion.stagger, 3);
                layers.push(shape_layer_val(
                    &format!("{pfx}-tile-{i}"),
                    "rectangle",
                    &format!("Emblem Piece {}", i + 1),
                    RectBox::new(*x, *y, sz, sz),
                    col,
                    Some(s.spacing.radius * 0.7),
                    "logo",
                    vec![entrance_anim(
                        &format!("{pfx}-tile-in-{i}"),
                        "Piece Assemble",
                        st,
                        enter_d,
                        pop,
                        kv_map(&[
                            ("opacity", json!(0.0)),
                            ("x", json!(x + dx)),
                            ("y", json!(y + dy)),
                        ]),
                        kv_map(&[("opacity", json!(1.0)), ("x", json!(*x)), ("y", json!(*y))]),
                    )],
                ));
            }
        }

        "wordmark-type" => {
            layers.push(text_layer_val(
                &format!("{pfx}-wordmark"),
                "Wordmark",
                title,
                box_rect,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.display_size,
                &s.palette.text,
                "center",
                "logo",
                vec![entrance_anim(
                    &format!("{pfx}-wm-in"),
                    "Wordmark Settle",
                    t0,
                    enter_d * 1.2,
                    ease,
                    kv_map(&[("opacity", json!(0.0)), ("letterSpacing", json!(18.0))]),
                    kv_map(&[("opacity", json!(1.0)), ("letterSpacing", json!(0.0))]),
                )],
            ));
        }

        "word-stack" => {
            let mut words = str_list_param(params, "words");
            if words.is_empty() {
                words = title.split_whitespace().map(String::from).collect();
            }
            if words.is_empty() {
                words.push("MOTION".to_string());
            }
            let rows = split_rows(box_rect, &vec![1.0; words.len()], s.spacing.gap * 0.4);
            for (i, (word, row)) in words.iter().zip(rows.iter()).enumerate() {
                let st = round_n(t0 + (i as f64) * s.motion.stagger * 1.5, 3);
                let col = if i == words.len() - 1 {
                    &s.palette.accent
                } else {
                    &s.palette.text
                };
                layers.push(text_layer_val(
                    &format!("{pfx}-word-{i}"),
                    &format!("Word {}", i + 1),
                    word,
                    *row,
                    &s.typography.display_family,
                    s.typography.display_weight,
                    s.typography.display_size * 0.9,
                    col,
                    "center",
                    "headline",
                    vec![entrance_anim(
                        &format!("{pfx}-w-in-{i}"),
                        "Word Rise",
                        st,
                        enter_d,
                        ease,
                        kv_map(&[("opacity", json!(0.0)), ("y", json!(row.y + 36.0))]),
                        kv_map(&[("opacity", json!(1.0)), ("y", json!(row.y))]),
                    )],
                ));
            }
        }

        "split-reveal" => {
            let rule_h = (6.0 * s.scale).round().max(4.0);
            let rule = RectBox::new(
                box_rect.x,
                box_rect.cy() - rule_h * 0.5,
                box_rect.width,
                rule_h,
            );
            layers.push(shape_layer_val(
                &format!("{pfx}-rule"),
                "rectangle",
                "Split Rule",
                rule,
                &s.palette.accent,
                Some(rule_h * 0.5),
                "decor",
                vec![entrance_anim(
                    &format!("{pfx}-rule-in"),
                    "Rule Wipe",
                    t0,
                    enter_d * 0.9,
                    ease,
                    kv_map(&[("scaleX", json!(0.0))]),
                    kv_map(&[("scaleX", json!(1.0))]),
                )],
            ));
            let top_box = RectBox::new(
                box_rect.x,
                box_rect.y,
                box_rect.width,
                (box_rect.height * 0.46).max(40.0),
            );
            layers.push(text_layer_val(
                &format!("{pfx}-top"),
                "Split Headline",
                title,
                top_box,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.headline_size,
                &s.palette.text,
                "center",
                "headline",
                vec![entrance_anim(
                    &format!("{pfx}-top-in"),
                    "Split Upper",
                    t0 + s.motion.stagger,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0)), ("y", json!(top_box.y + 32.0))]),
                    kv_map(&[("opacity", json!(1.0)), ("y", json!(top_box.y))]),
                )],
            ));
            if !body.is_empty() {
                let bot_box = RectBox::new(
                    box_rect.x,
                    rule.bottom() + s.spacing.gap,
                    box_rect.width,
                    (box_rect.height * 0.42).max(40.0),
                );
                layers.push(text_layer_val(
                    &format!("{pfx}-bot"),
                    "Split Subhead",
                    body,
                    bot_box,
                    &s.typography.body_family,
                    s.typography.body_weight,
                    s.typography.subhead_size,
                    &s.palette.muted,
                    "center",
                    "subhead",
                    vec![entrance_anim(
                        &format!("{pfx}-bot-in"),
                        "Split Lower",
                        t0 + s.motion.stagger * 2.0,
                        enter_d,
                        ease,
                        kv_map(&[("opacity", json!(0.0)), ("y", json!(bot_box.y - 24.0))]),
                        kv_map(&[("opacity", json!(1.0)), ("y", json!(bot_box.y))]),
                    )],
                ));
            }
        }

        // "title-type" (and exhaustive match)
        _ => {
            let rows = if body.is_empty() {
                vec![box_rect]
            } else {
                split_rows(box_rect, &[0.64, 0.36], s.spacing.gap)
            };
            layers.push(text_layer_val(
                &format!("{pfx}-title"),
                "Title",
                title,
                rows[0],
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.display_size,
                &s.palette.text,
                "center",
                "headline",
                vec![entrance_anim(
                    &format!("{pfx}-title-in"),
                    "Title Enter",
                    t0,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0)), ("y", json!(rows[0].y + 28.0))]),
                    kv_map(&[("opacity", json!(1.0)), ("y", json!(rows[0].y))]),
                )],
            ));
            if !body.is_empty() && rows.len() > 1 {
                layers.push(text_layer_val(
                    &format!("{pfx}-sub"),
                    "Subtitle",
                    body,
                    rows[1],
                    &s.typography.body_family,
                    s.typography.body_weight,
                    s.typography.subhead_size,
                    &s.palette.muted,
                    "center",
                    "subhead",
                    vec![entrance_anim(
                        &format!("{pfx}-sub-in"),
                        "Subtitle Enter",
                        t0 + s.motion.stagger * 2.0,
                        enter_d,
                        ease,
                        kv_map(&[("opacity", json!(0.0))]),
                        kv_map(&[("opacity", json!(1.0))]),
                    )],
                ));
            }
        }
    }

    for (i, layer) in layers.iter_mut().enumerate() {
        attach_recipe_tag(layer, info.name, &pfx, &format!("part-{i}"));
    }

    let operations = layers_to_add_ops(&ctx.scene_id, &layers);
    Ok(RecipeResult {
        name: info.name.to_string(),
        kind: "beat".to_string(),
        start: t0,
        end: t_end,
        duration: dur,
        layers,
        operations,
    })
}

/// Apply one of the 3 transition recipes (`cut-on-motion`, `push`, `mask-wipe`) at `ctx.start`.
pub fn apply_transition(
    name: &str,
    params: &BTreeMap<String, Value>,
    ctx: &RecipeContext,
) -> Result<RecipeResult, BlocksError> {
    let key = name.trim().to_ascii_lowercase();
    if !TRANSITION_NAMES.contains(&key.as_str()) {
        return Err(BlocksError::UnknownRecipe(format!(
            "unknown transition \"{name}\": expected one of {}",
            TRANSITION_NAMES.join(", ")
        )));
    }
    let s = &ctx.style;
    let pfx = format!("{}-{}", ctx.prefix, key);
    let t0 = round_n(ctx.start.max(0.0), 3);
    let dur = round_n(
        ctx.duration
            .unwrap_or_else(|| f64_param(params, "duration", 0.42))
            .clamp(0.15, 1.5),
        3,
    );
    let direction = str_param(params, "direction", "left");
    let target_ids = str_list_param(params, "targetLayerIds");
    let mut layers = Vec::new();
    let mut operations = Vec::new();

    match key.as_str() {
        "cut-on-motion" => {
            let half = round_n(dur * 0.5, 3);
            for (i, lid) in target_ids.iter().enumerate() {
                operations.push(json!({
                    "type": "add_animation",
                    "sceneId": ctx.scene_id,
                    "layerId": lid,
                    "animation": exit_anim(
                        &format!("{pfx}-out-{i}"),
                        "Cut On Motion Exit",
                        t0,
                        half,
                        "ease-in",
                        kv_map(&[("opacity", json!(1.0)), ("scaleX", json!(1.0)), ("scaleY", json!(1.0))]),
                        kv_map(&[("opacity", json!(0.0)), ("scaleX", json!(1.08)), ("scaleY", json!(1.08))]),
                    )
                }));
            }
            if target_ids.is_empty() {
                let flash = shape_layer_val(
                    &format!("{pfx}-seam"),
                    "rectangle",
                    "Motion Cut Pulse",
                    RectBox::new(0.0, 0.0, ctx.width, ctx.height),
                    &s.palette.bg,
                    None,
                    "decor",
                    vec![
                        entrance_anim(
                            &format!("{pfx}-in"),
                            "Cut Flash In",
                            t0,
                            half,
                            "ease-in",
                            kv_map(&[("opacity", json!(0.0))]),
                            kv_map(&[("opacity", json!(0.85))]),
                        ),
                        exit_anim(
                            &format!("{pfx}-out"),
                            "Cut Flash Out",
                            round_n(t0 + half, 3),
                            half,
                            "expo-out",
                            kv_map(&[("opacity", json!(0.85))]),
                            kv_map(&[("opacity", json!(0.0))]),
                        ),
                    ],
                );
                layers.push(flash);
                operations.extend(layers_to_add_ops(&ctx.scene_id, &layers));
            }
        }
        "push" => {
            let (dx, dy) = match direction {
                "right" => (ctx.width, 0.0),
                "up" => (0.0, -ctx.height),
                "down" => (0.0, ctx.height),
                _ => (-ctx.width, 0.0),
            };
            for (i, lid) in target_ids.iter().enumerate() {
                operations.push(json!({
                    "type": "add_animation",
                    "sceneId": ctx.scene_id,
                    "layerId": lid,
                    "animation": exit_anim(
                        &format!("{pfx}-push-{i}"),
                        "Push Exit",
                        t0,
                        dur,
                        "in-out",
                        kv_map(&[("opacity", json!(1.0))]),
                        kv_map(&[("opacity", json!(0.0)), ("x", json!(dx)), ("y", json!(dy))]),
                    )
                }));
            }
            if target_ids.is_empty() {
                let bar = shape_layer_val(
                    &format!("{pfx}-push-bar"),
                    "rectangle",
                    "Push Transition Panel",
                    RectBox::new(0.0, 0.0, ctx.width, ctx.height),
                    &s.palette.surface,
                    None,
                    "decor",
                    vec![custom_anim(
                        &format!("{pfx}-sweep"),
                        "Push Sweep",
                        t0,
                        dur,
                        "in-out",
                        kv_map(&[
                            ("x", json!(-dx)),
                            ("y", json!(-dy)),
                            ("opacity", json!(0.95)),
                        ]),
                        kv_map(&[("x", json!(dx)), ("y", json!(dy)), ("opacity", json!(0.0))]),
                    )],
                );
                layers.push(bar);
                operations.extend(layers_to_add_ops(&ctx.scene_id, &layers));
            }
        }
        _ => {
            // "mask-wipe"
            let start_x = if direction == "right" {
                -ctx.width
            } else {
                ctx.width
            };
            let end_x = -start_x;
            let wipe = shape_layer_val(
                &format!("{pfx}-wipe"),
                "rectangle",
                "Mask Wipe Band",
                RectBox::new(start_x, 0.0, ctx.width, ctx.height),
                &s.palette.accent,
                None,
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-sweep"),
                    "Mask Wipe Sweep",
                    t0,
                    dur,
                    "in-out",
                    kv_map(&[("x", json!(start_x)), ("opacity", json!(1.0))]),
                    kv_map(&[("x", json!(end_x)), ("opacity", json!(0.0))]),
                )],
            );
            layers.push(wipe);
            operations.extend(layers_to_add_ops(&ctx.scene_id, &layers));
        }
    }

    Ok(RecipeResult {
        name: key,
        kind: "transition".to_string(),
        start: t0,
        end: round_n(t0 + dur, 3),
        duration: dur,
        layers,
        operations,
    })
}

/// Convenience helper returning just the `kino_ops` operations for a recipe run.
pub fn recipe_to_ops(
    name: &str,
    params: &BTreeMap<String, Value>,
    ctx: &RecipeContext,
) -> Result<Vec<Value>, BlocksError> {
    Ok(run_recipe(name, params, ctx)?.operations)
}
