//! Complete 170-rule quality catalog and execution runner.
//!
//! Objective-gate catalog:
//! - 170 rules total: 31 `Error`, 93 `Warn`, 46 `Info`
//! - 17 pixel rules and 3 of the deep check (`needs_pixels: true`)
//! - 1 `final_only` gate (`effect_fit`)
//! - 1 `ask_only` rule (`source_jump`)
//! - 1 `unlisted` rule (`script_layer_error`)
//! - 17 `TASTE_RULES` (including the 8 `TASTE_WARNINGS`)

use std::collections::BTreeMap;
use std::time::Instant;

use kino_schema::{CheckWaiver, Document, Scene};
use rayon::prelude::*;

use crate::auto_fix::{fix_ops_for, keep_layouts};
use crate::check_view::{CheckView, CheckViewOptions, create_check_view};
use crate::every_picture::{FLASHING, Views, every_picture_view};
use crate::level::STYLE_ERRORS;
use crate::pixels::{
    CachedFrameProvider, check_contrast, check_dark_under_title, check_flashing,
    check_frozen_picture, check_luma_jump, check_program_error, check_program_no_effect,
    check_program_slow, check_reference_drift, check_reference_range, check_render_artifact,
    check_script_layer_empty, check_script_layer_error, check_small_on_empty, check_source_jump,
    check_text_on_busy,
};
use crate::rules::{
    audio, direction, footage, glyphs, layout, motion, perception, sound_craft, style, tells,
    typography, voice_bed,
};
use crate::types::{
    AutoFixSuggestion, CheckContext, CheckOptions, CheckReport, Finding, QualityError, Severity,
    SeverityCounts,
};
use crate::waivers::{apply_waivers, stale_waivers};

