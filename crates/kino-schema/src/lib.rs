//! `kino-schema`: persisted document schema, exact rational frame rates, migrations (v1 -> v6),
//! validation, normalization, storyboard, screen recording, piece, settings, and store models.

pub mod animation;
pub mod board;
pub mod dna;
pub mod document;
pub mod fps;
pub mod layer;
pub mod limits;
pub mod migrate;
pub mod normalize;
pub mod paint;
pub mod piece;
pub mod recording;
pub mod settings;
pub mod stage_themes;
pub mod store;
pub mod tools;
pub mod validate;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use animation::{
    AmountSpec, AnimatedValues, Animation, AnimationFillMode, AnimationKey, AudioBand,
    AudioBehavior, BehaviorSpec, ComposedAnimation, CounterAnimation, DiscreteSpec, EasingSpec,
    EffectAnimation, FollowBehavior, Handle2D, KeepStill, LoopBehavior, LoopMode, MotionPath,
    MotionPathPoint, OscillateBehavior, OvershootBehavior, PresetMetadata, RampBehavior,
    RandomizeBehavior, RandomizeMode, ResizeAnchor, ScatterSpec, ShadowChannel,
    TextChangeAnimation, TextEffect, TextUnit, TextUnitOrder, TimedAnimation, VisibilityAnimation,
    WaveShape, WiggleBehavior,
};
pub use board::{
    Board, BoardAlt, BoardCrop, BoardFollow, BoardInPoint, BoardLift, BoardMove, BoardMoveKind,
    BoardPacing, BoardShot, BoardSound, BoardSoundKeep, BoardSoundSpec, BoardSubject,
    BoardSubjectDetail, BoardText, BoardTextLine, BoardTextSpec, HoldUntil, normalize_board_value,
};
pub use dna::{
    AccentDna, ActDna, ActRole, CameraCurveDna, CameraMoveKind, DNA_STYLE_DIM, DirectionDna,
    DnaStyleVector, ExtractedMove, GradeActTint, GradeDna, GradePolarity, OklabBand,
    REF_DNA_VERSION, RefDna, ShotDna, ShotScale, SoundDna, TransitionDna, TransitionKind,
    TypeAnchorZone, TypeBackdropStyle, TypeDna, TypeRevealKind, camera_distribution,
    transition_distribution,
};
pub use document::{
    Brand, BrandColors, BrandFont, BrandLogo, BulkVariant, CheckWaiver, ClipLink, ColorSpace,
    ComponentPlayback, Cue, CueBand, CueKind, Document, MotionFeel, Rhythm, Scene, SceneAssertion,
    SceneFinish, SceneMove, SceneRest, SceneTemplate, SceneTrack, SceneVariant, SourceEntry,
    TemplateField, VideoType, create_document, create_scene, create_scene_with_id,
};
pub use fps::{FPS_HELP, FrameRate, NTSC_DEN, NTSC_NUMERATORS, NTSC_TOLERANCE};
pub use layer::{
    AudioFxRack, BoxStyleKind, ComponentVisibility, DelayFx, EqBand, FillRule, FontStyle, Layer,
    LayerMove, LayerPin, LayerRecipe, LayerRole, LayerType, LetterJitter, MaskMode, MediaFreeze,
    MediaInterpolation, MediaPitch, ParametricEq4, PathBounds, PlaybackWindow, ReverbFx,
    SaturationFx, SidechainDuckFx, TextAlign, TextCase, TextLoop, TextRangeStyle, TextResize,
    TextStyleRange, TransientShaperFx, VerticalAlign, create_layer, create_layer_with_id,
};
pub use limits::*;
pub use migrate::{migrate_document_value, migrate_layers_value, migrate_scene_value};
pub use normalize::{parse_document, parse_document_value, serialize_document};
pub use paint::{
    BackgroundBlur, Glass, Gradient, GradientStop, GradientType, Paint, Shadow, StackedShadow,
    StrokeAlign, StrokeCap, StrokeJoin, StrokeSpec, StrokeStyle, StrokeTaper,
};
pub use piece::{Piece, PieceCanvas, PieceKind, PieceMedia, parse_piece_value};
pub use recording::{ClickButton, ClickSource, LayerRecording, validate_recording_value};
pub use settings::{
    AgentTools, AgentsSettings, AppearanceSettings, ApprovalPolicy, ComputeSettings,
    DashboardSettings, ExportFormat, ExportSettings, FramesAtOnce, FramesAtOnceAuto,
    LimitsSettings, MAX_STAGE_LIST, NotifySettings, NumericBound, SettingsBounds, SoundsSettings,
    VideoEncoder, VideoQuality, is_absolute_path, is_valid_stage_id, load_settings,
};
pub use stage_themes::{
    CORE_STAGE_THEME_IDS, CURATED_PACK_REGISTRY, CURATED_STAGE_PACKS, CuratedPackPalette,
    CuratedPackRegistryMeta, CuratedStagePack, DOCK_LAYOUTS, DockLayoutId, DockLayoutSpec,
    EASTER_EGG_PHRASES, EASTER_EGG_PILL_CLICKS, KONAMI_SEQUENCE, LATE_NIGHT_HOUR_END,
    LATE_NIGHT_HOUR_START, LATE_NIGHT_SURPRISE_CHANCE, PROMPT_WHISPERS_ANGEL_HOUR,
    PROMPT_WHISPERS_DEFAULT, PROMPT_WHISPERS_LATE_NIGHT, SECRET_STAGE_THEME_IDS,
    STAGE_PACK_ALLOWED_ASSET_FILES, STAGE_PACK_MAX_BYTES, STAGE_PACK_MAX_CATALOG_BYTES,
    STAGE_PACK_MAX_FILES, STAGE_PACK_MAX_SCRIM, STAGE_PACK_MAX_SCRIM_PERCENT, STAGE_PACK_MIN_SCRIM,
    STAGE_PACK_MIN_SCRIM_PERCENT, STAGE_THEME_SCHEMA_VERSION, StageAlignment, StageBackdrop,
    StageMode, StageMotion, StageThemeManifest, StageThemeMode, builtin_stage_themes,
    eligible_stage_editions, match_easter_egg_phrase, matches_konami_sequence, next_stage_edition,
    pick_stage_edition, strip_banned_cta_glyphs, validate_stage_theme_manifest,
};
pub use store::{
    CommentRecord, FolderRecord, OperationReceipt, ProjectRecord, SavedEasingRecord,
    SavedTextEffectRecord, StoreFile, parse_store_file, parse_store_value,
};
pub use validate::{
    is_valid_color, is_valid_font_source, is_valid_id, normalize_paint_value, validate_json_tree,
};

/// Errors produced when parsing, validating, migrating, or normalizing kino schema payloads.
#[derive(Debug, Error)]
pub enum SchemaError {
    #[error("failed to parse kino project JSON: {0}")]
    Json(#[from] serde_json::Error),

    #[error("{path}: {message}")]
    Validation { path: String, message: String },
}

impl SchemaError {
    pub fn validation(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Validation {
            path: path.into(),
            message: message.into(),
        }
    }
}

/// Minimal project summary stub kept for backward compatibility with workspace smoke tests.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectStub {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

impl ProjectStub {
    pub fn from_json(input: &str) -> Result<Self, SchemaError> {
        Ok(serde_json::from_str(input)?)
    }
}

#[cfg(test)]
mod tests;
