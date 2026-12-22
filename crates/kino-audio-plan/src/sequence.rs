//! Multi-scene sequence assembly with transitions.

use std::collections::{BTreeMap, HashSet};

use kino_anim::{
    create_component_instance, create_transition_animation, normalize_easing, program_models,
};
use kino_schema::limits::{MAX_TIME, SCENE_GAP};
use kino_schema::{
    Animation, ComponentVisibility, Document, EasingSpec, EffectAnimation, KeepStill, Layer, Paint,
    Scene, create_scene, create_scene_with_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::AudioPlanError;
use crate::common::{make_timed_animation, make_visibility_anim, new_id, round3};

pub const TRANSITIONS: &[&str] = &[
    "cut",
    "crossfade",
    "push",
    "wipe",
    "zoom",
    "whip",
    "spin",
    "program",
];
pub const TRANSITION_DIRECTIONS: &[&str] = &["left", "right", "up", "down"];
pub const DEFAULT_TRANSITION_SECONDS: f64 = 0.5;
pub const MAX_SEQUENCE_PARTS: usize = 50;

const MOVING: &[&str] = &["push", "wipe", "whip"];
const WHIP_BLUR: f64 = 0.2;
const SPIN_TURN: f64 = 90.0;
const SPIN_BLUR: f64 = 30.0;
const WIPE_SOFTNESS: f64 = 10.0;
const DEFAULT_EASING: &str = "smooth";
const WIPE_FIELDS: &[&str] = &[
    "shape",
    "angle",
    "centerX",
    "centerY",
    "edgeColor",
    "edgeWidth",
];

fn fail(message: impl Into<String>) -> AudioPlanError {
    AudioPlanError::Plan(format!("add_sequence: {}", message.into()))
}

fn opposite_direction(dir: &str) -> &'static str {
    match dir {
        "left" => "right",
        "right" => "left",
        "up" => "down",
        "down" => "up",
        _ => "right",
    }
}

/// Transition specification in `AddSequenceOp`: either a transition name string or an object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TransitionInput {
    Name(String),
    Config(TransitionConfig),
}

/// Detailed transition configuration (`{ type, duration?, direction?, ease?, ...knobs }`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransitionConfig {
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub direction: Option<String>,
    #[serde(default)]
    pub ease: Option<EasingSpec>,
    #[serde(flatten)]
    pub knobs: BTreeMap<String, Value>,
}

/// Optional properties for the created sequence scene.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequenceSceneProps {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

/// Parameters for `add_sequence`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddSequenceOp {
    pub scenes: Vec<String>,
    #[serde(default)]
    pub transition: Option<TransitionInput>,
    #[serde(default)]
    pub transitions: Option<Vec<TransitionInput>>,
    #[serde(default)]
    pub background: Option<Paint>,
    #[serde(default)]
    pub properties: SequenceSceneProps,
}

#[derive(Debug, Clone)]
struct NormalizedTransition {
    kind: String,
    duration: f64,
    direction: String,
    ease: Option<EasingSpec>,
    knobs: BTreeMap<String, Value>,
}

fn allowed_knob_range(kind: &str, key: &str) -> Option<Option<(f64, f64)>> {
    match kind {
        "wipe" => {
            if key == "softness" {
                Some(Some((0.0, 100.0)))
            } else if WIPE_FIELDS.contains(&key) {
                Some(None)
            } else {
                None
            }
        }
        "program" => matches!(key, "code" | "params" | "models").then_some(None),
        "zoom" => (key == "amount").then_some(Some((-4.0, 4.0))),
        "whip" => (key == "blur").then_some(Some((0.0, 0.5))),
        "spin" => match key {
            "turn" => Some(Some((-360.0, 360.0))),
            "blur" => Some(Some((0.0, 90.0))),
            _ => None,
        },
        _ => None,
    }
}

fn own_knob_names(kind: &str) -> &'static [&'static str] {
    match kind {
        "wipe" => &[
            "softness",
            "shape",
            "angle",
            "centerX",
            "centerY",
            "edgeColor",
            "edgeWidth",
        ],
        "program" => &["code", "params", "models"],
        "zoom" => &["amount"],
        "whip" => &["blur"],
        "spin" => &["turn", "blur"],
        _ => &[],
    }
}

