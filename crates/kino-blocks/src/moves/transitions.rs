//! Transition, camera, accent, impact, breakup, energy, lighting, split, and music-time moves (34 moves).
//! Ported from `engine/blocks/moves/{transitions,cuts,camera,accent,impact,musicTime,overexpose,
//! hueCycle,backdrop,split,breakup,energy,lightShape,mosaic,silhouette,freeze}.js`.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::draw::{SplatterOptions, splatter_path};
use crate::formats::{RectBox, split_columns, split_rows};
use crate::looks::{
    custom_anim, entrance_anim, exit_anim, f64_param, kv_map, path_layer_val, round_n, seeded_rng,
    shape_layer_val, str_param, text_layer_val, video_layer_val,
};
use crate::moves::kit::{MoveContext, MoveInfo, MoveResult, finalize_move};

/// Dispatch any of the 34 transition/camera/accent/impact/playback/effect moves.
pub fn run_transition_or_effect_move(
    info: &MoveInfo,
    resolved_from: &str,
    params: &BTreeMap<String, Value>,
    ctx: &MoveContext,
    seed: u32,
) -> Option<MoveResult> {
    let s = &ctx.style;
    let t0 = round_n(ctx.start.max(0.0), 3);
    let default_dur = info.default_length.parse::<f64>().unwrap_or(0.6);
    let dur = round_n(
        ctx.duration
            .unwrap_or_else(|| f64_param(params, "duration", default_dur))
            .max(0.15),
        3,
    );
    let half = round_n((dur * 0.5).max(0.08), 3);
    let pfx = format!("mv-{}-{seed:06x}", info.name);
    let full = RectBox::new(0.0, 0.0, ctx.width, ctx.height);
    let box_rect = ctx.target_box("full");
    let mut rng = seeded_rng(seed);
    let direction = str_param(params, "direction", "left");
    let color = str_param(params, "color", &s.palette.accent);
    let mut layers = Vec::new();
    let extra_ops = Vec::new();

    match info.name {
        "zoom-through" => {
            layers.push(shape_layer_val(
                &format!("{pfx}-ring"),
                "ellipse",
                "Zoom Portal",
                RectBox::new(
                    ctx.width * 0.35,
                    ctx.height * 0.35,
                    ctx.width * 0.3,
                    ctx.height * 0.3,
                ),
                color,
                None,
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-zt"),
                    "Zoom Through",
                    t0,
                    dur,
                    "expo-out",
                    kv_map(&[
                        ("scaleX", json!(0.2)),
                        ("scaleY", json!(0.2)),
                        ("opacity", json!(0.9)),
                    ]),
                    kv_map(&[
                        ("scaleX", json!(4.8)),
                        ("scaleY", json!(4.8)),
                        ("opacity", json!(0.0)),
                    ]),
                )],
            ));
        }
        "whip-pan" => {
            let (sx, sy, ex, ey) = match direction {
                "right" => (-ctx.width, 0.0, ctx.width, 0.0),
                "up" => (0.0, ctx.height, 0.0, -ctx.height),
                "down" => (0.0, -ctx.height, 0.0, ctx.height),
                _ => (ctx.width, 0.0, -ctx.width, 0.0),
            };
            layers.push(shape_layer_val(
                &format!("{pfx}-streak"),
                "rectangle",
                "Whip Pan Streak",
                full,
                &s.palette.surface,
                None,
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-wp"),
                    "Whip Pan",
                    t0,
                    dur,
                    "in-out",
                    kv_map(&[("x", json!(sx)), ("y", json!(sy)), ("opacity", json!(0.85))]),
                    kv_map(&[("x", json!(ex)), ("y", json!(ey)), ("opacity", json!(0.0))]),
                )],
            ));
        }
        "push-through-type" => {
            let word = str_param(params, "text", str_param(params, "word", "NOW"));
            layers.push(text_layer_val(
                &format!("{pfx}-type"),
                "Push Through Word",
                word,
                box_rect,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.display_size * 1.4,
                &s.palette.text,
                "center",
                "headline",
                vec![custom_anim(
                    &format!("{pfx}-pt"),
                    "Push Through",
                    t0,
                    dur,
                    "expo-out",
                    kv_map(&[
                        ("scaleX", json!(0.6)),
                        ("scaleY", json!(0.6)),
                        ("opacity", json!(0.0)),
                    ]),
                    kv_map(&[
                        ("scaleX", json!(3.6)),
                        ("scaleY", json!(3.6)),
                        ("opacity", json!(0.0)),
                    ]),
                )],
            ));
        }
        "mask-through-shape" => {
            let shape_type = if str_param(params, "shape", "circle") == "rect" {
                "rectangle"
            } else {
                "ellipse"
            };
            layers.push(shape_layer_val(
                &format!("{pfx}-mask"),
                shape_type,
                "Shape Portal",
                RectBox::new(
                    ctx.width * 0.25,
                    ctx.height * 0.25,
                    ctx.width * 0.5,
                    ctx.height * 0.5,
                ),
                color,
                Some(s.spacing.radius),
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-ms"),
                    "Mask Expand",
                    t0,
                    dur,
                    "in-out",
                    kv_map(&[
                        ("scaleX", json!(0.15)),
                        ("scaleY", json!(0.15)),
                        ("opacity", json!(0.95)),
                    ]),
                    kv_map(&[
                        ("scaleX", json!(3.4)),
                        ("scaleY", json!(3.4)),
                        ("opacity", json!(0.0)),
                    ]),
                )],
            ));
        }
        "zoom-blur" => {
            layers.push(shape_layer_val(
                &format!("{pfx}-zb"),
                "rectangle",
                "Zoom Blur Pulse",
                full,
                &s.palette.surface,
                None,
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-zba"),
                    "Zoom Blur",
                    t0,
                    dur,
                    "expo-out",
                    kv_map(&[
                        ("scaleX", json!(1.0)),
                        ("scaleY", json!(1.0)),
                        ("opacity", json!(0.55)),
                        ("blur", json!(24.0)),
                    ]),
                    kv_map(&[
                        ("scaleX", json!(1.32)),
                        ("scaleY", json!(1.32)),
                        ("opacity", json!(0.0)),
                        ("blur", json!(0.0)),
                    ]),
                )],
            ));
        }
        "flash" => {
            let flash_col = str_param(params, "color", "#FFFFFF");
            layers.push(shape_layer_val(
                &format!("{pfx}-flash"),
                "rectangle",
                "Flash Cut",
                full,
                flash_col,
                None,
                "decor",
                vec![
                    entrance_anim(
                        &format!("{pfx}-fi"),
                        "Flash Up",
                        t0,
                        (dur * 0.28).max(0.06),
                        "expo-out",
                        kv_map(&[("opacity", json!(0.0))]),
                        kv_map(&[("opacity", json!(0.95))]),
                    ),
                    exit_anim(
                        &format!("{pfx}-fo"),
                        "Flash Fade",
                        round_n(t0 + (dur * 0.28).max(0.06), 3),
                        (dur * 0.72).max(0.08),
                        "ease-out",
                        kv_map(&[("opacity", json!(0.95))]),
                        kv_map(&[("opacity", json!(0.0))]),
                    ),
                ],
            ));
        }
        "light-leak" => {
            let leak_col = str_param(params, "color", "#FF8A3D");
            layers.push(shape_layer_val(
                &format!("{pfx}-leak"),
                "ellipse",
                "Light Leak Wash",
                RectBox::new(
                    -ctx.width * 0.3,
                    -ctx.height * 0.2,
                    ctx.width * 1.1,
                    ctx.height * 1.4,
                ),
                leak_col,
                None,
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-ll"),
                    "Light Leak Sweep",
                    t0,
                    dur,
                    "smooth",
                    kv_map(&[
                        ("x", json!(-ctx.width * 0.5)),
                        ("opacity", json!(0.0)),
                        ("blur", json!(48.0)),
                    ]),
                    kv_map(&[
                        ("x", json!(ctx.width * 0.65)),
                        ("opacity", json!(0.55)),
                        ("blur", json!(48.0)),
                    ]),
                )],
            ));
        }
        "slice" => {
            let bands = 4usize;
            let rows = split_rows(full, &vec![1.0; bands], 0.0);
            for (i, r) in rows.iter().enumerate() {
                let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
                layers.push(shape_layer_val(
                    &format!("{pfx}-band-{i}"),
                    "rectangle",
                    &format!("Slice Band {}", i + 1),
                    *r,
                    if i % 2 == 0 {
                        &s.palette.accent
                    } else {
                        &s.palette.surface
                    },
                    None,
                    "decor",
                    vec![custom_anim(
                        &format!("{pfx}-sl-{i}"),
                        "Slice Shift",
                        round_n(t0 + (i as f64) * 0.03, 3),
                        (dur - (i as f64) * 0.03).max(0.12),
                        "expo-out",
                        kv_map(&[("x", json!(sign * ctx.width)), ("opacity", json!(0.92))]),
                        kv_map(&[("x", json!(-sign * ctx.width)), ("opacity", json!(0.0))]),
                    )],
                ));
            }
        }
        "glitch" => {
            for i in 0..3 {
                let y = round_n(rng.next_f64() * ctx.height * 0.78, 1);
                let h = round_n((24.0 + rng.next_f64() * 90.0) * s.scale, 1);
                let shift = if i % 2 == 0 { 48.0 } else { -48.0 };
                let c = match i {
                    0 => "#22D3EE",
                    1 => "#F43F5E",
                    _ => &s.palette.accent,
                };
                layers.push(shape_layer_val(
                    &format!("{pfx}-gl-{i}"),
                    "rectangle",
                    &format!("Glitch Slice {}", i + 1),
                    RectBox::new(0.0, y, ctx.width, h),
                    c,
                    None,
                    "decor",
                    vec![custom_anim(
                        &format!("{pfx}-gla-{i}"),
                        "Glitch Jitter",
                        round_n(t0 + (i as f64) * 0.04, 3),
                        (dur * 0.65).max(0.12),
                        "steps",
                        kv_map(&[("x", json!(shift)), ("opacity", json!(0.65))]),
                        kv_map(&[("x", json!(0.0)), ("opacity", json!(0.0))]),
                    )],
                ));
            }
        }
        "blur-dissolve" => {
            layers.push(shape_layer_val(
                &format!("{pfx}-bd"),
                "rectangle",
                "Blur Dissolve Veil",
                full,
                &s.palette.bg,
                None,
                "decor",
                vec![
                    entrance_anim(
                        &format!("{pfx}-bdi"),
                        "Dissolve In",
                        t0,
                        half,
                        "smooth",
                        kv_map(&[("opacity", json!(0.0)), ("blur", json!(0.0))]),
                        kv_map(&[("opacity", json!(0.78)), ("blur", json!(26.0))]),
                    ),
                    exit_anim(
                        &format!("{pfx}-bdo"),
                        "Dissolve Out",
                        round_n(t0 + half, 3),
                        half,
                        "smooth",
                        kv_map(&[("opacity", json!(0.78)), ("blur", json!(26.0))]),
                        kv_map(&[("opacity", json!(0.0)), ("blur", json!(0.0))]),
                    ),
                ],
            ));
        }
        "card-tilt" => {
            layers.push(shape_layer_val(
                &format!("{pfx}-card"),
                "rectangle",
                "Tilted Card",
                box_rect,
                &s.palette.surface,
                Some(s.spacing.radius * 1.4),
                "ui",
                vec![custom_anim(
                    &format!("{pfx}-tilt"),
                    "Card Tilt",
                    t0,
                    dur,
                    "in-out",
                    kv_map(&[
                        ("rotation", json!(-12.0)),
                        ("scaleX", json!(0.92)),
                        ("opacity", json!(0.9)),
                    ]),
                    kv_map(&[
                        ("rotation", json!(0.0)),
                        ("scaleX", json!(1.0)),
                        ("opacity", json!(1.0)),
                    ]),
                )],
            ));
        }
        "shape-wipe" => {
            let sx = if direction == "right" {
                -ctx.width
            } else {
                ctx.width
            };
            layers.push(shape_layer_val(
                &format!("{pfx}-wipe"),
                "rectangle",
                "Shape Wipe",
                RectBox::new(sx, 0.0, ctx.width * 1.2, ctx.height),
                color,
                None,
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-sw"),
                    "Shape Wipe",
                    t0,
                    dur,
                    "in-out",
                    kv_map(&[("x", json!(sx)), ("opacity", json!(1.0))]),
                    kv_map(&[("x", json!(-sx)), ("opacity", json!(0.0))]),
                )],
            ));
        }
        "rgb-split-hit" => {
            for (i, (c, dx)) in [("#EF4444", -18.0), ("#22D3EE", 18.0)].iter().enumerate() {
                layers.push(shape_layer_val(
                    &format!("{pfx}-rgb-{i}"),
                    "rectangle",
                    &format!("RGB Channel {}", i + 1),
                    box_rect,
                    c,
                    Some(s.spacing.radius),
                    "decor",
                    vec![custom_anim(
                        &format!("{pfx}-rgba-{i}"),
                        "RGB Split Hit",
                        t0,
                        dur,
                        "expo-out",
                        kv_map(&[("x", json!(box_rect.x + dx)), ("opacity", json!(0.48))]),
                        kv_map(&[("x", json!(box_rect.x)), ("opacity", json!(0.0))]),
                    )],
                ));
            }
        }
        "accent-hit" | "impact-accent" => {
            let d = format!(
                "M0 {:.1} L{:.1} {:.1} M{:.1} 0 L{:.1} {:.1}",
                box_rect.height * 0.5,
                box_rect.width,
                box_rect.height * 0.5,
                box_rect.width * 0.5,
                box_rect.width * 0.5,
                box_rect.height
            );
            layers.push(path_layer_val(
                &format!("{pfx}-burst"),
                "Impact Burst",
                box_rect,
                &d,
                "transparent",
                Some(color),
                6.0 * s.scale,
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-ah"),
                    "Accent Hit",
                    t0,
                    dur,
                    "expo-out",
                    kv_map(&[
                        ("scaleX", json!(0.4)),
                        ("scaleY", json!(0.4)),
                        ("opacity", json!(1.0)),
                    ]),
                    kv_map(&[
                        ("scaleX", json!(1.35)),
                        ("scaleY", json!(1.35)),
                        ("opacity", json!(0.0)),
                    ]),
                )],
            ));
        }
        "light-sweep" => {
            let beam_w = (ctx.width * 0.22).round();
            layers.push(shape_layer_val(
                &format!("{pfx}-beam"),
                "rectangle",
                "Light Sweep Beam",
                RectBox::new(-beam_w, -ctx.height * 0.15, beam_w, ctx.height * 1.3),
                "#FFFFFF",
                None,
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-ls"),
                    "Light Sweep",
                    t0,
                    dur,
                    "smooth",
                    kv_map(&[
                        ("x", json!(-beam_w)),
                        ("rotation", json!(14.0)),
                        ("opacity", json!(0.28)),
                    ]),
                    kv_map(&[
                        ("x", json!(ctx.width + beam_w)),
                        ("rotation", json!(14.0)),
                        ("opacity", json!(0.0)),
                    ]),
                )],
            ));
        }
        "punch-in" => {
            let zoom = f64_param(params, "zoom", 1.18).clamp(1.04, 1.8);
            layers.push(shape_layer_val(
                &format!("{pfx}-frame"),
                "rectangle",
                "Punch In Frame",
                box_rect,
                &s.palette.surface,
                Some(s.spacing.radius),
                "ui",
                vec![custom_anim(
                    &format!("{pfx}-pi"),
                    "Punch In",
                    t0,
                    dur,
                    "expo-out",
                    kv_map(&[("scaleX", json!(1.0)), ("scaleY", json!(1.0))]),
                    kv_map(&[("scaleX", json!(zoom)), ("scaleY", json!(zoom))]),
                )],
            ));
        }
        "shake" => {
            let amp = f64_param(params, "amount", 14.0).clamp(2.0, 48.0);
            layers.push(shape_layer_val(
                &format!("{pfx}-shake"),
                "rectangle",
                "Shake Impulse",
                box_rect,
                "transparent",
                None,
                "decor",
                vec![json!({
                    "id": format!("{pfx}-shk"),
                    "name": "Camera Shake",
                    "kind": "custom",
                    "start": t0,
                    "duration": dur,
                    "easing": "linear",
                    "from": { "x": box_rect.x, "y": box_rect.y },
                    "to": { "x": box_rect.x, "y": box_rect.y },
                    "behavior": {
                        "wiggle": {
                            "amount": amp,
                            "rate": 16.0,
                            "seed": seed,
                            "decay": 0.65
                        }
                    }
                })],
            ));
        }
        "overexpose" => {
            layers.push(shape_layer_val(
                &format!("{pfx}-over"),
                "rectangle",
                "Overexposure Bloom",
                full,
                "#FFFFFF",
                None,
                "decor",
                vec![
                    entrance_anim(
                        &format!("{pfx}-ovi"),
                        "Overexpose Rise",
                        t0,
                        half,
                        "ease-in",
                        kv_map(&[("opacity", json!(0.0))]),
                        kv_map(&[("opacity", json!(0.88))]),
                    ),
                    exit_anim(
                        &format!("{pfx}-ovo"),
                        "Overexpose Recover",
                        round_n(t0 + half, 3),
                        half,
                        "expo-out",
                        kv_map(&[("opacity", json!(0.88))]),
                        kv_map(&[("opacity", json!(0.0))]),
                    ),
                ],
            ));
        }
        "smear" => {
            layers.push(shape_layer_val(
                &format!("{pfx}-smear"),
                "rectangle",
                "Directional Smear",
                box_rect,
                color,
                Some(s.spacing.radius),
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-sm"),
                    "Motion Smear",
                    t0,
                    dur,
                    "expo-out",
                    kv_map(&[
                        ("scaleX", json!(2.4)),
                        ("opacity", json!(0.65)),
                        ("blur", json!(18.0)),
                    ]),
                    kv_map(&[
                        ("scaleX", json!(1.0)),
                        ("opacity", json!(0.0)),
                        ("blur", json!(0.0)),
                    ]),
                )],
            ));
        }
        "shatter" => {
            let pieces = 6usize;
            for i in 0..pieces {
                let px = box_rect.x + rng.next_f64() * (box_rect.width * 0.75);
                let py = box_rect.y + rng.next_f64() * (box_rect.height * 0.75);
                let sz = (44.0 + rng.next_f64() * 64.0) * s.scale;
                let dx = (rng.next_f64() - 0.5) * 320.0;
                let dy = (rng.next_f64() - 0.5) * 260.0;
                let rot = (rng.next_f64() - 0.5) * 140.0;
                layers.push(shape_layer_val(
                    &format!("{pfx}-shard-{i}"),
                    "rectangle",
                    &format!("Shard {}", i + 1),
                    RectBox::new(px, py, sz, sz * 0.7),
                    if i % 2 == 0 { color } else { &s.palette.text },
                    Some(2.0),
                    "decor",
                    vec![custom_anim(
                        &format!("{pfx}-sh-{i}"),
                        "Shard Scatter",
                        t0,
                        dur,
                        "expo-out",
                        kv_map(&[
                            ("x", json!(px)),
                            ("y", json!(py)),
                            ("rotation", json!(0.0)),
                            ("opacity", json!(0.95)),
                        ]),
                        kv_map(&[
                            ("x", json!(px + dx)),
                            ("y", json!(py + dy)),
                            ("rotation", json!(rot)),
                            ("opacity", json!(0.0)),
                        ]),
                    )],
                ));
            }
        }
        "backdrop-flash" => {
            layers.push(shape_layer_val(
                &format!("{pfx}-bf"),
                "rectangle",
                "Backdrop Flash",
                full,
                color,
                None,
                "background",
                vec![custom_anim(
                    &format!("{pfx}-bfa"),
                    "Backdrop Pulse",
                    t0,
                    dur,
                    "expo-out",
                    kv_map(&[("opacity", json!(0.85))]),
                    kv_map(&[("opacity", json!(0.0))]),
                )],
            ));
        }
        "energy-aura" => {
            let d = splatter_path(&SplatterOptions {
                width: box_rect.width,
                height: box_rect.height,
                drops: 14,
                seed,
                spread: 0.9,
            });
            layers.push(path_layer_val(
                &format!("{pfx}-aura"),
                "Energy Aura",
                box_rect,
                &d,
                color,
                None,
                2.0,
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-ea"),
                    "Aura Pulse",
                    t0,
                    dur,
                    "expo-out",
                    kv_map(&[
                        ("scaleX", json!(0.75)),
                        ("scaleY", json!(0.75)),
                        ("opacity", json!(0.72)),
                    ]),
                    kv_map(&[
                        ("scaleX", json!(1.22)),
                        ("scaleY", json!(1.22)),
                        ("opacity", json!(0.0)),
                    ]),
                )],
            ));
        }
        "light-shape" => {
            layers.push(shape_layer_val(
                &format!("{pfx}-lshape"),
                "ellipse",
                "Light Shape",
                RectBox::new(
                    box_rect.x + box_rect.width * 0.15,
                    box_rect.y + box_rect.height * 0.15,
                    box_rect.width * 0.7,
                    box_rect.height * 0.7,
                ),
                color,
                None,
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-lsh"),
                    "Light Glow",
                    t0,
                    dur,
                    "smooth",
                    kv_map(&[("opacity", json!(0.0)), ("blur", json!(40.0))]),
                    kv_map(&[("opacity", json!(0.5)), ("blur", json!(20.0))]),
                )],
            ));
        }
        "mosaic-reveal" => {
            let cols = split_columns(box_rect, &[1.0, 1.0, 1.0], 8.0);
            for (i, col) in cols.iter().enumerate() {
                let rows = split_rows(*col, &[1.0, 1.0], 8.0);
                for (j, cell) in rows.iter().enumerate() {
                    let idx = i * 2 + j;
                    let st = round_n(t0 + (idx as f64) * 0.05, 3);
                    layers.push(shape_layer_val(
                        &format!("{pfx}-tile-{idx}"),
                        "rectangle",
                        &format!("Mosaic Tile {}", idx + 1),
                        *cell,
                        if idx % 2 == 0 {
                            &s.palette.surface
                        } else {
                            color
                        },
                        Some(4.0),
                        "decor",
                        vec![entrance_anim(
                            &format!("{pfx}-mt-{idx}"),
                            "Tile Reveal",
                            st,
                            (dur * 0.55).max(0.18),
                            "expo-out",
                            kv_map(&[
                                ("opacity", json!(0.0)),
                                ("scaleX", json!(0.75)),
                                ("scaleY", json!(0.75)),
                            ]),
                            kv_map(&[
                                ("opacity", json!(0.92)),
                                ("scaleX", json!(1.0)),
                                ("scaleY", json!(1.0)),
                            ]),
                        )],
                    ));
                }
            }
        }
        "impact-silhouette" => {
            layers.push(shape_layer_val(
                &format!("{pfx}-bg"),
                "rectangle",
                "Silhouette Ground",
                full,
                color,
                None,
                "background",
                vec![custom_anim(
                    &format!("{pfx}-bgf"),
                    "Silhouette Flash",
                    t0,
                    dur,
                    "expo-out",
                    kv_map(&[("opacity", json!(1.0))]),
                    kv_map(&[("opacity", json!(0.0))]),
                )],
            ));
            let sil = RectBox::new(
                box_rect.x + box_rect.width * 0.25,
                box_rect.y + box_rect.height * 0.1,
                box_rect.width * 0.5,
                box_rect.height * 0.8,
            );
            layers.push(shape_layer_val(
                &format!("{pfx}-sil"),
                "rectangle",
                "Silhouette Figure",
                sil,
                "#09090B",
                Some(s.spacing.radius),
                "hero",
                vec![custom_anim(
                    &format!("{pfx}-sila"),
                    "Silhouette Punch",
                    t0,
                    dur,
                    "expo-out",
                    kv_map(&[
                        ("scaleX", json!(1.12)),
                        ("scaleY", json!(1.12)),
                        ("opacity", json!(1.0)),
                    ]),
                    kv_map(&[
                        ("scaleX", json!(1.0)),
                        ("scaleY", json!(1.0)),
                        ("opacity", json!(0.0)),
                    ]),
                )],
            ));
        }
        "hue-cycle" => {
            layers.push(shape_layer_val(
                &format!("{pfx}-hue"),
                "rectangle",
                "Hue Cycle Wash",
                full,
                color,
                None,
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-hc"),
                    "Hue Shift",
                    t0,
                    dur,
                    "linear",
                    kv_map(&[("opacity", json!(0.24))]),
                    kv_map(&[("opacity", json!(0.08))]),
                )],
            ));
        }
        "speed-ramp" | "beat-repeat" | "velocity" => {
            let src = str_param(params, "src", str_param(params, "media", "clip.mp4"));
            let peak_speed = f64_param(
                params,
                "speed",
                if info.name == "velocity" { 2.4 } else { 1.8 },
            );
            layers.push(video_layer_val(
                &format!("{pfx}-clip"),
                &format!("{} Clip", info.name),
                src,
                box_rect,
                t0,
                0.0,
                Some(dur),
                "hero",
                vec![custom_anim(
                    &format!("{pfx}-vel"),
                    "Speed Pulse",
                    t0,
                    dur,
                    "in-out",
                    kv_map(&[("scaleX", json!(1.0)), ("scaleY", json!(1.0))]),
                    kv_map(&[
                        ("scaleX", json!(round_n(1.0 + (peak_speed - 1.0) * 0.06, 3))),
                        ("scaleY", json!(round_n(1.0 + (peak_speed - 1.0) * 0.06, 3))),
                    ]),
                )],
            ));
        }
        "freeze-shutter" => {
            let src = str_param(params, "src", str_param(params, "media", "clip.mp4"));
            layers.push(video_layer_val(
                &format!("{pfx}-freeze"),
                "Freeze Frame",
                src,
                box_rect,
                t0,
                0.0,
                Some(dur),
                "hero",
                vec![],
            ));
            layers.push(shape_layer_val(
                &format!("{pfx}-shutter"),
                "rectangle",
                "Shutter Flash",
                full,
                "#FFFFFF",
                None,
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-sh"),
                    "Shutter Blink",
                    t0,
                    0.18,
                    "expo-out",
                    kv_map(&[("opacity", json!(0.9))]),
                    kv_map(&[("opacity", json!(0.0))]),
                )],
            ));
        }
        "split-screen" => {
            let cols = split_columns(box_rect, &[0.5, 0.5], s.spacing.gap * 0.6);
            let left_src = str_param(params, "leftSrc", "clip-a.mp4");
            let right_src = str_param(params, "rightSrc", "clip-b.mp4");
            layers.push(video_layer_val(
                &format!("{pfx}-left"),
                "Split Left",
                left_src,
                cols[0],
                t0,
                0.0,
                Some(dur),
                "hero",
                vec![entrance_anim(
                    &format!("{pfx}-li"),
                    "Left Slide",
                    t0,
                    0.35,
                    "expo-out",
                    kv_map(&[("x", json!(cols[0].x - 60.0)), ("opacity", json!(0.0))]),
                    kv_map(&[("x", json!(cols[0].x)), ("opacity", json!(1.0))]),
                )],
            ));
            layers.push(video_layer_val(
                &format!("{pfx}-right"),
                "Split Right",
                right_src,
                cols[1],
                t0,
                0.0,
                Some(dur),
                "hero",
                vec![entrance_anim(
                    &format!("{pfx}-ri"),
                    "Right Slide",
                    t0 + 0.06,
                    0.35,
                    "expo-out",
                    kv_map(&[("x", json!(cols[1].x + 60.0)), ("opacity", json!(0.0))]),
                    kv_map(&[("x", json!(cols[1].x)), ("opacity", json!(1.0))]),
                )],
            ));
        }
        "picture-in-picture" => {
            let main_src = str_param(params, "src", "main.mp4");
            let pip_src = str_param(params, "insetSrc", "inset.mp4");
            let pip_w = (box_rect.width * 0.3).round();
            let pip_h = (box_rect.height * 0.3).round();
            let pip_box = RectBox::new(
                box_rect.right() - pip_w - s.spacing.pad,
                box_rect.bottom() - pip_h - s.spacing.pad,
                pip_w,
                pip_h,
            );
            layers.push(video_layer_val(
                &format!("{pfx}-main"),
                "Main Clip",
                main_src,
                box_rect,
                t0,
                0.0,
                Some(dur),
                "hero",
                vec![],
            ));
            layers.push(video_layer_val(
                &format!("{pfx}-pip"),
                "Picture In Picture",
                pip_src,
                pip_box,
                t0,
                0.0,
                Some(dur),
                "ui",
                vec![entrance_anim(
                    &format!("{pfx}-pip-in"),
                    "PiP Pop",
                    t0 + 0.12,
                    0.32,
                    "back-out",
                    kv_map(&[
                        ("scaleX", json!(0.78)),
                        ("scaleY", json!(0.78)),
                        ("opacity", json!(0.0)),
                    ]),
                    kv_map(&[
                        ("scaleX", json!(1.0)),
                        ("scaleY", json!(1.0)),
                        ("opacity", json!(1.0)),
                    ]),
                )],
            ));
        }
        "split-fields" => {
            let cols = split_columns(full, &[0.5, 0.5], 0.0);
            layers.push(shape_layer_val(
                &format!("{pfx}-f1"),
                "rectangle",
                "Left Color Field",
                cols[0],
                &s.palette.surface,
                None,
                "background",
                vec![entrance_anim(
                    &format!("{pfx}-f1i"),
                    "Field Left",
                    t0,
                    0.35,
                    "expo-out",
                    kv_map(&[("x", json!(-cols[0].width))]),
                    kv_map(&[("x", json!(cols[0].x))]),
                )],
            ));
            layers.push(shape_layer_val(
                &format!("{pfx}-f2"),
                "rectangle",
                "Right Color Field",
                cols[1],
                color,
                None,
                "background",
                vec![entrance_anim(
                    &format!("{pfx}-f2i"),
                    "Field Right",
                    t0,
                    0.35,
                    "expo-out",
                    kv_map(&[("x", json!(ctx.width))]),
                    kv_map(&[("x", json!(cols[1].x))]),
                )],
            ));
        }
        _ => return None,
    }

    Some(finalize_move(
        info,
        resolved_from,
        params,
        ctx,
        seed,
        t0,
        dur,
        layers,
        extra_ops,
        Vec::new(),
    ))
}
