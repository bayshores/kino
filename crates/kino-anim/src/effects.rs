//! Effect catalog (all 68 effects), typed parameter schemas, effect animation evaluation,
//! and the 7 effect presets.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use kino_geom::expr::compile_expression;
use kino_schema::effects_catalog::EFFECT_CATALOG_JSON;
use kino_schema::{Animation, EffectAnimation, KeepStill, Layer, LayerType, MAX_TIME};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::AnimError;
use crate::behavior::behavior_offset;
use crate::easing::easing_at_or_linear;
use crate::evaluate::enabled_animations;
use crate::playback::resolve_playback;
use crate::still::held_at;

/// The 7 effect catalog groups in UI order.
pub const EFFECT_GROUPS: [&str; 7] = [
    "Distortion",
    "Post FX",
    "Utility",
    "Color",
    "Blur",
    "Light",
    "Generate",
];

/// Default peak position (share of window) for rise-and-return pulses.
pub const DEFAULT_PEAK: f64 = 0.35;
/// Value effects shorter than this default to `hold: false`.
pub const SHORT_EFFECT: f64 = 0.3;

const RELEASE_TOLERANCE: f64 = 1e-3;
const START_TOLERANCE: f64 = 1e-3;
const MAX_CURVE_POINTS: usize = 16;

/// Effect timing model (`value` replaces earlier same-key effects; `ranged` stacks).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EffectKind {
    Value,
    Ranged,
}

/// Typed effect parameter kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EffectParamType {
    Number,
    Enum,
    Boolean,
    Color,
    Curve,
    Lut,
    Expression,
}

fn default_true() -> bool {
    true
}

/// Typed parameter schema for one setting on a catalog effect.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectParamSchema {
    pub name: String,
    #[serde(rename = "type")]
    pub param_type: EffectParamType,
    pub label: String,
    pub default: Value,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub step: Option<f64>,
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub neutral: Option<f64>,
    #[serde(default)]
    pub initial: Option<Value>,
    #[serde(default)]
    pub has_initial: bool,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub integer: bool,
    #[serde(default = "default_true")]
    pub animatable: bool,
    #[serde(default)]
    pub created: bool,
    #[serde(default)]
    pub auto: bool,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub empty: bool,
    #[serde(default)]
    pub options: Vec<(String, String)>,
    #[serde(default)]
    pub inputs: Vec<String>,
}

/// One of the 68 catalog effect definitions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectDefinition {
    pub key: String,
    pub label: String,
    pub group: String,
    pub kind: EffectKind,
    #[serde(default)]
    pub duration: Option<f64>,
    pub easing: String,
    #[serde(default)]
    pub keep_still: Option<KeepStill>,
    pub parameters: Vec<EffectParamSchema>,
}

impl EffectDefinition {
    /// Looks up a parameter schema by name.
    pub fn param(&self, name: &str) -> Option<&EffectParamSchema> {
        self.parameters.iter().find(|p| p.name == name)
    }
}

struct CatalogStore {
    effects: Vec<EffectDefinition>,
    by_key: HashMap<String, usize>,
}

static CATALOG: OnceLock<CatalogStore> = OnceLock::new();

fn catalog() -> &'static CatalogStore {
    CATALOG.get_or_init(|| {
        let effects: Vec<EffectDefinition> =
            serde_json::from_str(EFFECT_CATALOG_JSON).expect("valid embedded effect catalog JSON");
        let by_key = effects
            .iter()
            .enumerate()
            .map(|(i, e)| (e.key.clone(), i))
            .collect();
        CatalogStore { effects, by_key }
    })
}

/// Returns all 68 effect definitions in catalog order.
pub fn effects() -> &'static [EffectDefinition] {
    &catalog().effects
}

/// Looks up an effect definition by its key (e.g. `"bulge"`, `"glow"`, `"color-grade"`).
pub fn effect_definition(key: &str) -> Result<&'static EffectDefinition, AnimError> {
    let store = catalog();
    store
        .by_key
        .get(key)
        .map(|&idx| &store.effects[idx])
        .ok_or_else(|| {
            AnimError::InvalidParameter(format!(
                "Unknown effect \"{key}\"; choose one of {} catalog effects",
                store.effects.len()
            ))
        })
}

/// The effect whose look an agent writes itself, as a GPU program.
pub const PROGRAM_EFFECT: &str = "program";

/// The definition of a `program` effect: its settings are the ones its own code declares.
pub fn program_definition(code: &str) -> Result<EffectDefinition, AnimError> {
    let header =
        kino_program::read_header(code).map_err(|e| AnimError::InvalidParameter(e.to_string()))?;
    let parameters = header
        .params
        .into_iter()
        .map(|param| {
            let (param_type, default, min, max) = match param.kind {
                kino_program::ParamKind::Number { min, max, default } => (
                    EffectParamType::Number,
                    json!(default),
                    Some(min),
                    Some(max),
                ),
                kino_program::ParamKind::Color { default } => {
                    let [r, g, b, _] = default.map(|v| (v * 255.0).round() as u8);
                    (
                        EffectParamType::Color,
                        json!(format!("#{r:02X}{g:02X}{b:02X}")),
                        None,
                        None,
                    )
                }
            };
            EffectParamSchema {
                label: param.name.clone(),
                name: param.name,
                param_type,
                default,
                min,
                max,
                step: None,
                unit: String::new(),
                neutral: None,
                initial: None,
                has_initial: false,
                optional: false,
                integer: false,
                animatable: true,
                created: false,
                auto: false,
                required: false,
                empty: false,
                options: Vec::new(),
                inputs: Vec::new(),
            }
        })
        .collect();
    Ok(EffectDefinition {
        key: PROGRAM_EFFECT.to_string(),
        label: "Program".to_string(),
        group: "Program".to_string(),
        kind: EffectKind::Ranged,
        duration: None,
        easing: "linear".to_string(),
        keep_still: Some(KeepStill::Both),
        parameters,
    })
}

