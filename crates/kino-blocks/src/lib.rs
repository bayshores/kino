//! `kino-blocks`: motion-design formats, looks, recipes, moves, composition builder,
//! automated footage edit planner, creative deck/style/board utilities, and procedural drawing ops.

pub mod compose;
pub mod creative;
pub mod deck;
pub mod draw;
pub mod footage;
pub mod formats;
pub mod looks;
pub mod moves;
pub mod recipes;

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

    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("operation error: {0}")]
    Ops(#[from] kino_ops::OpsError),
}

pub use compose::{
    compose, compose_to_ops, deck_composition, deck_finish, expand_video_format, read_composition,
    BeatInput, ComposedBeat, CompositionInput, CompositionResult, VideoFormatBlueprint,
    VIDEO_FORMATS,
};
pub use creative::{
    ask_line, ask_matches, ask_words, beat_line, board_picks, crop_on_source, cut_facts, cut_lines,
    cuts_on_beats, direction_lock, edit_kind, frame_level, inside_share, is_portrait, kind_faces,
    names_family, pace_facts, pace_line, picks_for, plan_around, plan_follow, scene_shots,
    shot_kinds, shot_measures, shot_roles, shot_tiles, signature_ranges, style_context, style_line,
    subject_box, subject_on_scene, subject_room, BeatCutFacts, DirectionLock, PaceFacts, SceneShot,
    ShotMeasure, ShotMeasureInput, SignatureRanges, StyleContext, SubjectRoom,
};
pub use deck::{
    apply_swap, deal_deck, deal_seed, deck_line, deck_use, material_of, project_seed,
    shares_material, swap_problem, technique_by_id, DealOptions, DealtDeck, DeckUsage,
    TechniqueCard, LOUD_TAGS, MADE_CARDS, PLAIN_TAGS, TECHNIQUES,
};
pub use draw::{
    doodle_box, doodle_path, edge_chains, edge_map, hatch_lines, hatch_outline, hatch_path,
    line_art_frame_at, pen_outline, pen_path, quantize, simplify_open, splatter_path,
    stroke_outline, stroke_points, thin_edges, trace_image, trace_lines, trace_svg, with_doodle,
    with_splatter, DoodleOptions, DrawPoint, EdgeMap, HatchOptions, PenOptions, PenSample,
    QuantizedImage, SplatterOptions, TracedShape, DOODLE_KINDS,
};
pub use footage::{
    accent_times, beat_grid, burned_text_facts, burst_passages, card_lines, clean_shift,
    compose_footage, cover_box, crop_past, crop_past_marks, cue_shows, default_pace, edit_beats,
    edit_style, face_part_point, fit_box, footage_brand, footage_cues, footage_ops, frame_shot,
    opening_moment, phrase_plan, pick_face, pick_lines, plan_edit, rank_moments, sentences,
    shot_layout, snap_to_impact, song_sections, speech_span, subjects_in, subtitle_ranges,
    BurnedRegion, BurnedTextFacts, DeckCardInput, FootageAudio, FootageClip, FootageEditResult,
    FootageMoment, FootagePlanInput, NormBox, PaceProfile, PlannedShot, SubjectKind, WordTiming,
};
pub use formats::{
    characters_of, clip_points, dimensions_for_format, frame_scale, has_key_number, image_facts,
    is_portrait_frame, looks_like_screen, looks_like_screen_clip, match_format_preset,
    parse_format, parse_slot, readable_clip_width, recommended_hold, safe_area, safe_zone_for,
    slot_box, split_columns, split_rows, words_of, AspectSpec, FormatPreset, FrameFormat,
    ImageFacts, RectBox, ResolutionSpec, SafeZone, SlotRange, CLIP_FACTS_WIDTH, CLIP_READABLE,
    FORMATS, NAMED_SLOTS, SAFE_ZONE_LANDSCAPE, SAFE_ZONE_PORTRAIT, VIDEO_ASPECTS,
    VIDEO_RESOLUTIONS,
};
pub use looks::{
    animation_window, backdrop_layers, duration_from_token, duration_of, easing_of, feel_of,
    headline_floor, hold_motion, last_entrance_end, look_of, parse_at, read_seconds, resolve_at,
    screen_push, seeded_look, seeded_rng, style_for, type_floor, with_alpha, LookMotion,
    LookPalette, LookSpacing, LookSpec, LookTypography, ResolvedStyle, TimingAnchor, TimingContext,
    COLOR_ROLES, DURATIONS, EASING_TOKENS, FEELS, LOOK_NAMES, TYPE_STEPS,
};
pub use moves::{
    auto_zooms, clamp_zoom_offset, compact_recording, cursor_hidden, list_moves, move_info,
    place_move_ops, pointer_path, remove_move_ops, resolve_move_name, run_move, smooth_cursor,
    spring_ease, spring_seconds, thin_path, typing_runs, ClickEvent, CursorSample, MoveContext,
    MoveInfo, MoveResult, RecordingData, TypingRun, ZoomSegment, ALL_MOVE_NAMES,
    CANONICAL_MOVE_COUNT, DEFAULT_CLICK_ZOOM, DEFAULT_ZOOM_HOLD, RESOLVED_MOVE_COUNT,
};
pub use recipes::{
    apply_transition, list_recipes, recipe_info, recipe_to_ops, run_recipe, RecipeContext,
    RecipeInfo, RecipeResult, ALL_RECIPE_NAMES, BEAT_RECIPE_NAMES, TRANSITION_NAMES,
};
