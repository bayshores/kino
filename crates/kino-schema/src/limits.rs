//! Persisted document, media, animation, and store limits.

/// Current persisted motion document schema version.
pub const DOCUMENT_VERSION: u32 = 6;
/// Default font size used by version 1 text layers when migrating v1 -> v2.
pub const VERSION_1_FONT_SIZE: f64 = 48.0;

/// Current persisted store file schema version.
pub const STORE_VERSION: u32 = 1;
/// Current compact screen recording schema version.
pub const RECORDING_VERSION: u32 = 1;

/// Piece envelope format identifier and version.
pub const PIECE_FORMAT: &str = "kino.piece";
pub const PIECE_VERSION: u32 = 1;
pub const PIECE_NAME_MAX: usize = 80;
pub const PIECE_DESCRIPTION_MAX: usize = 300;
pub const PIECE_MAX_MEDIA: usize = 400;

/// Maximum upload and JSON document size in bytes (100 MiB).
pub const MAX_UPLOAD_BYTES: usize = 100 * 1024 * 1024;
pub const MAX_DOCUMENT_BYTES: usize = MAX_UPLOAD_BYTES;

/// Longest scene and latest animation end time in seconds (10 minutes).
pub const MAX_TIME: f64 = 600.0;
/// Longest media file duration or offset in seconds (24 hours).
pub const MAX_MEDIA_SECONDS: f64 = 86_400.0;

/// Structural cardinality and tree safety limits.
pub const MAX_SCENES: usize = 100;
pub const MAX_LAYERS_PER_SCENE: usize = 5_000;
pub const MAX_LAYERS_TOTAL: usize = 10_000;
pub const MAX_ANIMATIONS_PER_LAYER: usize = 256;
pub const MAX_ANIMATIONS_TOTAL: usize = 50_000;
pub const MAX_ANIMATION_GROUP_DEPTH: usize = 8;
pub const MAX_ANIMATION_KEYS: usize = 64;
pub const MAX_TREE_NODES: usize = 250_000;
pub const MAX_TREE_DEPTH: usize = 64;
pub const MAX_OBJECT_KEYS: usize = 10_000;
pub const MAX_STRING_LENGTH: usize = 2_000_000;
/// The longest GPU program one effect holds, with the shared pieces it carries.
pub const MAX_PROGRAM_CODE: usize = 72_000;
/// How many pieces of shared code a project keeps, and how long one is.
pub const MAX_CODE_PIECES: usize = 24;
pub const MAX_PIECE_CODE: usize = 24_000;
/// The most layers one GPU program reads.
pub const MAX_PROGRAM_INPUTS: usize = 4;
/// How many 3D models one program reads (`//! model`).
pub const MAX_PROGRAM_MODELS: usize = 4;
/// The most layers the two shots of one program transition are made of.
pub const MAX_PROGRAM_SHOT_LAYERS: usize = 64;

/// Coordinate, dimension, and numeric magnitude bounds.
pub const MAX_COORDINATE: f64 = 1_000_000.0;
pub const MAX_CANVAS_COORDINATE: f64 = 100_000_000.0;
pub const MAX_DIMENSION: f64 = 65_536.0;
pub const MAX_NUMBER_ABS: f64 = 1e12;
pub const SCENE_GAP: f64 = 120.0;

/// Typography limits.
pub const LETTER_SPACING_LIMIT: f64 = 10_000_000.0;
pub const LINE_HEIGHT_MIN: f64 = 0.01;
pub const LINE_HEIGHT_MAX: f64 = 100.0;
pub const DEFAULT_LINE_HEIGHT: f64 = 1.2;
pub const MAX_TEXT_STYLE_RANGES: usize = 2_048;

/// Media timing, sound, and filter limits.
pub const MIN_MEDIA_SPEED: f64 = 0.05;
pub const MAX_MEDIA_SPEED: f64 = 16.0;
pub const MAX_VOLUME: f64 = 4.0;
pub const MIN_MEDIA_FRAME_RATE: f64 = 1.0;
pub const MAX_MEDIA_FRAME_RATE: f64 = 120.0;
pub const MAX_SHUTTER_ANGLE: f64 = 360.0;
pub const LOWPASS_MIN: f64 = 20.0;
pub const LOWPASS_OPEN: f64 = 20_000.0;
pub const HIGHPASS_MIN: f64 = 20.0;
pub const HIGHPASS_MAX: f64 = 20_000.0;
pub const HIGHPASS_OPEN: f64 = HIGHPASS_MIN;
pub const MORPH_MIN: f64 = 0.05;
pub const MORPH_MAX: f64 = 1.0;

