//! Stage Themes manifest v1 schema, validator, 5 Tahoe glass dock layouts, and 12 built-in packs,
//! ported 1:1 from `engine/stageThemesCatalog.js` (`first-open-redesign`, commit `acb60632`).

use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const STAGE_THEME_SCHEMA_VERSION: u32 = 1;

pub const STAGE_PACK_MAX_FILES: usize = 30;
pub const STAGE_PACK_MAX_BYTES: usize = 25 * 1024 * 1024;
pub const STAGE_PACK_MAX_CATALOG_BYTES: usize = 256 * 1024;
pub const STAGE_PACK_MIN_SCRIM: f64 = 0.0;
pub const STAGE_PACK_MAX_SCRIM: f64 = 0.7;
pub const STAGE_PACK_MIN_SCRIM_PERCENT: u64 = 0;
pub const STAGE_PACK_MAX_SCRIM_PERCENT: u64 = 70;
pub const STAGE_PACK_ALLOWED_ASSET_FILES: [&str; 5] = [
    "manifest.json",
    "loop.mp4",
    "poster.webp",
    "hero.svg",
    "backdrop.css",
];

pub const CORE_STAGE_THEME_IDS: [&str; 10] = [
    "rain-glass",
    "long-shutter",
    "seascape",
    "concrete",
    "still-water",
    "studio-glass",
    "mist-pine",
    "silk-shadow",
    "monolith",
    "horizon",
];

pub const SECRET_STAGE_THEME_IDS: [&str; 2] = ["angel-hour", "late-night-cut"];

/// All 5 D03-family Tahoe glass dock layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DockLayoutId {
    #[default]
    TahoeGlass,
    SplitIslands,
    TwoTierConsole,
    SculptedCradle,
    WhisperRail,
}

impl DockLayoutId {
    pub const ALL: [Self; 5] = [
        Self::TahoeGlass,
        Self::SplitIslands,
        Self::TwoTierConsole,
        Self::SculptedCradle,
        Self::WhisperRail,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::TahoeGlass => "tahoe-glass",
            Self::SplitIslands => "split-islands",
            Self::TwoTierConsole => "two-tier-console",
            Self::SculptedCradle => "sculpted-cradle",
            Self::WhisperRail => "whisper-rail",
        }
    }

    pub fn from_str_id(value: &str) -> Option<Self> {
        match value {
            "tahoe-glass" => Some(Self::TahoeGlass),
            "split-islands" => Some(Self::SplitIslands),
            "two-tier-console" => Some(Self::TwoTierConsole),
            "sculpted-cradle" => Some(Self::SculptedCradle),
            "whisper-rail" => Some(Self::WhisperRail),
            _ => None,
        }
    }
}

/// First-open stage rotation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StageMode {
    #[default]
    Rotate,
    Pinned,
    Plain,
}

/// Stage backdrop motion preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StageMotion {
    #[default]
    Ambient,
    Still,
}

/// Stage prompt/hero horizontal alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StageAlignment {
    #[default]
    Center,
    Left,
}

/// Stage theme luminance/contrast mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StageThemeMode {
    #[default]
    Dark,
    Light,
    Adaptive,
}

/// Static descriptor for one of the 5 D03-family dock layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DockLayoutSpec {
    pub id: DockLayoutId,
    pub label: &'static str,
    pub short_label: &'static str,
    pub description: &'static str,
    pub default_order: usize,
    pub default_cta: &'static str,
}

