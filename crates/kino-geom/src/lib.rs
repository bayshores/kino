//! Vector geometry, transforms, shapes, modifiers, tilt, color/paint math, expressions,
//! PRNGs, and safe SVG import for kino.

pub mod bounds;
pub mod camera;
pub mod expr;
pub mod layout;
pub mod matrix;
pub mod mesh;
pub mod modifiers;
pub mod paint;
pub mod path;
pub mod prng;
pub mod room;
pub mod shapes;
pub mod solve;
pub mod style;
pub mod surface;
pub mod svg_import;
pub mod tilt;
pub mod timing;

use thiserror::Error;

/// Error type for geometry, path, shape, expression, color, and SVG operations.
#[derive(Debug, Error)]
pub enum GeomError {
    #[error("invalid SVG path data: {0}")]
    InvalidPath(String),

    #[error("invalid transform: {0}")]
    InvalidTransform(String),

    #[error("invalid shape parameters: {0}")]
    InvalidShape(String),

    #[error("invalid range or coordinate: {0}")]
    InvalidRange(String),

    #[error("invalid color or paint: {0}")]
    InvalidColor(String),

    #[error("invalid math expression: {0}")]
    InvalidExpression(String),

    #[error("{0}")]
    InvalidSvg(String),

    #[error("invalid XML document: {0}")]
    Xml(#[from] roxmltree::Error),

    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),
}

pub use bounds::{BoundingBox, RectEdges, box_around, sized_box, union_box};
pub use camera::{
    CAMERA_DEFAULT_FOV_DEG, CAMERA_MAX_FOV_DEG, CAMERA_MIN_FOV_DEG, CameraState, camera_blur_at,
    camera_focal_distance, camera_focus_for, camera_handheld_offset, camera_point_depth,
    camera_project_point, camera_view_matrix, camera_view_projection, camera_with_handheld,
};
pub use expr::{
    CompiledExpression, ExprContext, STANDARD_EXPR_INPUTS, compile_expression,
    compile_standard_expression, expr_noise2, expr_noise3,
};
pub use layout::{
    PanSlackSolution, SAFE_ZONE_LANDSCAPE, SAFE_ZONE_PORTRAIT, SAFE_ZONE_SQUARE, SafeZone,
    balanced_wrap, cover_box, frame_scale, is_portrait_frame, is_square_frame,
    place_without_overlap, safe_area, safe_zone_for, solve_cover_pan_slack,
};
pub use matrix::{
    Affine2D, DecomposedTransform, FixedPoint, HierarchyNode, LayerTransform, MAX_SIZE,
    MIN_DRAG_SIZE, MIN_FIELD_SIZE, Point, ResizeOptions, Size2D, SizeFieldKey, SizeFieldPatch,
    fixed_point, layer_matrix, move_layer_by_world_delta, parent_matrix, pivot_of, place_resized,
    resize_box, size_field_patch, transform_properties, world_matrix,
};
pub use modifiers::{
    OUTLINE_LIMIT, OffsetJoin, REPEAT_MAX_COPIES, RepeaterConfig, RepeaterCopy, RepeaterResult,
    RoughenStyle, ShapeModifierConfig, ZigZagPoints, bloat, modifier_reach, modify_contours,
    offset_path, outward_sign, repeat_bounds, repeater_of, round_corners, twist, wiggle_paths,
    zig_zag,
};
pub use paint::{
    GradientEndpoints, GradientKind, GradientPaint, GradientStop, Paint, Rgba, SHADOW_LIMIT_BLUR,
    SHADOW_LIMIT_OFFSET, Shadow, contrast_ratio, contrasting_color, contrasting_paint,
    format_hex_color, gradient_coordinates, hsl_to_rgb, interpolate_paint, interpolate_shadow,
    is_solid_paint, mix_hex_color, named_color, parse_css_color, parse_hex_color,
    path_gradient_bounds, resample_gradient, rgb_to_hsl, shadow_alpha, shadow_preset_values,
    solid_as_gradient, transparent_shadow, union_offsets, with_shadow_alpha,
};
pub use path::{
    Contour, ContourLength, CubicSegment, MAX_CONTOURS, MAX_MOTION_PATH_POINTS, MAX_PATH_LENGTH,
    MAX_SEGMENTS, MotionCubic, MotionPath, MotionPathNode, MotionSample, StrokeTrim,
    TrimDashResult, contour_bounds, contour_lengths, contours_to_kurbo, format_number,
    interpolate_path, line_segment, map_motion_path, match_contour_sets, match_path_contours,
    motion_path_at, motion_path_segments, parse_path, path_bounds, path_point_and_tangent_at,
    serialize_path, stroke_trim, trim_dash, trim_intervals, validate_motion_path,
};
pub use prng::{
    KINO_DEFAULT_SEED, Mulberry32, behavior_hash, behavior_hash_step, behavior_hash_u32,
    expr_seed_state, hash_f64, key_number, lowbias32, mix32, mulberry32, noise1, quintic_fade,
    stable_hash, stable_hash_with_salt,
};
pub use shapes::{
    EllipseSpec, ParametricShape, RectangleSpec, StarSpec, can_convert_to_shape,
    convert_to_shape_path, ellipse_contours, rectangle_contours, resolved_corner_radii,
    shape_contours, shape_path, star_contours,
};
pub use style::{
    FontPair, STYLE_PALETTES, StylePalette, StyleTone, apca_contrast, best_contrast_fill,
    ensure_apca_contrast, project_seed, seeded_style_for_project, seeded_style_palette,
};
pub use surface::{Surface, lay_on_surface, surface_point, surface_scale};
pub use svg_import::{
    ImportedSvgDocument, ImportedSvgItem, ImportedSvgKind, MAX_DEPTH, MAX_ELEMENTS,
    MAX_IMPORTED_ITEMS, MAX_SOURCE_BYTES, SVG_NS, SvgImportOptions, TextAlign, TextStyleDelta,
    TextStyleRange, import_svg, move_root_items, parse_svg_transform,
};
pub use tilt::{
    DEFAULT_PERSPECTIVE, Mat4, PERSPECTIVE_MAX, PERSPECTIVE_MIN, ProjectedPoint, TILT_LIMIT,
    TILT_TOLERANCE, TiltState, TiltVisiblePart, has_tilt, tilt_grid, tilt_homography,
    tilt_is_backface, tilt_is_visible, tilt_matrix4_around_pivot, tilt_matrix4_local, tilt_pivot,
    tilt_project, tilt_project_depth, tilt_quad_corners, tilt_visible_part, tilted_bounds,
    triangle_matrix,
};
pub use timing::{
    TimingAnchor, TimingContext, TimingCue, TimingSpan, parse_at, parse_at_str, resolve_at,
    resolve_at_value,
};