/// The definition an effect animation plays by: the catalog's, or its own program's.
pub fn definition_of(
    operation: &EffectAnimation,
) -> Result<Cow<'static, EffectDefinition>, AnimError> {
    if operation.effect == PROGRAM_EFFECT {
        program_definition(operation.code.as_deref().unwrap_or_default()).map(Cow::Owned)
    } else {
        effect_definition(&operation.effect).map(Cow::Borrowed)
    }
}

/// Returns the default parameter values for `key` (non-optional fields only).
/// When `neutral` is `true`, uses `field.neutral` if defined.
pub fn effect_defaults(key: &str, neutral: bool) -> Result<BTreeMap<String, Value>, AnimError> {
    Ok(defaults_of(effect_definition(key)?, neutral))
}

fn defaults_of(def: &EffectDefinition, neutral: bool) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for field in &def.parameters {
        if field.optional {
            continue;
        }
        let val = if neutral {
            if let Some(n) = field.neutral {
                json!(n)
            } else {
                field.default.clone()
            }
        } else {
            field.default.clone()
        };
        out.insert(field.name.clone(), val);
    }
    out
}

/// Returns the initial (`from`) values for effects whose fields declare an `initial` value.
pub fn effect_initial_values(key: &str) -> Result<BTreeMap<String, Value>, AnimError> {
    Ok(initial_values_of(effect_definition(key)?))
}

fn initial_values_of(def: &EffectDefinition) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for field in &def.parameters {
        if field.has_initial
            && let Some(init) = &field.initial
        {
            out.insert(field.name.clone(), init.clone());
        }
    }
    out
}

/// True for multiplier parameters where `1` means unchanged (`0..=4`, default `1`).
pub fn is_unchanged_at_one(field: &EffectParamSchema) -> bool {
    field.param_type == EffectParamType::Number
        && field.default.as_f64() == Some(1.0)
        && field.min == Some(0.0)
        && field.max == Some(4.0)
}

/// Parses relative signed strings such as `"-0.7"` or `"+0.5 stop"` on `1 = unchanged` fields.
pub fn relative_setting(key: &str, name: &str, value: &Value) -> Option<(String, f64)> {
    let def = effect_definition(key).ok()?;
    let field = def.param(name)?;
    if !is_unchanged_at_one(field) {
        return None;
    }
    let text = value.as_str()?.trim();
    if !(text.starts_with('+') || text.starts_with('-')) {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let (num_str, is_stops) = if let Some(s) = lower.strip_suffix("stops") {
        (s.trim(), true)
    } else if let Some(s) = lower.strip_suffix("stop") {
        (s.trim(), true)
    } else {
        (lower.as_str(), false)
    };
    let amount: f64 = num_str.parse().ok()?;
    if !amount.is_finite() {
        return None;
    }
    let round4 = |n: f64| (n * 1e4).round() / 1e4;
    if !is_stops {
        return Some((name.to_string(), round4(1.0 + amount)));
    }
    if key == "color-grade" && name == "exposure" {
        return Some(("stops".to_string(), amount));
    }
    Some((name.to_string(), round4(2.0_f64.powf(amount))))
}

fn is_valid_hex_3_or_6(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'#') {
        return false;
    }
    let hex = &bytes[1..];
    (hex.len() == 3 || hex.len() == 6) && hex.iter().all(|b| b.is_ascii_hexdigit())
}

fn normalize_hex_3_or_6(s: &str) -> Result<String, AnimError> {
    if !is_valid_hex_3_or_6(s) {
        return Err(AnimError::InvalidParameter(
            "must be a 3 or 6 digit hex color".to_string(),
        ));
    }
    if s.len() == 4 {
        let mut out = String::with_capacity(7);
        out.push('#');
        for ch in s[1..].chars() {
            out.push(ch);
            out.push(ch);
        }
        Ok(out.to_ascii_uppercase())
    } else {
        Ok(s.to_ascii_uppercase())
    }
}

fn is_valid_lut_source(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("/api/media/") else {
        return false;
    };
    let Some(stem) = rest.strip_suffix(".cube") else {
        return false;
    };
    !stem.is_empty()
        && stem.len() <= 128
        && stem
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b'-')
}