/// All 5 Tahoe glass dock layouts in default picker order (`DOCK_LAYOUTS`).
pub const DOCK_LAYOUTS: [DockLayoutSpec; 5] = [
    DockLayoutSpec {
        id: DockLayoutId::TahoeGlass,
        label: "Tahoe Glass",
        short_label: "Glass",
        description: "Single frosted glass dock with mode pills floating cleanly above.",
        default_order: 0,
        default_cta: "Make it",
    },
    DockLayoutSpec {
        id: DockLayoutId::SplitIslands,
        label: "Split Islands",
        short_label: "Islands",
        description: "Prompt and launch controls split into two balanced glass islands.",
        default_order: 1,
        default_cta: "Roll",
    },
    DockLayoutSpec {
        id: DockLayoutId::TwoTierConsole,
        label: "Two-Tier Console",
        short_label: "Console",
        description: "Prompt bar stacked over a calm lower glass shelf for format and agent controls.",
        default_order: 2,
        default_cta: "Start",
    },
    DockLayoutSpec {
        id: DockLayoutId::SculptedCradle,
        label: "Sculpted Cradle",
        short_label: "Cradle",
        description: "Taller two-row frosted glass cradle with room for multi-line direction.",
        default_order: 3,
        default_cta: "Go",
    },
    DockLayoutSpec {
        id: DockLayoutId::WhisperRail,
        label: "Whisper + Mode Rail",
        short_label: "Rail",
        description: "Slim bottom dock with a quiet vertical mode rail parked on the right edge.",
        default_order: 4,
        default_cta: "Roll",
    },
];

/// Optional procedural CSS/gradient backdrop colors for packs without video loops.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageBackdrop {
    pub base: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glow: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angle: Option<f64>,
}

/// Persisted Stage Theme pack `manifest.json` v1 schema.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageThemeManifest {
    pub version: u32,
    pub id: String,
    pub name: String,
    pub tagline: String,
    pub placeholder: String,
    pub cta: String,
    pub mode: StageThemeMode,
    pub dock: DockLayoutId,
    pub alignment: StageAlignment,
    pub accent: String,
    pub scrim: f64,
    pub video: Option<String>,
    pub poster: Option<String>,
    pub hero: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stylesheet: Option<String>,
    pub author: String,
    #[serde(default)]
    pub builtin: bool,
    #[serde(default)]
    pub easter_egg: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backdrop: Option<StageBackdrop>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// All 12 built-in Stage Theme packs (10 core editions + 2 unlockable secret easter-egg editions).
