//! Parametric GPU effect dispatch covering ALL 68 catalog effects + 7 effect presets, plus
//! deterministic particle rendering (`embers`, `sparks`, `snow`, `dust`, `rain`, `streaks`,
//! `bokeh`, `fog`, `light-leaks`) and `field` expression grid evaluation.

use std::collections::BTreeMap;

use bytemuck::{Pod, Zeroable};
use kino_anim::EvaluatedEffect;
use kino_geom::expr::compile_expression;
use kino_geom::paint::parse_css_color;
use kino_geom::prng::Mulberry32;
use serde_json::Value;

use crate::lut::build_curves_lut_256;

/// Uniform buffer layout matching `EffectUniforms` in `shaders.wgsl`.
#[repr(C)]
#[derive(Debug, Copy, Clone, Pod, Zeroable)]
pub struct EffectUniforms {
    pub header: [f32; 4],
    pub meta: [f32; 4],
    pub p0: [f32; 4],
    pub p1: [f32; 4],
    pub p2: [f32; 4],
    pub p3: [f32; 4],
    pub c0: [f32; 4],
    pub c1: [f32; 4],
    pub c2: [f32; 4],
    pub lut_domain_min: [f32; 4],
    pub lut_domain_max: [f32; 4],
    /// Canvas UV bounds of the owning layer `[min_u, min_v, max_u, max_v]`.
    pub box_uv: [f32; 4],
}

impl Default for EffectUniforms {
    fn default() -> Self {
        Self {
            header: [0.0, 1.0, 0.0, 0.0],
            meta: [1.0, 1.0, 0.0, 0.0],
            p0: [0.0; 4],
            p1: [0.0; 4],
            p2: [0.0; 4],
            p3: [0.0; 4],
            c0: [1.0; 4],
            c1: [1.0; 4],
            c2: [1.0; 4],
            lut_domain_min: [0.0, 0.0, 0.0, 0.0],
            lut_domain_max: [1.0, 1.0, 1.0, 1.0],
            box_uv: [0.0, 0.0, 1.0, 1.0],
        }
    }
}

/// Auxiliary input prepared before running an effect shader pass.
#[derive(Debug, Clone)]
pub enum EffectAuxPlan {
    None,
    /// Blur the source layer with `sigma_px` (and optional `passes` for glow).
    BlurSource {
        sigma_px: f32,
        passes: u32,
    },
    /// Upload a 256x1 RGBA8 curve LUT texture.
    CurvesLut256(Vec<u8>),
    /// Bind a 3D LUT texture from `LutCache` by key (e.g. `.cube` path or `look:<name>`).
    Lut3dKey(String),
    /// Upload a pre-evaluated `grid x grid` RGBA8 field texture from `kino_geom::expr`.
    FieldGrid {
        size: u32,
        rgba: Vec<u8>,
    },
    /// Composite deterministic particles (`embers`, `sparks`, `snow`, `dust`, `rain`, `streaks`, `bokeh`, `fog`, `light-leaks`).
    ParticlesOverlay {
        rgba: Vec<u8>,
        width: u32,
        height: u32,
        additive: bool,
    },
    /// Temporal echo effect (composited by `GpuCompositor` over prior time samples).
    EchoTrail {
        count: u32,
        every_s: f64,
        decay: f32,
        mode: u32,
        tint: [f32; 4],
    },
}

/// Complete compiled GPU execution plan for one evaluated effect or effect preset.
#[derive(Debug, Clone)]
pub struct CompiledEffectPass {
    pub effect_key: String,
    pub uniforms: EffectUniforms,
    pub aux: EffectAuxPlan,
}

/// Lists all 68 catalog effect keys and 7 effect preset IDs supported by this module.
pub const ALL_SUPPORTED_EFFECT_KEYS: [&str; 68] = [
    "bulge",
    "displacement",
    "fluid-warp",
    "fluted-glass",
    "noise-warp",
    "ripple",
    "twirl",
    "dithering",
    "dot-grid",
    "duotone",
    "luma-highlight",
    "noise-mask",
    "pixelate",
    "threshold-color",
    "tritone",
    "rgb-shift",
    "edge-lines",
    "grain",
    "vignette",
    "speed-lines",
    "impact-lines",
    "film-burn",
    "invert",
    "lightning",
    "3d-orbit",
    "card-flip",
    "color-grade",
    "color-remover",
    "grid-scroll-x",
    "grid-scroll-y",
    "inward-echoes",
    "noise-tile",
    "radial-repeat-blur",
    "wiggle",
    "deblock",
    "sharpen",
    "deband",
    "echo",
    "embers",
    "sparks",
    "snow",
    "dust",
    "rain",
    "streaks",
    "bokeh",
    "fog",
    "light-leaks",
    "curves",
    "lut",
    "hue-saturation",
    "white-balance",
    "color-wheels",
    "keep-color",
    "color-ranges",
    "color-look",
    "directional-blur",
    "zoom-blur",
    "spin-blur",
    "focus-band",
    "edge-fill",
    "mirror",
    "kaleidoscope",
    "field",
    "glow",
    "light-rays",
    "lens-flare",
    "rim-light",
    "mosaic",
];

pub const ALL_SUPPORTED_PRESET_KEYS: [&str; 7] = [
    "dissolve",
    "pixel",
    "pixel-wipe",
    "luma-reveal",
    "glitch",
    "barrel",
    "film-roll",
];

fn num(params: &BTreeMap<String, Value>, key: &str, default: f32) -> f32 {
    params
        .get(key)
        .and_then(|v| v.as_f64())
        .map_or(default, |n| n as f32)
}

fn boolean(params: &BTreeMap<String, Value>, key: &str, default: bool) -> bool {
    params.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
}

fn string<'a>(params: &'a BTreeMap<String, Value>, key: &str, default: &'a str) -> &'a str {
    params.get(key).and_then(|v| v.as_str()).unwrap_or(default)
}

fn color4(params: &BTreeMap<String, Value>, key: &str, default: &str) -> [f32; 4] {
    let raw = string(params, key, default);
    let css = if raw == "auto" { default } else { raw };
    if let Some(c) = parse_css_color(css) {
        [
            f32::from(c.r) / 255.0,
            f32::from(c.g) / 255.0,
            f32::from(c.b) / 255.0,
            f32::from(c.a) / 255.0,
        ]
    } else {
        [1.0, 1.0, 1.0, 1.0]
    }
}

const SKIN: &str = "#E0A080";

/// The color a duotone or tritone leaves alone: its hue (0 to 1), how far from it still counts
/// (degrees), and how much of it stays (0 is none).
fn kept_color(params: &BTreeMap<String, Value>) -> [f32; 4] {
    let color = match string(params, "keep", "none") {
        "skin" => color4(&BTreeMap::new(), "", SKIN),
        "color" => color4(params, "keepColor", SKIN),
        _ => return [0.0; 4],
    };
    let reach = match num(params, "keepRange", 0.0) {
        range if range > 0.0 => range,
        _ => 25.0,
    };
    [hue_of(color), reach, num(params, "keepAmount", 0.6), 0.0]
}