fn normalize_curve_value(value: &Value, path: &str) -> Result<Value, AnimError> {
    let arr = value.as_array().ok_or_else(|| {
        AnimError::InvalidParameter(format!("{path} must be an array of [in, out] points"))
    })?;
    if arr.len() < 2 || arr.len() > MAX_CURVE_POINTS {
        return Err(AnimError::InvalidParameter(format!(
            "{path} must have 2 to {MAX_CURVE_POINTS} points"
        )));
    }
    let mut prev_x = -1.0_f64;
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let pair = item.as_array().ok_or_else(|| {
            AnimError::InvalidParameter(format!("{path}[{idx}] must be [input, output]"))
        })?;
        if pair.len() != 2 {
            return Err(AnimError::InvalidParameter(format!(
                "{path}[{idx}] must be [input, output]"
            )));
        }
        let x = pair[0].as_f64().ok_or_else(|| {
            AnimError::InvalidParameter(format!("{path}[{idx}][0] must be a finite number"))
        })?;
        let y = pair[1].as_f64().ok_or_else(|| {
            AnimError::InvalidParameter(format!("{path}[{idx}][1] must be a finite number"))
        })?;
        if !x.is_finite()
            || !y.is_finite()
            || !(0.0..=1.0).contains(&x)
            || !(0.0..=1.0).contains(&y)
        {
            return Err(AnimError::InvalidParameter(format!(
                "{path}[{idx}] values must be in 0..=1"
            )));
        }
        if x < prev_x {
            return Err(AnimError::InvalidParameter(format!(
                "{path}[{idx}] inputs must be non-decreasing"
            )));
        }
        prev_x = x;
        out.push(json!([x, y]));
    }
    Ok(Value::Array(out))
}

/// Validates and normalizes effect parameter values against the 68-effect catalog schema.
pub fn normalize_effect_parameters(
    key: &str,
    given: &BTreeMap<String, Value>,
    partial: bool,
) -> Result<BTreeMap<String, Value>, AnimError> {
    normalize_parameters_of(effect_definition(key)?, given, partial)
}

/// Validates and normalizes parameter values against one effect definition.
pub fn normalize_parameters_of(
    def: &EffectDefinition,
    given: &BTreeMap<String, Value>,
    partial: bool,
) -> Result<BTreeMap<String, Value>, AnimError> {
    let key = def.key.as_str();
    let mut resolved = BTreeMap::new();
    for (name, value) in given {
        if let Some((target_name, num)) = relative_setting(key, name, value) {
            resolved.insert(target_name, json!(num));
        } else {
            resolved.insert(name.clone(), value.clone());
        }
    }
    for name in resolved.keys() {
        if def.param(name).is_none() {
            if key == PROGRAM_EFFECT {
                return Err(AnimError::InvalidParameter(format!(
                    "the program declares no setting `{name}`; add a line `//! param {name} 0..1 = 0.5` to its code"
                )));
            }
            return Err(AnimError::InvalidParameter(format!(
                "parameters.{name} is not a parameter of {key}"
            )));
        }
    }
    let mut output = if partial {
        BTreeMap::new()
    } else {
        defaults_of(def, false)
    };

    for (name, value) in resolved {
        let field = def.param(&name).unwrap();
        let at = format!("parameters.{name}");
        if field.auto && value.as_str() == Some("auto") {
            output.insert(name, value);
            continue;
        }
        match field.param_type {
            EffectParamType::Number => {
                let n = value.as_f64().ok_or_else(|| {
                    AnimError::InvalidParameter(format!("{at} must be a finite number"))
                })?;
                let min = field.min.unwrap_or(f64::NEG_INFINITY);
                let max = field.max.unwrap_or(f64::INFINITY);
                if !n.is_finite() || n < min || n > max || (field.integer && n.fract() != 0.0) {
                    return Err(AnimError::InvalidParameter(format!(
                        "{at} must be {} from {min} to {max}",
                        if field.integer {
                            "an integer"
                        } else {
                            "a number"
                        }
                    )));
                }
                output.insert(name, json!(n));
            }
            EffectParamType::Boolean => {
                if !value.is_boolean() {
                    return Err(AnimError::InvalidParameter(format!(
                        "{at} must be true or false"
                    )));
                }
                output.insert(name, value);
            }
            EffectParamType::Enum => {
                let s = value.as_str().ok_or_else(|| {
                    AnimError::InvalidParameter(format!("{at} must be a valid option string"))
                })?;
                if !field.options.iter().any(|(opt, _)| opt == s) {
                    return Err(AnimError::InvalidParameter(format!(
                        "{at} has unsupported option \"{s}\""
                    )));
                }
                output.insert(name, value);
            }
            EffectParamType::Color => {
                let s = value.as_str().ok_or_else(|| {
                    AnimError::InvalidParameter(format!("{at} must be a 3 or 6 digit hex color"))
                })?;
                output.insert(name, Value::String(normalize_hex_3_or_6(s)?));
            }
            EffectParamType::Curve => {
                output.insert(name, normalize_curve_value(&value, &at)?);
            }
            EffectParamType::Lut => {
                let s = value.as_str().ok_or_else(|| {
                    AnimError::InvalidParameter(format!("{at} must be a .cube media path"))
                })?;
                if !is_valid_lut_source(s) {
                    return Err(AnimError::InvalidParameter(format!(
                        "{at} must be the src of an imported .cube file"
                    )));
                }
                output.insert(name, value);
            }
            EffectParamType::Expression => {
                let s = value.as_str().ok_or_else(|| {
                    AnimError::InvalidParameter(format!("{at} must be an expression string"))
                })?;
                if !(field.empty && s.trim().is_empty()) {
                    let inputs: Vec<&str> = field.inputs.iter().map(String::as_str).collect();
                    compile_expression(s, &inputs, 0.0)
                        .map_err(|e| AnimError::InvalidParameter(format!("{at}: {e}")))?;
                }
                output.insert(name, value);
            }
        }
    }

    if !partial {
        for field in &def.parameters {
            if field.required && output.get(&field.name).is_none_or(|v| v.is_null()) {
                return Err(AnimError::InvalidParameter(format!(
                    "parameters.{} is required",
                    field.name
                )));
            }
        }
    }
    Ok(output)
}

