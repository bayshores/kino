//! Every setting the effect catalog offers must change what its own effect draws.

use std::collections::BTreeMap;

use kino_anim::{
    EffectDefinition, EffectParamSchema, EffectParamType, create_effect_animation, effects,
};
use kino_schema::{
    Animation, Gradient, GradientStop, GradientType, LayerType, Paint, create_document,
    create_layer_with_id, create_scene_with_id, parse_document,
};
use serde_json::{Value, json};

use crate::compositor::{GpuCompositor, RenderFrameOptions};

type Settings = BTreeMap<String, Value>;

/// Large enough for a 60 px setting to show, small enough to draw thousands of frames quickly.
const SIDE: f64 = 96.0;
const TIMES: [f64; 2] = [0.4, 2.3];
/// The one setting with no default: no such file, so the picture stays as it is.
const CUBE: &str = "/api/media/00000000-0000-4000-8000-000000000000.cube";

/// One effect with these settings, on a star with clear corners and every kind of color.
fn draw(comp: &mut GpuCompositor, effect: &str, settings: &Settings, time: f64) -> Vec<u8> {
    let mut star = create_layer_with_id(LayerType::Star, "star");
    (star.x, star.y, star.width, star.height) = (0.0, 0.0, SIDE, SIDE);
    star.spikes = 5.0;
    star.star_thickness = 0.7;
    let stop = |(offset, color): (f64, &str)| GradientStop {
        id: None,
        offset,
        color: color.to_string(),
        extra: BTreeMap::new(),
    };
    star.fill = Paint::Gradient(Gradient {
        kind: GradientType::Linear,
        angle: 60.0,
        stops: [
            (0.0, "#FFFFFF"),
            (0.2, "#E0A080"),
            (0.35, "#D01818"),
            (0.5, "#F0D020"),
            (0.65, "#18B040"),
            (0.75, "#2040D0"),
            (0.83, "#7020D0"),
            (0.91, "#D020B0"),
            (1.0, "#080808"),
        ]
        .map(stop)
        .to_vec(),
        extra: BTreeMap::new(),
    });
    let given = match effect {
        "lut" => Settings::from([("lut".into(), json!(CUBE))]),
        _ => Settings::new(),
    };
    let mut made =
        create_effect_animation(effect, &star, 0.0, 4.0, "fx", &given).expect("a catalog effect");
    made.start = 0.0;
    made.duration = 4.0;
    made.to.extend(settings.clone());
    made.from = Some(made.to.clone());
    star.animations.push(Animation::Effect(made));

    let mut scene = create_scene_with_id("s");
    (scene.width, scene.height, scene.duration) = (SIDE, SIDE, 4.0);
    scene.background = Paint::solid("#303840");
    scene.layers.push(star);
    let mut doc = create_document();
    doc.scenes = vec![scene];
    // As a saved project: written to its file and opened again.
    let doc = parse_document(&serde_json::to_string(&doc).expect("JSON")).expect("it opens");
    comp.render_frame_rgba(&doc, "s", time, &RenderFrameOptions::default(), None)
        .expect("a frame")
}

/// Values of one setting that are not its default. An enum gives every other option.
fn other_values(param: &EffectParamSchema) -> Vec<Value> {
    match param.param_type {
        EffectParamType::Number => {
            let was = param.default.as_f64().unwrap_or(1.0);
            let low = param.min.unwrap_or(was - 1.0);
            let high = param.max.unwrap_or(was + 1.0);
            [
                was + (high - was) * 0.36,
                was + (low - was) * 0.62,
                high,
                low,
            ]
            .into_iter()
            .map(|v| if param.integer { v.round() } else { v })
            .filter(|v| (v - was).abs() > 1e-9)
            .map(|v| json!(v))
            .collect()
        }
        EffectParamType::Boolean => vec![json!(!param.default.as_bool().unwrap_or(false))],
        EffectParamType::Enum => (param.options.iter())
            .filter(|(key, _)| Some(key.as_str()) != param.default.as_str())
            .map(|(key, _)| json!(key))
            .collect(),
        EffectParamType::Color => vec![json!("#10C0E0"), json!("#D01818")],
        EffectParamType::Curve => vec![json!([[0, 0], [0.5, 0.9], [1, 1]])],
        EffectParamType::Lut => vec![json!("look:ember")],
        EffectParamType::Expression => vec![json!("u + a*v + b*v*v + c")],
    }
}

/// Settings to draw a setting under: the effect's defaults, then one other setting changed at a
/// time, because a color can need its mix turned up, or a size the option that uses it.
fn companions(effect: &EffectDefinition, param: &EffectParamSchema) -> Vec<Settings> {
    let mut found = vec![Settings::new()];
    for other in effect.parameters.iter().filter(|p| p.name != param.name) {
        let all = other.param_type == EffectParamType::Enum;
        for value in other_values(other)
            .into_iter()
            .take(if all { 9 } else { 1 })
        {
            found.push(Settings::from([(other.name.clone(), value)]));
        }
    }
    found
}

fn changes_the_picture(
    comp: &mut GpuCompositor,
    effect: &EffectDefinition,
    param: &EffectParamSchema,
    values: &[Value],
) -> bool {
    companions(effect, param).into_iter().any(|with| {
        let times = if with.is_empty() {
            &TIMES[..]
        } else {
            &TIMES[..1]
        };
        times.iter().any(|&time| {
            let mut settings = with.clone();
            settings.insert(param.name.clone(), param.default.clone());
            let before = draw(comp, &effect.key, &settings, time);
            values.iter().any(|value| {
                settings.insert(param.name.clone(), value.clone());
                draw(comp, &effect.key, &settings, time) != before
            })
        })
    })
}

/// A setting the renderer never reads looks accepted and does nothing. Draw it, or take it out
/// of the catalog.
#[test]
fn every_catalog_setting_changes_what_its_effect_draws() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let mut dead = Vec::new();
    for effect in effects() {
        for param in &effect.parameters {
            let values = other_values(param);
            if param.param_type == EffectParamType::Enum {
                for option in values {
                    if !changes_the_picture(&mut comp, effect, param, std::slice::from_ref(&option))
                    {
                        dead.push(format!("{} {} {option}", effect.key, param.name));
                    }
                }
            } else if !changes_the_picture(&mut comp, effect, param, &values) {
                dead.push(format!("{} {}", effect.key, param.name));
            }
        }
    }
    assert!(
        dead.is_empty(),
        "{} settings do nothing:\n{}",
        dead.len(),
        dead.join("\n")
    );
}

/// A project saved with a setting the catalog no longer offers draws as it did.
#[test]
fn a_saved_setting_the_catalog_dropped_changes_nothing() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let dropped = [
        ("noise-warp", "contain", json!(false)),
        ("embers", "links", json!(320)),
        ("rim-light", "haze", json!(2.5)),
        ("lightning", "bolts", json!(6)),
    ];
    for (effect, name, value) in dropped {
        let plain = draw(&mut comp, effect, &Settings::new(), 0.4);
        let saved = Settings::from([(name.to_string(), value)]);
        assert_eq!(
            draw(&mut comp, effect, &saved, 0.4),
            plain,
            "{effect} {name}"
        );
    }
}