/// Evaluator signature for the 150 data rules.
pub type DataRuleFn = fn(&CheckView, &CheckContext<'_>) -> Vec<Finding>;

/// Evaluator signature for the 17 pixel rules.
pub type PixelRuleFn = fn(&CheckView, &CheckContext<'_>, &CachedFrameProvider<'_>) -> Vec<Finding>;

/// Rule execution kind.
#[derive(Clone, Copy)]
pub enum RuleEvaluator {
    Data(DataRuleFn),
    Pixel(PixelRuleFn),
    /// Judged on what the deep check measured and added to the report after the rules ran
    /// (`rules::perception::check_perception`, `CheckReport::add_findings`).
    Deep,
}

/// Static catalog entry for one of the 170 quality rules.
#[derive(Clone, Copy)]
pub struct RuleSpec {
    pub code: &'static str,
    pub severity: Severity,
    pub needs_pixels: bool,
    pub final_only: bool,
    pub ask_only: bool,
    pub unlisted: bool,
    pub taste: bool,
    /// The rule reads what GPU programs draw (cuts, sections, techniques, moving backdrops): a
    /// check of only rules without this does not draw them.
    pub reads_programs: bool,
    pub summary: &'static str,
    pub evaluator: RuleEvaluator,
}

impl RuleSpec {
    const fn reads_programs(mut self) -> Self {
        self.reads_programs = true;
        self
    }
}

const fn data_rule(
    code: &'static str,
    severity: Severity,
    evaluator: DataRuleFn,
    summary: &'static str,
    final_only: bool,
    taste: bool,
) -> RuleSpec {
    RuleSpec {
        code,
        severity,
        needs_pixels: false,
        final_only,
        ask_only: false,
        unlisted: false,
        taste,
        reads_programs: false,
        summary,
        evaluator: RuleEvaluator::Data(evaluator),
    }
}

const fn pixel_rule(
    code: &'static str,
    severity: Severity,
    evaluator: PixelRuleFn,
    summary: &'static str,
    ask_only: bool,
    unlisted: bool,
    taste: bool,
) -> RuleSpec {
    RuleSpec {
        code,
        severity,
        needs_pixels: true,
        final_only: false,
        ask_only,
        unlisted,
        taste,
        reads_programs: false,
        summary,
        evaluator: RuleEvaluator::Pixel(evaluator),
    }
}

const fn deep_rule(code: &'static str, summary: &'static str) -> RuleSpec {
    RuleSpec {
        code,
        severity: Severity::Warn,
        needs_pixels: true,
        final_only: false,
        ask_only: false,
        unlisted: false,
        taste: false,
        reads_programs: false,
        summary,
        evaluator: RuleEvaluator::Deep,
    }
}

/// The 8 taste warning rule identifiers (`TASTE_WARNINGS`).
pub const TASTE_WARNINGS: &[&str] = &[
    "role_font_drift",
    "vocabulary_budget",
    "story_stall",
    "accent_budget",
    "ending_count",
    "brand_consistency",
    "hook_readable",
    "text_only_open",
];

/// All 17 taste rule identifiers (`TASTE_RULES`).
pub const TASTE_RULES: &[&str] = &[
    "reference_kinds",
    "restraint",
    "first_entrance",
    "off_beat",
    "rhythm_arc",
    "reference_drift",
    "jump_cut",
    "end_on_fade",
    "word_load",
    "role_font_drift",
    "vocabulary_budget",
    "story_stall",
    "accent_budget",
    "ending_count",
    "brand_consistency",
    "hook_readable",
    "text_only_open",
];

/// Warnings while editing that become hard gates at final render (`FINAL_GATES`).
pub const FINAL_GATES: &[&str] = &["effect_fit"];

/// Warn-severity technical defects that still hard-block final renders on real edits.
/// All other Warn rules remain active in findings/receipts as advisory notes so subjective
/// or prose-only warnings do not trigger waiver spam.
pub const TECHNICAL_WARN_GATES: &[&str] = &[
    "damaged_clip",
    "script_layer_empty",
    "program_no_effect",
    "render_artifact",
    "frozen_screen",
    "screen_unreadable",
    "type_covered",
    "cut_off_at_rest",
    "head_cut_off",
    "mute_word",
    "music_hard_stop",
    "song_join_defect",
    "mid_vocal_chop",
    "uncredited_synth_sfx",
    "voice_under_bed",
    "speech_unplayed",
    "perception_ocr_clipped",
    "perception_ocr_missing",
    "perception_focal_occlusion",
];

/// Style rules silenced when a backed wanted technique is present in `style.backed`.
pub const SILENCED_BY: &[(&str, &[&str])] = &[
    ("soft_cuts", &["dissolve", "fade-black"]),
    ("word_by_word", &["type-words", "type-letters"]),
    ("blurred_backdrop", &["depth-blur"]),
    ("beat_kick", &["beat-kick"]),
    ("text_slides", &["hold"]),
];

/// Canonical 170-rule quality catalog in evaluation order.
pub static RULES: &[RuleSpec] = &[
    // 1..28: Error gates
    data_rule(
        "linear_motion",
        Severity::Error,
        motion::linear_motion,
        "no linear easing on position, scale or rotation (except perpetual layers, slow pushes, slow ambient drift, or slow exit moves)",
        false,
        false,
    ),
    data_rule(
        "reading_time",
        Severity::Error,
        typography::reading_time,
        "each text readable for max(characters / 20, 20 frames)",
        false,
        false,
    ),
    data_rule(
        "type_min",
        Severity::Error,
        typography::type_min,
        "readable size: body >= 3% and role headline >= 4% of the frame's shorter side",
        false,
        false,
    ),
    data_rule(
        "overlap",
        Severity::Error,
        layout::overlap,
        "no unintended overlap, covering or clipping of text or logos",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "safe_zone",
        Severity::Error,
        layout::safe_zone,
        "text, logo and CTA inside the safe zone while still",
        false,
        false,
    ),
    pixel_rule(
        "contrast",
        Severity::Error,
        check_contrast,
        "4.5:1 (3:1 large text) on the real pixels behind the text in its color at that time",
        false,
        false,
        false,
    ).reads_programs(),
    pixel_rule(
        "flashing",
        Severity::Error,
        check_flashing,
        "at most 3 flashes a second, of brightness or of a strong red, over a quarter of any 341x256 px block of the frame at 1024x768 (WCAG 2.3.1); moving texture averages out",
        false,
        false,
        false,
    ).reads_programs(),
    pixel_rule(
        "luma_jump",
        Severity::Error,
        check_luma_jump,
        "off a cut, brightness moves at most 12 levels in 0.2s",
        false,
        false,
        false,
    ).reads_programs(),
    pixel_rule(
        "frozen_picture",
        Severity::Error,
        check_frozen_picture,
        "the rendered picture inside a video layer's box changes within every 0.3s while on screen",
        false,
        false,
        false,
    ),
    pixel_rule(
        "script_layer_error",
        Severity::Error,
        check_script_layer_error,
        "a script layer's module draws its first, middle and last visible frame without error",
        false,
        true,
        false,
    ),
    pixel_rule(
        "program_error",
        Severity::Error,
        check_program_error,
        "every GPU program runs, and a scene with one can be drawn to check it",
        false,
        false,
        false,
    ).reads_programs(),
    data_rule(
        "assertions",
        Severity::Error,
        motion::assertions,
        "the scene's own promises hold",
        false,
        false,
    ),
    data_rule(
        "spring_on_fade",
        Severity::Error,
        motion::spring_on_fade,
        "no bounce or overshoot on opacity or color",
        false,
        false,
    ),
    data_rule(
        "same_motion",
        Severity::Info,
        motion::same_motion,
        "4+ animated layers do not all share one easing and duration",
        false,
        false,
    ),
    data_rule(
        "promo_basics",
        Severity::Info,
        motion::promo_basics,
        "promo/ad: logo and message by 5s, a >= 30% hero, a CTA in the last 20%",
        false,
        false,
    ),
    data_rule(
        "font_fallback",
        Severity::Error,
        typography::font_fallback,
        "each text draws in the family and weight it asks for",
        false,
        false,
    ),
    data_rule(
        "text_collision",
        Severity::Error,
        typography::text_collision,
        "readable texts, and a text and another text's plate, do not touch on screen",
        false,
        false,
    ),
    data_rule(
        "text_ghost",
        Severity::Error,
        typography::text_ghost,
        "two different texts are not both seen over 25% opacity in one place for > 2 frames",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "speech_cut",
        Severity::Error,
        audio::check_speech_cut,
        "a heard voice clip does not start or stop inside a word or mid-sentence",
        false,
        false,
    ),
    data_rule(
        "soft_upscale",
        Severity::Error,
        footage::check_soft_upscale,
        "an image or video is never drawn at > 2 output pixels per file pixel (> 1.3 is warn)",
        false,
        false,
    ),
    data_rule(
        "frozen_footage",
        Severity::Error,
        footage::check_frozen_footage,
        "a clip on screen (>= 30% frame) never shows a frozen picture for >= 0.3s",
        false,
        false,
    ),
    data_rule(
        "lone_zoom",
        Severity::Error,
        footage::check_lone_zoom,
        "a clip/picture (8% to 90% frame) zooming >= 12% in 0.5s is not the only thing moving",
        false,
        false,
    ),
    data_rule(
        "edge_linger",
        Severity::Error,
        footage::check_edge_linger,
        "a moving painted layer seen half in frame never lingers as a sliver at the edge for 0.3s",
        false,
        false,
    ),
    data_rule(
        "style_avoided",
        Severity::Error,
        style::check_style_avoided,
        "no technique the style spec avoids (error when by user, warn when guessed)",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "spine_drift",
        Severity::Info,
        direction::check_spine_drift,
        "with a story spine: no gap > 2s, problem beat by 15%/3s, one payoff, beats in order",
        false,
        false,
    ),
    data_rule(
        "rejected_text",
        Severity::Error,
        direction::check_rejected_text,
        "no on-screen text says what the person turned down (style.rejected)",
        false,
        false,
    ),
    data_rule(
        "placeholder_text",
        Severity::Error,
        typography::placeholder_text,
        "no visible text is a stand-in placeholder",
        false,
        false,
    ),
    data_rule(
        "overlay_covers_subject",
        Severity::Error,
        direction::check_overlay_covers_subject,
        "a layer over footage covers at most 30% of the marked subject for 0.5s",
        false,
        false,
    ),
    data_rule(
        "out_of_sync",
        Severity::Error,
        footage::check_out_of_sync,
        "a line heard from one file over a synced video clip stays within 0.25s",
        false,
        false,
    ),
    // Then the Warning and Info rules in canonical evaluation order
    data_rule(
        "missing_glyphs",
        Severity::Warn,
        glyphs::missing_glyphs,
        "a font here draws every character of each text (else it renders as a box)",
        false,
        false,
    ),
    data_rule(
        "covered_layer",
        Severity::Warn,
        layout::covered_layer,
        "a layer visible by its own timing/opacity is not hidden all that time by an opaque layer above",
        false,
        false,
    ),
    data_rule(
        "type_covered",
        Severity::Warn,
        layout::type_covered,
        "type behind a cut-out subject is not > 40% inside the subject's box for over half its time",
        false,
        false,
    ),
    data_rule(
        "text_wrap",
        Severity::Warn,
        typography::text_wrap,
        "1-word title does not wrap, punctuation never alone on a line, short titles stay clean",
        false,
        false,
    ),
    data_rule(
        "clip_reuse",
        Severity::Warn,
        footage::check_clip_reuse,
        "with 4+ clips, same file moment fills frame < 4 times and repeats <= 35% of video",
        false,
        false,
    ),
    data_rule(
        "crop_no_subject",
        Severity::Warn,
        footage::check_crop_no_subject,
        "heavily cropped full-frame footage has a marked subject or in-frame face/saliency",
        false,
        false,
    ),
    data_rule(
        "source_cut",
        Severity::Info,
        footage::check_source_cut,
        "video layer's shown span holds no internal source cut",
        false,
        false,
    ),
    data_rule(
        "damaged_clip",
        Severity::Warn,
        footage::check_damaged_clip,
        "a clip on screen shows no part of its file that the import found damaged",
        false,
        false,
    ),
    data_rule(
        "burned_in_mark",
        Severity::Warn,
        footage::check_burned_in_mark,
        "layer's window shows no burned-in logo or watermark for 0.3s",
        false,
        false,
    ),
    data_rule(
        "burned_subtitles",
        Severity::Warn,
        footage::check_burned_subtitles,
        "footage shows no burned-in subtitle in the frame for 0.2s",
        false,
        false,
    ),
    data_rule(
        "burned_text",
        Severity::Info,
        footage::check_burned_text,
        "kino text shown beside burned-in subtitle or mark in footage",
        false,
        false,
    ),
    data_rule(
        "narrow_window",
        Severity::Warn,
        footage::check_narrow_window,
        "full-frame footage keeps >= 40% of its file width for 0.2s unless face/saliency found",
        false,
        false,
    ),
    data_rule(
        "shape_guess",
        Severity::Warn,
        direction::check_shape_guess,
        "video shape matches most footage files unless plays_on is user's own words",
        false,
        false,
    ),
    data_rule(
        "ask_unmet",
        Severity::Warn,
        direction::check_ask_unmet,
        "searched user subject is verified via mark_subject after looking at the footage",
        false,
        false,
    ),
    data_rule(
        "track_lost",
        Severity::Warn,
        footage::check_track_lost,
        "pinned layer never follows a track through < 0.5 confidence for > 0.3s",
        false,
        false,
    ),
    data_rule(
        "head_cut_off",
        Severity::Warn,
        footage::check_head_cut_off,
        "person >= 40% tall keeps their head inside the top edge",
        false,
        false,
    ),
    data_rule(
        "jump_cut",
        Severity::Warn,
        footage::check_jump_cut,
        "back-to-back full-frame shots from one file framed alike have a join or cutaway",
        false,
        true,
    ),
    pixel_rule(
        "source_jump",
        Severity::Warn,
        check_source_jump,
        "no flash frame or camera jump inside a clip's file within 0.25s of in/out",
        true,
        false,
        false,
    ),
    pixel_rule(
        "dark_under_title",
        Severity::Warn,
        check_dark_under_title,
        "large title over a clip does not sit on a near-black or flat picture for 60% of its time",
        false,
        false,
        false,
    ),
    data_rule(
        "low_fps_motion",
        Severity::Warn,
        footage::check_low_fps_motion,
        "large clip showing < 12 new frames/s does not move on screen",
        false,
        false,
    ),
    data_rule(
        "cut_off_at_rest",
        Severity::Warn,
        layout::cut_off_at_rest,
        "picture, clip or device (8% to 70% frame) at rest stays inside safe margin or clearly bleeds",
        false,
        false,
    ),
    data_rule(
        "held_static",
        Severity::Warn,
        motion::held_static,
        "something visibly moves at least every 1.5s",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "frozen_screen",
        Severity::Warn,
        footage::check_frozen_screen,
        "screenshot >= 8% frame moves or grows within every 2.5s",
        false,
        false,
    ),
    data_rule(
        "screen_unreadable",
        Severity::Warn,
        footage::check_screen_unreadable,
        "screenshot is not shrunk below 55% of its file width for > 1.5s without a 1.4x push",
        false,
        false,
    ),
    data_rule(
        "off_brand_font",
        Severity::Warn,
        typography::off_brand_font,
        "text uses brand fonts, or at most 2 type families",
        false,
        false,
    ),
    pixel_rule(
        "text_on_busy",
        Severity::Warn,
        check_text_on_busy,
        "text is not over fine detail (< 16% edge pixels behind it)",
        false,
        false,
        false,
    ),
    pixel_rule(
        "small_on_empty",
        Severity::Warn,
        check_small_on_empty,
        "a picture shown on a flat frame fills >= 25% of it (over 1.5s)",
        false,
        false,
        false,
    ),
    pixel_rule(
        "script_layer_empty",
        Severity::Warn,
        check_script_layer_empty,
        "a script layer draws something at its first, middle or last visible frame",
        false,
        false,
        false,
    ),
    pixel_rule(
        "program_no_effect",
        Severity::Warn,
        check_program_no_effect,
        "a GPU program changes the picture: frames with it on and off differ",
        false,
        false,
        false,
    ).reads_programs(),
    pixel_rule(
        "program_slow",
        Severity::Warn,
        check_program_slow,
        "a GPU program takes at most 100 ms a frame at the scene's size, and its loops finish (never blocks a render)",
        false,
        false,
        false,
    ).reads_programs(),
    pixel_rule(
        "render_artifact",
        Severity::Warn,
        check_render_artifact,
        "an RGB split draws no flat saturated slabs (>= 3% of the frame)",
        false,
        false,
        false,
    ),
    data_rule(
        "speech_captions",
        Severity::Warn,
        audio::check_speech_captions,
        "captions shown over a voice include every spoken word",
        false,
        false,
    ),
    data_rule(
        "speech_unplayed",
        Severity::Warn,
        audio::check_speech_unplayed,
        "when clips say lines, at least one is heard",
        false,
        false,
    ),
    data_rule(
        "speech_quotes",
        Severity::Warn,
        audio::check_speech_quotes,
        "captions of heard speech look different from unspoken caption-like text",
        false,
        false,
    ),
    data_rule(
        "speech_fragment",
        Severity::Warn,
        audio::check_speech_fragment,
        "sound does not start on the 1 to 3 word tail of an earlier sentence",
        false,
        false,
    ),
    data_rule(
        "mute_word",
        Severity::Warn,
        audio::check_mute_word,
        "short <= 0.5s duck ramp hiding a word finishes 0.03s before it",
        false,
        false,
    ),
    data_rule(
        "music_stall",
        Severity::Warn,
        audio::check_music_stall,
        "loud music never runs 2.5s with no cut and no clip at full strength over 40% frame",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "music_follow",
        Severity::Info,
        audio::check_music_follow,
        "advice: strong song hits lift layer motion by >= 1.15x",
        false,
        false,
    ),
    data_rule(
        "pen_too_thin",
        Severity::Info,
        tells::check_pen_too_thin,
        "advice: pen strokes >= 2px at output size",
        false,
        false,
    ),
    data_rule(
        "boil_too_fast",
        Severity::Info,
        tells::check_boil_too_fast,
        "advice: boil rate <= 15/s (hand-drawn: 8 to 12)",
        false,
        false,
    ),
    data_rule(
        "doodle_clutter",
        Severity::Info,
        tells::check_doodle_clutter,
        "advice: at most 2 doodles on screen at once",
        false,
        false,
    ),
    data_rule(
        "doodle_off_target",
        Severity::Info,
        tells::check_doodle_off_target,
        "advice: a doodle sits on the layer it was drawn around",
        false,
        false,
    ),
    data_rule(
        "music_turn",
        Severity::Warn,
        audio::check_music_turn,
        "at a spine turn the music changes (section cue, 4 dB shift, or 0.5s dip)",
        false,
        false,
    ),
    data_rule(
        "music_hard_stop",
        Severity::Warn,
        audio::check_music_hard_stop,
        "a song does not stop while loud with no fade unless on a cue or beat",
        false,
        false,
    ),
    data_rule(
        "voice_under_bed",
        Severity::Warn,
        voice_bed::check_voice_under_bed,
        "each spoken line 6 LU or more over the beds under it, every 2 words in a row 3 LU",
        false,
        false,
    ),
    data_rule(
        "bed_jump",
        Severity::Warn,
        audio::check_bed_jump,
        "beds rise at most 8 LU at an in-point or volume step",
        false,
        false,
    ),
    data_rule(
        "volume_churn",
        Severity::Warn,
        audio::check_volume_churn,
        "a song or bed turns volume direction < 3 times in any 10s",
        false,
        false,
    ),
    data_rule(
        "voice_level_spread",
        Severity::Warn,
        audio::check_voice_level_spread,
        "spoken lines are heard within 3 dB of each other",
        false,
        false,
    ),
    data_rule(
        "end_on_fade",
        Severity::Warn,
        audio::check_end_on_fade,
        "video does not end on a fade while its song is still loud mid-phrase",
        false,
        true,
    ),
    data_rule(
        "no_music",
        Severity::Warn,
        audio::check_no_music,
        "a video of >= 10s has music",
        false,
        false,
    ),
    data_rule(
        "sfx_restraint",
        Severity::Info,
        audio::check_sfx_restraint,
        "sound effects play <= 4 in any 16s and one sound file plays < 3 times",
        false,
        false,
    ),
    data_rule(
        "silent_edit",
        Severity::Info,
        audio::check_silent_edit,
        "advice: video >= 8s with music and 4+ visible actions has >= 1 sound effect",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "text_load",
        Severity::Warn,
        typography::text_load,
        "texts on screen together ask for <= 24 chars/s and <= 2 separate texts over footage",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "word_load",
        Severity::Warn,
        typography::word_load,
        "at most 2 new words/s in 5s and 12 at once (explainer/captions: 3.5, 24)",
        false,
        true,
    ),
    data_rule(
        "hold",
        Severity::Warn,
        typography::hold,
        "text held for its recommended Clearcast time",
        false,
        false,
    ),
    data_rule(
        "duration_band",
        Severity::Info,
        motion::duration_band,
        "durations in the band for the layer's size",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "exit_ratio",
        Severity::Info,
        motion::exit_ratio,
        "exits 55 to 75% of the entrance",
        false,
        false,
    ),
    data_rule(
        "stagger_long",
        Severity::Warn,
        motion::stagger_long,
        "a stagger within 0.5s",
        false,
        false,
    ),
    data_rule(
        "stagger_order",
        Severity::Info,
        motion::stagger_order,
        "entrances in role order",
        false,
        false,
    ),
    data_rule(
        "first_entrance",
        Severity::Info,
        motion::first_entrance,
        "first entrance 0.1 to 0.3s after a cut",
        false,
        true,
    ).reads_programs(),
    data_rule(
        "easing_repeat",
        Severity::Info,
        motion::easing_repeat,
        "at most 2 motions share an easing and duration",
        false,
        false,
    ),
    data_rule(
        "bouncy_layers",
        Severity::Info,
        motion::bouncy_layers,
        "at most one bouncy or elastic layer",
        false,
        false,
    ),
    data_rule(
        "scene_lengths",
        Severity::Warn,
        motion::scene_lengths,
        "sections not all the same length",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "no_rhythm",
        Severity::Warn,
        motion::no_rhythm,
        "a rhythm is declared when there is sound",
        false,
        false,
    ),
    data_rule(
        "transitions_dense",
        Severity::Warn,
        motion::transitions_dense,
        "at most 2 large transitions per 6 beats",
        false,
        false,
    ),
    data_rule(
        "static_scene",
        Severity::Warn,
        motion::static_scene,
        "something changes within hold + 2s",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "off_beat",
        Severity::Warn,
        motion::off_beat,
        "an accent near a beat lands on it (1 frame to 70ms off is a near miss)",
        false,
        true,
    ).reads_programs(),
    data_rule(
        "rhythm_arc",
        Severity::Warn,
        motion::rhythm_arc,
        "with a rhythm, not 3 equally busy 2-bar phrases in a row",
        false,
        true,
    ).reads_programs(),
    data_rule(
        "centered_run",
        Severity::Info,
        layout::centered_run,
        "not everything centered in 3 sections in a row",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "card_grid",
        Severity::Info,
        layout::card_grid,
        "no identical card grids",
        false,
        false,
    ),
    data_rule(
        "lopsided",
        Severity::Warn,
        layout::lopsided,
        "at rest, what is almost centered, level, one size or evenly spaced (within 3% of the frame) is exactly so",
        false,
        false,
    ),
    data_rule(
        "accent_stripe",
        Severity::Info,
        layout::accent_stripe,
        "no left-edge accent stripes",
        false,
        false,
    ),
    data_rule(
        "glow_blob_pill",
        Severity::Info,
        layout::glow_blob_pill,
        "not glow + blob + pill together",
        false,
        false,
    ),
    data_rule(
        "gradient_text",
        Severity::Info,
        typography::gradient_text,
        "no gradient text",
        false,
        false,
    ),
    data_rule(
        "neon_on_dark",
        Severity::Info,
        typography::neon_on_dark,
        "no neon cyan or purple-blue on near-black",
        false,
        false,
    ),
    data_rule(
        "pure_frame",
        Severity::Info,
        typography::pure_frame,
        "no full frames of pure #000 or #fff",
        false,
        false,
    ),
    data_rule(
        "default_font",
        Severity::Warn,
        typography::default_font,
        "not a common default font that no reference, style spec or brand chose",
        false,
        false,
    ),
    data_rule(
        "unchosen_font",
        Severity::Info,
        typography::unchosen_font,
        "advice: default sans nothing chose gets 3 face suggestions by class",
        false,
        false,
    ),
    data_rule(
        "gradient_banding",
        Severity::Info,
        typography::gradient_banding,
        "no dark full-frame gradient without dithering",
        false,
        false,
    ),
    data_rule(
        "speed_jump",
        Severity::Warn,
        motion::speed_jump,
        "no speed jump > 5% where moves join",
        false,
        false,
    ),
    data_rule(
        "transition_dip",
        Severity::Warn,
        footage::check_transition_dip,
        "a dissolve keeps >= 85% of the frame covered",
        false,
        false,
    ),
    data_rule(
        "cut_mid_move",
        Severity::Warn,
        footage::check_cut_mid_move,
        "hard cut of large layers does not chop a fast move into a still shot",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "judder",
        Severity::Warn,
        motion::judder,
        "at <= 30 fps, large layer pans < 0.14 widths/s unless it has motion blur",
        false,
        false,
    ),
    data_rule(
        "own_words",
        Severity::Warn,
        tells::check_own_words,
        "on-screen words come from the saved sources",
        false,
        false,
    ),
    data_rule(
        "stock_copy",
        Severity::Warn,
        tells::check_stock_copy,
        "no stock promo phrases, three-beat slogans or emoji",
        false,
        false,
    ),
    data_rule(
        "same_entrance",
        Severity::Warn,
        tells::check_same_entrance,
        "4+ texts do not all enter with one preset",
        false,
        false,
    ),
    data_rule(
        "word_by_word",
        Severity::Info,
        tells::check_word_by_word,
        "not every text (3+) revealed word-by-word or letter-by-letter",
        false,
        false,
    ),
    data_rule(
        "soft_cuts",
        Severity::Info,
        tells::check_soft_cuts,
        "not a fade or blur at every section change (3+)",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "blurred_backdrop",
        Severity::Info,
        tells::check_blurred_backdrop,
        "centered text over blurred full-frame footage on < 3 beats",
        false,
        false,
    ),
    data_rule(
        "text_glow",
        Severity::Info,
        tells::check_text_glow,
        "no glow on text",
        false,
        false,
    ),
    data_rule(
        "stacked_label",
        Severity::Warn,
        tells::check_stacked_label,
        "no small label stacked right above a headline",
        false,
        false,
    ),
    data_rule(
        "fade_only_entrances",
        Severity::Info,
        tells::check_fade_only_entrances,
        "at most 60% of 5+ entrances only fade",
        false,
        false,
    ),
    data_rule(
        "drift_on_every_shot",
        Severity::Info,
        tells::check_drift_on_every_shot,
        "not every full-frame shot (3+) drifts 0.5% to 5%",
        false,
        false,
    ),
    data_rule(
        "even_shot_lengths",
        Severity::Warn,
        tells::check_even_shot_lengths,
        "6+ shots: stdev/mean >= 0.6 or matching saved references",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "split_card_layout",
        Severity::Warn,
        tells::check_split_card_layout,
        "no 160px type beside a small framed card on a flat frame for 4s",
        false,
        false,
    ),
    data_rule(
        "fake_ui_mockup",
        Severity::Error,
        tells::check_fake_ui_mockup,
        "no fake CSS/HTML window chrome or skeleton-bar wireframe cards drawn from shapes or scripts",
        false,
        false,
    ),
    data_rule(
        "void_text_monologue",
        Severity::Error,
        tells::check_void_text_monologue,
        "no 3+ sequential centered monologue text reveals over a flat/dot-grid void without real footage",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "repetitive_motion",
        Severity::Error,
        motion::repetitive_motion,
        "no repetitive Ken-Burns slow zoom-drift spam or center-pivot diagonal x-drift while zooming across shots",
        false,
        false,
    ),
    data_rule(
        "monotone_caption_layout",
        Severity::Error,
        layout::monotone_caption_layout,
        "no 4+ consecutive text titles stamped at the same static corner or band position",
        false,
        false,
    ),
    data_rule(
        "page_chrome",
        Severity::Warn,
        tells::check_page_chrome,
        "tracked caps labels under 40px and rows of thin bars <= 8s",
        false,
        false,
    ),
    pixel_rule(
        "reference_drift",
        Severity::Warn,
        check_reference_drift,
        "close to saved Inspire references in text on screen and plain-frame text share",
        false,
        false,
        true,
    ).reads_programs(),
    pixel_rule(
        "reference_range",
        Severity::Warn,
        check_reference_range,
        "inside the measured range of saved references (2+ measured)",
        false,
        false,
        false,
    ),
    data_rule(
        "reference_kinds",
        Severity::Info,
        direction::check_reference_kinds,
        "on-screen kinds shown by 2+ labeled references appear in the edit",
        false,
        true,
    ),
    data_rule(
        "reference_closeness",
        Severity::Warn,
        direction::check_reference_closeness,
        "no 6-shot timing run copying a saved reference verbatim",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "seen_before",
        Severity::Warn,
        direction::check_seen_before,
        "layout and edit structure do not repeat another kino project",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "type_seen",
        Severity::Warn,
        direction::check_type_seen,
        "typography look does not repeat kino's last 3 projects",
        false,
        false,
    ),
    data_rule(
        "ending_seen",
        Severity::Warn,
        direction::check_ending_seen,
        "ending layout does not repeat another kino project",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "text_slides",
        Severity::Info,
        style::check_text_slides,
        "in >= 8s video, text over still flat background <= 25%, no card > 3s",
        false,
        false,
    ),
    data_rule(
        "few_techniques",
        Severity::Info,
        style::check_few_techniques,
        "in >= 8s video, at least one designed device (two from 70s)",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "plain_beats",
        Severity::Info,
        style::check_plain_beats,
        "key beats with footage hold a designed technique",
        false,
        false,
    ),
    data_rule(
        "technique_repeat",
        Severity::Info,
        style::check_technique_repeat,
        "monotony guard: transitions, accents and entrances do not repeat excessively",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "metronome",
        Severity::Warn,
        style::check_metronome,
        "shot lengths spread by >= 20%",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "cut_motivation",
        Severity::Warn,
        style::check_cut_motivation,
        "with >= 8 cuts, <= 40% fall on no beat, word edge or motion peak",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "beat_kick",
        Severity::Warn,
        style::check_beat_kick,
        "at most 5 identical small scale pulses (kicks)",
        false,
        false,
    ),
    data_rule(
        "flat_sections",
        Severity::Info,
        style::check_flat_sections,
        "adjacent sections differ in >= 2 of cut rate, motion, picture and framing scale",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "style_wanted",
        Severity::Warn,
        style::check_style_wanted,
        "techniques backed by the style spec appear in the edit",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "role_font_drift",
        Severity::Warn,
        direction::check_role_font_drift,
        "one font family per text role and consistent caption size",
        false,
        true,
    ),
    data_rule(
        "vocabulary_budget",
        Severity::Info,
        direction::check_vocabulary_budget,
        "with style.moves, no designed technique outside the declared moves",
        false,
        true,
    ).reads_programs(),
    data_rule(
        "brand_consistency",
        Severity::Warn,
        direction::check_brand_consistency,
        "one logo treatment shown at most twice (or style.logo.max)",
        false,
        true,
    ),
    data_rule(
        "accent_budget",
        Severity::Warn,
        direction::check_accent_budget,
        "with style.accent, its color stays within its frame share budget",
        false,
        true,
    ),
    data_rule(
        "pacing_jump",
        Severity::Info,
        direction::check_pacing_jump,
        "median shot length changes <= 3x between neighboring 8s windows unless motivated",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "ending_count",
        Severity::Warn,
        direction::check_ending_count,
        "at most 2 closing beats after the last story beat",
        false,
        true,
    ),
    data_rule(
        "template_end",
        Severity::Info,
        direction::check_template_end,
        "video >= 8s does not end on a generic centered two-line card for 1.5s",
        false,
        false,
    ),
    data_rule(
        "story_stall",
        Severity::Warn,
        direction::check_story_stall,
        "between first and last 10%, no stretch > 4s with no picture on a dark frame",
        false,
        true,
    ).reads_programs(),
    data_rule(
        "hook_readable",
        Severity::Warn,
        direction::check_hook_readable,
        "first 3s show >= 8% type or >= 30% clear picture for 1s",
        false,
        true,
    ).reads_programs(),
    data_rule(
        "text_only_open",
        Severity::Info,
        direction::check_text_only_open,
        "in promo/ad >= 8s, <= 3s of first 4s show text with no picture or logo",
        false,
        true,
    ).reads_programs(),
    data_rule(
        "signature_missing",
        Severity::Info,
        style::check_signature_missing,
        "with style.idea, a signature range holds a designed technique or full-frame visual",
        false,
        false,
    ),
    data_rule(
        "busy_edit",
        Severity::Info,
        style::check_busy_edit,
        "in >= 8s video, <= 3 designed devices, <= 40% designed shots, <= 2 text looks",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "effect_fit",
        Severity::Warn,
        style::check_effect_fit,
        "in a music edit, loud effects sit on motivating cues and respect rest/spacing",
        true,
        false,
    ).reads_programs(),
    data_rule(
        "restraint",
        Severity::Warn,
        style::check_restraint,
        "transitions only at shot changes, one color grade at a time, no repeated clips or letterboxing",
        false,
        true,
    ).reads_programs(),
    data_rule(
        "seam_lock",
        Severity::Warn,
        style::check_seam_lock,
        "picture changes near a song seam land within 1 frame of it",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "rest_fit",
        Severity::Warn,
        style::check_rest_fit,
        "during music rests no cut, accent or fast move starts",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "request_unmet",
        Severity::Warn,
        direction::check_request_unmet,
        "each explicit item the user asked for appears in the edit",
        false,
        false,
    ),
    data_rule(
        "deck_unused",
        Severity::Info,
        style::check_deck_unused,
        "in >= 8s video, at least half of the project's active deck is used",
        false,
        false,
    ).reads_programs(),
    data_rule(
        "song_join_defect",
        Severity::Warn,
        sound_craft::check_song_join_defect,
        "a song is joined on its phrases, not inside a sung line, with no jump in energy or key",
        false,
        false,
    ),
    data_rule(
        "mid_vocal_chop",
        Severity::Warn,
        sound_craft::check_mid_vocal_chop,
        "no volume drop of 75% within 0.6s inside a sung line",
        false,
        false,
    ),
    data_rule(
        "uncredited_synth_sfx",
        Severity::Warn,
        sound_craft::check_uncredited_synth_sfx,
        "fewer than 3 short WAV effects with no source that look made by a script",
        false,
        false,
    ),
    pixel_rule(
        perception::BLANK_RULE,
        Severity::Error,
        perception::check_blank_frames,
        "the rendered picture is not one flat tone while layers should show",
        false,
        false,
        false,
    ),
    deep_rule(
        "perception_ocr_clipped",
        "deep check: the text read off the rendered frame is whole and inside the frame",
    ),
    deep_rule(
        "perception_ocr_missing",
        "deep check: each text can be read off the rendered frame",
    ),
    deep_rule(
        "perception_focal_occlusion",
        "deep check: no layer covers a face or the subject of the picture",
    ),
];

/// Look up a rule specification by code.
pub fn rule_of(code: &str) -> Option<&'static RuleSpec> {
    RULES.iter().find(|r| r.code == code)
}