/// True when a value effect has a resting value (`neutral`) that draws nothing.
pub fn rests_at_zero(key: &str) -> Result<bool, AnimError> {
    let def = effect_definition(key)?;
    Ok(def.kind == EffectKind::Value && def.parameters.iter().any(|p| p.neutral.is_some()))
}

/// One active evaluated effect in a layer's effect stack at a given timestamp.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvaluatedEffect {
    pub operation_id: String,
    pub effect: String,
    pub kind: EffectKind,
    pub parameters: BTreeMap<String, Value>,
    pub time: f64,
    pub progress: f64,
    /// The GPU program to run, for effect `program`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<Box<ProgramCall>>,
}

/// What a `program` effect runs: its code, the layers it reads and how long it plays.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgramCall {
    pub code: String,
    pub inputs: BTreeMap<String, String>,
    /// The lists of numbers it reads, by their names in the code.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub data: BTreeMap<String, String>,
    /// The 3D model files it reads, by their names in the code.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub models: BTreeMap<String, String>,
    /// Scene seconds it starts at, and how long it runs.
    pub start: f64,
    pub duration: f64,
}

fn pulse_share(peak: Option<f64>, share: f64) -> f64 {
    match peak {
        None => share,
        Some(p) => {
            if share <= p {
                share / p
            } else {
                (1.0 - share) / (1.0 - p)
            }
        }
    }
}

fn color_at(from: &str, to: &str, progress: f64) -> String {
    let parse_byte = |hex: &str, offset: usize| -> f64 {
        hex.get(offset..offset + 2)
            .and_then(|s| u8::from_str_radix(s, 16).ok())
            .unwrap_or(0) as f64
    };
    let r = (parse_byte(from, 1) + (parse_byte(to, 1) - parse_byte(from, 1)) * progress)
        .clamp(0.0, 255.0)
        .round() as u8;
    let g = (parse_byte(from, 3) + (parse_byte(to, 3) - parse_byte(from, 3)) * progress)
        .clamp(0.0, 255.0)
        .round() as u8;
    let b = (parse_byte(from, 5) + (parse_byte(to, 5) - parse_byte(from, 5)) * progress)
        .clamp(0.0, 255.0)
        .round() as u8;
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn parameters_at(
    effect: &EffectDefinition,
    from: &BTreeMap<String, Value>,
    to: &BTreeMap<String, Value>,
    progress: f64,
) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for field in &effect.parameters {
        if field.optional && !from.contains_key(&field.name) && !to.contains_key(&field.name) {
            continue;
        }
        let a = from
            .get(&field.name)
            .or_else(|| to.get(&field.name))
            .unwrap_or(&field.default);
        let b = to.get(&field.name).unwrap_or(&field.default);

        if field.auto && (a.as_str() == Some("auto") || b.as_str() == Some("auto")) {
            out.insert(
                field.name.clone(),
                if progress < 0.5 { a.clone() } else { b.clone() },
            );
            continue;
        }
        match field.param_type {
            EffectParamType::Number => {
                if let (Some(fa), Some(fb)) = (a.as_f64(), b.as_f64()) {
                    let min = field.min.unwrap_or(f64::NEG_INFINITY);
                    let max = field.max.unwrap_or(f64::INFINITY);
                    let value = (fa + (fb - fa) * progress).clamp(min, max);
                    let final_v = if field.integer { value.round() } else { value };
                    out.insert(field.name.clone(), json!(final_v));
                } else {
                    out.insert(
                        field.name.clone(),
                        if progress < 0.5 { a.clone() } else { b.clone() },
                    );
                }
            }
            EffectParamType::Color => {
                if let (Some(sa), Some(sb)) = (a.as_str(), b.as_str()) {
                    out.insert(
                        field.name.clone(),
                        Value::String(color_at(sa, sb, progress)),
                    );
                } else {
                    out.insert(
                        field.name.clone(),
                        if progress < 0.5 { a.clone() } else { b.clone() },
                    );
                }
            }
            EffectParamType::Curve => {
                if progress > 0.0
                    && progress < 1.0
                    && let (Some(aa), Some(bb)) = (a.as_array(), b.as_array())
                    && aa.len() == bb.len()
                {
                    let mut pts = Vec::with_capacity(aa.len());
                    for (pa, pb) in aa.iter().zip(bb.iter()) {
                        let x0 = pa.get(0).and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let y0 = pa.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let x1 = pb.get(0).and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let y1 = pb.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0);
                        pts.push(json!([
                            (x0 + (x1 - x0) * progress).clamp(0.0, 1.0),
                            (y0 + (y1 - y0) * progress).clamp(0.0, 1.0)
                        ]));
                    }
                    out.insert(field.name.clone(), Value::Array(pts));
                    continue;
                }
                out.insert(
                    field.name.clone(),
                    if progress < 0.5 { a.clone() } else { b.clone() },
                );
            }
            _ => {
                out.insert(
                    field.name.clone(),
                    if progress < 0.5 { a.clone() } else { b.clone() },
                );
            }
        }
    }
    out
}

