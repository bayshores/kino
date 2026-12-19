//! Design tokens, all 5 looks (`crisp`, `editorial`, `bold`, `calm`, `data`), timing resolution,
//! hold motion, backdrop builders, and shared layer/animation factories.
//! Ported from `engine/blocks/tokens.js`, `engine/blocks/looks.js`, `engine/blocks/timing.js`,
//! `engine/blocks/hold.js`, `engine/blocks/backdrop.js`, and `engine/blocks/build.js`.

use std::collections::BTreeMap;

use kino_geom::paint::{contrast_ratio, mix_hex_color, parse_hex_color};
use kino_geom::prng::Mulberry32;
use kino_schema::{Brand, Cue, MotionFeel, Rhythm};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::BlocksError;
use crate::formats::{RectBox, frame_scale, is_portrait_frame, recommended_hold};

// ---------------------------------------------------------------------------
// Tokens (`engine/blocks/tokens.js`)
// ---------------------------------------------------------------------------

pub const DURATION_MICRO: f64 = 0.14;
pub const DURATION_FAST: f64 = 0.25;
pub const DURATION_BASE: f64 = 0.42;
pub const DURATION_SLOW: f64 = 0.7;
pub const DURATION_HOLD: f64 = 1.6;

/// Named motion durations in seconds.
pub const DURATIONS: [(&str, f64); 5] = [
    ("micro", DURATION_MICRO),
    ("fast", DURATION_FAST),
    ("base", DURATION_BASE),
    ("slow", DURATION_SLOW),
    ("hold", DURATION_HOLD),
];

/// Named easing tokens mapped to canonical `kino_schema::EasingSpec` names.
pub const EASING_TOKENS: [(&str, &str); 5] = [
    ("enter", "expo-out"),
    ("exit", "ease-in"),
    ("move", "in-out"),
    ("pop", "back-out"),
    ("smooth", "smooth"),
];

/// Motion feel speed multipliers (`snappy`, `smooth`, `calm`).
pub const FEELS: [(&str, f64); 3] = [("snappy", 0.78), ("smooth", 1.0), ("calm", 1.32)];

/// Named type-scale step ratios relative to the look's base body size.
pub const TYPE_STEPS: [(&str, f64); 5] = [
    ("display", 2.4),
    ("headline", 1.75),
    ("subhead", 1.2),
    ("body", 1.0),
    ("caption", 0.75),
];

/// Named palette roles.
pub const COLOR_ROLES: [&str; 6] = ["bg", "surface", "text", "muted", "accent", "accent2"];

/// Look up a named duration token (`micro`, `fast`, `base`, `slow`, `hold`).
pub fn duration_of(token: &str) -> Option<f64> {
    DURATIONS
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(token.trim()))
        .map(|(_, v)| *v)
}

/// Resolve a duration token or raw seconds number, multiplied by feel speed.
pub fn duration_from_token(token_or_secs: &Value, feel: &str) -> f64 {
    let base = if let Some(n) = token_or_secs.as_f64() {
        n.max(0.05)
    } else if let Some(s) = token_or_secs.as_str() {
        duration_of(s).unwrap_or(DURATION_BASE)
    } else {
        DURATION_BASE
    };
    round_n(base * feel_of(feel), 3)
}

/// Look up a named easing token (`enter`, `exit`, `move`, `pop`, `smooth`), or pass through valid easing.
pub fn easing_of(token: &str) -> &'static str {
    let lower = token.trim().to_ascii_lowercase();
    if let Some((_, v)) = EASING_TOKENS.iter().find(|(k, _)| *k == lower) {
        return v;
    }
    match lower.as_str() {
        "linear" => "linear",
        "smooth" => "smooth",
        "natural" => "natural",
        "expo-out" | "snap" => "expo-out",
        "quart-out" => "quart-out",
        "in-out" => "in-out",
        "ease-out" => "ease-out",
        "ease-in" => "ease-in",
        "elastic" => "elastic",
        "bounce" => "bounce",
        "overshoot" => "overshoot",
        "impulse" => "impulse",
        "swing" => "swing",
        "spring" => "spring",
        "steps" => "steps",
        "back-out" => "back-out",
        _ => "expo-out",
    }
}

/// Multiplier for a motion feel (`snappy`, `smooth`, `calm`).
pub fn feel_of(feel: &str) -> f64 {
    FEELS
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(feel.trim()))
        .map(|(_, v)| *v)
        .unwrap_or(1.0)
}

// ---------------------------------------------------------------------------
// Looks (`engine/blocks/looks.js`)
// ---------------------------------------------------------------------------

/// All 5 classic built-in look names (kept for compatibility).
pub const LOOK_NAMES: [&str; 5] = ["crisp", "editorial", "bold", "calm", "data"];

/// Expanded seeded style pool combining classic dark looks with light, warm paper,
/// tinted editorial, and high-contrast palettes.
pub const STYLE_POOL_NAMES: [&str; 12] = [
    "crisp",
    "editorial",
    "bold",
    "calm",
    "data",
    "paper",
    "daylight",
    "linen",
    "sage",
    "cobalt",
    "contrast",
    "poster",
];