/// True if a finding blocks a final render.
///
/// Final renders hard-block on:
/// - any unwaived `Severity::Error` technical defect (not `STYLE_ERRORS`)
/// - explicit `FINAL_GATES` (or `finding.final_gate == true`)
/// - `TECHNICAL_WARN_GATES` when checking a real edit (`real == true`)
///
/// Subjective or prose-only `Severity::Warn` rules remain active in findings/receipts
/// as advisory notes instead of forcing waiver loops.
pub fn blocks_final(finding: &Finding, real: bool) -> bool {
    if finding.waived || STYLE_ERRORS.contains(&finding.rule.as_str()) {
        return false;
    }
    if finding.severity == Severity::Error {
        return true;
    }
    if finding.severity == Severity::Warn {
        let is_final_gate = finding.final_gate || FINAL_GATES.contains(&finding.rule.as_str());
        if is_final_gate {
            return true;
        }
        let is_taste = TASTE_RULES.contains(&finding.rule.as_str());
        let is_technical_warn = TECHNICAL_WARN_GATES.contains(&finding.rule.as_str());
        return real && !is_taste && is_technical_warn;
    }
    false
}

/// Format open non-blocking taste notes for a final render receipt.
pub fn taste_notes(findings: &[Finding]) -> String {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut order: Vec<&str> = Vec::new();
    for f in findings {
        if f.waived || !TASTE_RULES.contains(&f.rule.as_str()) {
            continue;
        }
        if !matches!(f.severity, Severity::Warn | Severity::Info) || blocks_final(f, true) {
            continue;
        }
        if f.severity == Severity::Info && f.rule != "reference_kinds" {
            continue;
        }
        let entry = counts.entry(f.rule.as_str()).or_insert_with(|| {
            order.push(f.rule.as_str());
            0
        });
        *entry += 1;
    }
    order
        .into_iter()
        .map(|rule| {
            let c = counts[rule];
            if c > 1 {
                format!("{rule} x{c}")
            } else {
                rule.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn silenced_by(spec: &RuleSpec, ctx: &CheckContext<'_>) -> Vec<&'static str> {
    if spec.severity == Severity::Error {
        return Vec::new();
    }
    let Some(style) = ctx.style.as_ref() else {
        return Vec::new();
    };
    let Some((_, tags)) = SILENCED_BY.iter().find(|(code, _)| *code == spec.code) else {
        return Vec::new();
    };
    tags.iter()
        .copied()
        .filter(|tag| style.backed.iter().any(|b| b == tag))
        .collect()
}

fn as_advice(spec: &RuleSpec, findings: &mut [Finding]) {
    if spec.severity != Severity::Info {
        return;
    }
    for f in findings.iter_mut() {
        if f.severity != Severity::Info {
            f.severity = Severity::Info;
        }
        f.final_gate = false;
    }
}

fn outside_signatures(
    spec: &RuleSpec,
    findings: Vec<Finding>,
    ctx: &CheckContext<'_>,
    notes: &mut Vec<String>,
) -> Vec<Finding> {
    let Some(style) = ctx.style.as_ref() else {
        return findings;
    };
    if style.signature_ranges.is_empty() || !TASTE_WARNINGS.contains(&spec.code) {
        return findings;
    }
    let before = findings.len();
    let kept: Vec<Finding> = findings
        .into_iter()
        .filter(|f| {
            let Some(at) = f.at else {
                return true;
            };
            let inside = style
                .signature_ranges
                .iter()
                .any(|r| at >= r.from && at <= r.to && !f.until.map(|u| u > r.to).unwrap_or(false));
            !inside
        })
        .collect();
    if kept.len() < before {
        notes.push(format!(
            "{}: {} inside the signature moment left alone.",
            spec.code,
            before - kept.len()
        ));
    }
    kept
}

fn round_sec(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn run_spec(
    spec: &RuleSpec,
    view: &CheckView,
    ctx: &CheckContext<'_>,
    cached_frames: Option<&CachedFrameProvider<'_>>,
) -> (Vec<Finding>, Vec<String>) {
    let mut local_notes = Vec::new();
    let off = silenced_by(spec, ctx);
    if !off.is_empty() {
        local_notes.push(format!(
            "{} is off: the style spec wants {}.",
            spec.code,
            off.join(", ")
        ));
        return (Vec::new(), local_notes);
    }

    let mut found = match spec.evaluator {
        RuleEvaluator::Data(f) => f(view, ctx),
        RuleEvaluator::Pixel(f) => {
            if let Some(provider) = cached_frames {
                if spec.code == "reference_range" {
                    local_notes.extend(crate::pixels::reference_range_notes(view, ctx));
                }
                f(view, ctx, provider)
            } else {
                Vec::new()
            }
        }
        RuleEvaluator::Deep => Vec::new(),
    };

    as_advice(spec, &mut found);
    found = outside_signatures(spec, found, ctx, &mut local_notes);
    keep_layouts(view, &mut found);

    for f in &mut found {
        if let Some(at) = f.at {
            f.at = Some(round_sec(at));
        }
        if let Some(until) = f.until {
            f.until = Some(round_sec(until));
        }
        if spec.final_only {
            f.final_gate = true;
        }
    }

    (found, local_notes)
}

/// What a check without pixels leaves out of the rules it was asked for (all when `None`), in
/// words; `None` when it leaves out nothing.
pub fn unseen_without_pixels(codes: Option<&[String]>) -> Option<String> {
    let asked = |code: &str, ask_only: bool| match codes {
        Some(codes) => codes.iter().any(|c| c == code),
        None => !ask_only,
    };
    let left: Vec<&str> = (RULES.iter())
        .filter(|rule| {
            matches!(rule.evaluator, RuleEvaluator::Pixel(_)) && asked(rule.code, rule.ask_only)
        })
        .map(|rule| rule.code)
        .collect();
    let pairs: Vec<&str> = (crate::seen::SEEN_RULES.iter().copied())
        .filter(|code| asked(code, false))
        .collect();
    let mut told = Vec::new();
    if !left.is_empty() {
        told.push(format!("not looked at: {}", left.join(", ")));
    }
    if !pairs.is_empty() {
        told.push(format!(
            "{} under a program or an opaque layer not judged",
            pairs.join(", ")
        ));
    }
    (!told.is_empty()).then(|| {
        format!(
            "without pixels, {}. A final render checks them.",
            told.join("; ")
        )
    })
}

/// Run quality checks against a pre-built `CheckView`.
pub fn run_quality(
    view: &CheckView,
    options: &CheckOptions,
    ctx: &CheckContext<'_>,
    document_waivers: &[CheckWaiver],
) -> CheckReport {
    let views = Views {
        view,
        every_picture: None,
    };
    run_views(&views, options, ctx, document_waivers)
}

fn run_views(
    views: &Views<'_>,
    options: &CheckOptions,
    ctx: &CheckContext<'_>,
    document_waivers: &[CheckWaiver],
) -> CheckReport {
    let view = views.view;
    let started = Instant::now();
    let mut notes = Vec::new();

    if let Some(style) = ctx.style.as_ref()
        && !style.guessed.is_empty()
    {
        let verb = if style.guessed.len() == 1 {
            "is"
        } else {
            "are"
        };
        notes.push(format!(
            "style spec: {} {} guessed, so it turns no rule off.",
            style.guessed.join(", "),
            verb
        ));
    }

    notes.extend(crate::programs::note(view));

    let use_pixels = options.pixels && ctx.frame_provider.is_some();
    let chosen: Vec<&RuleSpec> = RULES
        .iter()
        .filter(|spec| {
            let selected = match options.codes.as_ref() {
                Some(codes) => codes.iter().any(|c| c == spec.code),
                None => !spec.ask_only,
            };
            selected && (use_pixels || !spec.needs_pixels)
        })
        .collect();

    let cached = ctx.frame_provider.map(CachedFrameProvider::new);

    // Run data rules in parallel via rayon (preserving exact RULES order);
    // run pixel rules sequentially so CachedFrameProvider shares rendered frames cleanly.
    type IndexedRules<'a> = Vec<(usize, &'a RuleSpec)>;
    let (data_specs, pixel_specs): (IndexedRules<'_>, IndexedRules<'_>) = chosen
        .into_iter()
        .enumerate()
        .partition(|(_, spec)| !spec.needs_pixels);

    let data_results: Vec<(usize, Vec<Finding>, Vec<String>)> = if data_specs.len() >= 8 {
        data_specs
            .par_iter()
            .map(|&(order, spec)| {
                let (f, n) = run_spec(spec, view, ctx, None);
                (order, f, n)
            })
            .collect()
    } else {
        data_specs
            .iter()
            .map(|&(order, spec)| {
                let (f, n) = run_spec(spec, view, ctx, None);
                (order, f, n)
            })
            .collect()
    };

    let mut pixel_results: Vec<(usize, Vec<Finding>, Vec<String>)> =
        Vec::with_capacity(pixel_specs.len());
    for (order, spec) in pixel_specs {
        let seen = (views.every_picture).filter(|_| spec.code == FLASHING);
        let (f, n) = run_spec(spec, seen.unwrap_or(view), ctx, cached.as_ref());
        pixel_results.push((order, f, n));
    }

    let mut combined = Vec::with_capacity(data_results.len() + pixel_results.len());
    combined.extend(data_results);
    combined.extend(pixel_results);
    combined.sort_by_key(|(order, _, _)| *order);

    let mut all_findings: Vec<Finding> = Vec::new();
    for (_, found, local_notes) in combined {
        all_findings.extend(found);
        for n in local_notes {
            if !notes.contains(&n) {
                notes.push(n);
            }
        }
    }

    crate::seen::once_for_copies(view, &mut all_findings);
    all_findings.retain_mut(|found| crate::seen::stands(view, cached.as_ref(), found));
    all_findings.iter_mut().for_each(crate::tidy::finding);

    // Merge document-level and context-level waivers
    let mut active_waivers: Vec<CheckWaiver> =
        Vec::with_capacity(document_waivers.len() + ctx.waivers.len());
    active_waivers.extend_from_slice(document_waivers);
    active_waivers.extend_from_slice(&ctx.waivers);

    let used_waivers = apply_waivers(&mut all_findings, view, &active_waivers);
    let stale = stale_waivers(&active_waivers, &used_waivers, use_pixels);

    // Sort: errors first, then warnings, then info; tie-break by rule order and time
    let rule_rank = |code: &str| -> usize {
        RULES
            .iter()
            .position(|r| r.code == code)
            .unwrap_or(RULES.len())
    };
    let sev_rank = |s: Severity| -> u8 {
        match s {
            Severity::Error => 0,
            Severity::Warn => 1,
            Severity::Info => 2,
        }
    };
    all_findings.sort_by(|a, b| {
        sev_rank(a.severity)
            .cmp(&sev_rank(b.severity))
            .then_with(|| rule_rank(&a.rule).cmp(&rule_rank(&b.rule)))
            .then_with(|| a.at.unwrap_or(0.0).total_cmp(&b.at.unwrap_or(0.0)))
    });

    let mut counts = SeverityCounts::default();
    let mut waived = Vec::new();
    let mut open = Vec::new();
    for f in &all_findings {
        if f.waived {
            counts.waived += 1;
            waived.push(f.clone());
        } else {
            match f.severity {
                Severity::Error => counts.error += 1,
                Severity::Warn => counts.warn += 1,
                Severity::Info => counts.info += 1,
            }
            open.push(f.clone());
        }
    }

    let top_findings: Vec<Finding> = open.iter().take(10).cloned().collect();
    let taste = taste_notes(&all_findings);
    let blocked = all_findings.iter().any(|f| blocks_final(f, ctx.real_edit));

    // Generate auto-fix op suggestions for open findings
    let mut fallback_doc = kino_schema::create_document();
    fallback_doc.scenes = vec![view.scene.clone()];
    let auto_fixes: Vec<AutoFixSuggestion> = open
        .iter()
        .filter_map(|f| {
            let fix = f.fix.as_ref()?;
            let mut sug = fix_ops_for(fix, f, view, &fallback_doc);
            crate::tidy::suggestion(&mut sug);
            if sug.ops.is_empty() && sug.hint.is_none() {
                None
            } else {
                Some(sug)
            }
        })
        .collect();

    let used = crate::techniques::techniques_used(view);
    let made = ctx.measure_made.then(|| {
        crate::made_share::made_share(view, ctx, |tag| {
            used.get(tag).is_some_and(|list| !list.is_empty())
        })
    });
    CheckReport {
        scene_id: view.scene_id.clone(),
        scene_name: view.scene_name.clone(),
        findings: open,
        top_findings,
        waived,
        counts,
        auto_fixes,
        notes,
        taste_notes: taste,
        final_render_blocked: blocked,
        stale_waivers: stale,
        techniques: crate::techniques::technique_counts(&used),
        ms: started.elapsed().as_millis() as u64,
        made,
    }
}

/// Run only data (non-pixel) rules synchronously on a pre-built `CheckView`.
pub fn run_data_quality(
    view: &CheckView,
    codes: Option<Vec<String>>,
    ctx: &CheckContext<'_>,
    document_waivers: &[CheckWaiver],
) -> CheckReport {
    let options = CheckOptions {
        codes,
        pixels: false,
        sample_fps: None,
        reuse_still: true,
    };
    run_quality(view, &options, ctx, document_waivers)
}

/// Build a `CheckView` for a scene and execute quality checks.
pub fn check_scene(
    document: &Document,
    scene: &Scene,
    options: &CheckOptions,
    ctx: &CheckContext<'_>,
) -> Result<CheckReport, QualityError> {
    let view_opts = CheckViewOptions {
        fps: options.sample_fps,
        reuse: options.reuse_still,
        fonts: ctx.fonts,
    };
    let mut view = create_check_view(document, &scene.id, &view_opts)?;
    if let Some(pictures) = ctx.script_pictures {
        crate::script_motion::apply_script_motion(&mut view, pictures);
    }
    if options.pixels
        && let Some(provider) = ctx.frame_provider
        && (options.codes.as_ref()).is_none_or(|codes| {
            codes
                .iter()
                .any(|code| rule_of(code).is_some_and(|rule| rule.reads_programs))
        })
    {
        let rate = options.sample_fps.filter(|fps| *fps >= 20.0);
        let rate = rate.unwrap_or(if ctx.output_fps > 0.0 {
            ctx.output_fps
        } else {
            30.0
        });
        crate::programs::probe_programs(document, &mut view, provider, rate, ctx);
    }
    let doc_waivers = document.check_waivers.as_deref().unwrap_or(&[]);
    let mut every_picture = every_picture_view(document, scene, options, ctx, view.fps)?;
    if let Some(fine) = &mut every_picture {
        fine.programs = view.programs.clone();
    }
    let views = Views {
        view: &view,
        every_picture: every_picture.as_ref(),
    };
    Ok(run_views(&views, options, ctx, doc_waivers))
}

/// Run quality checks across every scene in a `Document`.
pub fn check_document(
    document: &Document,
    options: &CheckOptions,
    ctx: &CheckContext<'_>,
) -> Result<Vec<CheckReport>, QualityError> {
    let mut reports = Vec::with_capacity(document.scenes.len());
    for scene in &document.scenes {
        reports.push(check_scene(document, scene, options, ctx)?);
    }
    Ok(reports)
}