fn validate_wipe_fields(
    knobs: &BTreeMap<String, Value>,
    label: &str,
) -> Result<(), AudioPlanError> {
    if let Some(shape) = knobs.get("shape") {
        let ok = shape.as_str().is_some_and(|s| {
            matches!(
                s,
                "linear" | "iris" | "radial" | "diamond" | "barn" | "clock"
            )
        });
        if !ok {
            return Err(fail(format!(
                "{label}: shape must be one of linear, iris, radial, diamond, barn, clock."
            )));
        }
    }
    if let Some(angle) = knobs.get("angle")
        && !angle
            .as_f64()
            .is_some_and(|v| v.is_finite() && (-360.0..=360.0).contains(&v))
    {
        return Err(fail(format!("{label}: angle must be -360 to 360.")));
    }
    for key in ["centerX", "centerY"] {
        if let Some(val) = knobs.get(key)
            && !val
                .as_f64()
                .is_some_and(|v| v.is_finite() && (0.0..=1.0).contains(&v))
        {
            return Err(fail(format!("{label}: {key} must be 0 to 1.")));
        }
    }
    if let Some(ew) = knobs.get("edgeWidth")
        && !ew
            .as_f64()
            .is_some_and(|v| v.is_finite() && (0.0..=100.0).contains(&v))
    {
        return Err(fail(format!("{label}: edgeWidth must be 0 to 100.")));
    }
    if let Some(ec) = knobs.get("edgeColor")
        && !ec
            .as_str()
            .is_some_and(|s| s.starts_with('#') && (s.len() == 7 || s.len() == 9))
    {
        return Err(fail(format!("{label}: edgeColor must be a hex color.")));
    }
    Ok(())
}

