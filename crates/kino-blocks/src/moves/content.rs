//! Typography, product, launch, setpiece, composite, and word-panel moves (27 moves).
//! Ported from `engine/blocks/moves/{type,setpieces,product,launch,lines,typing,stream,roll,
//! build,carry,plane,composite,wordPanel,footage}.js`.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::draw::{DoodleOptions, doodle_path};
use crate::formats::{RectBox, split_columns, split_rows};
use crate::looks::{
    align_in, custom_anim, entrance_anim, f64_param, kv_map, path_layer_val, round_n,
    shape_layer_val, str_list_param, str_param, text_layer_val,
};
use crate::moves::kit::{MoveContext, MoveInfo, MoveResult, finalize_move};

/// Dispatch any of the 27 content/type/product/setpiece/word-panel moves.
pub fn run_content_move(
    info: &MoveInfo,
    resolved_from: &str,
    params: &BTreeMap<String, Value>,
    ctx: &MoveContext,
    seed: u32,
) -> Option<MoveResult> {
    let s = &ctx.style;
    let t0 = round_n(ctx.start.max(0.0), 3);
    let default_dur = info.default_length.parse::<f64>().unwrap_or(2.2);
    let dur = round_n(
        ctx.duration
            .unwrap_or_else(|| f64_param(params, "duration", default_dur))
            .max(0.3),
        3,
    );
    let pfx = format!("mv-{}-{seed:06x}", info.name);
    let box_rect = ctx.target_box("center");
    let full_box = ctx.target_box("full");
    let text = str_param(
        params,
        "text",
        str_param(
            params,
            "headline",
            str_param(params, "title", "Built for motion"),
        ),
    );
    let body = str_param(params, "body", str_param(params, "subtitle", ""));
    let enter_d = s.motion.enter_duration;
    let ease = s.motion.enter_ease.as_str();
    let pop = s.motion.pop_ease.as_str();
    let mut layers = Vec::new();

    match info.name {
        "caption-words" => {
            let words: Vec<&str> = text.split_whitespace().collect();
            let count = words.len().max(1);
            let step = round_n((dur / count as f64).clamp(0.14, 0.55), 3);
            let cols = split_columns(ctx.target_box("caption"), &vec![1.0; count], 12.0);
            for (i, w) in words.iter().enumerate() {
                let st = round_n(t0 + (i as f64) * step, 3);
                layers.push(text_layer_val(
                    &format!("{pfx}-w-{i}"),
                    &format!("Caption Word {}", i + 1),
                    w,
                    cols[i],
                    &s.typography.display_family,
                    s.typography.display_weight,
                    s.typography.subhead_size,
                    if i == count - 1 {
                        &s.palette.accent
                    } else {
                        &s.palette.text
                    },
                    "center",
                    "caption",
                    vec![entrance_anim(
                        &format!("{pfx}-wi-{i}"),
                        "Word Pop",
                        st,
                        0.18,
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
            }
        }
        "logo-match-move" | "logo-settle" => {
            let mark_sz = (box_rect.width.min(box_rect.height) * 0.28)
                .round()
                .max(72.0);
            let mark = align_in(box_rect, mark_sz, mark_sz, "center", "center");
            layers.push(shape_layer_val(
                &format!("{pfx}-logo"),
                "rectangle",
                "Logo Mark",
                mark,
                &s.palette.accent,
                Some(s.spacing.radius * 1.4),
                "logo",
                vec![entrance_anim(
                    &format!("{pfx}-li"),
                    "Logo Settle",
                    t0,
                    enter_d * 1.1,
                    pop,
                    kv_map(&[
                        ("opacity", json!(0.0)),
                        ("scaleX", json!(0.68)),
                        ("scaleY", json!(0.68)),
                    ]),
                    kv_map(&[
                        ("opacity", json!(1.0)),
                        ("scaleX", json!(1.0)),
                        ("scaleY", json!(1.0)),
                    ]),
                )],
            ));
            let lbl_box = RectBox::new(
                box_rect.x,
                mark.bottom() + s.spacing.gap,
                box_rect.width,
                s.typography.headline_size * 1.2,
            );
            layers.push(text_layer_val(
                &format!("{pfx}-name"),
                "Logo Wordmark",
                text,
                lbl_box,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.headline_size * 0.85,
                &s.palette.text,
                "center",
                "logo",
                vec![entrance_anim(
                    &format!("{pfx}-ni"),
                    "Wordmark Fade",
                    t0 + s.motion.stagger,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
                )],
            ));
        }
        "speed-lines-phone" => {
            let phone = align_in(
                full_box,
                (full_box.height * 0.46).min(380.0),
                full_box.height * 0.82,
                "center",
                "center",
            );
            for i in 0..4 {
                let y = full_box.y + full_box.height * (0.18 + (i as f64) * 0.2);
                layers.push(shape_layer_val(
                    &format!("{pfx}-line-{i}"),
                    "rectangle",
                    &format!("Speed Line {}", i + 1),
                    RectBox::new(full_box.x, y, full_box.width, 4.0 * s.scale),
                    &s.palette.accent,
                    Some(2.0),
                    "decor",
                    vec![custom_anim(
                        &format!("{pfx}-sl-{i}"),
                        "Speed Streak",
                        round_n(t0 + (i as f64) * 0.05, 3),
                        (dur * 0.5).max(0.2),
                        "expo-out",
                        kv_map(&[("x", json!(-full_box.width)), ("opacity", json!(0.85))]),
                        kv_map(&[("x", json!(full_box.width)), ("opacity", json!(0.0))]),
                    )],
                ));
            }
            layers.push(shape_layer_val(
                &format!("{pfx}-phone"),
                "rectangle",
                "Phone Frame",
                phone,
                &s.palette.surface,
                Some(s.spacing.radius * 2.0),
                "ui",
                vec![entrance_anim(
                    &format!("{pfx}-ph-in"),
                    "Phone Slide",
                    t0,
                    enter_d,
                    pop,
                    kv_map(&[("y", json!(phone.y + 80.0)), ("opacity", json!(0.0))]),
                    kv_map(&[("y", json!(phone.y)), ("opacity", json!(1.0))]),
                )],
            ));
        }
        "status-line" => {
            let bar = ctx.target_box("top-bar");
            layers.push(text_layer_val(
                &format!("{pfx}-status"),
                "Status Line",
                text,
                bar,
                &s.typography.mono_family,
                600,
                s.typography.caption_size,
                &s.palette.muted,
                "left",
                "label",
                vec![entrance_anim(
                    &format!("{pfx}-sti"),
                    "Status Appear",
                    t0,
                    0.22,
                    ease,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
                )],
            ));
        }
        "swipe-cards" => {
            let mut items = str_list_param(params, "cards");
            if items.is_empty() {
                items = vec![
                    "First".to_string(),
                    "Second".to_string(),
                    "Third".to_string(),
                ];
            }
            let card_w = (full_box.width * 0.56).min(640.0);
            let card_h = (full_box.height * 0.56).min(420.0);
            let base = align_in(full_box, card_w, card_h, "center", "center");
            for (i, item) in items.iter().enumerate() {
                let st = round_n(t0 + (i as f64) * 0.25, 3);
                let off = (i as f64) * 14.0;
                let cb = RectBox::new(base.x + off, base.y + off, base.width, base.height);
                layers.push(shape_layer_val(
                    &format!("{pfx}-c-{i}"),
                    "rectangle",
                    &format!("Swipe Card {}", i + 1),
                    cb,
                    &s.palette.surface,
                    Some(s.spacing.radius * 1.2),
                    "ui",
                    vec![entrance_anim(
                        &format!("{pfx}-ci-{i}"),
                        "Card Swipe",
                        st,
                        enter_d,
                        ease,
                        kv_map(&[("x", json!(cb.x + 160.0)), ("opacity", json!(0.0))]),
                        kv_map(&[("x", json!(cb.x)), ("opacity", json!(1.0))]),
                    )],
                ));
                layers.push(text_layer_val(
                    &format!("{pfx}-ct-{i}"),
                    &format!("Card Label {}", i + 1),
                    item,
                    cb,
                    &s.typography.display_family,
                    s.typography.display_weight,
                    s.typography.headline_size * 0.8,
                    &s.palette.text,
                    "center",
                    "headline",
                    vec![entrance_anim(
                        &format!("{pfx}-cti-{i}"),
                        "Card Text",
                        st,
                        enter_d,
                        ease,
                        kv_map(&[("opacity", json!(0.0))]),
                        kv_map(&[("opacity", json!(1.0))]),
                    )],
                ));
            }
        }
        "parallax-stack" => {
            for i in 0..3 {
                let inset = (i as f64) * 32.0 * s.scale;
                let layer_box = RectBox::new(
                    full_box.x + inset,
                    full_box.y + inset,
                    (full_box.width - inset * 2.0).max(80.0),
                    (full_box.height - inset * 2.0).max(80.0),
                );
                let shift = (i as f64 + 1.0) * 28.0;
                layers.push(shape_layer_val(
                    &format!("{pfx}-plane-{i}"),
                    "rectangle",
                    &format!("Parallax Layer {}", i + 1),
                    layer_box,
                    if i == 2 {
                        &s.palette.accent
                    } else {
                        &s.palette.surface
                    },
                    Some(s.spacing.radius),
                    "ui",
                    vec![custom_anim(
                        &format!("{pfx}-px-{i}"),
                        "Parallax Drift",
                        t0,
                        dur,
                        "smooth",
                        kv_map(&[("x", json!(layer_box.x - shift))]),
                        kv_map(&[("x", json!(layer_box.x + shift))]),
                    )],
                ));
            }
        }
        "tile-ring" => {
            let count = 6usize;
            let radius = full_box.width.min(full_box.height) * 0.3;
            let sz = (radius * 0.42).round().max(48.0);
            for i in 0..count {
                let ang = (i as f64) / (count as f64) * std::f64::consts::TAU;
                let x = full_box.cx() + ang.cos() * radius - sz * 0.5;
                let y = full_box.cy() + ang.sin() * radius - sz * 0.5;
                layers.push(shape_layer_val(
                    &format!("{pfx}-tile-{i}"),
                    "rectangle",
                    &format!("Ring Tile {}", i + 1),
                    RectBox::new(x, y, sz, sz),
                    if i % 2 == 0 {
                        &s.palette.accent
                    } else {
                        &s.palette.surface
                    },
                    Some(s.spacing.radius * 0.7),
                    "decor",
                    vec![entrance_anim(
                        &format!("{pfx}-tr-{i}"),
                        "Tile Pop",
                        round_n(t0 + (i as f64) * 0.06, 3),
                        enter_d,
                        pop,
                        kv_map(&[
                            ("scaleX", json!(0.4)),
                            ("scaleY", json!(0.4)),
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
        }
        "window-punch-in" | "lift-focus" | "card-into-device" | "ui-plane" => {
            let card = align_in(
                full_box,
                full_box.width * 0.76,
                full_box.height * 0.72,
                "center",
                "center",
            );
            let from_scale = if info.name == "window-punch-in" {
                0.88
            } else {
                0.94
            };
            let to_scale = if info.name == "lift-focus" { 1.06 } else { 1.0 };
            layers.push(shape_layer_val(
                &format!("{pfx}-window"),
                "rectangle",
                "UI Window",
                card,
                &s.palette.surface,
                Some(s.spacing.radius * 1.25),
                "ui",
                vec![custom_anim(
                    &format!("{pfx}-win"),
                    "Window Motion",
                    t0,
                    dur,
                    ease,
                    kv_map(&[
                        ("scaleX", json!(from_scale)),
                        ("scaleY", json!(from_scale)),
                        ("opacity", json!(0.0)),
                    ]),
                    kv_map(&[
                        ("scaleX", json!(to_scale)),
                        ("scaleY", json!(to_scale)),
                        ("opacity", json!(1.0)),
                    ]),
                )],
            ));
            let header = RectBox::new(
                card.x + s.spacing.pad,
                card.y + s.spacing.pad,
                card.width - s.spacing.pad * 2.0,
                s.typography.headline_size * 1.2,
            );
            layers.push(text_layer_val(
                &format!("{pfx}-title"),
                "Window Title",
                text,
                header,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.subhead_size,
                &s.palette.text,
                "left",
                "headline",
                vec![entrance_anim(
                    &format!("{pfx}-ti"),
                    "Title Enter",
                    t0 + s.motion.stagger,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
                )],
            ));
        }
        "headline-write" => {
            // Note: `kicker-headline` resolves here; zero eyebrow/kicker label is rendered.
            let rows = if body.is_empty() {
                vec![box_rect]
            } else {
                split_rows(box_rect, &[0.62, 0.38], s.spacing.gap)
            };
            layers.push(text_layer_val(
                &format!("{pfx}-headline"),
                "Headline Write",
                text,
                rows[0],
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.display_size,
                &s.palette.text,
                "center",
                "headline",
                vec![entrance_anim(
                    &format!("{pfx}-hw"),
                    "Headline Write",
                    t0,
                    enter_d * 1.15,
                    ease,
                    kv_map(&[("opacity", json!(0.0)), ("y", json!(rows[0].y + 32.0))]),
                    kv_map(&[("opacity", json!(1.0)), ("y", json!(rows[0].y))]),
                )],
            ));
            if !body.is_empty() && rows.len() > 1 {
                layers.push(text_layer_val(
                    &format!("{pfx}-sub"),
                    "Headline Subhead",
                    body,
                    rows[1],
                    &s.typography.body_family,
                    s.typography.body_weight,
                    s.typography.subhead_size,
                    &s.palette.muted,
                    "center",
                    "subhead",
                    vec![entrance_anim(
                        &format!("{pfx}-si"),
                        "Subhead Fade",
                        t0 + s.motion.stagger * 2.0,
                        enter_d,
                        ease,
                        kv_map(&[("opacity", json!(0.0))]),
                        kv_map(&[("opacity", json!(1.0))]),
                    )],
                ));
            }
        }
        "count-up" => {
            let from_v = f64_param(params, "from", 0.0);
            let to_v = f64_param(params, "to", 1000.0);
            layers.push(text_layer_val(
                &format!("{pfx}-counter"),
                "Count Up",
                &format!("{to_v:.0}"),
                box_rect,
                &s.typography.mono_family,
                700,
                s.typography.display_size * 1.2,
                &s.palette.accent,
                "center",
                "headline",
                vec![json!({
                    "id": format!("{pfx}-cnt"),
                    "name": "Count Up",
                    "kind": "counter",
                    "start": t0,
                    "duration": round_n((dur * 0.72).max(0.35), 3),
                    "easing": ease,
                    "from": from_v,
                    "to": to_v,
                    "step": 1.0
                })],
            ));
        }
        "draw-on" => {
            let kind = str_param(params, "shape", "underline");
            let d = doodle_path(&DoodleOptions {
                kind: kind.to_string(),
                width: box_rect.width,
                height: box_rect.height.min(180.0),
                seed,
                roughness: 1.0,
                passes: 1,
            });
            layers.push(path_layer_val(
                &format!("{pfx}-stroke"),
                "Draw On Path",
                RectBox::new(box_rect.x, box_rect.cy() - 60.0, box_rect.width, 120.0),
                &d,
                "transparent",
                Some(&s.palette.accent),
                5.0 * s.scale,
                "decor",
                vec![custom_anim(
                    &format!("{pfx}-trim"),
                    "Draw On",
                    t0,
                    dur,
                    ease,
                    kv_map(&[("trimEnd", json!(0.0))]),
                    kv_map(&[("trimEnd", json!(1.0))]),
                )],
            ));
        }
        "perceive-insert" => {
            let card = align_in(
                full_box,
                full_box.width * 0.68,
                full_box.height * 0.45,
                "center",
                "center",
            );
            layers.push(shape_layer_val(
                &format!("{pfx}-insert"),
                "rectangle",
                "Insert Card",
                card,
                &s.palette.surface,
                Some(s.spacing.radius),
                "ui",
                vec![entrance_anim(
                    &format!("{pfx}-ins-in"),
                    "Insert Rise",
                    t0,
                    enter_d,
                    pop,
                    kv_map(&[("y", json!(card.y + 42.0)), ("opacity", json!(0.0))]),
                    kv_map(&[("y", json!(card.y)), ("opacity", json!(1.0))]),
                )],
            ));
            layers.push(text_layer_val(
                &format!("{pfx}-ins-t"),
                "Insert Text",
                text,
                card,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.subhead_size,
                &s.palette.text,
                "center",
                "body",
                vec![],
            ));
        }
        "voice-type" | "type-on" | "stream" | "decode" => {
            let stagger = if info.name == "stream" { 0.025 } else { 0.04 };
            let unit = if info.name == "voice-type" {
                "words"
            } else {
                "letters"
            };
            layers.push(text_layer_val(
                &format!("{pfx}-txt"),
                &format!("{} Text", info.name),
                text,
                box_rect,
                if info.name == "decode" {
                    &s.typography.mono_family
                } else {
                    &s.typography.display_family
                },
                s.typography.display_weight,
                s.typography.headline_size,
                &s.palette.text,
                "center",
                "headline",
                vec![json!({
                    "id": format!("{pfx}-anim"),
                    "name": info.name,
                    "kind": "in",
                    "start": t0,
                    "duration": round_n((dur * 0.65).clamp(0.25, 1.8), 3),
                    "easing": ease,
                    "unit": unit,
                    "stagger": stagger,
                    "from": { "opacity": 0.0 },
                    "to": { "opacity": 1.0 }
                })],
            ));
        }
        "rewrite" => {
            let after_text = str_param(
                params,
                "to",
                if body.is_empty() {
                    "Better every frame"
                } else {
                    body
                },
            );
            layers.push(text_layer_val(
                &format!("{pfx}-rw"),
                "Rewrite Text",
                text,
                box_rect,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.headline_size,
                &s.palette.text,
                "center",
                "headline",
                vec![json!({
                    "id": format!("{pfx}-swap"),
                    "name": "Rewrite Swap",
                    "kind": "change-text",
                    "start": round_n(t0 + dur * 0.45, 3),
                    "text": after_text,
                    "overlap": false
                })],
            ));
        }
        "masked-type" | "roll" => {
            let offset_y = if info.name == "roll" { 56.0 } else { 36.0 };
            layers.push(text_layer_val(
                &format!("{pfx}-mt"),
                &format!("{} Type", info.name),
                text,
                box_rect,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.display_size,
                &s.palette.text,
                "center",
                "headline",
                vec![entrance_anim(
                    &format!("{pfx}-mta"),
                    "Masked Rise",
                    t0,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0)), ("y", json!(box_rect.y + offset_y))]),
                    kv_map(&[("opacity", json!(1.0)), ("y", json!(box_rect.y))]),
                )],
            ));
        }
        "build-in" | "carry" | "assemble" => {
            let cols = split_columns(full_box, &[1.0, 1.0, 1.0], s.spacing.gap);
            for (i, col) in cols.iter().enumerate() {
                let st = round_n(t0 + (i as f64) * s.motion.stagger * 1.5, 3);
                let dy = if info.name == "carry" { 0.0 } else { 36.0 };
                let dx = if info.name == "carry" { -48.0 } else { 0.0 };
                layers.push(shape_layer_val(
                    &format!("{pfx}-part-{i}"),
                    "rectangle",
                    &format!("Part {}", i + 1),
                    *col,
                    if i == 1 {
                        &s.palette.accent
                    } else {
                        &s.palette.surface
                    },
                    Some(s.spacing.radius),
                    "ui",
                    vec![entrance_anim(
                        &format!("{pfx}-pi-{i}"),
                        "Part Enter",
                        st,
                        enter_d,
                        pop,
                        kv_map(&[
                            ("opacity", json!(0.0)),
                            ("x", json!(col.x + dx)),
                            ("y", json!(col.y + dy)),
                        ]),
                        kv_map(&[
                            ("opacity", json!(1.0)),
                            ("x", json!(col.x)),
                            ("y", json!(col.y)),
                        ]),
                    )],
                ));
            }
        }
        "word-panel" => {
            let panel_h = (s.typography.headline_size * 2.0).max(110.0);
            let panel = align_in(
                box_rect,
                (box_rect.width * 0.84).max(320.0),
                panel_h,
                "center",
                "center",
            );
            layers.push(shape_layer_val(
                &format!("{pfx}-panel"),
                "rectangle",
                "Word Panel",
                panel,
                &s.palette.accent,
                Some(s.spacing.radius),
                "ui",
                vec![entrance_anim(
                    &format!("{pfx}-p-in"),
                    "Panel Expand",
                    t0,
                    enter_d,
                    ease,
                    kv_map(&[("scaleX", json!(0.0)), ("opacity", json!(0.0))]),
                    kv_map(&[("scaleX", json!(1.0)), ("opacity", json!(1.0))]),
                )],
            ));
            layers.push(text_layer_val(
                &format!("{pfx}-word"),
                "Panel Word",
                text,
                panel,
                &s.typography.display_family,
                s.typography.display_weight,
                s.typography.headline_size,
                &s.palette.bg,
                "center",
                "headline",
                vec![entrance_anim(
                    &format!("{pfx}-w-in"),
                    "Word Fade",
                    t0 + s.motion.stagger,
                    enter_d,
                    ease,
                    kv_map(&[("opacity", json!(0.0))]),
                    kv_map(&[("opacity", json!(1.0))]),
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
        Vec::new(),
        Vec::new(),
    ))
}
