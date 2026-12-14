//! `kino-audio-plan`: pure audio, speech, music, SFX, clip-sync, B-roll, sequence, and caption planning.
//!
//! Ported 1:1 from kino's pure-data JS engine modules so `kino-ops` and `kino-quality` can execute
//! all 12 audio/caption operations (`set_cues`, `add_captions`, `detect_beats`, `add_sequence`,
//! `cut_speech`, `sync_clips`, `duck_audio`, `fit_music`, `place_broll`, `keep_line`,
//! `place_sounds`, `song_move`) cleanly without duplicating logic.

use thiserror::Error;

pub mod beats;
pub mod captions;
pub mod common;
pub mod keep_line;
pub mod mix;
pub mod music;
pub mod sequence;
pub mod sfx;
pub mod speech;
pub mod sync;

#[cfg(test)]
mod tests;

#[derive(Debug, Error)]
pub enum AudioPlanError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("audio plan error: {0}")]
    Plan(String),
}

// Re-export the 12 core operation entry points and primary planning APIs.
pub use beats::{
    analyze_beats, analyze_beats_with_range, apply_detect_beats, bar_grid, bar_index_at, bar_lines,
    bar_of, downbeat_phase, move_beat_cues, pick_accents, scene_times, BeatAnalysis,
    DetectBeatsOp, DetectBeatsReceipt,
};
pub use captions::{
    apply_add_captions, apply_placeholder_lyrics, caption_characters, caption_look_spec,
    caption_style, format_srt, format_vtt, is_caption_cue, parse_srt, parse_subtitles,
    parse_synced_lyrics, parse_timestamp, parse_vtt, page_events, page_problems, page_script,
    page_words, phrases_of, placeholder_text, placeholders_in, plan_captions, readable_phrases,
    reading_seconds, repair_sung_words, split_into_pages, subtitle_format, sung_lines,
    words_of_page, wrap_caption, AddCaptionsOp, CaptionLookSpec, CaptionPage, CaptionPlan,
    CaptionStyle, CaptionsReport, DefaultTextMeasurer, PlaceholderLyricsReceipt, SubtitleEvent,
    SubtitleFormat, TextMeasurer, TextMetrics,
};
pub use common::{
    apply_set_cues, audible_ranges, churn_run, cue_slug, hidden_spans, is_music_layer,
    volume_turns, with_cues, CueReplace, RemoveCuesFilter, SetCueInput, SetCuesOp,
};
pub use keep_line::{
    apply_keep_line, find_line, kept_ranges, lower_kept_line, match_key, FoundLine, KeepLineLift,
    KeepLineOp, KeepLineReceipt, KeptRange, DEFAULT_DIP, LINE_NAMES,
};
pub use mix::{
    apply_duck_audio, bed_loudness, clear_volume, cue_rise, duck_depth, duck_stretches,
    earlier_dips, ending_text, heard_loudness, keep_line_stretches, kept_lines_of, level_at,
    level_gain, leveled_loudness, leveled_voice, lift_cap, line_evening, line_over_music,
    line_ways, loud_spans, loudest_heard, loudness_over, momentary_over, noise_under,
    presence_text, quiet_share, quiet_text, section_cues, song_dips, song_ending_readout,
    song_presence, voice_leveling, voice_lines, volume_fall, ways_text, with_own_level,
    without_dips, BedSpec, DuckAudioOp, DuckAudioReceipt, LineOverMusicInput, LineOverMusicResult,
    LineWaysResult, LoudnessCurve, MixWindow,
};
pub use music::{
    apply_fit_music, apply_song_move_operation, apply_song_moves, build_music_map, dip_at,
    fade_length, follow_dip, hits_around, is_move_layer, key_distance, key_of, move_cuts_to_events,
    music_map_text, payoff_plan, peak_causes, peak_trims, plan_fit_music, plan_song_moves,
    section_at, snap_to_song, song_ending_plan, song_grid, song_joins, song_layer_for,
    song_payoff, song_pieces, stretch_drop, FitMusicOp, FitMusicPlan, FitMusicReceipt, MusicMap,
    SongMoveOp, SongMovesReceipt,
};
pub use sequence::{
    apply_add_sequence, plan_sequence, AddSequenceOp, SequencePlan, SequenceReport,
    TransitionConfig, TransitionInput, DEFAULT_TRANSITION_SECONDS, MAX_SEQUENCE_PARTS, TRANSITIONS,
    TRANSITION_DIRECTIONS,
};
pub use sfx::{
    action_kind_for_tag, apply_place_sounds, catalog_level, centroid_at, centroid_track,
    classify_effect, duck_offer, edit_kinds_for, effect_room, facts_of, family_of_sound,
    heard_text, is_laser_sweep, is_pump, is_voice_heard, kind_words, label_prompt, louder_sound,
    name_and_use, octaves_apart, pick_for_hit, plan_sound_pass, short_of, sound_family,
    sound_features, sound_placement, themes_called_for, transient_of, under_for, undipped,
    visible_actions, voice_words, HeardRecord, PlaceSoundItem, PlaceSoundsOp, PlaceSoundsReceipt,
    SoundFeatures, SoundPlacement, VisibleAction, WaveformPeaks,
};
pub use speech::{
    apply_cut_speech, caption_words_from_speech, check_speech_layer, check_transcript,
    clip_lines, clip_lines_text, clip_sound_text, clip_sounds_text, cut_speech_indices,
    cut_words_of, file_words, names_other_language, plain_word, plan_cut_speech, read_clip_sound,
    shift_scene, shift_scene_ranges, sound_events, sound_moments, speech_flags, speech_pieces,
    speech_text, speech_words, CaptionWord, CutSpeechOp, CutSpeechReceipt,
    PausePace, SoundEvent, SoundWindow, SpeechFlags, SpeechWord, TimeSpan, Transcript,
    TranscriptWord,
};
pub use sync::{
    alias_clip_links, apply_place_broll, apply_sync_clips, concept_stems, current_lag,
    footage_cue_time, link_lag, match_envelopes, record_clip_link, stem, sync_envelopes,
    sync_layers, EnvelopeMatch, FootageCuePlacement, MatchOptions, PlaceBrollOp, PlaceBrollReceipt,
    ShotSpan, SyncClipsOp, SyncClipsReceipt, SyncPoint,
};
