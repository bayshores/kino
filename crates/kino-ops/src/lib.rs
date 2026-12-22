//! `kino-ops`: transactional document operations (all `ENGINE_OPERATION_TYPES`),
//! coordinate-preserving grouping/masking/reparenting, alignment & multi-transforms,
//! components, versioned clipboard, bounded CSV & Bulk Create, 3-way document merge,
//! and SVG-to-layer conversion.

pub mod animations;
pub mod apply;
pub mod audio_ops;
pub mod bulk;
pub mod clipboard;
mod code_pieces;
pub mod components;
mod data_lists;
pub mod grouping;
pub mod helpers;
pub mod masking;
pub mod merge;
mod programs;
mod stand;
pub mod svg_layers;
pub mod transform;

#[cfg(test)]
mod tests;

use thiserror::Error;

/// Errors returned by document editing operations and primitives.
#[derive(Debug, Error)]
pub enum OpsError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("operation error: {0}")]
    Operation(String),

    #[error("{message}")]
    UnevenStretch { message: String, reason: String },
}

pub use animations::{
    ANIMATION_GROUP_OP_TYPES, AnimationEditChange, add_layer_animation,
    add_layer_animation_with_context, animation_edit_problem, animation_list_problem,
    animation_order, animation_partners, apply_animation_group_op, background_animation_problem,
    build_timing_context, build_timing_context_parts, compose_animations, convert_scene_animations,
    delete_layer_animation, duplicate_animations, edit_animation_tree, edit_scene_animations,
    enabled_value_problem, follow_entrance, fresh_animation_ids, is_animation_group_op,
    map_animation_tree, minimum_animation_scale, preset_actions, rename_scene_animation,
    resize_composed_animation, scale_animation_times, scene_animation_problem,
    selected_animation_entries, show_before_entrance, stagger_scene_animations, ungroup_animations,
    update_layer_animation, update_scene_animations,
};
pub use apply::{
    ApplyResult, ENGINE_OPERATION_TYPES, OperationContext, OperationReport, apply_operations,
};
pub use audio_ops::{
    AUDIO_CAPTION_OPERATIONS, apply_audio_caption_operation, is_audio_caption_op,
    song_piece_operations,
};
pub use bulk::{
    BulkChange, BulkColumn, BulkColumnKind, BulkCreatePlan, BulkDeleteEntry, BulkMediaRecord,
    BulkRowEntry, BulkRowResult, BulkSkipped, MAX_CSV_BYTES, ParsedCsv, apply_bulk_create,
    bulk_create_columns, bulk_create_template, parse_csv, plan_bulk_create, write_csv,
};
pub use clipboard::{
    CLIPBOARD_FORMAT, CLIPBOARD_VERSION, ClipboardEnvelope, ClipboardFontRef, ClipboardGroupEffect,
    ClipboardMediaRef, ClipboardRoot, ClipboardRootPlacement, ClipboardSource,
    PasteAnimationsResult, PasteLayersResult, PasteReplaceResult, PastedLayerAnimations,
    SkippedLayerAnimation, copy_animation, copy_animations, copy_layers, copy_scene,
    duplicate_layers, media_references, paste_animations, paste_layers, paste_replace_layers,
    paste_scene, rebase_values,
};
pub use code_pieces::{carry, rewritten, set_code, settle, users, whole_code};
pub use components::{
    ChosenCopy, CreateComponentResult, DUPLICATE_OFFSET, DelayOptions, DelayReport,
    DuplicateSceneResult, DuplicateSelectionResult, MAX_COPIES, RepeatOptions, RepeatResult,
    SceneRect, SplitLayerResult, UploadedMediaRecord, WITH_MOVES_RULE,
    assert_replacement_keeps_overrides, component_overrides_with_patch,
    component_overrides_without, component_overrides_without_keys, copy_name, copy_offsets,
    create_component_from_layers, delay_layers, delay_layers_with, detach_component,
    duplicate_repeated, duplicate_scene_in_document, duplicate_selection,
    layer_with_replacement_media, media_id_from_source, next_scene_position, override_references,
    play_field_patch, raise_hidden_copies, remap_component_overrides, scene_rectangles,
    selection_start, split_layer, vary_values,
};
pub use data_lists::{data_names, keep_rows, missing_list, set_data, with_data_lines};
pub use grouping::{
    GroupLayersResult, MoveLayersResult, MoveTarget, ORDER_MOVES, ReorderTarget,
    UngroupLayersResult, ancestors_of, animated_keys, check_group_masks, check_masks, group_effect,
    group_layers, group_masks, is_effectively_hidden, is_effectively_locked, layer_matrix_of,
    layer_transform, mask_group_coverage, mask_of_group, mask_targets, move_layer_space,
    move_layers, paint_order, parent_matrix_of, reorder_layers, reparent_layer, resize_group,
    set_layer_flags, stretch_layer_by, ungroup_layers, unlocked_layer_ids,
    visible_box_style_effect, with_drawn_box, world_matrix_of,
};
pub use helpers::{
    BOARD_FOLLOW_SECONDS, BoardSpanSnapshot, DRIVE_DEFAULT_HIT_LEAD, DRIVE_DEFAULT_RELEASE,
    FrameShotResult, HAND_DRAWN_EASING, OutlineTextResult, SoundBandHits, SoundLevelData,
    apply_poses, apply_project_update, apply_style_text_range, board_span_before,
    color_filter_steps, convert_layer_to_shape, draws_stroke, drive_envelope, extract_focus_anchor,
    fit_new_text, follow_board_length, follow_clip_timing, follow_last_layers, follow_scene_length,
    frame_shot, kept_waivers, layers_followed_by_ear, normalize_letterbox_value,
    normalize_scene_finish_value, normalize_shutter_angle, outline_text_layers, patch_text_layer,
    refresh_behavior_links, resize_text_layer_schema, schema_to_text_input, script_patch,
    settle_deleted_moves, with_doodle, with_waiver, without_waiver,
};
pub use masking::{
    CreateMaskResult, RemoveMasksResult, create_mask, is_mask_group, remove_masks,
    validate_mask_fields,
};
pub use merge::{
    ConflictResolution, MergeConflict, MergeOptions, MergeOrderResult, MergeResult,
    merge_document_values, merge_documents, merge_documents_with_options, merge_id_order,
    same_json_value,
};
pub use programs::{
    check_programs, create as create_program, empty_inputs, lists_read, models as program_models,
    programs_that_listen,
};
pub use svg_layers::{
    ImportedSvgLayers, geom_paint_to_schema, import_svg_to_layers, svg_document_to_layers,
    svg_item_to_layer,
};
pub use transform::{
    ALIGNMENT_IDS, AlignmentFrame, AlignmentReference, FixedPoint, ResizeBoxOptions,
    SELECTION_RESIZE_ANCHORS, SelectionResizeOptions, SelectionResizeResult,
    SelectionTransformAction, SelectionTransformHandles, SelectionTransformResult, SharedState,
    align_layers, alignment_distance, alignment_frame, alignment_reference, alignment_targets,
    ancestor_ids, box_scale_matrix, can_edit_property, carry_animations, edit_layers,
    editable_patch, fixed_point, geometry_of, in_parent_space, layer_quad, layer_world_box,
    move_layer_by_world_delta, move_preset_animations, nudge_selection, pick_layer, place_resized,
    resize_box, rotate_selection, rotation_about, scale_selection, selection_box,
    selection_resize_at, selection_transform_from_fields, shared_value, shift_animation,
    shift_values, size_field_patch, topmost_first, transform_targets,
};
