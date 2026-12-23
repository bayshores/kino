//! Keyframe interpolation, bespoke easings, declarative behaviors, playback clocks,
//! linked component expansion, effect catalog, animation presets, animation evaluation,
//! and the renderer-agnostic `RenderTree` display-list IR for kino.

pub mod behavior;
pub mod bend;
pub mod components;
pub mod easing;
pub mod effects;
mod effects_catalog;
pub mod evaluate;
pub mod playback;
pub mod presets;
pub mod render_tree;
mod still;
mod unseen;

#[cfg(test)]
mod tests;

use thiserror::Error;

/// Errors produced during easing, playback, component expansion, effect validation, or evaluation.
#[derive(Debug, Error)]
pub enum AnimError {
    #[error("invalid animation parameter: {0}")]
    InvalidParameter(String),

    #[error("geometry error: {0}")]
    Geom(#[from] kino_geom::GeomError),

    #[error("text error: {0}")]
    Text(#[from] kino_text::TextError),

    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

pub use behavior::{
    LOOP_MODES, MAX_TRACK_VALUES, OVERSHOOT_FASTEST, WIGGLE_OCTAVES, WIGGLE_RATE, audio_level_at,
    audio_offset, behavior_jumps, behavior_keys, behavior_offset, behavior_time, follow_offset,
    has_offsets, loops, oscillate_offset, overshoot_offset, ramp_offset, randomize_offset,
    retime_behavior, wave_at, wiggle_offset,
};
pub use bend::{Bent, bent_layers, shown_in};
pub use components::{
    ExpandComponentsOptions, MAX_COMPONENT_DEPTH, MAX_COMPONENT_PATH_SEGMENTS, MAX_EXPANDED_LAYERS,
    MAX_OVERRIDES_PER_DOCUMENT, MAX_OVERRIDES_PER_INSTANCE, OverrideMap, ResolvedComponentPath,
    all_component_override_keys, apply_component_override, apply_component_overrides,
    component_meta_str, component_path_problem, create_component_instance, expand_components,
    has_overrides, is_component_background, join_component_path, merge_overrides,
    normalize_component_overrides, overridable_keys, overrides_under, resolve_component_path,
    shift_animation,
};
pub use easing::{
    DEFAULT_CUSTOM, EASINGS, SpringSample, bell, cubic_bezier_at, easing_at, easing_at_or_linear,
    easing_bezier, easing_breakpoints, normalize_easing, normalize_intensity, solve_spring,
    spring_progress, steps_count,
};
pub use effects::{
    DEFAULT_PEAK, EFFECT_GROUPS, EffectDefinition, EffectKind, EffectParamSchema, EffectParamType,
    EffectPresetDefinition, EffectPresetField, EvaluatedEffect, PROGRAM_EFFECT, ProgramCall,
    SHORT_EFFECT, create_effect_animation, create_program_animation, create_transition_animation,
    definition_of, effect_defaults, effect_definition, effect_initial_values,
    effect_preset_definition, effect_presets, effects, effects_at, is_effect_preset,
    is_unchanged_at_one, normalize_effect_parameters, normalize_effect_preset_parameters,
    normalize_parameters_of, program_definition, program_models, relative_setting, relink_inputs,
    rests_at_zero, runs_on,
};
pub use evaluate::{
    AnimationTreeEntry, BACKGROUND_OWNER_ID, EvalContext, HIGHPASS_MAX, HIGHPASS_MIN,
    HIGHPASS_OPEN, LOW_CONFIDENCE, LOWPASS_MIN, LOWPASS_OPEN, MAX_ANIMATION_GROUP_DEPTH,
    MAX_PIN_SAMPLES, MAX_TRACKS, OrderedVisibilityOp, RevealState, SceneDriftConfig,
    SceneDriftDirection, StaggerChange, StaggerItem, StaggerOrder, StaggerPart, StaggerPlanResult,
    TEXT_LOOP_RAMP, TextLoopOffset, UnitGroupPosition, VISIBILITY_TIME_TOLERANCE, WipeEdges,
    WipeField, WipeSettings, animates_clip_time, animates_highpass, animates_lowpass,
    animates_speed, animates_volume, animation_tree_entries, apply_pin, apply_scene_drift,
    background_layer, background_paint_at, box_style_patch, effective_box_style,
    enabled_animations, evaluate_layer, evaluate_scene, evaluate_scene_background,
    evaluate_scene_with_reduced_motion, flatten_animations, has_scene_finish, hidden_ranges,
    highpass_at, hold_low_frames, holds_from_before_start, interpolate_reveal,
    is_animation_compatible, is_animation_enabled, is_legacy_style_override, legacy_box_styles,
    letterbox_bar, low_runs, lowpass_at, mask_style, mask_switched_off, normalize_reveal_value,
    operation_stagger, ordered_visibility_operations, parse_scene_drift, path_at, resizable_sides,
    resize_anchor_shift, resize_anchor_uv, resolve_initial_animations, scene_finish_layers,
    speed_animations, speed_at, stagger_plan, stagger_slots, text_loop_offset, text_loop_unit,
    text_range_progress, total_unit_delay, unit_delay, unit_scatter, uses_current_initial_value,
    visible_by_operations, volume_at, wipe_edges, wipe_field, wipe_field_at, wipe_settings,
    with_scene_finish,
};
pub use playback::{
    HOLD_BEFORE_END, MAX_MEDIA_FRAME_RATE, MAX_MEDIA_OFFSET, MAX_MEDIA_SPEED, MAX_PLAY_END,
    MAX_PLAY_TIME, MAX_SHUTTER_ANGLE, MAX_VOLUME, MEDIA_SAMPLE_TOLERANCE, MIN_MEDIA_FRAME_RATE,
    MIN_MEDIA_SPEED, MIN_PLAY_SECONDS, MediaClock, MediaFrameState, MediaPlaybackRange,
    MediaSyncState, PLAY_END_TOLERANCE, PlaybackClock, allowed_media_drift,
    animation_playback_length, audio_sync_state, changes_speed, constant_speed,
    effective_media_duration, file_seconds_played, get_scene_playback_duration, gif_frame_index,
    has_media_play, is_gif_layer, is_remapped, is_reversed, layer_to_text_style, max_play_duration,
    max_play_offset, media_design_time, media_frame_rate_of, media_frame_state,
    media_interpolation_of, media_motion_blur_of, media_pitch_of, media_playback_range,
    media_scene_time, media_shown, media_sound_time, motion_blur_strength, play_seconds_for,
    resolve_playback, resolve_sound, shown_range, speed_at_clock, speed_at_file_time,
    stepped_play_time, video_frame_index, video_sync_state,
};
pub use presets::{
    CatalogPresetDefinition, GeneratedPresetValues, PRESET_DIRECTIONS, PRESETS, WIPE_PARAMETERS,
    discrete_progress, normalize_preset, preset_animation, preset_animation_for_frame,
    preset_animation_name, preset_definition, preset_definitions, preset_values,
    preset_values_for_frame, resolve_preset, shown_opacity,
};
pub use render_tree::{
    ReadyScene, RenderAudioTrack, RenderCamera, RenderLineArt, RenderMask, RenderMediaState,
    RenderNode, RenderNodeKind, RenderReveal, RenderTextData, RenderTextUnit, RenderTransform,
    RenderTree, RenderTreeOptions, TextPartOf, build_render_tree, build_render_tree_for_scene,
    build_render_tree_for_scene_with_reduced_motion, build_render_tree_with_reduced_motion,
    is_nested_scene, nested_camera, scene_camera,
};
pub use still::is_reduced;