pub fn builtin_stage_themes() -> Vec<StageThemeManifest> {
    const RAW: &str = r##"[
  {
    "version": 1,
    "id": "rain-glass",
    "name": "Rain Glass",
    "tagline": "what's the edit?",
    "placeholder": "describe a cut, drop a clip, or start rough",
    "cta": "Make it",
    "mode": "dark",
    "dock": "tahoe-glass",
    "alignment": "center",
    "accent": "#8ab4f8",
    "scrim": 0.22,
    "video": "loop.mp4",
    "poster": "poster.webp",
    "hero": "hero.svg",
    "author": "kino",
    "builtin": true,
    "easterEgg": false,
    "tags": ["glass", "rain", "studio", "calm"]
  },
  {
    "version": 1,
    "id": "long-shutter",
    "name": "Long Shutter",
    "tagline": "make it move.",
    "placeholder": "drop footage or describe the rhythm",
    "cta": "Roll",
    "mode": "dark",
    "dock": "split-islands",
    "alignment": "center",
    "accent": "#a3b8cc",
    "scrim": 0.22,
    "video": "loop.mp4",
    "poster": "poster.webp",
    "hero": "hero.svg",
    "author": "kino",
    "builtin": true,
    "easterEgg": false,
    "tags": ["motion", "brutalist", "kinetic", "concrete"]
  },
  {
    "version": 1,
    "id": "seascape",
    "name": "Seascape",
    "tagline": "what's in your head?",
    "placeholder": "rough idea, beat, or a half-formed scene",
    "cta": "Start",
    "mode": "dark",
    "dock": "two-tier-console",
    "alignment": "center",
    "accent": "#7ba4c7",
    "scrim": 0.22,
    "video": "loop.mp4",
    "poster": "poster.webp",
    "hero": "hero.svg",
    "author": "kino",
    "builtin": true,
    "easterEgg": false,
    "tags": ["ocean", "night", "calm", "horizon"]
  },
  {
    "version": 1,
    "id": "concrete",
    "name": "Concrete",
    "tagline": "start from scratch.",
    "placeholder": "blank timeline, describe the first shot",
    "cta": "Make it",
    "mode": "dark",
    "dock": "tahoe-glass",
    "alignment": "center",
    "accent": "#b0b7bf",
    "scrim": 0.24,
    "video": "loop.mp4",
    "poster": "poster.webp",
    "hero": "hero.svg",
    "author": "kino",
    "builtin": true,
    "easterEgg": false,
    "tags": ["architecture", "gallery", "minimal", "daylight"]
  },
  {
    "version": 1,
    "id": "still-water",
    "name": "Still Water",
    "tagline": "put it on screen.",
    "placeholder": "give me the vibe, pacing, or a clip",
    "cta": "Roll",
    "mode": "dark",
    "dock": "tahoe-glass",
    "alignment": "center",
    "accent": "#89b0c9",
    "scrim": 0.22,
    "video": "loop.mp4",
    "poster": "poster.webp",
    "hero": "hero.svg",
    "author": "kino",
    "builtin": true,
    "easterEgg": false,
    "tags": ["water", "basalt", "calm", "overhead"]
  },
  {
    "version": 1,
    "id": "studio-glass",
    "name": "Studio Glass",
    "tagline": "say the vision.",
    "placeholder": "what are we cutting tonight?",
    "cta": "Start",
    "mode": "dark",
    "dock": "tahoe-glass",
    "alignment": "center",
    "accent": "#89b4d4",
    "scrim": 0.22,
    "video": "loop.mp4",
    "poster": "poster.webp",
    "hero": "hero.svg",
    "author": "kino",
    "builtin": true,
    "easterEgg": false,
    "tags": ["glass", "softbox", "studio", "frosted"]
  },
  {
    "version": 1,
    "id": "mist-pine",
    "name": "Mist Pine",
    "tagline": "cut starts here.",
    "placeholder": "outline the arc or drop in a song",
    "cta": "Make it",
    "mode": "dark",
    "dock": "tahoe-glass",
    "alignment": "left",
    "accent": "#78a898",
    "scrim": 0.22,
    "video": "loop.mp4",
    "poster": "poster.webp",
    "hero": "hero.svg",
    "author": "kino",
    "builtin": true,
    "easterEgg": false,
    "tags": ["forest", "mist", "editorial", "left-aligned"]
  },
  {
    "version": 1,
    "id": "silk-shadow",
    "name": "Silk Shadow",
    "tagline": "roll something good.",
    "placeholder": "pitch a scene, mood, or timing cue",
    "cta": "Go",
    "mode": "dark",
    "dock": "sculpted-cradle",
    "alignment": "center",
    "accent": "#aeb8c4",
    "scrim": 0.24,
    "video": "loop.mp4",
    "poster": "poster.webp",
    "hero": "hero.svg",
    "author": "kino",
    "builtin": true,
    "easterEgg": false,
    "tags": ["fabric", "darkroom", "spotlight", "tactile"]
  },
  {
    "version": 1,
    "id": "monolith",
    "name": "Monolith",
    "tagline": "frame one.",
    "placeholder": "start with one strong opening shot",
    "cta": "Make it",
    "mode": "dark",
    "dock": "tahoe-glass",
    "alignment": "center",
    "accent": "#9aa8b8",
    "scrim": 0.24,
    "video": "loop.mp4",
    "poster": "poster.webp",
    "hero": "hero.svg",
    "author": "kino",
    "builtin": true,
    "easterEgg": false,
    "tags": ["architecture", "titanium", "minimal", "geometric"]
  },
  {
    "version": 1,
    "id": "horizon",
    "name": "Horizon",
    "tagline": "show me the scene.",
    "placeholder": "wide opening, pacing note, or raw clip",
    "cta": "Roll",
    "mode": "dark",
    "dock": "whisper-rail",
    "alignment": "center",
    "accent": "#8fa5c4",
    "scrim": 0.22,
    "video": "loop.mp4",
    "poster": "poster.webp",
    "hero": "hero.svg",
    "author": "kino",
    "builtin": true,
    "easterEgg": false,
    "tags": ["desert", "65mm", "twilight", "wide"]
  },
  {
    "version": 1,
    "id": "angel-hour",
    "name": "Angel Hour",
    "tagline": "get in the timeline.",
    "placeholder": "sync ratio 100%, drop the opening cut",
    "cta": "Start",
    "mode": "dark",
    "dock": "two-tier-console",
    "alignment": "center",
    "accent": "#7b9bb8",
    "scrim": 0.26,
    "video": null,
    "poster": "poster.webp",
    "hero": "hero.svg",
    "stylesheet": "backdrop.css",
    "author": "kino",
    "builtin": true,
    "easterEgg": true,
    "tags": ["secret", "brutalist", "twilight", "angular"],
    "backdrop": {
      "base": "#090c11",
      "mid": "#131c28",
      "glow": "#22344a",
      "angle": 148
    }
  },
  {
    "version": 1,
    "id": "late-night-cut",
    "name": "Late Night Cut",
    "tagline": "locked in.",
    "placeholder": "3am timeline, no filler, just the cut",
    "cta": "Roll",
    "mode": "dark",
    "dock": "whisper-rail",
    "alignment": "center",
    "accent": "#7fa69d",
    "scrim": 0.28,
    "video": null,
    "poster": "poster.webp",
    "hero": "hero.svg",
    "stylesheet": "backdrop.css",
    "author": "kino",
    "builtin": true,
    "easterEgg": true,
    "tags": ["secret", "3am", "editorial", "studio"],
    "backdrop": {
      "base": "#080a0d",
      "mid": "#11171b",
      "glow": "#1f2e2c",
      "angle": 162
    }
  }
]"##;
    serde_json::from_str(RAW).expect("valid built-in stage themes")
}

