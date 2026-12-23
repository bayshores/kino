//! `kino-blocks`: motion-design formats, looks, recipes, moves, composition builder,
//! automated footage edit planner, creative deck cards, and procedural drawing ops.
//!
//! A module is private unless another crate names it, and the names other crates use are listed
//! once below. That way the compiler reports code nothing uses; a public module hides it.

mod creative;
mod deck;
mod dna_compile;
mod draw;
pub mod footage_plan;
pub mod formats;
pub mod line_trace;
mod looks;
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

pub use creative::{KindFace, edit_kind, kind_faces};
pub use deck::{
    DealOptions, DealtDeck, TECHNIQUES, TechniqueCard, deal_deck, deck_line, project_seed,
};
pub use dna_compile::{
    CompiledShotSlot, DnaClipMeta, DnaCompileInput, DnaCompiledPlan, LinePick, MusicPlan,
    MusicSection, ResolvedSfxTarget, ResolvedTypeTarget, SpokenLine, SpokenWord, VoiceTrack,
    black_parts, compile_direction_dna, grade_dna_wheel_params, lay_pace, lay_treatment,
    pacing_curve_from_slots, parts_worth_showing, pearson_correlation, pick_spoken_lines,
    world_palette_from_grade,
};
pub use draw::{
    DOODLE_KINDS, DoodleOptions, DrawPoint, HatchOptions, PenOptions, PenSample, SplatterOptions,
    doodle_path, hatch_path, pen_path, splatter_path,
};
pub use formats::{
    FORMATS, NAMED_SLOTS, VIDEO_ASPECTS, VIDEO_RESOLUTIONS, dimensions_for_format, frame_scale,
    parse_slot, safe_area, slot_box,
};
pub use looks::{LOOK_NAMES, LookSpec, look_of};