fn sample_effect(
    operation: &EffectAnimation,
    effect: &EffectDefinition,
    from: &BTreeMap<String, Value>,
    time: f64,
) -> EvaluatedEffect {
    let dur = operation.duration.max(1e-12);
    let ran = (time - operation.start).max(0.0);
    let seconds = ran.min(operation.duration);
    let share = pulse_share(operation.peak, seconds / dur);
    let progress = easing_at_or_linear(Some(&operation.easing), share, operation.intensity);
    let mut parameters = parameters_at(effect, from, &operation.to, progress);
    if let Some(behavior) = &operation.behavior {
        for field in &effect.parameters {
            if field.param_type != EffectParamType::Number {
                continue;
            }
            let Some(val) = parameters.get(&field.name).and_then(|v| v.as_f64()) else {
                continue;
            };
            let offset = behavior_offset(Some(behavior), &field.name, seconds, operation.duration);
            if offset != 0.0 {
                let min = field.min.unwrap_or(f64::NEG_INFINITY);
                let max = field.max.unwrap_or(f64::INFINITY);
                let clamped = (val + offset).clamp(min, max);
                let next = if field.integer {
                    clamped.round()
                } else {
                    clamped
                };
                parameters.insert(field.name.clone(), json!(next));
            }
        }
    }
    EvaluatedEffect {
        operation_id: operation.id.clone(),
        effect: effect.key.clone(),
        kind: effect.kind,
        parameters,
        time: if runs_on(operation) { ran } else { seconds },
        progress,
        program: operation.code.as_ref().map(|code| {
            Box::new(ProgramCall {
                code: code.clone(),
                inputs: operation.inputs.clone(),
                data: operation.data.clone(),
                models: operation.models.clone(),
                start: operation.start,
                duration: operation.duration,
            })
        }),
    }
}

fn effect_is_released(operation: &EffectAnimation, clock: f64) -> bool {
    let hold_false = operation.extra.get("hold").and_then(|v| v.as_bool()) == Some(false);
    hold_false && clock >= operation.start + operation.duration - RELEASE_TOLERANCE
}

/// Whether a program stays on after its duration (`hold: true`): its settings keep their last
/// values and `progress` stays 1, while its clock runs on.
pub fn runs_on(operation: &EffectAnimation) -> bool {
    operation.code.is_some() && operation.extra.get("hold") == Some(&Value::Bool(true))
}

/// Evaluates the active effect stack of `layer` at scene `time`.
pub fn effects_at(layer: &Layer, time: f64) -> Result<Vec<EvaluatedEffect>, AnimError> {
    if !time.is_finite() {
        return Err(AnimError::InvalidParameter(
            "Effect time must be a finite number".to_string(),
        ));
    }
    let playback = resolve_playback(layer, time);
    if !playback.visible || layer.layer_type == LayerType::Audio {
        return Ok(Vec::new());
    }
    let clock = playback.time;
    let enabled = enabled_animations(&layer.animations)?;
    let mut ordered: Vec<(usize, EffectAnimation)> = enabled
        .into_iter()
        .enumerate()
        .filter_map(|(index, anim)| match anim {
            Animation::Effect(fx) => Some((index, fx)),
            _ => None,
        })
        .collect();
    ordered.sort_by(|a, b| a.1.start.total_cmp(&b.1.start).then(a.0.cmp(&b.0)));

    struct PrevValue {
        operation: EffectAnimation,
        from: BTreeMap<String, Value>,
        active_index: usize,
    }
    let mut previous: HashMap<String, PrevValue> = HashMap::new();
    let mut active: Vec<Option<EvaluatedEffect>> = Vec::new();

    for (_, operation) in ordered {
        let effect = definition_of(&operation)?;
        let effect = effect.as_ref();
        if effect.kind == EffectKind::Value {
            if clock < operation.start - START_TOLERANCE {
                continue;
            }
            let baseline = match previous.get(&effect.key) {
                Some(earlier) if !effect_is_released(&earlier.operation, operation.start) => {
                    sample_effect(&earlier.operation, effect, &earlier.from, operation.start)
                        .parameters
                }
                _ => effect_defaults(&effect.key, true)?,
            };
            let mut from = baseline;
            if let Some(op_from) = &operation.from {
                for (k, v) in op_from {
                    from.insert(k.clone(), v.clone());
                }
            }
            if let Some(earlier) = previous.get(&effect.key) {
                active[earlier.active_index] = None;
            }
            let active_index = active.len();
            let sampled = if effect_is_released(&operation, clock) {
                None
            } else {
                Some(sample_effect(&operation, effect, &from, clock))
            };
            previous.insert(
                effect.key.clone(),
                PrevValue {
                    operation,
                    from,
                    active_index,
                },
            );
            active.push(sampled);
        } else {
            let hold = operation.keep_still.unwrap_or(KeepStill::Both);
            if clock < operation.start - START_TOLERANCE
                && !matches!(hold, KeepStill::Start | KeepStill::Both)
            {
                continue;
            }
            if clock >= operation.start + operation.duration
                && !matches!(hold, KeepStill::End | KeepStill::Both)
                && !runs_on(&operation)
            {
                continue;
            }
            let mut from = operation.to.clone();
            if let Some(op_from) = &operation.from {
                for (k, v) in op_from {
                    from.insert(k.clone(), v.clone());
                }
            }
            let clock = held_at(&operation).unwrap_or(clock);
            active.push(Some(sample_effect(&operation, effect, &from, clock)));
        }
    }

    Ok(active.into_iter().flatten().collect())
}