fn normalize_transition(
    value: Option<&TransitionInput>,
    fallback: Option<&NormalizedTransition>,
    label: &str,
) -> Result<NormalizedTransition, AudioPlanError> {
    let cfg = match value {
        None => {
            if let Some(fb) = fallback {
                return Ok(fb.clone());
            }
            TransitionConfig {
                kind: Some("cut".to_string()),
                ..TransitionConfig::default()
            }
        }
        Some(TransitionInput::Name(name)) => TransitionConfig {
            kind: Some(name.clone()),
            ..TransitionConfig::default()
        },
        Some(TransitionInput::Config(c)) => c.clone(),
    };
    let kind = cfg.kind.unwrap_or_else(|| "cut".to_string());
    if !TRANSITIONS.contains(&kind.as_str()) {
        return Err(fail(format!(
            "{label} type must be one of {}.",
            TRANSITIONS.join(", ")
        )));
    }
    for key in cfg.knobs.keys() {
        if allowed_knob_range(&kind, key).is_none() {
            let fields = own_knob_names(&kind);
            let hint = if fields.is_empty() {
                String::new()
            } else {
                format!(" (its own: {})", fields.join(", "))
            };
            return Err(fail(format!("{label}: {kind} has no field {key}{hint}.")));
        }
    }
    let shaped = cfg.ease.is_some() || cfg.direction.is_some();
    let ease = match cfg.ease.or_else(|| fallback.and_then(|fb| fb.ease.clone())) {
        Some(spec) => {
            let normalized =
                normalize_easing(&spec).map_err(|e| fail(format!("{label} ease: {e}.")))?;
            Some(normalized)
        }
        None => None,
    };

    let mut knobs = match fallback {
        Some(fb) if fb.kind == kind => fb.knobs.clone(),
        _ => BTreeMap::new(),
    };
    for (key, val) in &cfg.knobs {
        if let Some(Some((lo, hi))) = allowed_knob_range(&kind, key) {
            let num = val
                .as_f64()
                .ok_or_else(|| fail(format!("{label} {key} must be {lo} to {hi}.")))?;
            if !num.is_finite() || num < lo || num > hi {
                return Err(fail(format!("{label} {key} must be {lo} to {hi}.")));
            }
        }
        knobs.insert(key.clone(), val.clone());
    }
    if WIPE_FIELDS.iter().any(|k| knobs.contains_key(*k)) {
        validate_wipe_fields(&knobs, label)?;
    }

    if kind == "program" {
        if !knobs.get("code").is_some_and(Value::is_string) {
            return Err(fail(format!(
                "{label}: program needs code: WGSL with paint(uv) that reads from_shot(uv) and to_shot(uv)."
            )));
        }
        // It draws the change itself, so these would silently do nothing.
        if shaped {
            return Err(fail(format!(
                "{label}: a program shapes `progress` in its own code; leave out ease and direction."
            )));
        }
    }

    let lent = fallback.and_then(|fb| (fb.kind != "cut").then_some(fb.duration));
    let duration = if kind == "cut" {
        0.0
    } else {
        cfg.duration.or(lent).unwrap_or(DEFAULT_TRANSITION_SECONDS)
    };
    if !duration.is_finite() || !(0.0..=5.0).contains(&duration) {
        return Err(fail(format!("{label} duration must be 0 to 5 seconds.")));
    }
    let direction = cfg
        .direction
        .or_else(|| fallback.map(|fb| fb.direction.clone()))
        .unwrap_or_else(|| "left".to_string());
    if !TRANSITION_DIRECTIONS.contains(&direction.as_str()) {
        return Err(fail(format!(
            "{label} direction must be one of {}.",
            TRANSITION_DIRECTIONS.join(", ")
        )));
    }

    if duration == 0.0 {
        Ok(NormalizedTransition {
            kind: "cut".to_string(),
            duration: 0.0,
            direction,
            ease,
            knobs,
        })
    } else {
        Ok(NormalizedTransition {
            kind,
            duration: round3(duration),
            direction,
            ease,
            knobs,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn make_effect_anim(
    name: impl Into<String>,
    effect: &str,
    start: f64,
    duration: f64,
    easing: &str,
    from: Option<BTreeMap<String, Value>>,
    to: BTreeMap<String, Value>,
    keep_still: Option<KeepStill>,
) -> Animation {
    Animation::Effect(EffectAnimation {
        id: new_id(),
        name: name.into(),
        effect: effect.to_string(),
        start: round3(start),
        duration: round3(duration),
        easing: EasingSpec::Named(easing.to_string()),
        intensity: None,
        from,
        to,
        code: None,
        inputs: BTreeMap::new(),
        data: BTreeMap::new(),
        models: BTreeMap::new(),
        keep_still,
        behavior: None,
        peak: None,
        return_duration: None,
        enabled: None,
        extra: BTreeMap::new(),
    })
}

fn blur_up_and_down(
    label: &str,
    effect_key: &str,
    start: f64,
    duration: f64,
    strength_key: &str,
    peak: Value,
    fixed: &BTreeMap<String, Value>,
) -> Vec<Animation> {
    if duration < 0.002 {
        return Vec::new();
    }
    let half = round3(duration / 2.0);
    let mut from_up = fixed.clone();
    from_up.insert(strength_key.to_string(), json!(0));
    let mut to_up = fixed.clone();
    to_up.insert(strength_key.to_string(), peak.clone());
    let mut from_down = fixed.clone();
    from_down.insert(strength_key.to_string(), peak);
    let mut to_down = fixed.clone();
    to_down.insert(strength_key.to_string(), json!(0));
    vec![
        make_effect_anim(
            format!("{label} blur"),
            effect_key,
            start,
            half,
            "ease-in",
            Some(from_up),
            to_up,
            None,
        ),
        make_effect_anim(
            format!("{label} blur end"),
            effect_key,
            start + half,
            round3(duration - half),
            "ease-out",
            Some(from_down),
            to_down,
            None,
        ),
    ]
}

fn transition_animations(
    t: &NormalizedTransition,
    start: f64,
    width: f64,
    height: f64,
    incoming: bool,
) -> Vec<Animation> {
    // A program draws both sides itself (see `program_transition`).
    if t.kind == "cut" || t.kind == "program" {
        return Vec::new();
    }
    let mut chars = t.kind.chars();
    let cap = match chars.next() {
        Some(c) => format!("{}{}", c.to_ascii_uppercase(), chars.as_str()),
        None => String::new(),
    };
    let label = format!("{cap} {}", if incoming { "in" } else { "out" });
    let ease = t.ease.clone().unwrap_or_else(|| {
        EasingSpec::Named(
            if matches!(t.kind.as_str(), "whip" | "spin") {
                "natural"
            } else {
                DEFAULT_EASING
            }
            .to_string(),
        )
    });

    match t.kind.as_str() {
        "whip" => {
            let key = if matches!(t.direction.as_str(), "left" | "right") {
                "x"
            } else {
                "y"
            };
            let size = if key == "x" { width } else { height };
            let sign = if matches!(t.direction.as_str(), "left" | "up") {
                -1.0
            } else {
                1.0
            };
            let blur = t
                .knobs
                .get("blur")
                .and_then(Value::as_f64)
                .unwrap_or(WHIP_BLUR);
            let length = ((size * blur).round() as i64).min(4000);
            let mut from = BTreeMap::new();
            from.insert(
                key.to_string(),
                json!(if incoming { -sign * size } else { 0.0 }),
            );
            let mut to = BTreeMap::new();
            to.insert(
                key.to_string(),
                json!(if incoming { 0.0 } else { sign * size }),
            );
            let mut out = vec![Animation::Custom(make_timed_animation(
                &label, start, t.duration, ease, from, to,
            ))];
            if length > 0 {
                let mut ef_to = BTreeMap::new();
                ef_to.insert("mode".to_string(), json!("mirror"));
                ef_to.insert("extend".to_string(), json!(blur / 2.0));
                out.push(make_effect_anim(
                    format!("{label} edge fill"),
                    "edge-fill",
                    start,
                    t.duration,
                    "linear",
                    None,
                    ef_to,
                    Some(KeepStill::Off),
                ));
                let mut fixed = BTreeMap::new();
                fixed.insert("angle".to_string(), json!(if key == "x" { 0 } else { 90 }));
                out.extend(blur_up_and_down(
                    &label,
                    "directional-blur",
                    start,
                    t.duration,
                    "length",
                    json!(length),
                    &fixed,
                ));
            }
            out
        }
        "spin" => {
            let turn = t
                .knobs
                .get("turn")
                .and_then(Value::as_f64)
                .unwrap_or(SPIN_TURN);
            let blur = t
                .knobs
                .get("blur")
                .and_then(Value::as_f64)
                .unwrap_or(SPIN_BLUR);
            let mut from = BTreeMap::new();
            let mut to = BTreeMap::new();
            if incoming {
                from.insert("rotation".to_string(), json!(-turn));
                from.insert("opacity".to_string(), json!(0.0));
                to.insert("rotation".to_string(), json!(0.0));
                to.insert("opacity".to_string(), json!(1.0));
            } else {
                from.insert("rotation".to_string(), json!(0.0));
                from.insert("opacity".to_string(), json!(1.0));
                to.insert("rotation".to_string(), json!(turn));
                to.insert("opacity".to_string(), json!(0.0));
            }
            let mut ef_to = BTreeMap::new();
            ef_to.insert("mode".to_string(), json!("mirror"));
            ef_to.insert("extend".to_string(), json!(1));
            let mut out = vec![
                Animation::Custom(make_timed_animation(
                    &label, start, t.duration, ease, from, to,
                )),
                make_effect_anim(
                    format!("{label} edge fill"),
                    "edge-fill",
                    start,
                    t.duration,
                    "linear",
                    None,
                    ef_to,
                    Some(KeepStill::Off),
                ),
            ];
            if blur > 0.0 {
                out.extend(blur_up_and_down(
                    &label,
                    "spin-blur",
                    start,
                    t.duration,
                    "angle",
                    json!(blur),
                    &BTreeMap::new(),
                ));
            }
            out
        }
        "crossfade" => {
            let mut from = BTreeMap::new();
            from.insert(
                "opacity".to_string(),
                json!(if incoming { 0.0 } else { 1.0 }),
            );
            let mut to = BTreeMap::new();
            to.insert(
                "opacity".to_string(),
                json!(if incoming { 1.0 } else { 0.0 }),
            );
            vec![Animation::Custom(make_timed_animation(
                &label, start, t.duration, ease, from, to,
            ))]
        }
        "zoom" => {
            let amount = t.knobs.get("amount").and_then(Value::as_f64).unwrap_or(1.0);
            let out_s = round3(1.0 + 0.1 * amount);
            let in_s = round3(1.0 - 0.2 * amount);
            let mut from = BTreeMap::new();
            let mut to = BTreeMap::new();
            if incoming {
                from.insert("opacity".to_string(), json!(0.0));
                from.insert("scaleX".to_string(), json!(in_s));
                from.insert("scaleY".to_string(), json!(in_s));
                to.insert("opacity".to_string(), json!(1.0));
                to.insert("scaleX".to_string(), json!(1.0));
                to.insert("scaleY".to_string(), json!(1.0));
            } else {
                from.insert("opacity".to_string(), json!(1.0));
                from.insert("scaleX".to_string(), json!(1.0));
                from.insert("scaleY".to_string(), json!(1.0));
                to.insert("opacity".to_string(), json!(0.0));
                to.insert("scaleX".to_string(), json!(out_s));
                to.insert("scaleY".to_string(), json!(out_s));
            }
            vec![Animation::Custom(make_timed_animation(
                &label, start, t.duration, ease, from, to,
            ))]
        }
        "push" => {
            let key = if matches!(t.direction.as_str(), "left" | "right") {
                "x"
            } else {
                "y"
            };
            let size = if key == "x" { width } else { height };
            let sign = if matches!(t.direction.as_str(), "left" | "up") {
                -1.0
            } else {
                1.0
            };
            let mut from = BTreeMap::new();
            from.insert(
                key.to_string(),
                json!(if incoming { -sign * size } else { 0.0 }),
            );
            let mut to = BTreeMap::new();
            to.insert(
                key.to_string(),
                json!(if incoming { 0.0 } else { sign * size }),
            );
            vec![Animation::Custom(make_timed_animation(
                &label, start, t.duration, ease, from, to,
            ))]
        }
        // wipe
        _ => {
            let softness = t
                .knobs
                .get("softness")
                .and_then(Value::as_f64)
                .unwrap_or(WIPE_SOFTNESS);
            let has_shape = WIPE_FIELDS.iter().any(|k| t.knobs.contains_key(*k));
            let build_reveal =
                |progress: f64, way: &str, invert: bool, include_edge: bool| -> Value {
                    let mut m = Map::new();
                    m.insert("progress".to_string(), json!(progress));
                    m.insert("direction".to_string(), json!(way));
                    m.insert("softness".to_string(), json!(softness));
                    if has_shape {
                        for &field in WIPE_FIELDS {
                            if !include_edge && matches!(field, "edgeColor" | "edgeWidth") {
                                continue;
                            }
                            if let Some(v) = t.knobs.get(field) {
                                m.insert(field.to_string(), v.clone());
                            }
                        }
                        if invert {
                            m.insert("invert".to_string(), json!(true));
                        }
                    }
                    Value::Object(m)
                };
            let mut from = BTreeMap::new();
            let mut to = BTreeMap::new();
            if has_shape {
                from.insert(
                    "reveal".to_string(),
                    build_reveal(
                        if incoming { 0.0 } else { 1.0 },
                        &t.direction,
                        !incoming,
                        incoming,
                    ),
                );
                to.insert(
                    "reveal".to_string(),
                    build_reveal(
                        if incoming { 1.0 } else { 0.0 },
                        &t.direction,
                        !incoming,
                        incoming,
                    ),
                );
            } else if incoming {
                from.insert(
                    "reveal".to_string(),
                    build_reveal(0.0, &t.direction, false, true),
                );
                to.insert(
                    "reveal".to_string(),
                    build_reveal(1.0, &t.direction, false, true),
                );
            } else {
                let opp = opposite_direction(&t.direction);
                from.insert("reveal".to_string(), build_reveal(1.0, opp, false, false));
                to.insert("reveal".to_string(), build_reveal(0.0, opp, false, false));
            }
            vec![Animation::Custom(make_timed_animation(
                &label, start, t.duration, ease, from, to,
            ))]
        }
    }
}

/// The transition program that brings `incoming` in over the layer `outgoing`.
fn program_transition(
    t: &NormalizedTransition,
    start: f64,
    outgoing: &str,
    incoming: &Layer,
    label: &str,
) -> Result<Animation, AudioPlanError> {
    let code = t.knobs.get("code").and_then(Value::as_str);
    let params = match t.knobs.get("params") {
        None | Some(Value::Null) => BTreeMap::new(),
        Some(Value::Object(given)) => given.clone().into_iter().collect(),
        Some(_) => return Err(fail(format!("{label}: params is an object of settings."))),
    };
    let models =
        program_models(t.knobs.get("models")).map_err(|e| fail(format!("{label}: {e}")))?;
    let shots = BTreeMap::from([("from_shot".to_string(), outgoing.to_string())]);
    let mut made = create_transition_animation(
        code.unwrap_or_default(),
        shots,
        incoming,
        (start, t.duration),
        new_id(),
        &params,
    )
    .map_err(|e| fail(format!("{label}: {e}")))?;
    made.models = models;
    Ok(Animation::Effect(made))
}

fn describe_transition(t: &NormalizedTransition) -> String {
    if t.kind == "cut" {
        return "cut".to_string();
    }
    let shape = t.knobs.get("shape").and_then(Value::as_str);
    let angle = t.knobs.get("angle").and_then(Value::as_f64);
    let way = if t.kind == "wipe" && shape.is_some_and(|s| s != "linear") {
        format!(" {}", shape.unwrap())
    } else if t.kind == "wipe" && angle.is_some() {
        format!(" {} deg", angle.unwrap())
    } else if MOVING.contains(&t.kind.as_str()) {
        format!(" {}", t.direction)
    } else {
        String::new()
    };
    format!("{} {}s{way}", t.kind, t.duration)
}

fn next_scene_position(scenes: &[Scene]) -> (f64, f64) {
    if scenes.is_empty() {
        return (0.0, 0.0);
    }
    let right_edge = scenes
        .iter()
        .map(|s| s.canvas_x.unwrap_or(0.0) + s.width)
        .fold(f64::NEG_INFINITY, f64::max);
    let y = scenes[0].canvas_y.unwrap_or(0.0);
    (right_edge + SCENE_GAP, y)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequencePartReport {
    pub scene: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequenceReport {
    pub name: String,
    pub duration: f64,
    pub parts: Vec<SequencePartReport>,
    pub transitions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub made_components: Vec<String>,
}

/// Output of `plan_sequence`.
#[derive(Debug, Clone, PartialEq)]
pub struct SequencePlan {
    pub scene: Scene,
    pub components: Vec<String>,
    pub report: SequenceReport,
}

/// Plan `add_sequence` without modifying `document` (`planSequence`).
pub fn plan_sequence(
    document: &Document,
    op: &AddSequenceOp,
) -> Result<SequencePlan, AudioPlanError> {
    if op.scenes.len() < 2 || op.scenes.len() > MAX_SEQUENCE_PARTS {
        return Err(fail(format!(
            "scenes must list 2 to {MAX_SEQUENCE_PARTS} scenes, in order."
        )));
    }
    let mut parts: Vec<&Scene> = Vec::with_capacity(op.scenes.len());
    for (idx, id) in op.scenes.iter().enumerate() {
        let scene = document
            .scenes
            .iter()
            .find(|s| s.id == *id)
            .ok_or_else(|| fail(format!("scenes[{idx}]: scene {id} was not found.")))?;
        if op.properties.id.as_deref() == Some(scene.id.as_str()) {
            return Err(fail("a sequence cannot contain itself."));
        }
        parts.push(scene);
    }
    let width = parts[0].width;
    let height = parts[0].height;
    if let Some(odd) = parts
        .iter()
        .find(|s| s.width != width || s.height != height)
    {
        return Err(fail(format!(
            "every scene must be {width}x{height} like \"{}\"; \"{}\" is {}x{}.",
            parts[0].name, odd.name, odd.width, odd.height
        )));
    }

    let default_cut = NormalizedTransition {
        kind: "cut".to_string(),
        duration: 0.0,
        direction: "left".to_string(),
        ease: None,
        knobs: BTreeMap::new(),
    };
    let fallback = normalize_transition(op.transition.as_ref(), Some(&default_cut), "transition")?;
    if let Some(ref list) = op.transitions
        && list.len() != parts.len() - 1
    {
        return Err(fail(format!(
            "transitions must list {} transitions, one between each pair of scenes.",
            parts.len() - 1
        )));
    }
    let mut transitions = Vec::with_capacity(parts.len() - 1);
    for idx in 0..(parts.len() - 1) {
        let item = op.transitions.as_ref().and_then(|l| l.get(idx));
        transitions.push(normalize_transition(
            item,
            Some(&fallback),
            &format!("transitions[{idx}]"),
        )?);
    }

    let mut starts = vec![0.0_f64];
    for (idx, part) in parts.iter().enumerate() {
        let before = idx.checked_sub(1).map_or(0.0, |i| transitions[i].duration);
        let after = transitions.get(idx).map_or(0.0, |t| t.duration);
        if before + after > part.duration + 1e-9 {
            return Err(fail(format!(
                "\"{}\" lasts {}s, too short for transitions of {}s and {}s; shorten them.",
                part.name, part.duration, before, after
            )));
        }
        if idx + 1 < parts.len() {
            starts.push(round3(starts[idx] + part.duration - after));
        }
    }
    let total = round3(starts.last().unwrap() + parts.last().unwrap().duration);
    if total > MAX_TIME {
        return Err(fail(format!(
            "the sequence would last {total}s; a scene can last at most {MAX_TIME}s ({} minutes). Use fewer or shorter scenes, or longer transitions.",
            MAX_TIME / 60.0
        )));
    }

    let mut layers: Vec<Layer> = Vec::with_capacity(parts.len());
    for (idx, part) in parts.iter().enumerate() {
        let start = starts[idx];
        let end = round3(start + part.duration);
        let incoming = idx.checked_sub(1).map(|i| &transitions[i]);
        let outgoing = transitions.get(idx);
        let mut anims = Vec::new();
        if idx > 0 {
            anims.push(make_visibility_anim(true, start));
        }
        if let Some(inc) = incoming {
            anims.extend(transition_animations(inc, start, width, height, true));
        }
        if let Some(out) = outgoing {
            anims.extend(transition_animations(
                out,
                end - out.duration,
                width,
                height,
                false,
            ));
        }
        if idx + 1 < parts.len() {
            anims.push(make_visibility_anim(false, end));
        }
        let mut comp_src = (*part).clone();
        comp_src.is_component = true;
        let mut inst = create_component_instance(&comp_src, new_id(), start)
            .map_err(|e| fail(format!("component instance failed: {e}")))?;
        inst.name = part.name.clone();
        inst.x = 0.0;
        inst.y = 0.0;
        inst.component_visibility = Some(ComponentVisibility::Both);
        inst.animations = anims;
        if let Some((t, from)) = incoming.filter(|t| t.kind == "program").zip(layers.last()) {
            let label = format!("transitions[{}]", idx - 1);
            let made = program_transition(t, start, &from.id, &inst, &label)?;
            inst.animations.push(made);
        }
        layers.push(inst);
    }

    let (cx, cy) = next_scene_position(&document.scenes);
    let mut scene = match &op.properties.id {
        Some(id) => create_scene_with_id(id.clone()),
        None => create_scene(),
    };
    scene.canvas_x = Some(cx);
    scene.canvas_y = Some(cy);
    scene.name = op
        .properties
        .name
        .clone()
        .unwrap_or_else(|| "Sequence".to_string());
    scene.width = width;
    scene.height = height;
    scene.duration = total;
    scene.background = op
        .background
        .clone()
        .unwrap_or_else(|| parts[0].background.clone());
    scene.layers = layers;

    let mut seen_comp = HashSet::new();
    let mut components = Vec::new();
    let mut made_components = Vec::new();
    for part in &parts {
        if !part.is_component && seen_comp.insert(part.id.clone()) {
            components.push(part.id.clone());
            made_components.push(part.name.clone());
        }
    }

    let report = SequenceReport {
        name: scene.name.clone(),
        duration: total,
        parts: parts
            .iter()
            .enumerate()
            .map(|(idx, part)| SequencePartReport {
                scene: part.name.clone(),
                start: starts[idx],
                end: round3(starts[idx] + part.duration),
            })
            .collect(),
        transitions: transitions.iter().map(describe_transition).collect(),
        made_components,
    };

    Ok(SequencePlan {
        scene,
        components,
        report,
    })
}

/// Apply `add_sequence` to `document` in place (`applyAddSequence`).
pub fn apply_add_sequence(
    document: &mut Document,
    op: &AddSequenceOp,
) -> Result<SequenceReport, AudioPlanError> {
    let plan = plan_sequence(document, op)?;
    for id in &plan.components {
        if let Some(s) = document.scenes.iter_mut().find(|s| s.id == *id) {
            s.is_component = true;
        }
    }
    document.scenes.push(plan.scene);
    Ok(plan.report)
}
