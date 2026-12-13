//! `kino-ops`: transactional document operations (all 55 `ENGINE_OPERATION_TYPES`),
//! coordinate-preserving grouping/masking/reparenting, alignment & multi-transforms,
//! components, versioned clipboard, bounded CSV & Bulk Create, 3-way document merge,
//! and SVG-to-layer conversion.

pub mod animations;
pub mod apply;
pub mod audio_ops;
pub mod bulk;
pub mod clipboard;
pub mod components;
pub mod grouping;
pub mod helpers;
pub mod masking;
pub mod merge;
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
    add_layer_animation, animation_edit_problem, animation_list_problem, animation_order,
    animation_partners, apply_animation_group_op, background_animation_problem, compose_animations,
    convert_scene_animations, delete_layer_animation, duplicate_animations, edit_animation_tree,
    edit_scene_animations, enabled_value_problem, follow_entrance, fresh_animation_ids,
    is_animation_group_op, map_animation_tree, minimum_animation_scale, preset_actions,
    rename_scene_animation, resize_composed_animation, scale_animation_times,
    scene_animation_problem, selected_animation_entries, show_before_entrance,
    stagger_scene_animations, ungroup_animations, update_layer_animation, update_scene_animations,
    AnimationEditChange, ANIMATION_GROUP_OP_TYPES,
};
pub use apply::{
    apply_operations, ApplyResult, OperationContext, OperationReport, ENGINE_OPERATION_TYPES,
};
pub use audio_ops::{
    apply_audio_caption_operation, is_audio_caption_op, song_piece_operations,
    AUDIO_CAPTION_OPERATIONS,
};
pub use bulk::{
    apply_bulk_create, bulk_create_columns, bulk_create_template, parse_csv, plan_bulk_create,
    write_csv, BulkChange, BulkColumn, BulkColumnKind, BulkCreatePlan, BulkDeleteEntry,
    BulkMediaRecord, BulkRowEntry, BulkRowResult, BulkSkipped, ParsedCsv, MAX_CSV_BYTES,
};
pub use clipboard::{
    copy_animation, copy_animations, copy_layers, copy_scene, duplicate_layers, media_references,
    paste_animations, paste_layers, paste_replace_layers, paste_scene, rebase_values,
    ClipboardEnvelope, ClipboardFontRef, ClipboardGroupEffect, ClipboardMediaRef, ClipboardRoot,
    ClipboardRootPlacement, ClipboardSource, PasteAnimationsResult, PasteLayersResult,
    PasteReplaceResult, PastedLayerAnimations, SkippedLayerAnimation, CLIPBOARD_FORMAT,
    CLIPBOARD_VERSION,
};
pub use components::{
    assert_replacement_keeps_overrides, component_overrides_with_patch,
    component_overrides_without, component_overrides_without_keys, copy_name, copy_offsets,
    create_component_from_layers, delay_layers, detach_component, duplicate_repeated,
    duplicate_scene_in_document, duplicate_selection, layer_with_replacement_media,
    media_id_from_source, next_scene_position, override_references, play_field_patch,
    remap_component_overrides, scene_rectangles, selection_start, split_layer,
    CreateComponentResult, DuplicateSceneResult, DuplicateSelectionResult, SceneRect,
    SplitLayerResult, UploadedMediaRecord, DUPLICATE_OFFSET, MAX_COPIES,
};
pub use grouping::{
    ancestors_of, animated_keys, check_group_masks, check_masks, group_effect, group_layers,
    group_masks, is_effectively_hidden, is_effectively_locked, layer_matrix_of, layer_transform,
    mask_group_coverage, mask_of_group, mask_targets, move_layer_space, move_layers, paint_order,
    parent_matrix_of, reorder_layers, reparent_layer, resize_group, set_layer_flags,
    stretch_layer_by, ungroup_layers, unlocked_layer_ids, visible_box_style_effect, with_drawn_box,
    world_matrix_of, GroupLayersResult, MoveLayersResult, MoveTarget, ReorderTarget,
    UngroupLayersResult, ORDER_MOVES,
};
pub use helpers::{
    apply_poses, apply_project_update, apply_style_text_range, board_span_before,
    color_filter_steps, convert_layer_to_shape, draws_stroke, fit_new_text, follow_board_length,
    follow_clip_timing, follow_last_layers, follow_scene_length, frame_shot, kept_waivers,
    normalize_letterbox_value, normalize_scene_finish_value, normalize_shutter_angle,
    outline_text_layers, patch_text_layer, refresh_behavior_links, resize_text_layer_schema,
    script_patch, settle_deleted_moves, with_doodle, with_waiver, without_waiver,
    BoardSpanSnapshot, FrameShotResult, OutlineTextResult, SoundLevelData, BOARD_FOLLOW_SECONDS,
    HAND_DRAWN_EASING,
};
pub use masking::{
    create_mask, is_mask_group, remove_masks, validate_mask_fields, CreateMaskResult,
    RemoveMasksResult,
};
pub use merge::{
    merge_document_values, merge_documents, merge_documents_with_options, merge_id_order,
    same_json_value, ConflictResolution, MergeConflict, MergeOptions, MergeOrderResult,
    MergeResult,
};
pub use svg_layers::{
    geom_paint_to_schema, import_svg_to_layers, svg_document_to_layers, svg_item_to_layer,
    ImportedSvgLayers,
};
pub use transform::{
    align_layers, alignment_distance, alignment_frame, alignment_reference, alignment_targets,
    ancestor_ids, box_scale_matrix, can_edit_property, carry_animations, edit_layers,
    editable_patch, fixed_point, geometry_of, in_parent_space, layer_quad, layer_world_box,
    move_layer_by_world_delta, move_preset_animations, nudge_selection, pick_layer, place_resized,
    resize_box, rotate_selection, rotation_about, scale_selection, selection_box,
    selection_resize_at, selection_transform_from_fields, shared_value, shift_animation,
    shift_values, size_field_patch, topmost_first, transform_targets, AlignmentFrame,
    AlignmentReference, FixedPoint, ResizeBoxOptions, SelectionResizeOptions, SelectionResizeResult,
    SelectionTransformAction, SelectionTransformHandles, SelectionTransformResult, SharedState,
    ALIGNMENT_IDS, SELECTION_RESIZE_ANCHORS,
};