/// Hue of a color, 0 to 1.
fn hue_of([r, g, b, _]: [f32; 4]) -> f32 {
    let (high, low) = (r.max(g).max(b), r.min(g).min(b));
    let span = high - low;
    if span <= 0.0 {
        return 0.0;
    }
    let sixths = if high == r {
        (g - b) / span
    } else if high == g {
        2.0 + (b - r) / span
    } else {
        4.0 + (r - g) / span
    };
    (sixths / 6.0).rem_euclid(1.0)
}

/// The number `blend_rgb` in `shaders.wgsl` knows a blend by.
fn blend_number(params: &BTreeMap<String, Value>) -> f32 {
    match string(params, "blend", "normal") {
        "multiply" => 2.0,
        "screen" => 3.0,
        "overlay" => 4.0,
        "difference" => 11.0,
        _ => 0.0,
    }
}

fn on_off(params: &BTreeMap<String, Value>, key: &str, default: bool) -> f32 {
    f32::from(u8::from(boolean(params, key, default)))
}

fn parse_curve_points(params: &BTreeMap<String, Value>, key: &str) -> Vec<[f64; 2]> {
    let Some(arr) = params.get(key).and_then(|v| v.as_array()) else {
        return vec![[0.0, 0.0], [1.0, 1.0]];
    };
    let pts: Vec<[f64; 2]> = arr
        .iter()
        .filter_map(|p| {
            let pair = p.as_array()?;
            Some([pair.first()?.as_f64()?, pair.get(1)?.as_f64()?])
        })
        .collect();
    if pts.len() >= 2 {
        pts
    } else {
        vec![[0.0, 0.0], [1.0, 1.0]]
    }
}

