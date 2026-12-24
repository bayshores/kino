//! How much one finding matters to a final render: it blocks until fixed, stops it once, or is only
//! said.

use crate::catalog::blocks_final;
use crate::types::Finding;

/// Error rules about style, not about something broken: said, and never in a final's way.
pub const STYLE_ERRORS: &[&str] = &[
    "linear_motion",
    "spring_on_fade",
    "lone_zoom",
    "repetitive_motion",
    "monotone_caption_layout",
    "void_text_monologue",
    "fake_ui_mockup",
];

/// Rules worth one try: they stop a final once, then it goes on and says what is left.
pub const LOOK_RULES: &[&str] = &[
    "type_min",
    "reading_time",
    "safe_zone",
    "soft_upscale",
    "font_fallback",
    "edge_linger",
    "luma_jump",
    "overlay_covers_subject",
    "effect_fit",
    "program_no_effect",
    "music_hard_stop",
    "voice_under_bed",
    "uncredited_synth_sfx",
    "head_cut_off",
    "perception_focal_occlusion",
];

/// Rules no "export anyway" passes: a danger to who watches, and what the person turned down.
pub const ALWAYS_RULES: &[&str] = &["flashing", "rejected_text", "style_avoided"];

/// How much one finding matters to a final render.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Said, never in the way.
    Taste,
    /// Stops a final once.
    Look,
    /// Stops a final until it is fixed, or the person exports anyway.
    Broken,
}

/// The level of `finding`; `real` is a real edit, whose technical warnings count too.
pub fn level_of(finding: &Finding, real: bool) -> Level {
    if !blocks_final(finding, real) {
        Level::Taste
    } else if LOOK_RULES.contains(&finding.rule.as_str()) {
        Level::Look
    } else {
        Level::Broken
    }
}