fn pack_id_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9-]{1,47}$").expect("valid regex"))
}

fn tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,23}$").expect("valid regex"))
}

fn hex6_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^#[0-9a-f]{6}$").expect("valid regex"))
}

fn kino_word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\bkino\b").expect("valid regex"))
}

fn safe_video_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^[a-z0-9][a-z0-9._-]{0,63}\.(mp4|webm)$").expect("valid regex"))
}

fn safe_poster_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^[a-z0-9][a-z0-9._-]{0,63}\.(webp|png|jpe?g)$").expect("valid regex")
    })
}

fn safe_hero_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^[a-z0-9][a-z0-9._-]{0,63}\.svg$").expect("valid regex"))
}

fn safe_css_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^[a-z0-9][a-z0-9._-]{0,63}\.css$").expect("valid regex"))
}

fn has_control_char(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c as u32, 0x00..=0x1f | 0x7f..=0x9f))
}

fn has_banned_cta_glyph(s: &str) -> bool {
    const BANNED: &[char] = &[
        '\u{2192}', '\u{2190}', '\u{2191}', '\u{2193}', '\u{2197}', '\u{2198}', '\u{2199}',
        '\u{2196}', '\u{25b6}', '\u{25b8}', '\u{25ba}', '\u{25b7}', '\u{2726}', '\u{2728}',
        '\u{279c}', '\u{2794}', '\u{27a4}',
    ];
    s.contains("->") || s.contains("=>") || s.chars().any(|c| BANNED.contains(&c))
}

fn is_safe_filename(value: &str, pattern: &Regex) -> bool {
    !value.contains('/')
        && !value.contains('\\')
        && !value.contains("..")
        && !value.starts_with('.')
        && pattern.is_match(value)
}

fn check_text_field(
    value: Option<&Value>,
    field_name: &str,
    min: usize,
    max: usize,
    errors: &mut Vec<String>,
) -> String {
    let Some(raw) = value.and_then(Value::as_str) else {
        errors.push(format!("{field_name} must be a string."));
        return String::new();
    };
    let trimmed = raw.trim();
    let len = trimmed.chars().count();
    if len < min || len > max {
        errors.push(format!(
            "{field_name} must be between {min} and {max} characters."
        ));
    }
    if has_control_char(raw) {
        errors.push(format!("{field_name} cannot contain control characters."));
    }
    if raw.contains('\u{2014}') {
        errors.push(format!("{field_name} cannot contain an em dash."));
    }
    trimmed.to_string()
}