/// Compiles one evaluated catalog effect into a GPU shader uniform packet + auxiliary pass plan.
pub fn compile_effect(fx: &EvaluatedEffect, width: u32, height: u32) -> CompiledEffectPass {
    let p = &fx.parameters;
    let mix = num(p, "mix", 1.0).clamp(0.0, 1.0);
    let seed = num(p, "seed", 1.0);
    let mut u = EffectUniforms {
        header: [0.0, mix, fx.time as f32, fx.progress as f32],
        meta: [width.max(1) as f32, height.max(1) as f32, seed, 0.0],
        ..EffectUniforms::default()
    };
    let mut aux = EffectAuxPlan::None;

    match fx.effect.as_str() {
        // ---- Distortion ----
        "bulge" => {
            u.header[0] = 1.0;
            u.p0 = [
                num(p, "amount", 1.0),
                num(p, "k2", 0.0),
                num(p, "dispersion", num(p, "chromatic", 0.0)),
                num(p, "zoom", 1.0),
            ];
        }
        "lens-distortion" => {
            u.header[0] = 1.0;
            u.p0 = [
                num(p, "k1", num(p, "amount", 0.25)),
                num(p, "k2", 0.05),
                num(p, "dispersion", num(p, "chromatic", 0.015)),
                num(p, "zoom", 1.0),
            ];
        }
        "displacement" => {
            u.header[0] = 2.0;
            let dir = match string(p, "direction", "horizontal") {
                "vertical" => 1.0,
                "both" => 2.0,
                _ => 0.0,
            };
            u.p0 = [
                num(p, "amplitude", 10.0),
                num(p, "offset", 1.0),
                num(p, "repeat", 1.0),
                dir,
            ];
        }
        "fluid-warp" => {
            u.header[0] = 3.0;
            u.p0 = [
                num(p, "amount", 10.0),
                num(p, "noiseScale", 1.0),
                num(p, "octaves", 2.0),
                num(p, "speed", 1.0),
            ];
        }
        "fluted-glass" => {
            u.header[0] = 4.0;
            u.p0 = [
                num(p, "columns", 12.0),
                num(p, "strength", 0.45),
                num(p, "glowStrength", 0.01),
                num(p, "glowWidth", 0.4),
            ];
        }
        "noise-warp" => {
            u.header[0] = 3.0;
            u.p0 = [
                num(p, "amount", 26.0),
                num(p, "noiseScale", 1.0),
                3.0,
                num(p, "speed", 1.0),
            ];
        }
        "ripple" => {
            u.header[0] = 5.0;
            u.p0 = [
                num(p, "speed", 0.6),
                num(p, "strength", 0.03),
                num(p, "frequency", 6.0),
                num(p, "falloff", 1.2),
            ];
            u.p1 = [
                num(p, "centerX", 0.5),
                num(p, "centerY", 0.5),
                num(p, "sharpness", 1.0),
                0.0,
            ];
        }
        "twirl" => {
            u.header[0] = 6.0;
            u.p0 = [
                num(p, "angle", 180.0).to_radians(),
                num(p, "radius", 0.5),
                num(p, "centerX", 0.5),
                num(p, "centerY", 0.5),
            ];
        }
        "edge-fill" => {
            u.header[0] = 7.0;
            let mode = if string(p, "mode", "mirror") == "tile" {
                1.0
            } else {
                0.0
            };
            u.p0 = [mode, num(p, "extend", 0.5), 0.0, 0.0];
        }
        "mirror" => {
            u.header[0] = 8.0;
            u.p0 = [
                num(p, "angle", 0.0).to_radians(),
                num(p, "centerX", 0.5),
                num(p, "centerY", 0.5),
                0.0,
            ];
        }
        "kaleidoscope" => {
            u.header[0] = 9.0;
            u.p0 = [
                num(p, "segments", 6.0),
                num(p, "angle", 0.0).to_radians(),
                num(p, "centerX", 0.5),
                num(p, "centerY", 0.5),
            ];
        }
        "field" => {
            u.header[0] = 10.0;
            let use_mode = match string(p, "use", "alpha") {
                "displace" => 0.0,
                "color" => 2.0,
                _ => 1.0,
            };
            u.p0 = [
                use_mode,
                num(p, "amount", 20.0),
                num(p, "threshold", 0.5),
                num(p, "softness", 0.05),
            ];
            u.c0 = color4(p, "color", "#000000");
            let grid = (num(p, "grid", 64.0) as u32).clamp(16, 128);
            let expr_x = string(
                p,
                "expression",
                "noise(u*10, v*10)*0.7 + noise(u*40, v*40)*0.3",
            );
            let expr_y = string(p, "expressionY", "");
            let rgba = evaluate_field_grid(
                grid,
                expr_x,
                expr_y,
                fx.time,
                f64::from(seed),
                f64::from(num(p, "a", 0.0)),
                f64::from(num(p, "b", 0.0)),
                f64::from(num(p, "c", 0.0)),
            );
            aux = EffectAuxPlan::FieldGrid { size: grid, rgba };
        }

        // ---- Color ----
        "color-grade" => {
            u.header[0] = 20.0;
            let stops = num(p, "stops", 0.0);
            let gain = num(p, "exposure", 1.0) * 2.0_f32.powf(stops);
            u.p0 = [
                gain,
                num(p, "brightness", 1.0),
                num(p, "contrast", 1.0),
                num(p, "saturation", 1.0),
            ];
            u.p1 = [num(p, "shoulder", 0.0), 0.0, 0.0, 0.0];
        }
        "hue-saturation" => {
            u.header[0] = 21.0;
            u.p0 = [
                num(p, "hue", 0.0),
                num(p, "saturation", 1.0),
                num(p, "lightness", 0.0),
                if boolean(p, "colorize", false) {
                    1.0
                } else {
                    0.0
                },
            ];
            u.c0 = color4(p, "tint", "#C8935A");
        }
        "white-balance" => {
            u.header[0] = 22.0;
            let temp = num(p, "temperature", 0.0).clamp(-100.0, 100.0) / 100.0;
            let tint = num(p, "tint", 0.0).clamp(-100.0, 100.0) / 100.0;
            let gr = 2.0_f32.powf(0.5 * temp + 0.25 * tint);
            let gg = 2.0_f32.powf(-0.5 * tint);
            let gb = 2.0_f32.powf(-0.5 * temp + 0.25 * tint);
            let luma = (0.2126 * gr + 0.7152 * gg + 0.0722 * gb).max(1e-4);
            u.p0 = [gr / luma, gg / luma, gb / luma, 0.0];
        }
        "color-wheels" => {
            u.header[0] = 23.0;
            let lift = num(p, "lift", 0.0);
            let gamma = num(p, "gamma", 1.0);
            let gain = num(p, "gain", 1.0);
            u.p0 = [
                lift + num(p, "liftRed", 0.0),
                lift + num(p, "liftGreen", 0.0),
                lift + num(p, "liftBlue", 0.0),
                0.0,
            ];
            u.p1 = [
                (gamma + num(p, "gammaRed", 0.0)).max(0.1),
                (gamma + num(p, "gammaGreen", 0.0)).max(0.1),
                (gamma + num(p, "gammaBlue", 0.0)).max(0.1),
                0.0,
            ];
            u.p2 = [
                (gain + num(p, "gainRed", 0.0)).max(0.0),
                (gain + num(p, "gainGreen", 0.0)).max(0.0),
                (gain + num(p, "gainBlue", 0.0)).max(0.0),
                0.0,
            ];
        }
        "keep-color" => {
            u.header[0] = 24.0;
            u.c0 = color4(p, "targetColor", "#FF0000");
            u.p0 = [
                num(p, "hueRange", 25.0),
                num(p, "softness", 15.0),
                num(p, "amount", 1.0),
                0.0,
            ];
        }
        "color-ranges" => {
            u.header[0] = 25.0;
            let lum_band = |primary: &str, alias: &str| {
                if p.contains_key(primary) {
                    num(p, primary, 0.0)
                } else {
                    num(p, alias, 0.0)
                }
            };
            // 8-band per-hue-wedge HSL curves:
            // Band 0..3 = red (0), orange (30), yellow (60), green (120)
            // Band 4..7 = aqua (180), blue (240), purple (275), magenta (320)
            u.p0 = [
                num(p, "redHue", 0.0),
                num(p, "orangeHue", 0.0),
                num(p, "yellowHue", 0.0),
                num(p, "greenHue", 0.0),
            ];
            u.p1 = [
                num(p, "aquaHue", 0.0),
                num(p, "blueHue", 0.0),
                num(p, "purpleHue", 0.0),
                num(p, "magentaHue", 0.0),
            ];
            u.p2 = [
                num(p, "redSaturation", 0.0),
                num(p, "orangeSaturation", 0.0),
                num(p, "yellowSaturation", 0.0),
                num(p, "greenSaturation", 0.0),
            ];
            u.p3 = [
                num(p, "aquaSaturation", 0.0),
                num(p, "blueSaturation", 0.0),
                num(p, "purpleSaturation", 0.0),
                num(p, "magentaSaturation", 0.0),
            ];
            u.c0 = [
                lum_band("redLightness", "redLuminance"),
                lum_band("orangeLightness", "orangeLuminance"),
                lum_band("yellowLightness", "yellowLuminance"),
                lum_band("greenLightness", "greenLuminance"),
            ];
            u.c1 = [
                lum_band("aquaLightness", "aquaLuminance"),
                lum_band("blueLightness", "blueLuminance"),
                lum_band("purpleLightness", "purpleLuminance"),
                lum_band("magentaLightness", "magentaLuminance"),
            ];
            u.c2 = [num(p, "highlights", 0.0), num(p, "shadows", 0.0), 0.0, 0.0];
        }
        "curves" => {
            u.header[0] = 26.0;
            let strength = num(p, "strength", 1.0);
            u.p0 = [strength, 0.0, 0.0, 0.0];
            let master = parse_curve_points(p, "master");
            let red = parse_curve_points(p, "red");
            let green = parse_curve_points(p, "green");
            let blue = parse_curve_points(p, "blue");
            let lut = build_curves_lut_256(&master, &red, &green, &blue, f64::from(strength));
            aux = EffectAuxPlan::CurvesLut256(lut);
        }
        "lut" => {
            u.header[0] = 27.0;
            u.p0 = [num(p, "strength", 1.0), 17.0, 0.0, 0.0];
            let key = string(p, "lut", "identity").to_string();
            aux = EffectAuxPlan::Lut3dKey(key);
        }
        "color-look" => {
            u.header[0] = 27.0;
            u.p0 = [num(p, "amount", 1.0), 17.0, 0.0, 0.0];
            let look_name = string(p, "look", "matte");
            aux = EffectAuxPlan::Lut3dKey(format!("look:{look_name}"));
        }
        "invert" => {
            u.header[0] = 28.0;
            u.p0 = [
                num(p, "amount", 1.0),
                if boolean(p, "keepHue", false) {
                    1.0
                } else {
                    0.0
                },
                0.0,
                0.0,
            ];
        }
        "duotone" => {
            u.header[0] = 29.0;
            u.p0 = [num(p, "midpoint", 0.5), num(p, "contrast", 0.9), 0.66, 0.35];
            u.p1 = [0.0, 0.0, 0.0, 0.0];
            u.p2 = kept_color(p);
            u.c0 = color4(p, "shadowColor", "#1400FF");
            u.c2 = color4(p, "highlightColor", "#FFE4E4");
        }
        "tritone" => {
            u.header[0] = 29.0;
            u.p0 = [
                num(p, "threshold1", 0.33),
                num(p, "contrast", 1.0),
                num(p, "threshold2", 0.66),
                num(p, "softness", 0.35),
            ];
            u.p1 = [1.0, 0.0, 0.0, 0.0];
            u.p2 = kept_color(p);
            u.c0 = color4(p, "shadowColor", "#1A1033");
            u.c1 = color4(p, "midtoneColor", "#E94F64");
            u.c2 = color4(p, "highlightColor", "#FFE9B0");
        }
        "threshold-color" => {
            u.header[0] = 30.0;
            u.p0 = [
                num(p, "contrast", 1.25),
                num(p, "colorThreshold", 0.5),
                num(p, "softness", 0.0),
                0.0,
            ];
            u.p1 = [
                if boolean(p, "invertLuma", true) {
                    1.0
                } else {
                    0.0
                },
                1.0,
                0.0,
                0.0,
            ];
            u.c0 = color4(p, "defaultColor", "#6F6645");
        }
        "luma-highlight" => {
            u.header[0] = 30.0;
            u.p0 = [
                1.0,
                num(p, "lumaThreshold", 0.25),
                num(p, "fuzzWidth", 0.2),
                1.0,
            ];
            u.p1 = [0.0, num(p, "fuzzIntensity", 0.5), 0.0, 0.0];
            u.c0 = color4(p, "color", "#FFFFFF");
        }
        "color-remover" => {
            u.header[0] = 31.0;
            u.c0 = color4(p, "targetColor", "#00FF00");
            u.p0 = [num(p, "range", 0.18), num(p, "softness", 0.18), 0.0, 0.0];
        }

        // ---- Blur ----
        "directional-blur" => {
            u.header[0] = 40.0;
            u.p0 = [
                num(p, "length", 80.0),
                num(p, "angle", 0.0).to_radians(),
                0.0,
                0.0,
            ];
        }
        "zoom-blur" => {
            u.header[0] = 41.0;
            u.p0 = [
                num(p, "amount", 0.3),
                num(p, "centerX", 0.5),
                num(p, "centerY", 0.5),
                0.0,
            ];
        }
        "spin-blur" => {
            u.header[0] = 42.0;
            u.p0 = [
                num(p, "angle", 20.0).to_radians(),
                num(p, "centerX", 0.5),
                num(p, "centerY", 0.5),
                0.0,
            ];
        }
        "focus-band" => {
            u.header[0] = 43.0;
            u.p0 = [
                num(p, "centerX", 0.5),
                num(p, "centerY", 0.5),
                num(p, "angle", 0.0).to_radians(),
                num(p, "width", 0.12),
            ];
            u.p1 = [
                num(p, "height", 0.25),
                num(p, "falloff", 0.25),
                if string(p, "shape", "line") == "rect" {
                    1.0
                } else {
                    0.0
                },
                0.0,
            ];
            aux = EffectAuxPlan::BlurSource {
                sigma_px: num(p, "maxBlur", 12.0).max(0.5),
                passes: 1,
            };
        }

        // ---- Light ----
        "glow" => {
            u.header[0] = 50.0;
            let mode = match string(p, "mode", "add") {
                "behind" => 1.0,
                _ => 0.0,
            };
            u.p0 = [
                num(p, "strength", 1.0),
                num(p, "colorMix", 0.0),
                mode,
                num(p, "threshold", 0.0),
            ];
            u.p1 = [num(p, "softness", 0.15), 0.0, 0.0, 0.0];
            u.c0 = color4(p, "color", "#FFFFFF");
            aux = EffectAuxPlan::BlurSource {
                sigma_px: (num(p, "radius", 24.0) * 0.5).clamp(1.0, 48.0),
                passes: (num(p, "passes", 1.0) as u32).clamp(1, 6),
            };
        }
        "light-rays" => {
            u.header[0] = 51.0;
            u.p0 = [
                num(p, "strength", 1.0),
                num(p, "length", 0.4),
                num(p, "decay", 0.6),
                num(p, "threshold", 0.7),
            ];
            u.p1 = [
                num(p, "centerX", 0.5),
                num(p, "centerY", 0.5),
                num(p, "softness", 0.2),
                num(p, "colorMix", 0.0),
            ];
            let behind = string(p, "source", "bright") == "behind";
            u.p2 = [
                f32::from(u8::from(behind)),
                num(p, "lightSize", 0.4),
                0.0,
                0.0,
            ];
            u.c0 = color4(p, "color", "#FFFFFF");
        }
        "lens-flare" => {
            u.header[0] = 52.0;
            let style = match string(p, "style", "glint") {
                "anamorphic" => 1.0,
                "rings" => 2.0,
                "streak" => 3.0,
                _ => 0.0,
            };
            u.p0 = [
                num(p, "x", 0.3),
                num(p, "y", 0.3),
                num(p, "strength", 1.0),
                num(p, "size", 1.0),
            ];
            u.p1 = [
                style,
                num(p, "angle", 0.0).to_radians(),
                num(p, "ghosts", 1.0),
                num(p, "thickness", 1.0),
            ];
            u.p2 = [num(p, "softness", 0.0), num(p, "length", 1.0), 0.0, 0.0];
            u.c0 = color4(p, "color", "#FFC890");
        }
        "rim-light" => {
            u.header[0] = 53.0;
            u.p0 = [
                num(p, "width", 4.0),
                num(p, "angle", -45.0).to_radians(),
                num(p, "intensity", 1.0),
                0.0,
            ];
            u.p1 = [
                if string(p, "edge", "inside") == "outside" {
                    1.0
                } else {
                    0.0
                },
                if boolean(p, "lightOnly", false) {
                    1.0
                } else {
                    0.0
                },
                if string(p, "style", "even") == "lobes" {
                    1.0
                } else {
                    0.0
                },
                0.0,
            ];
            u.p2 = [
                num(p, "lobeSize", 100.0),
                num(p, "crawl", 40.0),
                num(p, "lobeRate", 12.0),
                num(p, "flicker", 0.3),
            ];
            u.c0 = color4(p, "color", "#FFFFFF");
        }

        // ---- Post FX ----
        "dithering" => {
            u.header[0] = 60.0;
            u.p0 = [
                num(p, "subdivisions", 200.0),
                num(p, "contrast", 1.2),
                0.0,
                0.0,
            ];
            u.c0 = color4(p, "darkColor", "#000000");
            u.c1 = color4(p, "lightColor", "#FFFFFF");
        }
        "dot-grid" => {
            u.header[0] = 61.0;
            u.p0 = [
                num(p, "gridRepetition", 40.0),
                num(p, "dotScale", 7.0),
                num(p, "contrast", 1.1),
                if boolean(p, "invertDetection", false) {
                    1.0
                } else {
                    0.0
                },
            ];
            u.p1 = [
                on_off(p, "keepPicture", false),
                num(p, "threshold", 0.42),
                if string(p, "where", "shadows") == "highlights" {
                    1.0
                } else {
                    0.0
                },
                num(p, "dotPitch", 0.0),
            ];
            u.p2 = [num(p, "angle", 45.0).to_radians(), 0.0, 0.0, 0.0];
            u.c0 = color4(p, "shadowColor", "#2A2A30");
            u.c1 = color4(p, "highlightColor", "#F5EFE4");
            u.c2 = color4(p, "dotColor", "#000000");
        }
        "noise-mask" => {
            u.header[0] = 62.0;
            u.p0 = [
                num(p, "threshold", 0.0),
                num(p, "scale", 0.55),
                num(p, "octaves", 4.0),
                num(p, "edgeSoftness", 0.06),
            ];
            u.p1 = [num(p, "cellSize", 0.0), 0.0, 0.0, 0.0];
        }
        "pixelate" => {
            u.header[0] = 63.0;
            u.p0 = [num(p, "pixelSize", 25.0), 0.0, 1.0, 0.0];
        }
        "mosaic" => {
            u.header[0] = 63.0;
            u.p0 = [
                num(p, "cell", 30.0),
                num(p, "gap", 9.0),
                num(p, "progress", 1.0),
                2.0,
            ];
            u.p1 = [num(p, "outline", 0.0), 0.0, 0.0, 0.0];
            u.c0 = color4(p, "outlineColor", "#000000");
        }
        "rgb-shift" | "chromatic-aberration" => {
            u.header[0] = 64.0;
            let where_mode = string(p, "where", "all");
            let is_radial = fx.effect == "chromatic-aberration"
                || matches!(where_mode, "edges" | "radial")
                || boolean(p, "radial", false);
            let color_pair = match string(p, "colors", "red-blue") {
                "green-magenta" => 1.0,
                "red-cyan" => 2.0,
                "blue-yellow" => 3.0,
                _ => 0.0,
            };
            u.p0 = [
                num(p, "amount", 0.25),
                num(p, "direction", 0.0).to_radians(),
                if is_radial { 1.0 } else { 0.0 },
                color_pair,
            ];
            u.p1 = [
                num(p, "centerX", 0.5),
                num(p, "centerY", 0.5),
                0.0,
                num(p, "falloff", 2.0),
            ];
        }
        "edge-lines" => {
            u.header[0] = 65.0;
            u.p0 = [
                num(p, "width", 1.5),
                num(p, "threshold", 0.12),
                num(p, "dim", 0.7),
                if string(p, "background", "keep") == "keep" {
                    1.0
                } else {
                    0.0
                },
            ];
            u.c0 = color4(p, "color", "#FFFFFF");
        }
        "grain" => {
            u.header[0] = 66.0;
            u.p0 = [
                num(p, "amount", 0.35),
                num(p, "size", 1.5),
                if boolean(p, "monochrome", true) {
                    1.0
                } else {
                    0.0
                },
                if boolean(p, "animated", true) {
                    num(p, "rate", 30.0)
                } else {
                    0.0
                },
            ];
        }
        "vignette" => {
            u.header[0] = 67.0;
            u.p0 = [
                num(p, "amount", 0.5),
                num(p, "midpoint", 0.6),
                num(p, "roundness", 0.0),
                num(p, "feather", 0.6),
            ];
            u.c0 = color4(p, "color", "#000000");
        }
        "speed-lines" => {
            u.header[0] = 68.0;
            u.p0 = [
                num(p, "count", 60.0),
                num(p, "thickness", 4.0),
                num(p, "opacity", 0.85),
                num(p, "angle", 180.0).to_radians(),
            ];
            let half_width = 0.14 * num(p, "thickness", 4.0) / 4.0;
            u.p1 = [0.0, 0.5, 0.5, half_width.clamp(0.01, 0.5)];
            u.p2 = [
                num(p, "length", 0.35),
                num(p, "speed", 2.5) / 2.5,
                num(p, "fade", 0.0),
                0.0,
            ];
            u.p3 = [
                num(p, "rate", 0.0),
                num(p, "variation", 0.6),
                blend_number(p),
                0.0,
            ];
            u.c0 = color4(p, "color", "#FFFFFF");
        }
        "impact-lines" => {
            u.header[0] = 68.0;
            u.p0 = [
                num(p, "count", 90.0),
                num(p, "thickness", 14.0),
                num(p, "opacity", 0.85),
                0.0,
            ];
            u.p1 = [
                1.0,
                num(p, "centerX", 0.5),
                num(p, "centerY", 0.5),
                num(p, "inner", 0.45),
            ];
            u.p3 = [
                num(p, "rate", 12.0),
                num(p, "variation", 0.6),
                blend_number(p),
                num(p, "taper", 1.0),
            ];
            u.c0 = color4(p, "color", "#FFFFFF");
        }
        "film-burn" => {
            u.header[0] = 69.0;
            u.p0 = [
                num(p, "amount", 0.9),
                num(p, "reach", 0.5),
                num(p, "scale", 1.0),
                num(p, "speed", 0.6),
            ];
            let edge = match string(p, "edge", "left") {
                "right" => 1.0,
                "top" => 2.0,
                "bottom" => 3.0,
                "corner" => 4.0,
                "all" => 5.0,
                _ => 0.0,
            };
            u.p1 = [edge, 0.0, 0.0, 0.0];
            u.c0 = color4(p, "deep", "#8C1406");
            u.c1 = color4(p, "mid", "#FF6A13");
            u.c2 = color4(p, "hot", "#FFE08A");
        }
        "lightning" => {
            u.header[0] = 70.0;
            u.p0 = [
                0.0,
                num(p, "jag", 0.3),
                num(p, "thickness", 10.0),
                num(p, "glow", 0.6),
            ];
            u.p1 = [
                num(p, "startX", 0.5),
                num(p, "startY", 0.5),
                num(p, "endX", 0.5),
                num(p, "endY", 0.5),
            ];
            u.p2 = [
                num(p, "rate", 12.0),
                num(p, "opacity", 1.0),
                num(p, "life", 1.0),
                num(p, "flash", 0.0),
            ];
            u.p3 = [num(p, "breaks", 0.0), 0.0, 0.0, 0.0];
            u.c0 = color4(p, "color", "#EAF0FF");
            u.c1 = color4(p, "core", "#FFFFFF");
        }

        // ---- Utility ----
        "grid-scroll-x" => {
            u.header[0] = 80.0;
            u.p0 = [
                num(p, "repeatX", 5.0),
                num(p, "repeatY", 5.0),
                num(p, "baseSpeed", 0.25),
                0.0,
            ];
            u.p1 = [0.0, num(p, "lineOffset", 0.5), 0.0, 0.0];
        }
        "grid-scroll-y" => {
            u.header[0] = 80.0;
            u.p0 = [
                num(p, "repeatX", 5.0),
                num(p, "repeatY", 5.0),
                0.0,
                num(p, "baseSpeed", 0.25),
            ];
            u.p1 = [0.0, num(p, "lineOffset", 0.5), 0.0, 0.0];
        }
        "noise-tile" => {
            u.header[0] = 80.0;
            u.p0 = [
                num(p, "repetitionsX", 5.0),
                num(p, "repetitionsY", 5.0),
                num(p, "noiseMoveX", 0.6),
                num(p, "noiseMoveY", 0.4),
            ];
            u.p1 = [num(p, "scale", 1.0) - 1.0, 0.0, 0.0, 0.0];
        }
        "inward-echoes" => {
            u.header[0] = 81.0;
            u.p0 = [
                num(p, "scaleDown", 0.3),
                num(p, "repeatCount", 5.0),
                num(p, "centerX", 0.5),
                num(p, "centerY", 0.5),
            ];
        }
        "radial-repeat-blur" => {
            u.header[0] = 82.0;
            u.p0 = [
                num(p, "angle", 300.0).to_radians(),
                0.0,
                num(p, "repeats", 40.0),
                num(p, "centerX", 0.5),
            ];
            u.p1 = [num(p, "centerY", 0.5), 0.0, 0.0, 0.0];
        }
        "wiggle" => {
            u.header[0] = 83.0;
            u.p0 = [
                num(p, "wiggleX", 3.0),
                num(p, "wiggleY", 3.0),
                num(p, "speed", 3.0),
                num(p, "angle", 0.0).to_radians(),
            ];
        }
        "sharpen" => {
            u.header[0] = 84.0;
            u.p0 = [num(p, "amount", 0.8), 0.0, 0.0, 0.0];
            aux = EffectAuxPlan::BlurSource {
                sigma_px: num(p, "radius", 1.2).max(0.5),
                passes: 1,
            };
        }
        "deblock" => {
            u.header[0] = 85.0;
            u.p0 = [num(p, "radius", 4.0), num(p, "threshold", 0.016), 0.0, 0.0];
        }
        "deband" => {
            u.header[0] = 85.0;
            u.p0 = [
                num(p, "radius", 10.0),
                num(p, "threshold", 0.02),
                num(p, "grain", 1.5),
                0.0,
            ];
        }
        "3d-orbit" => {
            u.header[0] = 86.0;
            u.p0 = [
                num(p, "rotateY", 0.0).to_radians(),
                num(p, "rotateX", 0.0).to_radians(),
                num(p, "perspective", 0.45),
                num(p, "rotateZ", 0.0).to_radians(),
            ];
            u.p1 = [
                on_off(p, "showFront", true),
                on_off(p, "showBack", true),
                0.0,
                0.0,
            ];
        }
        "card-flip" => {
            u.header[0] = 86.0;
            u.p0 = [
                num(p, "rotationY", 0.0).to_radians(),
                num(p, "rotationX", 0.0).to_radians(),
                num(p, "perspective", 0.45),
                num(p, "rotationZ", 0.0).to_radians(),
            ];
            u.p1 = [
                on_off(p, "frontFace", true),
                on_off(p, "backFace", true),
                0.0,
                0.0,
            ];
        }
        "echo" => {
            u.header[0] = 87.0;
            let mode = match string(p, "mode", "screen") {
                "add" => 0,
                "max" => 2,
                _ => 1,
            };
            let decay = num(p, "decay", 0.6);
            let tint = color4(p, "tint", "#FFFFFF");
            u.p0 = [decay, mode as f32, 0.0, 0.0];
            u.c0 = tint;
            aux = EffectAuxPlan::EchoTrail {
                count: (num(p, "count", 4.0) as u32).clamp(1, 8),
                every_s: f64::from(num(p, "every", 0.0667).clamp(0.01, 1.0)),
                decay,
                mode,
                tint,
            };
        }

        // ---- GPU Procedural Optical Atmosphere & Particle Shaders ----
        "light-leaks" => {
            u.header[0] = 90.0;
            u.p0 = [
                num(p, "opacity", 0.75).clamp(0.0, 1.0),
                num(p, "size", 1100.0).max(50.0),
                num(p, "speed", 60.0),
                num(p, "direction", 90.0).to_radians(),
            ];
            u.p1 = [
                num(p, "wind", 0.0),
                num(p, "turbulence", 60.0),
                num(p, "flicker", 0.2).clamp(0.0, 1.0),
                0.0,
            ];
            u.c0 = color4(p, "color", "#FF5A1F");
            u.c1 = color4(p, "color2", "#FFC94D");
        }
        "fog" => {
            u.header[0] = 91.0;
            u.p0 = [
                num(p, "opacity", 0.18).clamp(0.0, 1.0),
                num(p, "size", 700.0).max(50.0),
                num(p, "speed", 20.0),
                num(p, "direction", 90.0).to_radians(),
            ];
            u.p1 = [
                num(p, "flicker", 0.0).clamp(0.0, 1.0),
                num(p, "turbulence", 40.0),
                num(p, "wind", 0.0),
                0.0,
            ];
            u.c0 = color4(p, "color", "#D9DFE6");
            u.c1 = color4(p, "color2", "#B4BECA");
        }
        "bokeh" => {
            u.header[0] = 92.0;
            u.p0 = [
                num(p, "opacity", 0.45).clamp(0.0, 1.0),
                num(p, "size", 90.0).max(4.0),
                num(p, "speed", 14.0),
                num(p, "count", 30.0).clamp(1.0, 300.0),
            ];
            u.p1 = [
                num(p, "softness", 0.25).clamp(0.0, 1.0),
                num(p, "turbulence", 25.0),
                num(p, "flicker", 0.2).clamp(0.0, 1.0),
                num(p, "direction", 0.0).to_radians(),
            ];
            u.p2 = [num(p, "wind", 0.0), 0.0, 0.0, 0.0];
            u.c0 = color4(p, "color", "#FFC27A");
            u.c1 = color4(p, "color2", "#7FD0FF");
        }
        "embers" => {
            u.header[0] = 93.0;
            u.p0 = [
                num(p, "opacity", 1.0).clamp(0.0, 1.0),
                num(p, "size", 8.0).max(0.5),
                num(p, "speed", 150.0),
                num(p, "count", 150.0).clamp(1.0, 1500.0),
            ];
            u.p1 = [
                num(p, "turbulence", 20.0),
                num(p, "wind", 10.0),
                0.0,
                num(p, "flicker", 0.4).clamp(0.0, 1.0),
            ];
            u.p2 = [0.0, num(p, "direction", 0.0).to_radians(), 0.0, 0.0];
            u.p3 = [0.0, 0.0, 0.0, num(p, "softness", 0.5).clamp(0.0, 1.0)];
            u.c0 = color4(p, "color", "#FFD36B");
            u.c1 = color4(p, "color2", "#FF4A12");
        }
        "sparks" => {
            u.header[0] = 93.0;
            u.p0 = [
                num(p, "opacity", 1.0).clamp(0.0, 1.0),
                num(p, "size", 3.0).max(0.5),
                num(p, "speed", 520.0),
                num(p, "count", 220.0).clamp(1.0, 800.0),
            ];
            u.p1 = [
                num(p, "turbulence", 0.0),
                num(p, "wind", 0.0),
                num(p, "gravity", 900.0),
                num(p, "flicker", 0.6).clamp(0.0, 1.0),
            ];
            u.p2 = [
                1.0,
                num(p, "direction", 0.0).to_radians(),
                num(p, "spread", 70.0).to_radians(),
                num(p, "lifetime", 1.1).max(0.1),
            ];
            u.p3 = [
                num(p, "originX", 0.5),
                num(p, "originY", 0.85),
                num(p, "trail", 0.06).max(0.0),
                num(p, "softness", 0.2).clamp(0.0, 1.0),
            ];
            u.c0 = color4(p, "color", "#FFF6D0");
            u.c1 = color4(p, "color2", "#FF7A1A");
            let emitter = match string(p, "emitter", "point") {
                "area" => 1.0,
                "bottom" => 2.0,
                "top" => 3.0,
                "left" => 4.0,
                "right" => 5.0,
                _ => 0.0,
            };
            u.c2 = [
                emitter,
                on_off(p, "prewarm", true),
                num(p, "loop", 0.0),
                0.0,
            ];
        }

        // ---- Generate (remaining CPU particle generators) ----
        "snow" | "dust" | "rain" | "streaks" => {
            let additive = matches!(fx.effect.as_str(), "streaks");
            let pw = width.clamp(1, 1920);
            let ph = height.clamp(1, 1080);
            let rgba = render_particles_rgba(&fx.effect, p, fx.time, pw, ph);
            u.header[0] = 0.0;
            aux = EffectAuxPlan::ParticlesOverlay {
                rgba,
                width: pw,
                height: ph,
                additive,
            };
        }

        // ---- 7 Effect Presets ----
        "dissolve" => {
            u.header[0] = 62.0;
            u.p0 = [
                1.0 - fx.progress as f32,
                (10.0 / num(p, "scale", 10.0).max(1.0)).clamp(0.1, 10.0),
                4.0,
                (1.0 - num(p, "sharpness", 100.0) / 100.0) * 0.25,
            ];
            u.meta[2] = num(p, "variant", 2.0);
        }
        "pixel" => {
            u.header[0] = 63.0;
            let sz = 1.0 + (num(p, "pixelSize", 40.0) - 1.0) * (1.0 - fx.progress as f32);
            u.p0 = [sz, 0.0, 1.0, 0.0];
        }
        "pixel-wipe" => {
            u.header[0] = 63.0;
            u.p0 = [num(p, "scale", 34.0), 0.0, fx.progress as f32, 1.0];
            u.meta[2] = num(p, "variant", 2.0);
        }
        "luma-reveal" => {
            u.header[0] = 30.0;
            let inv = if string(p, "direction", "light-to-dark") == "dark-to-light" {
                1.0
            } else {
                0.0
            };
            u.p0 = [
                1.0,
                fx.progress as f32,
                (1.0 - num(p, "sharpness", 90.0) / 100.0) * 0.4,
                2.0,
            ];
            u.p1 = [inv, 1.0, 0.0, 0.0];
        }
        "glitch" => {
            u.header[0] = 11.0;
            u.p0 = [
                num(p, "sliceSize", 30.0),
                num(p, "speed", 65.0),
                num(p, "colorShift", 40.0),
                num(p, "variant", 2.0),
            ];
        }
        "barrel" => {
            u.header[0] = 1.0;
            let sign = if string(p, "direction", "inward") == "outward" {
                -1.0
            } else {
                1.0
            };
            u.p0 = [
                sign * num(p, "intensity", 0.5) * (1.0 - fx.progress as f32),
                0.0,
                num(p, "dispersion", 0.0),
                1.0,
            ];
        }
        "film-roll" => {
            u.header[0] = 80.0;
            let copies = num(p, "copies", 6.0);
            let dir = string(p, "direction", "up");
            let (sx, sy) = match dir {
                "left" => (-copies, 0.0),
                "right" => (copies, 0.0),
                "down" => (0.0, copies),
                _ => (0.0, -copies),
            };
            u.p0 = [
                1.0,
                1.0,
                sx * (1.0 - fx.progress as f32),
                sy * (1.0 - fx.progress as f32),
            ];
        }
        _ => {
            u.header[0] = 0.0;
        }
    }

    CompiledEffectPass {
        effect_key: fx.effect.clone(),
        uniforms: u,
        aux,
    }
}