/// Creates a new `EffectAnimation` with catalog defaults.
pub fn create_effect_animation(
    key: &str,
    layer: &Layer,
    start: f64,
    scene_duration: f64,
    id: impl Into<String>,
    parameters: &BTreeMap<String, Value>,
) -> Result<EffectAnimation, AnimError> {
    let effect = effect_definition(key)?;
    if layer.layer_type == LayerType::Audio {
        return Err(AnimError::InvalidParameter(
            "Effects need a layer that is drawn".to_string(),
        ));
    }
    let scene_dur = if scene_duration.is_finite() {
        scene_duration.clamp(0.001, MAX_TIME)
    } else {
        4.0
    };
    if !start.is_finite() || start < 0.0 {
        return Err(AnimError::InvalidParameter(
            "Effect start must be a finite nonnegative number".to_string(),
        ));
    }
    create_effect_from(effect, start, scene_dur, id.into(), parameters)
}

/// Creates a `program` effect that covers the scene, with the settings its code declares.
pub fn create_program_animation(
    code: &str,
    inputs: BTreeMap<String, String>,
    layer: &Layer,
    scene_duration: f64,
    id: impl Into<String>,
    parameters: &BTreeMap<String, Value>,
) -> Result<EffectAnimation, AnimError> {
    if layer.layer_type == LayerType::Audio {
        return Err(AnimError::InvalidParameter(
            "Effects need a layer that is drawn".to_string(),
        ));
    }
    let mut made = create_effect_from(
        &program_definition(code)?,
        0.0,
        scene_duration.clamp(0.001, MAX_TIME),
        id.into(),
        parameters,
    )?;
    made.code = Some(code.to_string());
    made.inputs = inputs;
    Ok(made)
}

/// Creates the change from the shot `inputs` names as `from_shot` to `incoming`, which carries it.
/// It plays only from `start` until `duration` later.
pub fn create_transition_animation(
    code: &str,
    inputs: BTreeMap<String, String>,
    incoming: &Layer,
    (start, duration): (f64, f64),
    id: impl Into<String>,
    parameters: &BTreeMap<String, Value>,
) -> Result<EffectAnimation, AnimError> {
    let header =
        kino_program::check(code).map_err(|e| AnimError::InvalidParameter(e.to_string()))?;
    if !header.shots {
        return Err(AnimError::InvalidParameter(
            "a transition's code reads from_shot(uv) and to_shot(uv), the two pictures it joins (a scatter sets d.shot; a bend of both says `//! transition`)"
                .to_string(),
        ));
    }
    let mut made = create_program_animation(code, inputs, incoming, duration, id, parameters)?;
    made.name = "Transition".to_string();
    made.start = start;
    made.keep_still = Some(KeepStill::Off);
    Ok(made)
}

/// The 3D model files a program's `models` name (`{bust: "/api/media/<file>"}`); a null is left out.
pub fn program_models(given: Option<&Value>) -> Result<BTreeMap<String, String>, String> {
    let Some(given) = given.filter(|v| !v.is_null()) else {
        return Ok(BTreeMap::new());
    };
    let given = given
        .as_object()
        .ok_or("models is an object: {\"<model name>\": \"<media>\"}.")?;
    (given.iter().filter(|(_, file)| !file.is_null()))
        .map(|(name, file)| match file.as_str() {
            Some(src) if src.starts_with("/api/media/") => Ok((name.clone(), src.to_string())),
            _ => Err(format!(
                "models.{name}: {file} is not a 3D model in this project's media."
            )),
        })
        .collect()
}

fn create_effect_from(
    effect: &EffectDefinition,
    start: f64,
    scene_dur: f64,
    id: String,
    parameters: &BTreeMap<String, Value>,
) -> Result<EffectAnimation, AnimError> {
    let from = initial_values_of(effect);
    let at = if effect.kind == EffectKind::Ranged {
        0.0
    } else {
        start.min((scene_dur - 0.001).max(0.0))
    };
    let mut to = normalize_parameters_of(effect, parameters, false)?;
    for field in &effect.parameters {
        if field.created && !to.contains_key(&field.name) {
            to.insert(field.name.clone(), field.default.clone());
        }
    }
    let duration = if effect.kind == EffectKind::Ranged {
        scene_dur
    } else {
        effect
            .duration
            .unwrap_or(0.8)
            .min((scene_dur - at).max(0.001))
    };
    Ok(EffectAnimation {
        id,
        name: effect.label.clone(),
        effect: effect.key.clone(),
        start: at,
        duration,
        easing: kino_schema::EasingSpec::Named(effect.easing.clone()),
        intensity: None,
        from: if from.is_empty() { None } else { Some(from) },
        to,
        code: None,
        inputs: BTreeMap::new(),
        data: BTreeMap::new(),
        models: BTreeMap::new(),
        keep_still: if effect.kind == EffectKind::Ranged {
            Some(effect.keep_still.unwrap_or(KeepStill::Both))
        } else {
            None
        },
        behavior: None,
        peak: None,
        return_duration: None,
        enabled: None,
        extra: BTreeMap::new(),
    })
}

// ---- 7 Effect Presets ----

