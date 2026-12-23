//! `kino-audio-plan`: pure audio, speech, music, SFX, clip-sync, B-roll, sequence, and caption planning.
//!
//! Pure-data planning modules so `kino-ops` and `kino-quality` can execute
//! all 12 audio/caption operations (`set_cues`, `add_captions`, `detect_beats`, `add_sequence`,
//! `cut_speech`, `sync_clips`, `duck_audio`, `fit_music`, `place_broll`, `keep_line`,
//! `place_sounds`, `song_move`) cleanly without duplicating logic.

use thiserror::Error;

pub mod beats;
pub mod captions;
pub mod common;
pub mod keep_line;
pub mod lip_sync;
pub mod mix;
pub mod music;
pub mod peaks;
pub mod sequence;
pub mod sfx;
pub mod song_map;
pub mod song_shape;
pub mod speech;
pub mod stems;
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
    BeatAnalysis, DetectBeatsOp, DetectBeatsReceipt, analyze_beats, analyze_beats_with_range,
    apply_detect_beats, bar_grid, bar_index_at, bar_lines, bar_of, downbeat_phase, move_beat_cues,
    pick_accents, scene_times,
};
pub use captions::{
    AddCaptionsOp, CaptionLookSpec, CaptionPage, CaptionPlan, CaptionStyle, CaptionsReport,
    DefaultTextMeasurer, PlaceholderLyricsReceipt, SubtitleEvent, SubtitleFormat, TextMeasurer,
    TextMetrics, apply_add_captions, apply_placeholder_lyrics, caption_characters,
    caption_look_spec, caption_style, format_srt, format_vtt, is_caption_cue, page_events,
    page_problems, page_script, page_words, parse_srt, parse_subtitles, parse_synced_lyrics,
    parse_timestamp, parse_vtt, phrases_of, placeholder_text, placeholders_in, plan_captions,
    readable_phrases, reading_seconds, repair_sung_words, split_into_pages, subtitle_format,
    sung_lines, words_of_page, wrap_caption,
};
pub use common::{
    CueReplace, RemoveCuesFilter, SetCueInput, SetCuesOp, apply_jl_cut_range, apply_set_cues,
    audible_ranges, audio_playback_range, churn_run, cue_slug, hidden_spans, is_music_layer,
    shown_with_groups, volume_turns, with_cues,
};
pub use keep_line::{
    DEFAULT_DIP, FoundLine, KeepLineLift, KeepLineOp, KeepLineReceipt, KeptRange, LINE_NAMES,
    apply_keep_line, find_line, kept_ranges, lower_kept_line, match_key,
};
pub use mix::{
    AutoMixOptions, AutoMixReceipt, BedSpec, DuckAudioOp, DuckAudioReceipt, LineOverMusicInput,
    LineOverMusicResult, LineWaysResult, LoudnessCurve, MixWindow, apply_duck_audio, auto_mix_plan,
    bed_loudness, clear_volume, cue_rise, duck_depth, duck_stretches, earlier_dips, ending_text,
    heard_loudness, keep_line_stretches, kept_lines_of, level_at, level_gain, leveled_loudness,
    leveled_voice, lift_cap, line_evening, line_over_music, line_ways, loud_spans, loudest_heard,
    loudness_over, momentary_over, noise_under, presence_text, quiet_share, quiet_text,
    section_cues, song_dips, song_ending_readout, song_presence, voice_leveling, voice_lines,
    volume_fall, ways_text, with_own_level, without_dips,
};
pub use music::{
    FitMusicOp, FitMusicPlan, FitMusicReceipt, MusicMap, SongMoveOp, SongMovesReceipt,
    apply_fit_music, apply_song_move_operation, apply_song_moves, build_music_map, dip_at,
    fade_length, follow_dip, hits_around, is_move_layer, key_distance, key_of, move_cuts_to_events,
    music_map_text, payoff_plan, peak_causes, peak_trims, plan_fit_music, plan_song_moves,
    section_at, snap_to_song, song_ending_plan, song_grid, song_joins, song_layer_for, song_payoff,
    song_pieces, stretch_drop,
};
pub use sequence::{
    AddSequenceOp, DEFAULT_TRANSITION_SECONDS, MAX_SEQUENCE_PARTS, SequencePlan, SequenceReport,
    TRANSITION_DIRECTIONS, TRANSITIONS, TransitionConfig, TransitionInput, apply_add_sequence,
    plan_sequence,
};
pub use sfx::{
    EditorialHitCandidate, GAME_PACK_SOURCES, HeardRecord, PlaceSoundItem, PlaceSoundsOp,
    PlaceSoundsReceipt, SfxChoreographyResult, SfxChoreographySpec, SoundFeatures, SoundPlacement,
    VisibleAction, WaveformPeaks, action_kind_for_tag, apply_layered_sfx_hit, apply_place_sounds,
    build_layered_sfx_hit, catalog_level, centroid_at, centroid_track, classify_effect, duck_offer,
    edit_kinds_for, effect_room, facts_of, family_of_sound, filter_editorial_candidates,
    heard_text, is_editorial_sfx_allowed, is_game_pack_sfx_id, is_game_pack_sfx_source,
    is_laser_sweep, is_pump, is_voice_heard, kind_words, label_prompt, louder_sound, name_and_use,
    octaves_apart, pick_for_editorial_hit, pick_for_hit, plan_sound_pass, short_of, sound_family,
    sound_features, sound_placement, themes_called_for, transient_of, under_for, undipped,
    visible_actions, voice_words,
};
pub use speech::{
    CaptionWord, CutSpeechOp, CutSpeechReceipt, PausePace, SoundEvent, SoundWindow, SpeechFlags,
    SpeechWord, TimeSpan, Transcript, TranscriptWord, apply_cut_speech, caption_words_from_speech,
    check_speech_layer, check_transcript, clip_lines, clip_lines_text, clip_sound_text,
    clip_sounds_text, cut_speech_indices, cut_words_of, file_words, names_other_language,
    plain_word, plan_cut_speech, read_clip_sound, shift_scene, shift_scene_ranges, sound_events,
    sound_moments, speech_flags, speech_pieces, speech_text, speech_words,
};
pub use stems::{
    DEFAULT_DRUM_DROPOUT_BEATS, DEFAULT_STEM_PLAN_BPM, DEFAULT_VOCAL_DUCK_UNDER_VOICE_DB,
    MIN_DRUM_DROPOUT_SECONDS, StemMixPlan, StemMixPlanInput, apply_stem_mix_plan,
    merge_dropout_windows, plan_drum_dropout_before_drop, plan_stem_mix,
};
pub use sync::{
    EnvelopeMatch, FootageCuePlacement, MatchOptions, PlaceBrollOp, PlaceBrollReceipt, ShotSpan,
    SyncClipsOp, SyncClipsReceipt, SyncPoint, alias_clip_links, apply_place_broll,
    apply_sync_clips, concept_stems, current_lag, footage_cue_time, link_lag, match_envelopes,
    record_clip_link, stem, sync_envelopes, sync_layers,
};