/// Evaluates the `field` effect's user expression(s) over a `grid x grid` RGBA8 texture using
/// `kino_geom::expr::compile_expression`.
#[allow(clippy::too_many_arguments)]
fn evaluate_field_grid(
    grid: u32,
    expr_x: &str,
    expr_y: &str,
    t: f64,
    seed: f64,
    a: f64,
    b: f64,
    c: f64,
) -> Vec<u8> {
    let inputs = ["u", "v", "t", "seed", "a", "b", "c"];
    let compiled_x = compile_expression(expr_x, &inputs, seed).ok();
    let compiled_y = if expr_y.trim().is_empty() {
        None
    } else {
        compile_expression(expr_y, &inputs, seed).ok()
    };
    let n = grid as usize;
    let mut out = vec![128u8; n * n * 4];
    for iy in 0..n {
        let v = (iy as f64 + 0.5) / n as f64;
        for ix in 0..n {
            let u = (ix as f64 + 0.5) / n as f64;
            let env = [u, v, t, seed, a, b, c];
            let vx = compiled_x
                .as_ref()
                .map_or(0.5_f64, |e| e.run(&env).clamp(0.0, 1.0));
            let vy = compiled_y
                .as_ref()
                .map_or(vx, |e| e.run(&env).clamp(0.0, 1.0));
            let idx = (iy * n + ix) * 4;
            out[idx] = (vx * 255.0).round() as u8;
            out[idx + 1] = (vy * 255.0).round() as u8;
            out[idx + 2] = 0;
            out[idx + 3] = 255;
        }
    }
    out
}