/// Field schema for one parameter of an effect preset (`dissolve`, `pixel`, etc.).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectPresetField {
    pub name: String,
    pub label: String,
    pub is_enum: bool,
    pub default: Value,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub unit: String,
    pub integer: bool,
    pub options: Vec<(String, String)>,
}

/// One of the 7 built-in effect presets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectPresetDefinition {
    pub id: String,
    pub name: String,
    pub group: String,
    pub easing: String,
    pub duration: f64,
    pub fields: Vec<EffectPresetField>,
    pub parameters: BTreeMap<String, Value>,
}

#[allow(clippy::too_many_arguments)]
fn num_field(
    name: &str,
    label: &str,
    default: f64,
    min: f64,
    max: f64,
    step: f64,
    unit: &str,
    integer: bool,
) -> EffectPresetField {
    EffectPresetField {
        name: name.to_string(),
        label: label.to_string(),
        is_enum: false,
        default: json!(default),
        min: Some(min),
        max: Some(max),
        step: Some(step),
        unit: unit.to_string(),
        integer,
        options: Vec::new(),
    }
}

fn variant_field() -> EffectPresetField {
    num_field(
        "variant",
        "Variant",
        2.0,
        -2_147_483_648.0,
        2_147_483_647.0,
        1.0,
        "",
        true,
    )
}

fn choice_field(
    name: &str,
    label: &str,
    default: &str,
    options: &[(&str, &str)],
) -> EffectPresetField {
    EffectPresetField {
        name: name.to_string(),
        label: label.to_string(),
        is_enum: true,
        default: Value::String(default.to_string()),
        min: None,
        max: None,
        step: None,
        unit: String::new(),
        integer: false,
        options: options
            .iter()
            .map(|(v, l)| ((*v).to_string(), (*l).to_string()))
            .collect(),
    }
}

fn make_effect_preset(
    id: &str,
    name: &str,
    easing: &str,
    fields: Vec<EffectPresetField>,
) -> EffectPresetDefinition {
    let parameters = fields
        .iter()
        .map(|f| (f.name.clone(), f.default.clone()))
        .collect();
    EffectPresetDefinition {
        id: id.to_string(),
        name: name.to_string(),
        group: "Effects".to_string(),
        easing: easing.to_string(),
        duration: 1.0,
        fields,
        parameters,
    }
}

static EFFECT_PRESETS: OnceLock<Vec<EffectPresetDefinition>> = OnceLock::new();

/// Returns all 7 effect preset definitions.
pub fn effect_presets() -> &'static [EffectPresetDefinition] {
    EFFECT_PRESETS.get_or_init(|| {
        let directions = &[
            ("up", "Up"),
            ("down", "Down"),
            ("left", "Left"),
            ("right", "Right"),
        ];
        vec![
            make_effect_preset(
                "dissolve",
                "Dissolve",
                "linear",
                vec![
                    num_field("scale", "Scale", 10.0, 1.0, 100.0, 1.0, "px", false),
                    num_field("sharpness", "Sharpness", 100.0, 0.0, 100.0, 1.0, "%", false),
                    variant_field(),
                ],
            ),
            make_effect_preset(
                "pixel",
                "Pixel",
                "linear",
                vec![
                    num_field(
                        "pixelSize",
                        "Pixel Size",
                        40.0,
                        1.0,
                        256.0,
                        1.0,
                        "px",
                        false,
                    ),
                    variant_field(),
                ],
            ),
            make_effect_preset(
                "pixel-wipe",
                "Pixel Wipe",
                "ease-in",
                vec![
                    choice_field("direction", "Direction", "right", directions),
                    num_field("scale", "Scale", 34.0, 1.0, 256.0, 1.0, "px", false),
                    num_field("spread", "Spread", 25.0, 0.0, 512.0, 1.0, "px", false),
                    variant_field(),
                ],
            ),
            make_effect_preset(
                "luma-reveal",
                "Luma Reveal",
                "ease-in",
                vec![
                    num_field("sharpness", "Sharpness", 90.0, 0.0, 100.0, 1.0, "%", false),
                    choice_field(
                        "direction",
                        "Reveal",
                        "light-to-dark",
                        &[
                            ("light-to-dark", "Light -> Dark"),
                            ("dark-to-light", "Dark -> Light"),
                        ],
                    ),
                ],
            ),
            make_effect_preset(
                "glitch",
                "Glitch",
                "ease-in",
                vec![
                    num_field(
                        "sliceSize",
                        "Slice size",
                        30.0,
                        1.0,
                        256.0,
                        1.0,
                        "px",
                        false,
                    ),
                    num_field("speed", "Speed", 65.0, 0.0, 100.0, 1.0, "%", false),
                    num_field(
                        "colorShift",
                        "Color shift",
                        40.0,
                        0.0,
                        100.0,
                        1.0,
                        "%",
                        false,
                    ),
                    variant_field(),
                ],
            ),
            make_effect_preset(
                "barrel",
                "Barrel",
                "ease-in",
                vec![
                    num_field("intensity", "Intensity", 0.5, 0.0, 2.0, 0.05, "", false),
                    choice_field(
                        "direction",
                        "Direction",
                        "inward",
                        &[("inward", "Inward"), ("outward", "Outward")],
                    ),
                ],
            ),
            make_effect_preset(
                "film-roll",
                "Film Roll",
                "natural",
                vec![
                    choice_field("direction", "Direction", "up", directions),
                    num_field("copies", "Copies", 6.0, 1.0, 12.0, 1.0, "", true),
                    num_field(
                        "motionBlur",
                        "Motion Blur",
                        50.0,
                        0.0,
                        100.0,
                        1.0,
                        "%",
                        false,
                    ),
                    num_field("stretch", "Stretch", 50.0, 0.0, 100.0, 1.0, "%", false),
                ],
            ),
        ]
    })
}

