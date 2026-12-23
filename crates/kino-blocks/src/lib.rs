//! `kino-blocks`: motion-design formats, looks, recipes, moves, composition builder,
//! automated footage edit planner, creative deck/style/board utilities, and procedural drawing ops.

pub mod creative;
pub mod deck;
pub mod dna_compile;
pub mod draw;
pub mod footage;
pub mod footage_plan;
pub mod formats;
pub mod line_trace;
pub mod looks;
pub mod match_cut;
pub mod scene;
pub mod splatter;
pub mod trace;

#[cfg(test)]
mod tests;

use thiserror::Error;

/// Errors returned by `kino-blocks` builders, planners, and resolvers.
#[derive(Debug, Error)]
pub enum BlocksError {
    #[error("invalid block input: {0}")]
    InvalidInput(String),

    #[error("unknown move: {0}")]
    UnknownMove(String),

    #[error("unknown recipe: {0}")]
    UnknownRecipe(String),

    /// What a recipe refuses, said to the agent that asked.
    #[error("{0}")]
    Recipe(String),

    /// A text that does not fit its slot at the smallest size allowed.
    #[error("{0}")]
    TextTooLong(String),

    /// A beat too short to read; `needs` is the shortest that works, in seconds.
    #[error("{message}")]
    BeatTooShort { message: String, needs: f64 },

    /// What keeps a composition from being built: the beat at fault (from 0), the shortest `dur`
    /// that works for it, and the shortest duration that fits every beat.
    #[error("{message}")]
    Compose {
        message: String,
        beat: Option<usize>,
        least: Option<f64>,
        needed: Option<f64>,
    },

    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("operation error: {0}")]
    Ops(#[from] kino_ops::OpsError),
}

pub use creative::{
    BeatCutFacts, DirectionLock, KIND_FACES, KindEntry, KindFace, KindPair, PaceFacts, SceneShot,
    ShotMeasure, ShotMeasureInput, SignatureRanges, StyleContext, SubjectRoom, ask_line,
    ask_matches, ask_words, beat_line, board_picks, crop_on_source, cut_facts, cut_lines,
    cuts_on_beats, direction_lock, edit_kind, frame_level, inside_share, is_portrait, kind_faces,
    kind_families, names_family, pace_facts, pace_line, picks_for, plan_around, plan_follow,
    scene_shots, shot_kinds, shot_measures, shot_roles, shot_tiles, signature_ranges,
    style_context, style_line, subject_box, subject_on_scene, subject_room,
};
pub use deck::{
    DealOptions, DealtDeck, DeckUsage, LOUD_TAGS, MADE_CARDS, PLAIN_TAGS, TECHNIQUES,
    TechniqueCard, apply_swap, deal_deck, deal_seed, deck_line, deck_use, material_of,
    project_seed, shares_material, swap_problem, technique_by_id,
};
pub use dna_compile::{
    CompiledShotSlot, DnaClipMeta, DnaCompileInput, DnaCompiledPlan, MusicPlan, MusicSection,
    Operation, ResolvedSfxTarget, ResolvedTypeTarget, compile_direction_dna,
    grade_dna_wheel_params, oklab_to_srgb, optical_transition_name, pacing_curve_from_slots,
    pearson_correlation, shot_duration_cv, world_palette_from_grade,
};
pub use draw::{
    DOODLE_KINDS, DoodleOptions, DrawPoint, EdgeMap, HatchOptions, PenOptions, PenSample,
    QuantizedImage, SplatterOptions, TracedShape, doodle_box, doodle_path, edge_chains, edge_map,
    hatch_lines, hatch_outline, hatch_path, line_art_frame_at, pen_outline, pen_path, quantize,
    simplify_open, splatter_path, stroke_outline, stroke_points, thin_edges, trace_image,
    trace_lines, trace_svg, with_doodle, with_splatter,
};
pub use footage::{
    BurnedRegion, BurnedTextFacts, DeckCardInput, FootageAudio, FootageClip, FootageEditResult,
    FootageMoment, FootagePlanInput, NormBox, PaceProfile, PlannedShot, SubjectKind, WordTiming,
    accent_times, beat_grid, burned_text_facts, burst_passages, card_lines, clean_shift,
    compose_footage, cover_box, crop_past, crop_past_marks, cue_shows, default_pace, edit_beats,
    edit_style, face_part_point, fit_box, footage_brand, footage_cues, footage_ops, frame_shot,
    opening_moment, phrase_plan, pick_face, pick_lines, plan_edit, rank_moments, sentences,
    shot_layout, snap_to_impact, song_sections, speech_span, subjects_in, subtitle_ranges,
};
pub use formats::{
    AspectSpec, CLIP_FACTS_WIDTH, CLIP_READABLE, FORMATS, FormatPreset, FrameFormat, ImageFacts,
    NAMED_SLOTS, RectBox, ResolutionSpec, SAFE_ZONE_LANDSCAPE, SAFE_ZONE_PORTRAIT, SafeZone,
    SlotRange, VIDEO_ASPECTS, VIDEO_RESOLUTIONS, characters_of, clip_points, dimensions_for_format,
    frame_scale, has_key_number, image_facts, is_portrait_frame, looks_like_screen,
    looks_like_screen_clip, match_format_preset, parse_format, parse_slot, readable_clip_width,
    recommended_hold, safe_area, safe_zone_for, slot_box, split_columns, split_rows, words_of,
};
pub use looks::{
    COLOR_ROLES, DURATIONS, EASING_TOKENS, FEELS, LOOK_NAMES, LookMotion, LookPalette, LookSpacing,
    LookSpec, LookTypography, ResolvedStyle, STYLE_POOL_NAMES, TYPE_STEPS, TimingAnchor,
    TimingContext, animation_window, backdrop_layers, duration_from_token, duration_of, easing_of,
    feel_of, headline_floor, hold_motion, is_light_palette, last_entrance_end, look_of, parse_at,
    read_seconds, resolve_at, screen_push, seeded_look, seeded_rng, seeded_style_look, style_for,
    type_floor, with_alpha,
};
pub use trace::{
    FLAT_ERROR, TraceBackground, TraceOptions, TraceResult, TraceSuggest, TracedPath,
    trace_regions, traced_svg,
};