/// Deterministic CPU particle & atmosphere rasterizer for all 9 `Generate` effects:
/// `embers`, `sparks`, `snow`, `dust`, `rain`, `streaks`, `bokeh`, `fog`, `light-leaks`.
pub fn render_particles_rgba(
    effect_key: &str,
    params: &BTreeMap<String, Value>,
    time: f64,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let w = width.max(1) as usize;
    let h = height.max(1) as usize;
    let mut buf = vec![0u8; w * h * 4];

    let count = (num(params, "count", 120.0) as usize).clamp(0, 2000);
    if count == 0 {
        return buf;
    }
    let size = num(params, "size", 8.0).max(0.5);
    let speed = num(params, "speed", 120.0);
    let dir_deg = num(params, "direction", 0.0);
    let spread_deg = num(params, "spread", 30.0);
    let gravity = num(params, "gravity", 0.0);
    let wind = num(params, "wind", 0.0);
    let turbulence = num(params, "turbulence", 20.0);
    let lifetime = num(params, "lifetime", 5.0).max(0.1);
    let opacity = num(params, "opacity", 0.85).clamp(0.0, 1.0);
    let softness = num(params, "softness", 0.5).clamp(0.0, 1.0);
    let flicker = num(params, "flicker", 0.2).clamp(0.0, 1.0);
    let trail = num(params, "trail", 0.0).max(0.0);
    let emitter = string(params, "emitter", "area");
    let origin_x = num(params, "originX", 0.5);
    let origin_y = num(params, "originY", 0.5);
    let prewarm = boolean(params, "prewarm", true);
    let loop_s = num(params, "loop", 0.0);
    let seed = (num(params, "seed", 1.0) as u32).wrapping_add(0x9E37_79B9);
    let c1 = color4(params, "color", "#FFD36B");
    let c2 = color4(params, "color2", "#FF4A12");

    let mut rng = Mulberry32::new(seed);
    let t = time.max(0.0) as f32;
    let fw = w as f32;
    let fh = h as f32;

    let is_cloud = matches!(effect_key, "fog" | "light-leaks");
    let is_ring_bokeh = effect_key == "bokeh";
    let is_streak = matches!(effect_key, "rain" | "streaks" | "sparks") && trail > 0.001;

    for _ in 0..count {
        let phase = rng.next_f64() as f32;
        let life_var = 0.65 + 0.7 * rng.next_f64() as f32;
        let mut p_life = (lifetime * life_var).max(0.1);
        if loop_s > 0.0 {
            // Whole lives fit the loop, so the picture repeats exactly.
            p_life = loop_s / (loop_s / p_life).round().max(1.0);
        }
        let age_raw = if prewarm {
            (t + phase * p_life).rem_euclid(p_life)
        } else {
            let born = phase * p_life;
            if t < born {
                continue;
            }
            (t - born).rem_euclid(p_life)
        };
        let life_u = (age_raw / p_life).clamp(0.0, 1.0);

        let rx = rng.next_f64() as f32;
        let ry = rng.next_f64() as f32;
        let (x0, y0) = match emitter {
            "bottom" => (rx * fw, fh + size),
            "top" => (rx * fw, -size),
            "left" => (-size, ry * fh),
            "right" => (fw + size, ry * fh),
            "point" => (origin_x * fw, origin_y * fh),
            _ => (rx * fw, ry * fh),
        };

        let angle_deg = dir_deg - 90.0 + (rng.next_f64() as f32 - 0.5) * spread_deg;
        let rad = angle_deg.to_radians();
        let spd = speed * (0.55 + 0.9 * rng.next_f64() as f32);
        let vx = rad.cos() * spd + wind;
        let vy = rad.sin() * spd;

        let turb_phase = rng.next_f64() as f32 * 6.283_185_5;
        let x = x0 + vx * age_raw + (age_raw * 2.1 + turb_phase).sin() * turbulence;
        let y = y0
            + vy * age_raw
            + 0.5 * gravity * age_raw * age_raw
            + (age_raw * 1.7 + turb_phase * 1.3).cos() * turbulence * 0.6;

        let sz =
            (size * (0.5 + rng.next_f64() as f32)).clamp(1.0, if is_cloud { 320.0 } else { 96.0 });
        let fade_in = (life_u / 0.12).min(1.0);
        let fade_out = ((1.0 - life_u) / 0.22).min(1.0);
        let flick = 1.0 - flicker * 0.5 * (1.0 + (age_raw * 18.0 + turb_phase).sin());
        let alpha = (opacity * fade_in * fade_out * flick).clamp(0.0, 1.0);
        if alpha <= 0.004 {
            continue;
        }
        let cmix = rng.next_f64() as f32;
        let col = [
            c1[0] + (c2[0] - c1[0]) * cmix,
            c1[1] + (c2[1] - c1[1]) * cmix,
            c1[2] + (c2[2] - c1[2]) * cmix,
        ];

        if is_streak {
            let x_prev = x - vx * trail;
            let y_prev = y - (vy + gravity * age_raw) * trail;
            splat_segment(&mut buf, w, h, x_prev, y_prev, x, y, sz * 0.6, col, alpha);
        } else {
            let r = sz * 0.5;
            splat_disc(
                &mut buf,
                w,
                h,
                x,
                y,
                r,
                col,
                alpha,
                if is_cloud { 0.95 } else { softness },
                is_ring_bokeh,
            );
        }
    }
    buf
}