fn check_optional_filename(
    value: Option<&Value>,
    pattern: &Regex,
    err_msg: &str,
    errors: &mut Vec<String>,
) -> Option<String> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => {
            if !is_safe_filename(s, pattern) {
                errors.push(err_msg.to_string());
                None
            } else {
                Some(s.clone())
            }
        }
        Some(_) => {
            errors.push(err_msg.to_string());
            None
        }
    }
}

/// Validate a Stage Theme `manifest.json` v1 payload identically to `validateStageThemeManifest`.
pub fn validate_stage_theme_manifest(raw: &Value) -> Result<StageThemeManifest, Vec<String>> {
    let mut errors = Vec::new();
    let Some(obj) = raw.as_object() else {
        return Err(vec!["Manifest must be a JSON object.".to_string()]);
    };

    if obj.get("version").and_then(Value::as_u64) != Some(u64::from(STAGE_THEME_SCHEMA_VERSION)) {
        errors.push(format!("version must be {STAGE_THEME_SCHEMA_VERSION}."));
    }

    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !pack_id_re().is_match(id) {
        errors.push(
            "id must be 2 to 48 lowercase letters, digits, or hyphens, starting with a letter or digit."
                .to_string(),
        );
    }

    let name = check_text_field(obj.get("name"), "name", 1, 48, &mut errors);
    let tagline = check_text_field(obj.get("tagline"), "tagline", 1, 80, &mut errors);
    if !tagline.is_empty() && kino_word_re().is_match(&tagline) {
        errors.push(
            "tagline cannot contain \"kino\" (the top-left brand capsule already shows it)."
                .to_string(),
        );
    }

    let placeholder = check_text_field(obj.get("placeholder"), "placeholder", 1, 120, &mut errors);
    let cta = check_text_field(obj.get("cta"), "cta", 1, 24, &mut errors);
    if !cta.is_empty() && has_banned_cta_glyph(&cta) {
        errors.push("cta cannot contain arrows, play triangles, or sparkle glyphs.".to_string());
    }

    let mode = match obj.get("mode").and_then(Value::as_str) {
        Some("dark") => Some(StageThemeMode::Dark),
        Some("light") => Some(StageThemeMode::Light),
        Some("adaptive") => Some(StageThemeMode::Adaptive),
        _ => {
            errors.push("mode must be one of: dark, light, adaptive.".to_string());
            None
        }
    };

    let dock = obj
        .get("dock")
        .and_then(Value::as_str)
        .and_then(DockLayoutId::from_str_id);
    if dock.is_none() {
        errors.push(
            "dock must be one of: tahoe-glass, split-islands, two-tier-console, sculpted-cradle, whisper-rail."
                .to_string(),
        );
    }

    let alignment = match obj.get("alignment").and_then(Value::as_str) {
        Some("center") => Some(StageAlignment::Center),
        Some("left") => Some(StageAlignment::Left),
        _ => {
            errors.push("alignment must be one of: center, left.".to_string());
            None
        }
    };

    let accent = match obj.get("accent").and_then(Value::as_str) {
        Some(s) if hex6_re().is_match(s.trim()) => s.trim().to_ascii_lowercase(),
        _ => {
            errors.push("accent must be a 6-digit hex color like #8ab4f8.".to_string());
            String::new()
        }
    };

    let scrim = obj
        .get("scrim")
        .and_then(Value::as_f64)
        .filter(|&n| n.is_finite() && (STAGE_PACK_MIN_SCRIM..=STAGE_PACK_MAX_SCRIM).contains(&n));
    if scrim.is_none() {
        errors.push(format!(
            "scrim must be a number between {STAGE_PACK_MIN_SCRIM} and {STAGE_PACK_MAX_SCRIM}."
        ));
    }

    let video = check_optional_filename(
        obj.get("video"),
        safe_video_re(),
        "video must be null or a safe relative .mp4/.webm filename.",
        &mut errors,
    );
    let poster = check_optional_filename(
        obj.get("poster"),
        safe_poster_re(),
        "poster must be null or a safe relative .webp/.png/.jpg filename.",
        &mut errors,
    );
    let hero = check_optional_filename(
        obj.get("hero"),
        safe_hero_re(),
        "hero must be null or a safe relative .svg filename.",
        &mut errors,
    );
    let stylesheet = check_optional_filename(
        obj.get("stylesheet"),
        safe_css_re(),
        "stylesheet must be null or a safe relative .css filename.",
        &mut errors,
    );

    let author = check_text_field(obj.get("author"), "author", 1, 64, &mut errors);

    let builtin = match obj.get("builtin") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            errors.push("builtin must be a boolean when provided.".to_string());
            false
        }
    };

    let easter_egg = match obj.get("easterEgg") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            errors.push("easterEgg must be a boolean when provided.".to_string());
            false
        }
    };

    let mut tags = Vec::new();
    if let Some(tags_val) = obj.get("tags") {
        if let Some(arr) = tags_val.as_array().filter(|a| a.len() <= 8) {
            for tag in arr {
                if let Some(s) = tag.as_str().filter(|s| tag_re().is_match(s)) {
                    tags.push(s.to_string());
                } else {
                    errors.push(format!(
                        "Invalid tag \"{tag}\": use lowercase letters, digits, or hyphens."
                    ));
                }
            }
        } else {
            errors.push("tags must be an array of at most 8 short lowercase tags.".to_string());
        }
    }

    let mut backdrop = None;
    if let Some(bd_val) = obj.get("backdrop") {
        if !bd_val.is_null() {
            if let Some(bd) = bd_val.as_object() {
                let base = match bd.get("base").and_then(Value::as_str) {
                    Some(s) if hex6_re().is_match(s) => s.to_ascii_lowercase(),
                    _ => {
                        errors.push("backdrop.base must be a 6-digit hex color.".to_string());
                        "#090c11".to_string()
                    }
                };
                let mid = match bd.get("mid") {
                    None => None,
                    Some(Value::String(s)) if hex6_re().is_match(s) => Some(s.to_ascii_lowercase()),
                    Some(_) => {
                        errors.push("backdrop.mid must be a 6-digit hex color.".to_string());
                        None
                    }
                };
                let glow = match bd.get("glow") {
                    None => None,
                    Some(Value::String(s)) if hex6_re().is_match(s) => Some(s.to_ascii_lowercase()),
                    Some(_) => {
                        errors.push("backdrop.glow must be a 6-digit hex color.".to_string());
                        None
                    }
                };
                let angle = match bd.get("angle") {
                    None => None,
                    Some(v) => match v.as_f64().filter(|&n| n.is_finite() && (0.0..=360.0).contains(&n)) {
                        Some(a) => Some(a),
                        None => {
                            errors.push("backdrop.angle must be a number from 0 to 360.".to_string());
                            None
                        }
                    },
                };
                backdrop = Some(StageBackdrop {
                    base,
                    mid,
                    glow,
                    angle,
                });
            } else {
                errors.push("backdrop must be an object when provided.".to_string());
            }
        }
    }

    if !errors.is_empty() {
        return Err(errors);
    }

    Ok(StageThemeManifest {
        version: STAGE_THEME_SCHEMA_VERSION,
        id: id.to_string(),
        name,
        tagline,
        placeholder,
        cta,
        mode: mode.unwrap(),
        dock: dock.unwrap(),
        alignment: alignment.unwrap(),
        accent,
        scrim: scrim.unwrap(),
        video,
        poster,
        hero,
        stylesheet,
        author,
        builtin,
        easter_egg,
        tags,
        backdrop,
        extra: BTreeMap::new(),
    })
}
