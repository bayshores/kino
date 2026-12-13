//! `kino-quality`: 153-rule quality engine, parallel `CheckView`, pixel analyzers,
//! house-memory signatures, technique detection, waivers, and auto-fix generators.
//!
//! Ported 1:1 from `/Users/seane/Code/kino/engine/quality/`.

pub mod auto_fix;
pub mod catalog;
pub mod check_view;
pub mod pixels;
pub mod rules;
pub mod signatures;
pub mod techniques;
pub mod types;
pub mod waivers;

#[cfg(test)]
mod tests;

pub use auto_fix::{fix_ops_for, is_laid_out_piece, keep_layouts};
pub use catalog::{
    blocks_final, check_document, check_scene, rule_of, run_data_quality, run_quality,
    taste_notes, DataRuleFn, PixelRuleFn, RuleEvaluator, RuleSpec, FINAL_GATES, RULES,
    SILENCED_BY, TASTE_RULES, TASTE_WARNINGS,
};
pub use check_view::{
    create_check_view, CheckView, CheckViewOptions, DEFAULT_FPS, MAX_EVALUATIONS,
};
pub use pixels::{
    brightness, content_share, contrast_over, edge_share, frame_contrast, frame_diff,
    luma_spread, luminance_transitions, slab_share, CachedFrameProvider, FrameProvider,
    RenderFrameRequest, RgbaFrame,
};
pub use signatures::{
    case_of, has_designed, item_cost, layout_distance, layout_moments, layout_signature,
    part_words, reference_signature, same_structure, same_type, shape_distance, shape_of,
    signature_distance, structure_alike, structure_signature, type_alike, type_signature,
    without_under, LayoutMoment, LayoutShape, LayoutSignature, StructureComparison,
    StructureSignature, TypeSignature, MIN_SHOTS, SIGNATURE_VERSION, STRUCTURE_VERSION,
    TYPE_PARTS, TYPE_VERSION,
};
pub use techniques::{
    all_plate_changes, background_luma, covered_at, flat_joins, judder_blur_id, plate_changes,
    plates, pulses, technique_counts, techniques_line, techniques_used, text_entrances,
    transitions, TechniqueSpec, TECHNIQUES,
};
pub use types::{
    AskItem, AudioLevelsData, AudioLoudnessData, AutoFixSuggestion, BurnedTextData, CheckContext,
    CheckOptions, CheckReport, DeckCard, DeckSpec, DoodleFrom, DrawnInfo, FadeChange, Finding,
    FixSpec, FontFacts, HouseMemoryEntry, HouseMoment, ItemSamples, ItemShadow, ItemSource,
    ItemStroke, LengthSpec, MediaHolds, MediaSize, PeopleData, PeopleSample, PersistentRefText,
    QualityError, Rect, ReferenceFingerprint, ReferenceSpec, SampleRun, SceneMeta, ScriptIssue,
    SeenRefMoment, Severity, SeverityCounts, SignatureRange, SongBandHits, SongChange,
    SourceShotSpan, SpeechEntry, StyleAccentSpec, StyleContext, StyleLine, StyleLogoSpec,
    StyleMoment, StyleSignatureSpec, StyleSpineBeat, SubjectSamples, TextLineInfo, TweenChange,
    TweenSource, ViewBehavior, ViewEffect, ViewMove, ViewRetime, ViewTween, WrapWidths,
    quote_text, role_str,
};
pub use waivers::{
    is_drawn_hold_waiver, range_row_of, range_rows_of, stale_waivers, waiver_for, waiver_targets,
    waivers_for, DRAWN_HOLD_SECONDS, EITHER_LAYER_WAIVERS,
};