/// 2.5D tilt and perspective limits.
pub const TILT_LIMIT: f64 = 90.0;
pub const PERSPECTIVE_MIN: f64 = 100.0;
pub const PERSPECTIVE_MAX: f64 = 100_000.0;
pub const DEFAULT_PERSPECTIVE: f64 = 1_600.0;

/// Shadow, stacked shadow, and stacked stroke limits.
pub const SHADOW_OFFSET_LIMIT: f64 = 1_000_000.0;
pub const SHADOW_BLUR_LIMIT: f64 = 10_000.0;
pub const MAX_STACKED_SHADOWS: usize = 32;
pub const MAX_STACKED_STROKES: usize = 16;
pub const MAX_GRADIENT_STOPS: usize = 64;
pub const MAX_PLAYBACK_WINDOWS: usize = 32;

/// Component nesting and override limits.
pub const MAX_COMPONENT_DEPTH: usize = 16;
pub const MAX_COMPONENT_PATH_SEGMENTS: usize = 17;
pub const MAX_OVERRIDES_PER_INSTANCE: usize = 500;
pub const MAX_OVERRIDES_PER_DOCUMENT: usize = 10_000;

/// Tracking pins and screen recording limits.
pub const LOW_CONFIDENCE: f64 = 0.5;
pub const MAX_PIN_SAMPLES: usize = 3_600;
pub const MAX_TRACKS: usize = 32;
pub const MAX_RECORDING_MOVES: usize = 6_000;
pub const MAX_RECORDING_ITEMS: usize = 2_000;
pub const MAX_CURSOR_SAMPLES: usize = 3_600;

/// Quality, block, scene finish, and source limits.
pub const MAX_WAIVERS: usize = 200;
pub const MAX_ASSERTIONS: usize = 100;
pub const MAX_CUES: usize = 5_000;
pub const MAX_CLIP_LINKS: usize = 100;
pub const MAX_RESTS: usize = 20;
/// Points in the bent time of a scene, and its fastest speed either way.
pub const MAX_BEND_KNOTS: usize = 200;
pub const MAX_BEND_SPEED: f64 = 20.0;
pub const MAX_BRANDS: usize = 20;
pub const MAX_TEMPLATE_FIELDS: usize = 12;
pub const MAX_MOVES: usize = 60;
pub const MAX_SETTINGS_JSON_CHARS: usize = 12_000;
pub const LETTERBOX_MIN: f64 = 1.2;
pub const LETTERBOX_MAX: f64 = 6.0;
pub const SOURCE_MAX_COUNT: usize = 12;
pub const SOURCE_MAX_NAME: usize = 60;
pub const SOURCE_MAX_TEXT: usize = 8_000;

/// Storyboard limits.
pub const BOARD_MAX_SHOTS: usize = 60;
pub const BOARD_MAX_WHAT: usize = 40;
pub const BOARD_MAX_WHY: usize = 100;
/// A shot's own move in words (move.own): what happens and what it is made of.
pub const BOARD_MAX_OWN: usize = 200;
pub const BOARD_MAX_CALLS: usize = 6;
pub const BOARD_MAX_CALL: usize = 100;
pub const BOARD_MAX_OPEN: usize = 3;
pub const BOARD_MAX_ITEM: usize = 120;
pub const BOARD_MAX_ALTS: usize = 2;
pub const BOARD_MAX_BOXES: usize = 4;
pub const BOARD_MAX_ID: usize = 24;
pub const BOARD_MAX_TEXT: usize = 200;
pub const BOARD_MAX_FAMILY: usize = 100;
pub const BOARD_MAX_MORE: usize = 2;

/// Store and comment limits.
pub const MAX_PROJECT_NAME: usize = 120;
pub const MAX_FOLDER_NAME: usize = 80;
pub const MAX_EASING_NAME: usize = 120;
pub const MAX_EASINGS: usize = 500;
pub const MAX_TEXT_EFFECTS: usize = 1_000;
pub const MAX_TEXT_EFFECT_RECORD_BYTES: usize = 256 * 1024;
pub const HISTORY_LIMIT: usize = 50;
/// Versions from just before a scene was deleted that stay past [`HISTORY_LIMIT`], newest kept.
pub const DELETED_SCENES_LIMIT: usize = 20;
pub const REQUEST_LIMIT: usize = 100;
pub const MAX_COMMENT_TEXT: usize = 2_000;
pub const MAX_COMMENT_AUTHOR: usize = 100;
pub const MAX_COMMENT_COORDINATE: f64 = 1_000_000.0;
pub const MAX_COMMENT_MENTIONS: usize = 20;
pub const MAX_COMMENTS_PER_PROJECT: usize = 5_000;

/// Prototype-polluting object keys rejected anywhere in untrusted JSON.
pub const UNSAFE_KEYS: [&str; 3] = ["__proto__", "prototype", "constructor"];
