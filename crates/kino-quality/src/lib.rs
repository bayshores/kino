//! `kino-quality`: 170-rule quality engine, parallel `CheckView`, pixel analyzers,
//! house-memory signatures, technique detection, waivers, and auto-fix generators.

pub mod auto_fix;
pub mod catalog;
pub mod check_view;
mod clip_flicker;
mod counting;
mod drawn_cuts;
mod every_picture;
mod flashing;
pub mod flow;
mod kept_pictures;
pub mod level;
pub mod made_share;
pub mod pixels;
pub mod programs;
pub mod rules;
pub mod script_motion;
mod seen;
pub mod signatures;
pub mod techniques;
mod tidy;
pub mod types;
pub mod variety;
pub mod waivers;

#[cfg(test)]
mod tests;

pub use auto_fix::{fix_ops_for, is_laid_out_piece, keep_layouts};
pub use catalog::{
    DataRuleFn, FINAL_GATES, PixelRuleFn, RULES, RuleEvaluator, RuleSpec, SILENCED_BY, TASTE_RULES,
    TASTE_WARNINGS, TECHNICAL_WARN_GATES, blocks_final, check_document, check_scene, rule_of,
    run_data_quality, run_quality, taste_notes, unseen_without_pixels,
};
pub use check_view::{
    CheckView, CheckViewOptions, DEFAULT_FPS, MAX_EVALUATIONS, create_check_view, has_text_changes,
    shown_text_at,
};
pub use clip_flicker::{ClipFlicker, FlickerScan, Unread};
pub use flashing::luminance_transitions;
pub use kept_pictures::PictureShelf;
pub use level::{ALWAYS_RULES, LOOK_RULES, Level, STYLE_ERRORS, level_of};
pub use made_share::{
    DeckUse, MADE_KINDS, MadeShare, ReferenceMade, made_line, made_share, made_time, reference_made,
};
pub use pixels::{
    CachedFrameProvider, FrameProvider, RenderFrameRequest, RgbaFrame, brightness, content_share,
    contrast_over, edge_share, frame_contrast, frame_diff, luma_spread, slab_share,
};
pub use programs::{
    DrawnPace, ProbeStore, ProgramCost, ProgramFacts, ProgramReport, ProgramTime, drawn_cuts,
    drawn_pace, has_program, printed_texts,
};
pub use seen::SEEN_RULES;
pub use signatures::{
    LayoutMoment, LayoutShape, LayoutSignature, MIN_SHOTS, SIGNATURE_VERSION, STRUCTURE_VERSION,
    StructureComparison, StructureSignature, TYPE_PARTS, TYPE_VERSION, TypeSignature, case_of,
    has_designed, item_cost, layout_distance, layout_moments, layout_signature, part_words,
    reference_signature, same_structure, same_type, shape_distance, shape_of, signature_distance,
    structure_alike, structure_signature, type_alike, type_signature, without_under,
};
pub use techniques::{
    TECHNIQUES, TechniqueSpec, all_plate_changes, background_luma, covered_at, flat_joins,
    judder_blur_id, plate_changes, plates, pulses, technique_counts, techniques_line,
    techniques_used, text_entrances, transitions,
};
pub use types::{
    AskItem, AudioLevelsData, AudioLoudnessData, AutoFixSuggestion, BurnedTextData,
    BurnedWordFrame, BurnedWordLine, CheckContext, CheckOptions, CheckReport, ClipDamage,
    ClipLineSpec, DamageSpan, DeckCard, DeckSetPiece, DeckSpec, DoodleFrom, DrawnInfo, FadeChange,
    Finding, FixSpec, FontFacts, HeardChange, HouseMemoryEntry, HouseMoment, ItemSamples,
    ItemShadow, ItemSource, ItemStroke, LengthSpec, MediaHolds, MediaSize, PeopleData,
    PeopleSample, PersistentRefText, QualityError, Rect, ReferenceFingerprint, ReferenceHeard,
    ReferenceSpec, SampleRun, SavedLineSpec, SceneMeta, ScriptIssue, SeenProgram, SeenProgramHow,
    SeenRefMoment, Severity, SeverityCounts, SignatureRange, SongBandHits, SongChange, SoundFile,
    SourceShotSpan, SpeechEntry, StyleAccentSpec, StyleContext, StyleLine, StyleLogoSpec,
    StyleMoment, StyleSignatureSpec, StyleSpineBeat, SubjectSamples, TextEntrances, TextLineInfo,
    TweenChange, TweenSource, ViewBehavior, ViewEffect, ViewMove, ViewRetime, ViewTween,
    WrapWidths, quote_text, role_str,
};
pub use variety::{
    Origin, VarietyFacts, shots_changed, variety_facts, variety_line, variety_narrow,
};
pub use waivers::{
    DRAWN_HOLD_SECONDS, EITHER_LAYER_WAIVERS, WaiverScope, apply_waivers, is_drawn_hold_waiver,
    range_row_of, range_rows_of, stale_waivers, waiver_for, waiver_targets, waivers_for,
};