/// Looks up one of the 7 effect presets by ID.
pub fn effect_preset_definition(id: &str) -> Option<&'static EffectPresetDefinition> {
    effect_presets().iter().find(|p| p.id == id)
}

/// True when `id` is one of the 7 effect preset IDs.
pub fn is_effect_preset(id: &str) -> bool {
    effect_preset_definition(id).is_some()
}

/// Validates and fills defaults for an effect preset's parameters.
pub fn normalize_effect_preset_parameters(
    id: &str,
    values: &BTreeMap<String, Value>,
) -> Result<BTreeMap<String, Value>, AnimError> {
    let def = effect_preset_definition(id)
        .ok_or_else(|| AnimError::InvalidParameter(format!("Unknown effect preset {id}")))?;
    let mut result = def.parameters.clone();
    for (key, value) in values {
        let field = def.fields.iter().find(|f| f.name == *key).ok_or_else(|| {
            AnimError::InvalidParameter(format!("Unknown {id} preset parameter {key}"))
        })?;
        if field.is_enum {
            let s = value.as_str().ok_or_else(|| {
                AnimError::InvalidParameter(format!("{key} must be an enum option string"))
            })?;
            if !field.options.iter().any(|(opt, _)| opt == s) {
                return Err(AnimError::InvalidParameter(format!(
                    "{key} has invalid option \"{s}\""
                )));
            }
        } else {
            let n = value.as_f64().ok_or_else(|| {
                AnimError::InvalidParameter(format!("{key} must be a finite number"))
            })?;
            let min = field.min.unwrap_or(f64::NEG_INFINITY);
            let max = field.max.unwrap_or(f64::INFINITY);
            if !n.is_finite() || n < min || n > max || (field.integer && n.fract() != 0.0) {
                return Err(AnimError::InvalidParameter(format!(
                    "{key} must be {} from {min} to {max}",
                    if field.integer {
                        "an integer"
                    } else {
                        "a number"
                    }
                )));
            }
        }
        result.insert(key.clone(), value.clone());
    }
    Ok(result)
}

/// Points the programs in `animations` at the copies of the layers they read; `copy_of` gives
/// `None` for a layer that was not copied.
pub fn relink_inputs(animations: &mut [Animation], copy_of: &dyn Fn(&str) -> Option<String>) {
    for animation in animations {
        match animation {
            Animation::Effect(effect) => {
                for id in effect.inputs.values_mut() {
                    if let Some(copy) = copy_of(id) {
                        *id = copy;
                    }
                }
            }
            Animation::Composed(group) => relink_inputs(&mut group.animations, copy_of),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_contains_all_68_effects_and_7_presets() {
        assert_eq!(effects().len(), 68);
        assert_eq!(effect_presets().len(), 7);
        assert!(effect_definition("bulge").is_ok());
        assert!(effect_definition("mosaic").is_ok());
        assert!(effect_definition("rim-light").is_ok());
        assert!(effect_definition("color-grade").is_ok());
        assert!(is_effect_preset("dissolve"));
        assert!(is_effect_preset("film-roll"));
    }

    #[test]
    fn effect_defaults_and_relative_settings() {
        let bulge_neutral = effect_defaults("bulge", true).unwrap();
        assert_eq!(
            bulge_neutral.get("amount").and_then(|v| v.as_f64()),
            Some(0.0)
        );

        let mut given = BTreeMap::new();
        given.insert(
            "exposure".to_string(),
            Value::String("+0.5 stop".to_string()),
        );
        let norm = normalize_effect_parameters("color-grade", &given, false).unwrap();
        assert_eq!(norm.get("stops").and_then(|v| v.as_f64()), Some(0.5));
    }

    /// Opening a document fills in an effect's settings from this catalog, never from a copy that
    /// still lists settings the catalog dropped.
    #[test]
    fn a_loaded_effect_gets_the_defaults_of_the_catalog() {
        let mut layer = kino_schema::create_layer_with_id(LayerType::Rectangle, "box");
        for effect in effects() {
            let animation = json!({
                "kind": "effect", "id": effect.key, "name": effect.label, "effect": effect.key,
                "start": 0.0, "duration": 1.0, "easing": "linear", "to": {}
            });
            layer
                .animations
                .push(serde_json::from_value(animation).unwrap());
        }
        let mut document = kino_schema::create_document();
        document.scenes[0].layers = vec![layer];
        let raw = serde_json::to_value(&document).unwrap();
        let loaded = kino_schema::parse_document_value(raw).unwrap();
        for (effect, animation) in effects().iter().zip(&loaded.scenes[0].layers[0].animations) {
            let Animation::Effect(animation) = animation else {
                panic!("{} is no effect", effect.key);
            };
            let settings: BTreeMap<String, Value> = animation.to.clone().into_iter().collect();
            assert_eq!(
                settings,
                effect_defaults(&effect.key, false).unwrap(),
                "{}",
                effect.key
            );
        }
    }
}