/// Returns true when a palette background has light luminance (> 0.5).
pub fn is_light_palette(palette: &LookPalette) -> bool {
    parse_hex_color(&palette.bg).is_some_and(|c| {
        (0.2126 * c.r as f64 + 0.7152 * c.g as f64 + 0.0722 * c.b as f64) / 255.0 > 0.5
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LookPalette {
    pub bg: String,
    pub surface: String,
    pub text: String,
    pub muted: String,
    pub accent: String,
    pub accent2: String,
    pub border: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LookTypography {
    pub display_family: String,
    pub display_weight: u32,
    pub body_family: String,
    pub body_weight: u32,
    pub mono_family: String,
    pub display_size: f64,
    pub headline_size: f64,
    pub subhead_size: f64,
    pub body_size: f64,
    pub caption_size: f64,
    pub tracking: f64,
    pub line_height: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LookMotion {
    pub feel: String,
    pub enter_ease: String,
    pub exit_ease: String,
    pub move_ease: String,
    pub pop_ease: String,
    pub enter_duration: f64,
    pub exit_duration: f64,
    pub stagger: f64,
    pub hold_drift: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LookSpacing {
    pub gap: f64,
    pub pad: f64,
    pub radius: f64,
    pub stroke_width: f64,
}

/// Full specification of one of kino's 5 visual looks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LookSpec {
    pub name: String,
    pub description: String,
    pub palette: LookPalette,
    pub typography: LookTypography,
    pub motion: LookMotion,
    pub spacing: LookSpacing,
    pub backdrop_kind: String,
    /// Retired eyebrow/kicker labels are never emitted by built-in looks.
    pub eyebrow_labels: bool,
}

/// Resolved style for a concrete frame size, optional brand override, and deterministic seed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedStyle {
    pub look: String,
    pub seed: u32,
    pub scale: f64,
    pub palette: LookPalette,
    pub typography: LookTypography,
    pub motion: LookMotion,
    pub spacing: LookSpacing,
    pub backdrop_kind: String,
    pub eyebrow_labels: bool,
}

/// Minimum legible body font size for a frame (`36px` landscape / `32px` portrait at 1080p).
pub fn type_floor(width: f64, height: f64) -> f64 {
    let base = if is_portrait_frame(width, height) {
        32.0
    } else {
        36.0
    };
    (base * frame_scale(width, height)).ceil().max(16.0)
}

/// Minimum headline font size for a frame (`64px` landscape / `90px` portrait at 1080p).
pub fn headline_floor(width: f64, height: f64) -> f64 {
    let base = if is_portrait_frame(width, height) {
        90.0
    } else {
        64.0
    };
    (base * frame_scale(width, height)).ceil().max(24.0)
}

/// Return one of the 5 built-in looks (`crisp`, `editorial`, `bold`, `calm`, `data`),
/// matching `engine/blocks/looks.js` 1:1.
pub fn look_of(name: Option<&str>) -> Result<LookSpec, BlocksError> {
    let key = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("crisp")
        .to_ascii_lowercase();

    let spec = match key.as_str() {
        "crisp" => LookSpec {
            name: "crisp".to_string(),
            description: "clean product look: neutral near-black, coral accent, tight snappy motion".to_string(),
            palette: LookPalette {
                bg: "#0E0F11".to_string(),
                surface: "#1B1D21".to_string(),
                text: "#F4F2EE".to_string(),
                muted: "#A6A5A2".to_string(),
                accent: "#FF6B4A".to_string(),
                accent2: "#F2C14E".to_string(),
                border: "#2E3138".to_string(),
            },
            typography: LookTypography {
                display_family: "Inter".to_string(),
                display_weight: 700,
                body_family: "Inter".to_string(),
                body_weight: 500,
                mono_family: "JetBrains Mono".to_string(),
                display_size: 136.0,
                headline_size: 96.0,
                subhead_size: 72.0,
                body_size: 40.0,
                caption_size: 30.0,
                tracking: -0.02,
                line_height: 1.08,
            },
            motion: LookMotion {
                feel: "snappy".to_string(),
                enter_ease: "expo-out".to_string(),
                exit_ease: "ease-in".to_string(),
                move_ease: "in-out".to_string(),
                pop_ease: "back-out".to_string(),
                enter_duration: 0.36,
                exit_duration: 0.24,
                stagger: 0.06,
                hold_drift: 0.025,
            },
            spacing: LookSpacing {
                gap: 24.0,
                pad: 32.0,
                radius: 16.0,
                stroke_width: 2.0,
            },
            backdrop_kind: "solid".to_string(),
            eyebrow_labels: false,
        },
        "editorial" => LookSpec {
            name: "editorial".to_string(),
            description: "magazine look: warm ink background, cream serif headlines, an accent rule, smooth motion".to_string(),
            palette: LookPalette {
                bg: "#17130F".to_string(),
                surface: "#262019".to_string(),
                text: "#F1E9DC".to_string(),
                muted: "#B2A797".to_string(),
                accent: "#E8A25C".to_string(),
                accent2: "#B9C9B0".to_string(),
                border: "#3B3228".to_string(),
            },
            typography: LookTypography {
                display_family: "Noto Serif".to_string(),
                display_weight: 700,
                body_family: "Inter".to_string(),
                body_weight: 400,
                mono_family: "IBM Plex Mono".to_string(),
                display_size: 128.0,
                headline_size: 92.0,
                subhead_size: 70.0,
                body_size: 38.0,
                caption_size: 30.0,
                tracking: -0.01,
                line_height: 1.12,
            },
            motion: LookMotion {
                feel: "smooth".to_string(),
                enter_ease: "quart-out".to_string(),
                exit_ease: "ease-in".to_string(),
                move_ease: "smooth".to_string(),
                pop_ease: "overshoot".to_string(),
                enter_duration: 0.48,
                exit_duration: 0.3,
                stagger: 0.08,
                hold_drift: 0.018,
            },
            spacing: LookSpacing {
                gap: 28.0,
                pad: 36.0,
                radius: 6.0,
                stroke_width: 1.5,
            },
            backdrop_kind: "rule".to_string(),
            eyebrow_labels: false,
        },
        "bold" => LookSpec {
            name: "bold".to_string(),
            description: "loud look: very large heavy type, yellow on charcoal, a surface block, the sharpest motion".to_string(),
            palette: LookPalette {
                bg: "#141414".to_string(),
                surface: "#232323".to_string(),
                text: "#FAFAF7".to_string(),
                muted: "#A8A8A5".to_string(),
                accent: "#FFD23F".to_string(),
                accent2: "#FF6B4A".to_string(),
                border: "#343434".to_string(),
            },
            typography: LookTypography {
                display_family: "Montserrat".to_string(),
                display_weight: 700,
                body_family: "Montserrat".to_string(),
                body_weight: 500,
                mono_family: "JetBrains Mono".to_string(),
                display_size: 156.0,
                headline_size: 112.0,
                subhead_size: 80.0,
                body_size: 42.0,
                caption_size: 30.0,
                tracking: -0.03,
                line_height: 1.02,
            },
            motion: LookMotion {
                feel: "snappy".to_string(),
                enter_ease: "expo-out".to_string(),
                exit_ease: "ease-in".to_string(),
                move_ease: "expo-out".to_string(),
                pop_ease: "back-out".to_string(),
                enter_duration: 0.3,
                exit_duration: 0.2,
                stagger: 0.05,
                hold_drift: 0.035,
            },
            spacing: LookSpacing {
                gap: 20.0,
                pad: 28.0,
                radius: 12.0,
                stroke_width: 3.0,
            },
            backdrop_kind: "block".to_string(),
            eyebrow_labels: false,
        },
        "calm" => LookSpec {
            name: "calm".to_string(),
            description: "quiet look: deep slate green, serif headlines, a slow drifting glow, long gentle motion".to_string(),
            palette: LookPalette {
                bg: "#13201F".to_string(),
                surface: "#1D2E2C".to_string(),
                text: "#E7EFEC".to_string(),
                muted: "#9DB2AC".to_string(),
                accent: "#8FD3C1".to_string(),
                accent2: "#F0C9A0".to_string(),
                border: "#2B403E".to_string(),
            },
            typography: LookTypography {
                display_family: "Noto Serif".to_string(),
                display_weight: 400,
                body_family: "Inter".to_string(),
                body_weight: 400,
                mono_family: "IBM Plex Mono".to_string(),
                display_size: 120.0,
                headline_size: 88.0,
                subhead_size: 68.0,
                body_size: 38.0,
                caption_size: 30.0,
                tracking: 0.0,
                line_height: 1.16,
            },
            motion: LookMotion {
                feel: "calm".to_string(),
                enter_ease: "smooth".to_string(),
                exit_ease: "smooth".to_string(),
                move_ease: "smooth".to_string(),
                pop_ease: "natural".to_string(),
                enter_duration: 0.56,
                exit_duration: 0.38,
                stagger: 0.1,
                hold_drift: 0.014,
            },
            spacing: LookSpacing {
                gap: 32.0,
                pad: 40.0,
                radius: 20.0,
                stroke_width: 1.5,
            },
            backdrop_kind: "glow".to_string(),
            eyebrow_labels: false,
        },
        "data" => LookSpec {
            name: "data".to_string(),
            description: "explainer look: blue-grey background, clear sans type, blue and amber for numbers and charts".to_string(),
            palette: LookPalette {
                bg: "#0F1720".to_string(),
                surface: "#1A2531".to_string(),
                text: "#E6EDF3".to_string(),
                muted: "#95A4B4".to_string(),
                accent: "#4FB0FF".to_string(),
                accent2: "#FFB547".to_string(),
                border: "#263647".to_string(),
            },
            typography: LookTypography {
                display_family: "Inter".to_string(),
                display_weight: 700,
                body_family: "Inter".to_string(),
                body_weight: 400,
                mono_family: "JetBrains Mono".to_string(),
                display_size: 128.0,
                headline_size: 88.0,
                subhead_size: 68.0,
                body_size: 38.0,
                caption_size: 30.0,
                tracking: -0.01,
                line_height: 1.1,
            },
            motion: LookMotion {
                feel: "smooth".to_string(),
                enter_ease: "quart-out".to_string(),
                exit_ease: "ease-in".to_string(),
                move_ease: "in-out".to_string(),
                pop_ease: "expo-out".to_string(),
                enter_duration: 0.38,
                exit_duration: 0.24,
                stagger: 0.06,
                hold_drift: 0.016,
            },
            spacing: LookSpacing {
                gap: 20.0,
                pad: 28.0,
                radius: 10.0,
                stroke_width: 2.0,
            },
            backdrop_kind: "band".to_string(),
            eyebrow_labels: false,
        },
        "paper" => LookSpec {
            name: "paper".to_string(),
            description: "warm paper editorial look: ivory stock, deep ink serif headlines, terracotta rule, smooth motion".to_string(),
            palette: LookPalette {
                bg: "#F6F1E7".to_string(),
                surface: "#EAE2D3".to_string(),
                text: "#1C1915".to_string(),
                muted: "#5E5549".to_string(),
                accent: "#C44D34".to_string(),
                accent2: "#2E6151".to_string(),
                border: "#D2C7B4".to_string(),
            },
            typography: LookTypography {
                display_family: "Noto Serif".to_string(),
                display_weight: 700,
                body_family: "Inter".to_string(),
                body_weight: 400,
                mono_family: "IBM Plex Mono".to_string(),
                display_size: 128.0,
                headline_size: 92.0,
                subhead_size: 70.0,
                body_size: 38.0,
                caption_size: 30.0,
                tracking: -0.015,
                line_height: 1.12,
            },
            motion: LookMotion {
                feel: "smooth".to_string(),
                enter_ease: "quart-out".to_string(),
                exit_ease: "ease-in".to_string(),
                move_ease: "smooth".to_string(),
                pop_ease: "overshoot".to_string(),
                enter_duration: 0.46,
                exit_duration: 0.28,
                stagger: 0.08,
                hold_drift: 0.018,
            },
            spacing: LookSpacing {
                gap: 28.0,
                pad: 36.0,
                radius: 6.0,
                stroke_width: 1.5,
            },
            backdrop_kind: "rule".to_string(),
            eyebrow_labels: false,
        },
        "daylight" => LookSpec {
            name: "daylight".to_string(),
            description: "crisp studio light look: bright neutral ground, cobalt accent, tight snappy motion".to_string(),
            palette: LookPalette {
                bg: "#F7F8FA".to_string(),
                surface: "#EAEEF4".to_string(),
                text: "#11151E".to_string(),
                muted: "#556070".to_string(),
                accent: "#175CD3".to_string(),
                accent2: "#D94832".to_string(),
                border: "#D0D7E2".to_string(),
            },
            typography: LookTypography {
                display_family: "Inter".to_string(),
                display_weight: 700,
                body_family: "Inter".to_string(),
                body_weight: 400,
                mono_family: "JetBrains Mono".to_string(),
                display_size: 136.0,
                headline_size: 96.0,
                subhead_size: 72.0,
                body_size: 40.0,
                caption_size: 30.0,
                tracking: -0.025,
                line_height: 1.06,
            },
            motion: LookMotion {
                feel: "snappy".to_string(),
                enter_ease: "expo-out".to_string(),
                exit_ease: "ease-in".to_string(),
                move_ease: "in-out".to_string(),
                pop_ease: "back-out".to_string(),
                enter_duration: 0.34,
                exit_duration: 0.22,
                stagger: 0.06,
                hold_drift: 0.024,
            },
            spacing: LookSpacing {
                gap: 24.0,
                pad: 32.0,
                radius: 14.0,
                stroke_width: 2.0,
            },
            backdrop_kind: "solid".to_string(),
            eyebrow_labels: false,
        },
        "linen" => LookSpec {
            name: "linen".to_string(),
            description: "soft warm calm look: sand paper ground, gentle serif display, forest accent, calm motion".to_string(),
            palette: LookPalette {
                bg: "#F1ECE3".to_string(),
                surface: "#E5DDD0".to_string(),
                text: "#231F1A".to_string(),
                muted: "#645B4F".to_string(),
                accent: "#3D6B62".to_string(),
                accent2: "#A85E44".to_string(),
                border: "#CDC2B0".to_string(),
            },
            typography: LookTypography {
                display_family: "Noto Serif".to_string(),
                display_weight: 400,
                body_family: "Inter".to_string(),
                body_weight: 400,
                mono_family: "IBM Plex Mono".to_string(),
                display_size: 120.0,
                headline_size: 88.0,
                subhead_size: 68.0,
                body_size: 38.0,
                caption_size: 30.0,
                tracking: 0.0,
                line_height: 1.16,
            },
            motion: LookMotion {
                feel: "calm".to_string(),
                enter_ease: "smooth".to_string(),
                exit_ease: "smooth".to_string(),
                move_ease: "smooth".to_string(),
                pop_ease: "natural".to_string(),
                enter_duration: 0.54,
                exit_duration: 0.36,
                stagger: 0.1,
                hold_drift: 0.014,
            },
            spacing: LookSpacing {
                gap: 32.0,
                pad: 40.0,
                radius: 18.0,
                stroke_width: 1.5,
            },
            backdrop_kind: "glow".to_string(),
            eyebrow_labels: false,
        },
        "sage" => LookSpec {
            name: "sage".to_string(),
            description: "tinted editorial look: pale sage ground, pine ink, geometric display paired with serif body".to_string(),
            palette: LookPalette {
                bg: "#E8EEE9".to_string(),
                surface: "#DAE3DC".to_string(),
                text: "#16231C".to_string(),
                muted: "#4A5E52".to_string(),
                accent: "#225546".to_string(),
                accent2: "#BA563B".to_string(),
                border: "#BECCC1".to_string(),
            },
            typography: LookTypography {
                display_family: "Montserrat".to_string(),
                display_weight: 600,
                body_family: "Noto Serif".to_string(),
                body_weight: 400,
                mono_family: "IBM Plex Mono".to_string(),
                display_size: 128.0,
                headline_size: 92.0,
                subhead_size: 70.0,
                body_size: 38.0,
                caption_size: 30.0,
                tracking: -0.015,
                line_height: 1.14,
            },
            motion: LookMotion {
                feel: "smooth".to_string(),
                enter_ease: "quart-out".to_string(),
                exit_ease: "ease-in".to_string(),
                move_ease: "smooth".to_string(),
                pop_ease: "overshoot".to_string(),
                enter_duration: 0.44,
                exit_duration: 0.28,
                stagger: 0.08,
                hold_drift: 0.018,
            },
            spacing: LookSpacing {
                gap: 26.0,
                pad: 34.0,
                radius: 8.0,
                stroke_width: 1.5,
            },
            backdrop_kind: "rule".to_string(),
            eyebrow_labels: false,
        },
        "cobalt" => LookSpec {
            name: "cobalt".to_string(),
            description: "tinted editorial explainer look: cool mist ground, deep navy ink, crisp cobalt and rust accents".to_string(),
            palette: LookPalette {
                bg: "#ECF1F8".to_string(),
                surface: "#DFE7F2".to_string(),
                text: "#10203A".to_string(),
                muted: "#455B7A".to_string(),
                accent: "#1D4ED8".to_string(),
                accent2: "#C2410C".to_string(),
                border: "#C2CFE0".to_string(),
            },
            typography: LookTypography {
                display_family: "Inter".to_string(),
                display_weight: 700,
                body_family: "Inter".to_string(),
                body_weight: 500,
                mono_family: "JetBrains Mono".to_string(),
                display_size: 132.0,
                headline_size: 92.0,
                subhead_size: 70.0,
                body_size: 38.0,
                caption_size: 30.0,
                tracking: -0.02,
                line_height: 1.08,
            },
            motion: LookMotion {
                feel: "snappy".to_string(),
                enter_ease: "quart-out".to_string(),
                exit_ease: "ease-in".to_string(),
                move_ease: "in-out".to_string(),
                pop_ease: "expo-out".to_string(),
                enter_duration: 0.36,
                exit_duration: 0.24,
                stagger: 0.06,
                hold_drift: 0.018,
            },
            spacing: LookSpacing {
                gap: 22.0,
                pad: 30.0,
                radius: 10.0,
                stroke_width: 2.0,
            },
            backdrop_kind: "band".to_string(),
            eyebrow_labels: false,
        },
        "contrast" => LookSpec {
            name: "contrast".to_string(),
            description: "high-contrast dark look: pure charcoal, crisp white type, vermilion and teal accents".to_string(),
            palette: LookPalette {
                bg: "#0B0B0C".to_string(),
                surface: "#18181B".to_string(),
                text: "#FFFFFF".to_string(),
                muted: "#B8B8BE".to_string(),
                accent: "#FF4A2B".to_string(),
                accent2: "#14B8A6".to_string(),
                border: "#35353C".to_string(),
            },
            typography: LookTypography {
                display_family: "Montserrat".to_string(),
                display_weight: 700,
                body_family: "Inter".to_string(),
                body_weight: 500,
                mono_family: "JetBrains Mono".to_string(),
                display_size: 152.0,
                headline_size: 108.0,
                subhead_size: 78.0,
                body_size: 42.0,
                caption_size: 30.0,
                tracking: -0.03,
                line_height: 1.02,
            },
            motion: LookMotion {
                feel: "snappy".to_string(),
                enter_ease: "expo-out".to_string(),
                exit_ease: "ease-in".to_string(),
                move_ease: "expo-out".to_string(),
                pop_ease: "back-out".to_string(),
                enter_duration: 0.3,
                exit_duration: 0.2,
                stagger: 0.05,
                hold_drift: 0.03,
            },
            spacing: LookSpacing {
                gap: 20.0,
                pad: 28.0,
                radius: 8.0,
                stroke_width: 2.5,
            },
            backdrop_kind: "block".to_string(),
            eyebrow_labels: false,
        },
        "poster" => LookSpec {
            name: "poster".to_string(),
            description: "high-contrast light poster look: ivory ground, jet black type, crimson and deep teal accents".to_string(),
            palette: LookPalette {
                bg: "#FFFDF7".to_string(),
                surface: "#F0EBE0".to_string(),
                text: "#111111".to_string(),
                muted: "#524E48".to_string(),
                accent: "#C82333".to_string(),
                accent2: "#0F4C5C".to_string(),
                border: "#D2CCC0".to_string(),
            },
            typography: LookTypography {
                display_family: "Montserrat".to_string(),
                display_weight: 700,
                body_family: "Inter".to_string(),
                body_weight: 500,
                mono_family: "JetBrains Mono".to_string(),
                display_size: 148.0,
                headline_size: 106.0,
                subhead_size: 76.0,
                body_size: 40.0,
                caption_size: 30.0,
                tracking: -0.025,
                line_height: 1.04,
            },
            motion: LookMotion {
                feel: "snappy".to_string(),
                enter_ease: "expo-out".to_string(),
                exit_ease: "ease-in".to_string(),
                move_ease: "expo-out".to_string(),
                pop_ease: "back-out".to_string(),
                enter_duration: 0.32,
                exit_duration: 0.22,
                stagger: 0.05,
                hold_drift: 0.028,
            },
            spacing: LookSpacing {
                gap: 22.0,
                pad: 30.0,
                radius: 8.0,
                stroke_width: 2.5,
            },
            backdrop_kind: "block".to_string(),
            eyebrow_labels: false,
        },
        other => {
            return Err(BlocksError::InvalidInput(format!(
                "unknown look \"{other}\": expected one of {}",
                STYLE_POOL_NAMES.join(", ")
            )));
        }
    };
    Ok(spec)
}

/// Deterministically pick a classic look from `seed`, matching `engine/blocks/looks.js` `seededLook`.
pub fn seeded_look(seed: u32) -> &'static str {
    let mut hash = (seed ^ 0x9e37_79b9).wrapping_mul(0x85eb_ca6b);
    hash = (hash ^ (hash >> 15)).wrapping_mul(0xc2b2_ae35);
    let idx = ((hash ^ (hash >> 13)) as usize) % LOOK_NAMES.len();
    LOOK_NAMES[idx]
}

/// Deterministically pick a look from the expanded 12-look pool (light, paper, tinted, high-contrast, dark).
pub fn seeded_style_look(seed: u32) -> &'static str {
    let mut hash = (seed ^ 0x9e37_79b9).wrapping_mul(0x85eb_ca6b);
    hash = (hash ^ (hash >> 15)).wrapping_mul(0xc2b2_ae35);
    let idx = ((hash ^ (hash >> 13)) as usize) % STYLE_POOL_NAMES.len();
    STYLE_POOL_NAMES[idx]
}

/// Resolve a `ResolvedStyle` for `look`, optional `brand`, frame size, and `seed`.
pub fn style_for(
    look: Option<&str>,
    brand: Option<&Brand>,
    width: f64,
    height: f64,
    seed: u32,
) -> Result<ResolvedStyle, BlocksError> {
    let spec = look_of(look)?;
    let scale = frame_scale(width, height);
    let floor = type_floor(width, height);

    let mut palette = spec.palette;
    let mut typography = spec.typography;
    let mut motion = spec.motion;
    let mut spacing = spec.spacing;

    if let Some(b) = brand {
        if let Some(colors) = &b.colors {
            if let Some(bg) = &colors.bg {
                palette.bg = bg.clone();
            }
            if let Some(surface) = &colors.surface {
                palette.surface = surface.clone();
            }
            if let Some(text) = &colors.text {
                palette.text = text.clone();
            }
            if let Some(accent) = &colors.accent {
                palette.accent = accent.clone();
            }
            if let Some(accent2) = &colors.accent2 {
                palette.accent2 = accent2.clone();
            }
            // Keep muted readable between bg and text
            if let Some(mixed) = mix_hex_color(&palette.text, &palette.bg, 0.35) {
                palette.muted = mixed;
            }
            if let Some(border) = mix_hex_color(&palette.surface, &palette.text, 0.16) {
                palette.border = border;
            }
        }
        if let Some(fonts) = &b.fonts {
            if let Some(first) = fonts.first() {
                typography.display_family = first.family.clone();
                if let Some(w) = first.weight {
                    typography.display_weight = w;
                }
            }
            if let Some(second) = fonts.get(1) {
                typography.body_family = second.family.clone();
                if let Some(w) = second.weight {
                    typography.body_weight = w;
                }
            } else if let Some(first) = fonts.first() {
                typography.body_family = first.family.clone();
            }
        }
        if let Some(mf) = b.motion {
            let feel_name = match mf {
                MotionFeel::Snappy => "snappy",
                MotionFeel::Smooth => "smooth",
                MotionFeel::Calm => "calm",
            };
            motion.feel = feel_name.to_string();
            let mult = feel_of(feel_name);
            motion.enter_duration = round_n(DURATION_BASE * mult, 3);
            motion.exit_duration = round_n(DURATION_FAST * mult, 3);
        }
    }

    // Ensure readable text contrast against background
    if let Some(bg_rgba) = parse_hex_color(&palette.bg)
        && contrast_ratio(&palette.bg, &palette.text).is_some_and(|r| r < 4.5)
    {
        let luma =
            (0.2126 * bg_rgba.r as f64 + 0.7152 * bg_rgba.g as f64 + 0.0722 * bg_rgba.b as f64)
                / 255.0;
        palette.text = if luma > 0.5 {
            "#111318".to_string()
        } else {
            "#F8FAFC".to_string()
        };
    }

    // Portrait scale overrides matching `engine/blocks/looks.js`
    if is_portrait_frame(width, height) {
        let (p_disp, p_h1, p_h2, p_body, p_cap) = match spec.name.as_str() {
            "crisp" => (150.0, 112.0, 96.0, 44.0, 34.0),
            "editorial" => (140.0, 108.0, 94.0, 42.0, 34.0),
            "bold" => (164.0, 124.0, 100.0, 46.0, 34.0),
            "calm" => (132.0, 104.0, 92.0, 42.0, 34.0),
            "data" => (140.0, 104.0, 92.0, 42.0, 34.0),
            _ => (150.0, 112.0, 96.0, 44.0, 34.0),
        };
        typography.display_size = p_disp;
        typography.headline_size = p_h1;
        typography.subhead_size = p_h2;
        typography.body_size = p_body;
        typography.caption_size = p_cap;
    }

    // Scale typography & spacing proportionally to frame size, honoring type floors
    let h_floor = headline_floor(width, height);
    typography.display_size = (typography.display_size * scale).round().max(h_floor);
    typography.headline_size = (typography.headline_size * scale).round().max(h_floor);
    typography.subhead_size = (typography.subhead_size * scale).round().max(h_floor);
    typography.body_size = (typography.body_size * scale).round().max(floor);
    typography.caption_size = (typography.caption_size * scale).round().max(floor);
    spacing.gap = (spacing.gap * scale).round().max(8.0);
    spacing.pad = (spacing.pad * scale).round().max(12.0);
    spacing.radius = (spacing.radius * scale).round().max(2.0);
    spacing.stroke_width = round_n((spacing.stroke_width * scale).max(1.0), 2);

    Ok(ResolvedStyle {
        look: spec.name,
        seed,
        scale,
        palette,
        typography,
        motion,
        spacing,
        backdrop_kind: spec.backdrop_kind,
        eyebrow_labels: false,
    })
}

// ---------------------------------------------------------------------------
// Timing (`engine/blocks/timing.js`)
// ---------------------------------------------------------------------------

/// Timing anchor parsed from `at` strings (`"1.5"`, `"2s"`, `"beat:4"`, `"cue:drop"`, `"after:0.2"`).
#[derive(Debug, Clone, PartialEq)]
pub enum TimingAnchor {
    Seconds(f64),
    Beat(f64),
    Cue(String),
    After(f64),
    End(f64),
}

/// Context for resolving timing anchors inside a scene.
#[derive(Debug, Clone, Default)]
pub struct TimingContext {
    pub scene_duration: f64,
    pub rhythm: Option<Rhythm>,
    pub cues: Vec<Cue>,
    pub last_end: f64,
}

/// Parse an `at` timing value (number or string token).
pub fn parse_at(raw: &Value) -> Result<TimingAnchor, BlocksError> {
    if let Some(n) = raw.as_f64() {
        if n.is_finite() && n >= 0.0 {
            return Ok(TimingAnchor::Seconds(n));
        }
        return Err(BlocksError::InvalidInput(format!("invalid time {n}")));
    }
    let Some(s) = raw.as_str().map(str::trim) else {
        return Ok(TimingAnchor::Seconds(0.0));
    };
    if s.is_empty() || s.eq_ignore_ascii_case("start") {
        return Ok(TimingAnchor::Seconds(0.0));
    }
    if let Some(rest) = s.strip_prefix("beat:") {
        let b = rest
            .trim()
            .parse::<f64>()
            .map_err(|_| BlocksError::InvalidInput(format!("invalid beat anchor \"{s}\"")))?;
        return Ok(TimingAnchor::Beat(b));
    }
    if let Some(rest) = s.strip_prefix("cue:") {
        let name = rest.trim();
        if name.is_empty() {
            return Err(BlocksError::InvalidInput("empty cue name".to_string()));
        }
        return Ok(TimingAnchor::Cue(name.to_string()));
    }
    if let Some(rest) = s.strip_prefix("after:") {
        let offset = rest
            .trim()
            .trim_end_matches('s')
            .parse::<f64>()
            .map_err(|_| BlocksError::InvalidInput(format!("invalid after anchor \"{s}\"")))?;
        return Ok(TimingAnchor::After(offset));
    }
    if let Some(rest) = s.strip_prefix("end:") {
        let offset = rest
            .trim()
            .trim_end_matches('s')
            .parse::<f64>()
            .map_err(|_| BlocksError::InvalidInput(format!("invalid end anchor \"{s}\"")))?;
        return Ok(TimingAnchor::End(offset));
    }
    let trimmed = s.trim_end_matches('s');
    let secs = trimmed
        .parse::<f64>()
        .map_err(|_| BlocksError::InvalidInput(format!("invalid timing anchor \"{s}\"")))?;
    Ok(TimingAnchor::Seconds(secs.max(0.0)))
}

/// Resolve a `TimingAnchor` into seconds using scene cues, rhythm, and `last_end`.
pub fn resolve_at(anchor: &TimingAnchor, ctx: &TimingContext) -> f64 {
    let raw = match anchor {
        TimingAnchor::Seconds(s) => *s,
        TimingAnchor::Beat(b) => {
            if let Some(r) = &ctx.rhythm {
                if r.bpm > 0.0 {
                    r.offset + (*b - 1.0).max(0.0) * (60.0 / r.bpm)
                } else {
                    (*b - 1.0).max(0.0) * 0.5
                }
            } else {
                (*b - 1.0).max(0.0) * 0.5
            }
        }
        TimingAnchor::Cue(name) => ctx
            .cues
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(name))
            .map(|c| c.time)
            .unwrap_or(ctx.last_end),
        TimingAnchor::After(offset) => (ctx.last_end + *offset).max(0.0),
        TimingAnchor::End(offset) => (ctx.scene_duration + *offset).max(0.0),
    };
    round_n(raw.max(0.0), 3)
}

/// Compute `[start, end]` window across an array of serialized animations.
pub fn animation_window(animations: &[Value]) -> Option<(f64, f64)> {
    let mut start = f64::INFINITY;
    let mut end = f64::NEG_INFINITY;
    for a in animations {
        if let Some(s) = a.get("start").and_then(Value::as_f64) {
            let d = a.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
            start = start.min(s);
            end = end.max(s + d);
        }
    }
    if start.is_finite() && end.is_finite() {
        Some((round_n(start, 3), round_n(end, 3)))
    } else {
        None
    }
}

/// Return the latest end time of entrance animations across a list of layers.
pub fn last_entrance_end(layers: &[Value]) -> f64 {
    let mut max_end = 0.0f64;
    for layer in layers {
        if let Some(anims) = layer.get("animations").and_then(Value::as_array) {
            for a in anims {
                let op = a.get("kind").and_then(Value::as_str).unwrap_or("");
                if matches!(op, "in" | "custom") {
                    let s = a.get("start").and_then(Value::as_f64).unwrap_or(0.0);
                    let d = a.get("duration").and_then(Value::as_f64).unwrap_or(0.0);
                    max_end = max_end.max(s + d);
                }
            }
        }
    }
    round_n(max_end, 3)
}

// ---------------------------------------------------------------------------
// Hold & Backdrop (`engine/blocks/hold.js`, `engine/blocks/backdrop.js`)
// ---------------------------------------------------------------------------

/// Build a gentle continuous hold drift animation (slow zoom/float so beats never look frozen).
pub fn hold_motion(id: &str, start: f64, duration: f64, base_scale: f64, drift: f64) -> Value {
    let dur = duration.max(0.4);
    let end_scale = round_n(base_scale * (1.0 + drift.clamp(-0.08, 0.08)), 4);
    json!({
        "id": id,
        "name": "Hold Drift",
        "kind": "custom",
        "start": round_n(start.max(0.0), 3),
        "duration": round_n(dur, 3),
        "easing": "linear",
        "from": { "scaleX": round_n(base_scale, 4), "scaleY": round_n(base_scale, 4) },
        "to": { "scaleX": end_scale, "scaleY": end_scale }
    })
}

/// Build a focused screen-push animation toward a busy region `[bx, by, bw, bh]` (in %).
pub fn screen_push(
    id: &str,
    start: f64,
    duration: f64,
    layer_box: RectBox,
    busy_pct: [f64; 4],
    zoom: f64,
) -> Value {
    let z = zoom.clamp(1.04, 1.45);
    let cx = (busy_pct[0] + busy_pct[2] * 0.5) / 100.0;
    let cy = (busy_pct[1] + busy_pct[3] * 0.5) / 100.0;
    let dx = (0.5 - cx) * layer_box.width * (z - 1.0) * 0.6;
    let dy = (0.5 - cy) * layer_box.height * (z - 1.0) * 0.6;
    json!({
        "id": id,
        "name": "Screen Push",
        "kind": "custom",
        "start": round_n(start.max(0.0), 3),
        "duration": round_n(duration.max(0.35), 3),
        "easing": "smooth",
        "from": {
            "x": round_n(layer_box.x, 1),
            "y": round_n(layer_box.y, 1),
            "scaleX": 1.0,
            "scaleY": 1.0
        },
        "to": {
            "x": round_n(layer_box.x + dx, 1),
            "y": round_n(layer_box.y + dy, 1),
            "scaleX": round_n(z, 4),
            "scaleY": round_n(z, 4)
        }
    })
}

/// Generate subtle look-appropriate backdrop layers (`decor`/`background` role, non-intrusive).
pub fn backdrop_layers(style: &ResolvedStyle, width: f64, height: f64, prefix: &str) -> Vec<Value> {
    let mut out = Vec::new();
    match style.backdrop_kind.as_str() {
        "band" | "subtle-grid" | "data-grid" => {
            let step = (width.min(height) / 10.0).round().max(64.0);
            let mut d = String::new();
            let mut x = step;
            while x < width {
                d.push_str(&format!("M{x:.0} 0L{x:.0} {height:.0}"));
                x += step;
            }
            let mut y = step;
            while y < height {
                d.push_str(&format!("M0 {y:.0}L{width:.0} {y:.0}"));
                y += step;
            }
            out.push(json!({
                "id": format!("{prefix}-grid"),
                "type": "path",
                "name": "Backdrop Grid",
                "role": "background",
                "x": 0.0,
                "y": 0.0,
                "width": width,
                "height": height,
                "path": d,
                "fill": style.palette.border,
                "fillEnabled": false,
                "stroke": style.palette.border,
                "strokeWidth": 1.0,
                "opacity": 0.32,
                "animations": []
            }));
        }
        "rule" | "paper-rules" => {
            let margin = (width * 0.05).round();
            let y_top = (height * 0.08).round();
            let y_bot = (height * 0.92).round();
            out.push(json!({
                "id": format!("{prefix}-rule-top"),
                "type": "rectangle",
                "name": "Top Rule",
                "role": "background",
                "x": margin,
                "y": y_top,
                "width": (width - margin * 2.0).max(1.0),
                "height": 2.0,
                "fill": style.palette.border,
                "opacity": 0.7,
                "animations": []
            }));
            out.push(json!({
                "id": format!("{prefix}-rule-bottom"),
                "type": "rectangle",
                "name": "Bottom Rule",
                "role": "background",
                "x": margin,
                "y": y_bot,
                "width": (width - margin * 2.0).max(1.0),
                "height": 2.0,
                "fill": style.palette.border,
                "opacity": 0.7,
                "animations": []
            }));
        }
        "block" | "accent-corner" => {
            let bar_w = (width * 0.14).round();
            let bar_h = (height * 0.014).round().max(8.0);
            out.push(json!({
                "id": format!("{prefix}-accent-bar"),
                "type": "rectangle",
                "name": "Accent Bar",
                "role": "decor",
                "x": (width * 0.05).round(),
                "y": (height * 0.05).round(),
                "width": bar_w,
                "height": bar_h,
                "fill": style.palette.accent,
                "opacity": 0.95,
                "animations": []
            }));
        }
        _ => {
            // Soft minimal surface frame
            let inset = (width.min(height) * 0.035).round();
            out.push(json!({
                "id": format!("{prefix}-surface"),
                "type": "rectangle",
                "name": "Backdrop Surface",
                "role": "background",
                "x": inset,
                "y": inset,
                "width": (width - inset * 2.0).max(1.0),
                "height": (height - inset * 2.0).max(1.0),
                "radius": style.spacing.radius,
                "fill": style.palette.surface,
                "opacity": 0.42,
                "animations": []
            }));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Shared build helpers (`engine/blocks/build.js`)
// ---------------------------------------------------------------------------

/// Round `v` to `digits` decimal places.
pub fn round_n(v: f64, digits: u32) -> f64 {
    let factor = 10f64.powi(digits as i32);
    (v * factor).round() / factor
}

/// Deterministic PRNG matching JS `seeded(seed)` (`(seed * 2654435761) >>> 0` then Mulberry32).
pub fn seeded_rng(seed: u32) -> Mulberry32 {
    let mixed = seed.wrapping_mul(2654435761);
    Mulberry32::new(mixed)
}

/// Deterministic hash of a string seed label to `u32`.
pub fn hash_seed(label: &str, base: u32) -> u32 {
    let mut h: u32 = 2166136261 ^ base;
    for b in label.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(16777619);
    }
    h
}

/// Format an `#RRGGBB` hex color with alpha as `#RRGGBBAA`.
pub fn with_alpha(hex: &str, alpha: f64) -> String {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    let trimmed = hex.trim();
    if let Some(body) = trimmed.strip_prefix('#') {
        if body.len() == 6 {
            return format!("#{body}{a:02X}");
        }
        if body.len() == 8 {
            return format!("#{body_rgb}{a:02X}", body_rgb = &body[..6]);
        }
    }
    trimmed.to_string()
}

/// Recommended reading hold seconds for a beat's text content (minimum 1.6s).
pub fn read_seconds(texts: &[&str]) -> f64 {
    let combined = texts
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if combined.is_empty() {
        return 2.0;
    }
    round_n(recommended_hold(&combined).max(1.6), 2)
}

/// Entrance animation helper producing a schema-valid `operation: "in"` JSON object.
pub fn entrance_anim(
    id: &str,
    name: &str,
    start: f64,
    duration: f64,
    easing: &str,
    from: Map<String, Value>,
    to: Map<String, Value>,
) -> Value {
    json!({
        "id": id,
        "name": name,
        "kind": "in",
        "start": round_n(start.max(0.0), 3),
        "duration": round_n(duration.max(0.08), 3),
        "easing": easing_of(easing),
        "from": from,
        "to": to
    })
}

/// Exit animation helper producing a schema-valid `operation: "out"` JSON object.
pub fn exit_anim(
    id: &str,
    name: &str,
    start: f64,
    duration: f64,
    easing: &str,
    from: Map<String, Value>,
    to: Map<String, Value>,
) -> Value {
    json!({
        "id": id,
        "name": name,
        "kind": "out",
        "start": round_n(start.max(0.0), 3),
        "duration": round_n(duration.max(0.08), 3),
        "easing": easing_of(easing),
        "from": from,
        "to": to
    })
}

/// Custom timed animation helper producing a schema-valid `operation: "custom"` JSON object.
pub fn custom_anim(
    id: &str,
    name: &str,
    start: f64,
    duration: f64,
    easing: &str,
    from: Map<String, Value>,
    to: Map<String, Value>,
) -> Value {
    json!({
        "id": id,
        "name": name,
        "kind": "custom",
        "start": round_n(start.max(0.0), 3),
        "duration": round_n(duration.max(0.05), 3),
        "easing": easing_of(easing),
        "from": from,
        "to": to
    })
}

/// Build a JSON map from key-value pairs for animation `from`/`to` blocks.
pub fn kv_map(pairs: &[(&str, Value)]) -> Map<String, Value> {
    let mut m = Map::new();
    for (k, v) in pairs {
        m.insert((*k).to_string(), v.clone());
    }
    m
}

/// Build a `kino-ops` `add_layer` operation from a complete layer JSON object.
pub fn layer_to_add_op(scene_id: &str, layer: &Value) -> Value {
    let layer_type = layer
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("rectangle");
    let mut props = layer.as_object().cloned().unwrap_or_default();
    props.remove("type");
    json!({
        "type": "add_layer",
        "sceneId": scene_id,
        "layerType": layer_type,
        "properties": Value::Object(props)
    })
}

/// Convert a batch of layer JSON objects into `kino-ops` `add_layer` operations.
pub fn layers_to_add_ops(scene_id: &str, layers: &[Value]) -> Vec<Value> {
    layers
        .iter()
        .map(|l| layer_to_add_op(scene_id, l))
        .collect()
}

/// Align an inner size `(w, h)` inside an outer box `outer`.
pub fn align_in(outer: RectBox, w: f64, h: f64, h_align: &str, v_align: &str) -> RectBox {
    let x = match h_align {
        "left" => outer.x,
        "right" => outer.right() - w,
        _ => outer.x + (outer.width - w) * 0.5,
    };
    let y = match v_align {
        "top" => outer.y,
        "bottom" => outer.bottom() - h,
        _ => outer.y + (outer.height - h) * 0.5,
    };
    RectBox::new(x.round(), y.round(), w.round(), h.round())
}

/// Build a schema-valid text layer JSON object.
#[allow(clippy::too_many_arguments)]
pub fn text_layer_val(
    id: &str,
    name: &str,
    text: &str,
    box_rect: RectBox,
    font_family: &str,
    font_weight: u32,
    font_size: f64,
    fill: &str,
    align: &str,
    role: &str,
    animations: Vec<Value>,
) -> Value {
    json!({
        "id": id,
        "type": "text",
        "name": name,
        "role": role,
        "text": text,
        "x": round_n(box_rect.x, 1),
        "y": round_n(box_rect.y, 1),
        "width": round_n(box_rect.width.max(20.0), 1),
        "height": round_n(box_rect.height.max(20.0), 1),
        "fontFamily": font_family,
        "fontWeight": font_weight,
        "fontSize": round_n(font_size.max(12.0), 1),
        "fill": fill,
        "textAlign": align,
        "verticalAlign": "middle",
        "lineHeight": 1.12,
        "opacity": 1.0,
        "animations": animations
    })
}

/// Build a schema-valid rectangle or ellipse layer JSON object.
#[allow(clippy::too_many_arguments)]
pub fn shape_layer_val(
    id: &str,
    layer_type: &str,
    name: &str,
    box_rect: RectBox,
    fill: &str,
    corner_radius: Option<f64>,
    role: &str,
    animations: Vec<Value>,
) -> Value {
    let mut obj = Map::new();
    obj.insert("id".into(), Value::String(id.to_string()));
    obj.insert("type".into(), Value::String(layer_type.to_string()));
    obj.insert("name".into(), Value::String(name.to_string()));
    obj.insert("role".into(), Value::String(role.to_string()));
    obj.insert("x".into(), Value::from(round_n(box_rect.x, 1)));
    obj.insert("y".into(), Value::from(round_n(box_rect.y, 1)));
    obj.insert(
        "width".into(),
        Value::from(round_n(box_rect.width.max(1.0), 1)),
    );
    obj.insert(
        "height".into(),
        Value::from(round_n(box_rect.height.max(1.0), 1)),
    );
    obj.insert("fill".into(), Value::String(fill.to_string()));
    obj.insert("opacity".into(), Value::from(1.0));
    if let Some(r) = corner_radius
        && layer_type == "rectangle"
    {
        obj.insert("radius".into(), Value::from(round_n(r.max(0.0), 1)));
    }
    if fill == "transparent" {
        obj.insert("fill".into(), Value::String("#000000".to_string()));
        obj.insert("fillEnabled".into(), Value::Bool(false));
    }
    obj.insert("animations".into(), Value::Array(animations));
    Value::Object(obj)
}

/// Build a schema-valid path layer JSON object.
#[allow(clippy::too_many_arguments)]
pub fn path_layer_val(
    id: &str,
    name: &str,
    box_rect: RectBox,
    path_data: &str,
    fill: &str,
    stroke_color: Option<&str>,
    stroke_width: f64,
    role: &str,
    animations: Vec<Value>,
) -> Value {
    let mut obj = Map::new();
    obj.insert("id".into(), Value::String(id.to_string()));
    obj.insert("type".into(), Value::String("path".to_string()));
    obj.insert("name".into(), Value::String(name.to_string()));
    obj.insert("role".into(), Value::String(role.to_string()));
    obj.insert("x".into(), Value::from(round_n(box_rect.x, 1)));
    obj.insert("y".into(), Value::from(round_n(box_rect.y, 1)));
    obj.insert(
        "width".into(),
        Value::from(round_n(box_rect.width.max(1.0), 1)),
    );
    obj.insert(
        "height".into(),
        Value::from(round_n(box_rect.height.max(1.0), 1)),
    );
    obj.insert("path".into(), Value::String(path_data.to_string()));
    if fill == "transparent" {
        obj.insert("fill".into(), Value::String("#000000".to_string()));
        obj.insert("fillEnabled".into(), Value::Bool(false));
    } else {
        obj.insert("fill".into(), Value::String(fill.to_string()));
        obj.insert("fillEnabled".into(), Value::Bool(true));
    }
    if let Some(sc) = stroke_color {
        obj.insert("stroke".into(), Value::String(sc.to_string()));
        obj.insert(
            "strokeWidth".into(),
            Value::from(round_n(stroke_width.max(1.0), 2)),
        );
    }
    obj.insert("opacity".into(), Value::from(1.0));
    obj.insert("animations".into(), Value::Array(animations));
    Value::Object(obj)
}

/// Build a schema-valid image layer JSON object.
pub fn image_layer_val(
    id: &str,
    name: &str,
    src: &str,
    box_rect: RectBox,
    corner_radius: f64,
    role: &str,
    animations: Vec<Value>,
) -> Value {
    json!({
        "id": id,
        "type": "image",
        "name": name,
        "role": role,
        "src": src,
        "x": round_n(box_rect.x, 1),
        "y": round_n(box_rect.y, 1),
        "width": round_n(box_rect.width.max(1.0), 1),
        "height": round_n(box_rect.height.max(1.0), 1),
        "radius": round_n(corner_radius.max(0.0), 1),
        "opacity": 1.0,
        "animations": animations
    })
}

/// Build a schema-valid video layer JSON object.
#[allow(clippy::too_many_arguments)]
pub fn video_layer_val(
    id: &str,
    name: &str,
    src: &str,
    box_rect: RectBox,
    media_start: f64,
    media_in: f64,
    media_out: Option<f64>,
    role: &str,
    animations: Vec<Value>,
) -> Value {
    let mut obj = Map::new();
    obj.insert("id".into(), Value::String(id.to_string()));
    obj.insert("type".into(), Value::String("video".to_string()));
    obj.insert("name".into(), Value::String(name.to_string()));
    obj.insert("role".into(), Value::String(role.to_string()));
    obj.insert("src".into(), Value::String(src.to_string()));
    obj.insert("x".into(), Value::from(round_n(box_rect.x, 1)));
    obj.insert("y".into(), Value::from(round_n(box_rect.y, 1)));
    obj.insert(
        "width".into(),
        Value::from(round_n(box_rect.width.max(1.0), 1)),
    );
    obj.insert(
        "height".into(),
        Value::from(round_n(box_rect.height.max(1.0), 1)),
    );
    obj.insert(
        "mediaStart".into(),
        Value::from(round_n(media_start.max(0.0), 3)),
    );
    obj.insert(
        "mediaOffset".into(),
        Value::from(round_n(media_in.max(0.0), 3)),
    );
    if let Some(mo) = media_out {
        let dur = (mo - media_in).max(0.04);
        obj.insert("mediaDuration".into(), Value::from(round_n(dur, 3)));
    }
    obj.insert("opacity".into(), Value::from(1.0));
    obj.insert("animations".into(), Value::Array(animations));
    Value::Object(obj)
}

/// Helper to read a string field from a JSON parameter map with fallback.
pub fn str_param<'a>(params: &'a BTreeMap<String, Value>, key: &str, default: &'a str) -> &'a str {
    params
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
}

/// Helper to read an f64 field from a JSON parameter map with fallback.
pub fn f64_param(params: &BTreeMap<String, Value>, key: &str, default: f64) -> f64 {
    params
        .get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

/// Helper to read a bool field from a JSON parameter map with fallback.
pub fn bool_param(params: &BTreeMap<String, Value>, key: &str, default: bool) -> bool {
    params.get(key).and_then(Value::as_bool).unwrap_or(default)
}

/// Helper to read a string list field from a JSON parameter map.
pub fn str_list_param(params: &BTreeMap<String, Value>, key: &str) -> Vec<String> {
    params
        .get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}