#[allow(clippy::too_many_arguments)]
fn splat_disc(
    buf: &mut [u8],
    w: usize,
    h: usize,
    cx: f32,
    cy: f32,
    radius: f32,
    col: [f32; 3],
    alpha: f32,
    softness: f32,
    ring_bokeh: bool,
) {
    let r = radius.max(0.75);
    let x0 = ((cx - r).floor() as isize).max(0) as usize;
    let y0 = ((cy - r).floor() as isize).max(0) as usize;
    let x1 = ((cx + r).ceil() as isize).min((w - 1) as isize);
    let y1 = ((cy + r).ceil() as isize).min((h - 1) as isize);
    if x1 < x0 as isize || y1 < y0 as isize {
        return;
    }
    let inv_r = 1.0 / r;
    for py in y0..=(y1 as usize) {
        let dy = (py as f32 + 0.5 - cy) * inv_r;
        let dy2 = dy * dy;
        for px in x0..=(x1 as usize) {
            let dx = (px as f32 + 0.5 - cx) * inv_r;
            let d2 = dx * dx + dy2;
            if d2 >= 1.0 {
                continue;
            }
            let d = d2.sqrt();
            let falloff = if ring_bokeh {
                let rim = 0.65 + 0.35 * (d * d);
                let edge =
                    1.0 - ((d - (1.0 - softness * 0.4)) / (softness * 0.4 + 0.05)).clamp(0.0, 1.0);
                rim * edge
            } else {
                let edge_start = (1.0 - softness).clamp(0.0, 0.95);
                if d <= edge_start {
                    1.0
                } else {
                    let t = ((d - edge_start) / (1.0 - edge_start)).clamp(0.0, 1.0);
                    1.0 - t * t * (3.0 - 2.0 * t)
                }
            };
            let a = (alpha * falloff).clamp(0.0, 1.0);
            if a <= 0.002 {
                continue;
            }
            blend_premul_pixel(buf, (py * w + px) * 4, col, a);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn splat_segment(
    buf: &mut [u8],
    w: usize,
    h: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
    col: [f32; 3],
    alpha: f32,
) {
    let steps = ((x1 - x0).hypot(y1 - y0) / (radius.max(0.8)))
        .ceil()
        .clamp(1.0, 40.0) as usize;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = x0 + (x1 - x0) * t;
        let y = y0 + (y1 - y0) * t;
        splat_disc(
            buf,
            w,
            h,
            x,
            y,
            radius,
            col,
            alpha * (0.3 + 0.7 * t),
            0.4,
            false,
        );
    }
}

#[inline]
fn blend_premul_pixel(buf: &mut [u8], idx: usize, col: [f32; 3], a: f32) {
    let inv = 1.0 - a;
    let nr = (col[0] * a + (buf[idx] as f32 / 255.0) * inv).clamp(0.0, 1.0);
    let ng = (col[1] * a + (buf[idx + 1] as f32 / 255.0) * inv).clamp(0.0, 1.0);
    let nb = (col[2] * a + (buf[idx + 2] as f32 / 255.0) * inv).clamp(0.0, 1.0);
    let na = (a + (buf[idx + 3] as f32 / 255.0) * inv).clamp(0.0, 1.0);
    buf[idx] = (nr * 255.0).round() as u8;
    buf[idx + 1] = (ng * 255.0).round() as u8;
    buf[idx + 2] = (nb * 255.0).round() as u8;
    buf[idx + 3] = (na * 255.0).round() as u8;
}

#[cfg(test)]
#[path = "effects_gpu_tests.rs"]
mod tests;
