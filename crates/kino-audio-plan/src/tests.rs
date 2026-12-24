//! Comprehensive unit tests for `kino-audio-plan` covering all 10 modules and 12 operations.

use std::collections::{BTreeMap, HashMap};
use std::f64::consts::PI;

use kino_schema::{
    Animation, Cue, CueKind, Document, Layer, LayerRole, LayerType, Rhythm, create_document,
    create_layer, create_scene_with_id,
};

use crate::beats::{
    BeatAnalysis, DetectBeatsOp, SongSection, analyze_beats, apply_detect_beats, bar_grid,
    bar_lines, downbeat_phase, move_beat_cues,
};
use crate::captions::{
    AddCaptionsOp, CaptionBoxOption, DefaultTextMeasurer, SUBTITLE_LIMITS, SubtitleEvent,
    SubtitleFormat, SyncedLyricLine, SyncedLyricsInput, apply_add_captions,
    apply_placeholder_lyrics, caption_look_spec, format_srt, format_vtt, is_caption_cue,
    page_events, page_script, page_words, parse_srt, parse_synced_lyrics, parse_timestamp,
    parse_vtt, phrases_of, placeholder_text, placeholders_in, readable_phrases, repair_sung_words,
    split_into_pages, subtitle_format, sung_lines, wrap_caption,
};
use crate::common::{CueReplace, SetCueInput, SetCuesOp, apply_set_cues, cue_slug, is_music_layer};
use crate::keep_line::{
    KeepLineOp, LINE_DOWN_NAME, LINE_MUTE_NAME, LINE_UP_NAME, apply_keep_line, find_line,
    kept_ranges, lower_kept_line, match_key,
};
use crate::mix::{
    BedSpec, DUCK_NAME_DOWN, DUCK_NAME_UP, DuckAudioOp, LINE_EVEN_LU, LineOverMusicInput,
    LoudnessCurve, MixWindow, apply_duck_audio, bed_loudness, cue_rise, duck_depth, duck_stretches,
    heard_loudness, level_gain, line_evening, line_over_music, line_ways, loudness_over,
    quiet_share, song_ending_readout, voice_leveling,
};
use crate::music::{
    FitMusicOp, SongBars, SongMoveActionHint, SongMoveKind, SongMoveOp, SongMoveSpec, SongShape,
    apply_fit_music, apply_song_move_operation, apply_song_moves, build_music_map, fade_length,
    key_distance, key_of, snap_to_song, song_grid,
};
use crate::peak_trim::{PeakPlace, PeakPlayingClip, dip_at, follow_dip, peak_causes};
use crate::sequence::{
    AddSequenceOp, SequenceSceneProps, TransitionConfig, TransitionInput, apply_add_sequence,
    plan_sequence,
};
use crate::sfx::{
    ClipActionEvent, HeardRecord, HitCandidate, PlaceSoundItem, PlaceSoundsOp, PoolSound,
    SoundFacts, TechniqueUse, WaveformPeaks, apply_place_sounds, catalog_level, centroid_at,
    centroid_track, classify_effect, duck_offer, effect_room, family_of_sound, heard_text,
    is_laser_sweep, louder_sound, octaves_apart, pick_for_hit, plan_sound_pass, short_of,
    sound_family, sound_features, sound_placement, themes_called_for, transient_of,
    visible_actions, voice_words,
};
use crate::speech::{
    CaptionWord, CutSpeechOp, PausePace, PauseSetting, SoundWindow, TimeSpan, Transcript,
    TranscriptWord, apply_cut_speech, caption_words_from_speech, clip_lines, file_words,
    names_other_language, plain_word, read_clip_sound, shift_scene, sound_events, sound_moments,
    speech_flags, speech_pieces,
};
use crate::sync::{
    EnvelopeMatch, MatchOptions, PlaceBrollOp, SYNC_SAMPLE_RATE, ShotSpan, SyncClipsOp, SyncPoint,
    alias_clip_links, apply_place_broll, apply_sync_clips, concept_stems, current_lag,
    footage_cue_time, link_lag, match_envelopes, record_clip_link, stem, sync_envelopes,
};

fn make_word(text: &str, start: f64, end: f64, p: f64) -> TranscriptWord {
    TranscriptWord {
        text: text.to_string(),
        start,
        end,
        p,
        cut: None,
        unclear: false,
    }
}

fn make_audio_layer(id: &str, name: &str, src: &str, start: f64, dur: f64) -> Layer {
    let mut l = create_layer(LayerType::Audio);
    l.id = id.to_string();
    l.name = name.to_string();
    l.src = src.to_string();
    l.media_start = start;
    l.media_duration = dur;
    l.media_source_duration = dur.max(60.0);
    l.volume = 1.0;
    l
}

fn make_video_layer(id: &str, name: &str, src: &str, start: f64, dur: f64) -> Layer {
    let mut l = create_layer(LayerType::Video);
    l.id = id.to_string();
    l.name = name.to_string();
    l.src = src.to_string();
    l.media_start = start;
    l.media_duration = dur;
    l.media_source_duration = dur.max(60.0);
    l.volume = 1.0;
    l
}

fn flat_curve(seconds: f64, lufs: f64) -> LoudnessCurve {
    let step = 0.1;
    let n = (seconds / step).ceil() as usize + 2;
    LoudnessCurve {
        step,
        momentary: vec![Some(lufs); n],
    }
}

fn make_doc_with_scene(duration: f64) -> (Document, String) {
    let mut doc = create_document();
    let mut scene = create_scene_with_id("s1");
    scene.width = 1920.0;
    scene.height = 1080.0;
    scene.duration = duration;
    doc.scenes = vec![scene];
    (doc, "s1".to_string())
}

// ============================================================================
// 1. Speech & Transcript Engine Tests
// ============================================================================

#[test]
fn speech_flags_detects_fillers_repeats_pauses_and_low_confidence() {
    let tx = Transcript {
        words: vec![
            make_word("Hello", 0.0, 0.3, 0.98),
            make_word("um", 0.35, 0.5, 0.92),
            make_word("the", 0.55, 0.7, 0.95),
            make_word("the", 0.75, 0.9, 0.95),
            make_word("like", 0.95, 1.1, 0.90),
            make_word("mumble", 2.0, 2.3, 0.25),
        ],
        ..Transcript::default()
    };
    let words = file_words(&tx, None);
    let flags = speech_flags(&words);
    assert_eq!(flags.filler, vec![vec![1]]);
    assert_eq!(flags.repeat, vec![vec![2]]);
    assert_eq!(flags.maybe, vec![vec![4]]);
    assert_eq!(flags.low, vec![vec![5]]);
    assert_eq!(flags.pause.len(), 1);
    assert_eq!(flags.pause[0].before, 5);
    assert!(flags.pause[0].seconds >= 0.85);
}

#[test]
fn speech_read_clip_sound_handles_foreign_language_and_cjk_no_space() {
    assert!(names_other_language("[speaking in Japanese]"));
    assert!(!names_other_language("[laughter]"));

    let tx = Transcript {
        language: Some("ja".to_string()),
        language_p: Some(0.95),
        words: vec![
            make_word("こんにちは", 1.0, 1.4, 0.9),
            make_word("世界", 1.45, 1.8, 0.9),
        ],
        ..Transcript::default()
    };
    let summary = read_clip_sound(&tx);
    assert!(summary.other_language);
    assert_eq!(summary.lines.len(), 1);
    assert_eq!(summary.lines[0].text, "こんにちは世界");
}

#[test]
fn speech_caption_words_applies_fixes_and_filters_fillers() {
    let tx = Transcript {
        words: vec![
            make_word("Um", 0.0, 0.2, 0.95),
            make_word("keeno", 0.3, 0.6, 0.90),
            make_word("ships", 0.7, 1.0, 0.98),
        ],
        ..Transcript::default()
    };
    let words = file_words(&tx, None);
    let mut fix = BTreeMap::new();
    fix.insert("keeno".to_string(), "kino".to_string());
    fix.insert("missing".to_string(), "nope".to_string());
    let res = caption_words_from_speech(&words, &fix).unwrap();
    assert_eq!(res.words.len(), 2);
    assert_eq!(res.words[0].text, "kino");
    assert_eq!(res.words[1].text, "ships");
    assert_eq!(res.fixed, 1);
    assert_eq!(res.left, 1);
    assert_eq!(res.unused, vec!["missing"]);
}

#[test]
fn speech_plan_and_apply_cut_speech_splits_non_destructively_and_ripples() {
    let (mut doc, sid) = make_doc_with_scene(10.0);
    let mut voice = make_video_layer("v1", "Interview", "interview.mp4", 0.0, 6.0);
    voice.media_source_duration = 6.0;
    let mut badge = create_layer(LayerType::Rectangle);
    badge.id = "r1".to_string();
    badge.name = "Badge".to_string();
    badge
        .animations
        .push(crate::common::make_visibility_anim(true, 4.0));
    doc.scenes[0].layers.push(voice);
    doc.scenes[0].layers.push(badge);

    let tx = Transcript {
        words: vec![
            make_word("We", 0.2, 0.5, 0.99),
            make_word("um", 0.6, 1.2, 0.95),
            make_word("ship", 1.3, 1.8, 0.99),
            make_word("fast.", 3.5, 4.0, 0.99),
        ],
        duration: Some(6.0),
        ..Transcript::default()
    };

    let op = CutSpeechOp {
        scene_id: sid.clone(),
        layer_id: "v1".to_string(),
        words: Some(vec![1]),
        spans: None,
        pauses: Some(PauseSetting::Pace(PausePace::Tight)),
        restore: None,
        ripple: Some(true),
        morph: None,
        transcript: tx,
    };
    let receipt = apply_cut_speech(&mut doc, &op).unwrap();
    assert!(receipt.pieces >= 2);
    assert!(receipt.removed.unwrap_or(0.0) > 0.5);
    assert!(doc.scenes[0].duration < 10.0);
    let pieces = speech_pieces(&doc.scenes[0], &doc.scenes[0].layers[0]);
    assert_eq!(pieces.len(), receipt.pieces);
}

#[test]
fn speech_shift_scene_shifts_positively() {
    let (mut doc, _) = make_doc_with_scene(10.0);
    let mut l1 = create_layer(LayerType::Text);
    l1.id = "t1".to_string();
    l1.name = "Title".to_string();
    l1.animations
        .push(crate::common::make_visibility_anim(true, 5.0));
    doc.scenes[0].layers.push(l1);
    doc.cues = Some(vec![crate::common::make_cue("mark", 6.0, CueKind::Marker)]);

    let res = shift_scene(&mut doc, "s1", 2.0, 1.5).unwrap();
    assert!(res.shift.contains("+1.5"));
    assert_eq!(doc.scenes[0].duration, 11.5);
    assert_eq!(doc.scenes[0].layers[0].animations[0].start(), 6.5);
    assert_eq!(doc.cues.as_ref().unwrap()[0].time, 7.5);
}

#[test]
fn speech_sound_events_and_moments_join_and_rank_windows() {
    let windows = vec![
        SoundWindow {
            t: 0.0,
            d: 1.0,
            top: vec![("laughter".to_string(), 0.8), ("chuckle".to_string(), 0.6)],
            db: Some(-18.0),
        },
        SoundWindow {
            t: 1.0,
            d: 1.0,
            top: vec![("laughter".to_string(), 0.85)],
            db: Some(-16.0),
        },
    ];
    let ev = sound_events(&windows, 0.5);
    assert_eq!(ev.events.len(), 2);
    let moments = sound_moments(&ev.events);
    assert_eq!(moments.len(), 1);
    assert_eq!(moments[0].name, "laughter");
    assert_eq!(moments[0].start, 0.0);
    assert_eq!(moments[0].end, 2.0);
}

// ============================================================================
// 2. Keep-Line & Mix Leveling Tests
// ============================================================================

#[test]
fn keep_line_fuzzy_matching_handles_punctuation_prefix_repeats_and_cjk() {
    let words = vec![
        CaptionWord {
            text: "I".into(),
            start: 0.0,
            end: 0.2,
        },
        CaptionWord {
            text: "can't,".into(),
            start: 0.2,
            end: 0.5,
        },
        CaptionWord {
            text: "I".into(),
            start: 0.5,
            end: 0.7,
        },
        CaptionWord {
            text: "can't,".into(),
            start: 0.7,
            end: 1.0,
        },
        CaptionWord {
            text: "I".into(),
            start: 1.0,
            end: 1.2,
        },
        CaptionWord {
            text: "can't".into(),
            start: 1.2,
            end: 1.5,
        },
        CaptionWord {
            text: "believe".into(),
            start: 1.5,
            end: 2.0,
        },
        CaptionWord {
            text: "everything!".into(),
            start: 2.0,
            end: 2.5,
        },
    ];
    let m1 = find_line(&words, "I cant believe").unwrap();
    assert_eq!(m1.words.len(), 3);
    let m2 = find_line(&words, "believe every").unwrap();
    assert_eq!(m2.words.len(), 2);
    assert_eq!(m2.words[1].text, "everything!");
    // Repeat folding: typed 4 repeats when 3 were said matches all 3 repeats
    let m3 = find_line(&words, "I can't, I can't, I can't, I can't").unwrap();
    assert_eq!(m3.words[0].at, 0.0);
    assert_eq!(m3.words.last().unwrap().end, 1.5);
    let m4 = find_line(&words, "I cant believe every single thing").unwrap();
    assert!(m4.note.is_some());
    assert_eq!(m4.words.len(), 3);

    let cjk = vec![
        CaptionWord {
            text: "今日".into(),
            start: 0.0,
            end: 0.4,
        },
        CaptionWord {
            text: "は".into(),
            start: 0.4,
            end: 0.5,
        },
        CaptionWord {
            text: "晴れ".into(),
            start: 0.5,
            end: 0.9,
        },
    ];
    let mcjk = find_line(&cjk, "今日は晴れ").unwrap();
    assert_eq!(mcjk.words.len(), 3);
    assert_eq!(match_key("Can't!"), "cant");
}

#[test]
fn keep_line_gates_volume_adds_subtitle_ducks_music_and_lowers_receipt() {
    let (mut doc, sid) = make_doc_with_scene(10.0);
    let clip = make_video_layer("clip1", "Actor", "actor.mp4", 0.0, 10.0);
    let music = make_audio_layer("song1", "Background Music", "song.mp3", 0.0, 10.0);
    doc.scenes[0].layers.push(clip);
    doc.scenes[0].layers.push(music);

    let tx = Transcript {
        words: vec![
            make_word("Intro", 0.5, 0.9, 0.98),
            make_word("Ship", 3.0, 3.3, 0.99),
            make_word("it", 3.35, 3.6, 0.99),
            make_word("today!", 3.65, 4.1, 0.99),
            make_word("Outro", 7.0, 7.5, 0.98),
        ],
        ..Transcript::default()
    };
    let mut levels = HashMap::new();
    levels.insert("clip1".to_string(), flat_curve(10.0, -24.0));
    levels.insert("song1".to_string(), flat_curve(10.0, -14.0));

    let op = KeepLineOp {
        scene_id: sid,
        layer_id: "clip1".to_string(),
        line: Some("Ship it today".to_string()),
        transcript: Some(tx),
        levels,
        ..KeepLineOp::default()
    };
    let mut receipt = apply_keep_line(&mut doc, &op, &DefaultTextMeasurer).unwrap();
    assert_eq!(receipt.scene, [3.0, 4.1]);
    assert_eq!(receipt.kept, 1);
    assert!(receipt.mix.is_some());
    assert!(receipt.ways.is_some());
    assert_eq!(receipt.subtitle.status(), "added");

    let clip_after = doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "clip1")
        .unwrap();
    let names: Vec<&str> = clip_after.animations.iter().map(|a| a.name()).collect();
    assert!(names.contains(&LINE_MUTE_NAME));
    assert!(names.contains(&LINE_UP_NAME));
    assert!(names.contains(&LINE_DOWN_NAME));
    assert_eq!(kept_ranges(clip_after).len(), 1);

    let before_line = receipt.mix.as_ref().unwrap().line.unwrap();
    assert!(lower_kept_line(&mut receipt, -2.5));
    let after_line = receipt.mix.as_ref().unwrap().line.unwrap();
    assert!((after_line - (before_line - 2.5)).abs() < 0.15);
}

#[test]
fn mix_levels_ducking_and_readout_compute_accurate_lufs_and_envelopes() {
    let over = line_over_music(
        LineOverMusicInput {
            line: -22.0,
            around: Some(-14.0),
            under: -14.0,
            ceiling: Some(-12.0),
        },
        None,
        false,
    )
    .unwrap();
    assert!(over.gain > 0.0 && over.gain <= 12.0);
    assert!(over.dip_db <= 0.0);

    let ways = line_ways(LineOverMusicInput {
        line: -24.0,
        around: Some(-14.0),
        under: -14.0,
        ceiling: Some(-10.0),
    })
    .unwrap();
    assert!(ways.lift.db > 0.0);
    assert!(ways.dip.is_some());

    let mut curve = flat_curve(5.0, -20.0);
    for slot in &mut curve.momentary[10..15] {
        *slot = Some(-12.0);
    }
    let evening = line_evening(
        &curve,
        &[
            TimeSpan {
                start: 0.2,
                end: 0.7,
            },
            TimeSpan {
                start: 1.0,
                end: 1.5,
            },
            TimeSpan {
                start: 1.8,
                end: 2.3,
            },
        ],
        LINE_EVEN_LU,
    )
    .unwrap();
    assert_eq!(evening.places.len(), 1);
    assert!(evening.places[0].db < 0.0);

    let (mut doc, sid) = make_doc_with_scene(10.0);
    let song = make_audio_layer("song", "Song", "song.mp3", 0.0, 10.0);
    let voice = make_audio_layer("vo", "Voice", "vo.wav", 0.0, 10.0);
    doc.scenes[0].layers.push(song);
    doc.scenes[0].layers.push(voice);

    let mut speech = HashMap::new();
    speech.insert(
        "vo".to_string(),
        Transcript {
            words: vec![
                make_word("Hello", 2.0, 2.5, 0.99),
                make_word("world", 2.6, 3.2, 0.99),
            ],
            ..Transcript::default()
        },
    );
    let duck_res = apply_duck_audio(
        &mut doc,
        &DuckAudioOp {
            scene_id: sid,
            layer_id: "song".to_string(),
            under: vec!["vo".to_string()],
            to: Some(0.35),
            speech,
            ..DuckAudioOp::default()
        },
    )
    .unwrap();
    assert_eq!(duck_res.dips, 1);
    let song_after = doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "song")
        .unwrap();
    assert!(
        song_after
            .animations
            .iter()
            .any(|a| a.name() == DUCK_NAME_DOWN)
    );
    assert!(
        song_after
            .animations
            .iter()
            .any(|a| a.name() == DUCK_NAME_UP)
    );

    let windows: Vec<MixWindow> = (0..40)
        .map(|i| {
            let t = i as f64 * 0.1;
            MixWindow {
                t,
                m: Some(if t < 2.0 { -22.0 } else { -12.0 }),
                peak: -2.0,
            }
        })
        .collect();
    let rise = cue_rise(&windows, 2.0, "drop", &[], Some(song_after));
    assert!(rise.rise.unwrap() > 5.0);
    // Two kept lines as loud as each other: the first one is named on ties.
    let line = |name: &str| crate::mix::NamedLineSpan {
        name: name.to_string(),
        start: 1.0,
        end: 3.0,
    };
    let loudest = cue_rise(&windows, 2.0, "drop", &[line("A"), line("B")], None).line;
    assert_eq!(loudest.map(|l| l.name).as_deref(), Some("A"));
    let _ = (
        bed_loudness,
        duck_depth,
        duck_stretches,
        heard_loudness,
        level_gain,
        loudness_over,
        quiet_share,
        song_ending_readout,
        voice_leveling,
    );
}

#[test]
fn hits_around_ranks_the_strongest_hit_that_moves_the_end_least() {
    // Two bar lines about as strong: ringing out from the later one would add 2.9 s of picture.
    let first = |early: f64| {
        let grid = serde_json::json!({
            "onsets": [{ "at": 25.13, "weight": 0.99 }, { "at": 23.2, "weight": early },
                { "at": 24.65, "weight": 1.0 }],
            "bars": [{ "at": 23.2, "kind": "bar" }, { "at": 25.13, "kind": "bar" }]
        });
        let grid: crate::music::SongEventGrid = serde_json::from_value(grid).unwrap();
        crate::music::hits_around(&grid, 24.0, 100.0, 3)[0].at
    };
    assert_eq!(first(0.94), 23.2);
    assert_eq!(first(0.55), 25.13, "a weak hit does not win by being near");
}

#[test]
fn end_on_hit_ops_rings_a_late_hit_and_holds_the_shot_at_its_seam() {
    // A hit 0.3 s after a 10 s end: the song plays on to it and stops, its echo rings to a new
    // end at 12.1 s, the shot plays on only to its file's next shot change and holds that frame.
    let (mut doc, _) = make_doc_with_scene(10.0);
    let mut song = make_audio_layer("song", "Song", "media:song", 0.0, 10.0);
    let mut shot = make_video_layer("shot", "Shot", "media:shot", 0.0, 10.0);
    shot.media_offset = 2.0;
    doc.scenes[0].layers = vec![song.clone(), shot];
    let hit = crate::music::HitAround {
        at: 10.3,
        weight: 1.0,
        line: None,
        strongest: true,
    };
    let seams = HashMap::from([("shot".to_string(), vec![5.0, 12.2])]);
    let call = crate::music::end_on_hit_ops(&doc.scenes[0], &song, &hit, 1.0, &seams);
    assert_eq!(call.end, 12.1);
    assert_eq!(
        call.ops_text(),
        concat!(
            r#"[{"op":"update_scene","sceneId":"s1","properties":{"duration":12.1}},"#,
            r#"{"op":"update_layer","layer":"Song","properties":{"mediaDuration":10.6}},"#,
            r#"{"op":"update_layer","layer":"shot","properties":{"mediaDuration":10.166,"mediaFreeze":"both"}},"#,
            r#"{"op":"add_animation","layer":"Song","animation":{"kind":"out","name":"Ring","start":10.34,"duration":0.26,"easing":"quart-out","from":{"volume":1},"to":{"volume":0}}},"#,
            r#"{"op":"add_layer","sceneId":"s1","layerType":"audio","properties":{"id":"song-ring-10300-s1","#,
            r#""name":"Song rings","role":"sfx","src":"media:song","mediaStart":10.28,"mediaOffset":10.28,"#,
            r#""mediaDuration":0.24,"volume":1.0,"audioFx":{"reverb":{"mix":1,"decayS":1.8,"damping":0.45,"#,
            r#""preDelayMs":0,"tailS":1.58}}}},"#,
            r#"{"op":"set_cues","cues":[{"name":"song-ring-1","time":10.3}]}]"#
        )
    );
    assert_eq!(
        crate::music::holds_text(&call.holds),
        " (Shot plays to its file's next shot change (its saved shots) at 10.17 s, then holds that frame)"
    );

    // A song that stops and comes back for its last hit is an ending of its own, and an ending
    // on another hit brings the song back for it: never a ring from 0 to 0.
    song.animations = serde_json::from_value(serde_json::json!([
        { "id": "stop", "kind": "custom", "name": "stop", "start": 5.9, "duration": 0.1,
          "easing": "linear", "from": { "volume": 0.8 }, "to": { "volume": 0 } },
        { "id": "back", "kind": "custom", "name": "back", "start": 9.0, "duration": 0.02,
          "easing": "linear", "from": { "volume": 0 }, "to": { "volume": 0.8 } },
        { "id": "last", "kind": "out", "name": "last", "start": 9.3, "duration": 0.7,
          "easing": "linear", "from": { "volume": 0.8 }, "to": { "volume": 0 } }
    ]))
    .unwrap();
    (song.volume, song.media_duration) = (0.8, 10.0);
    let mut scene = doc.scenes[0].clone();
    scene.duration = 10.0;
    scene.layers = vec![song.clone()];
    let (stop, back) = crate::music::hit_after_silence(&scene, &[&song]).unwrap();
    assert!((stop - 6.0).abs() < 0.05 && (back - 9.0).abs() < 0.05);
    let hit = crate::music::HitAround { at: 8.0, ..hit };
    let ops = crate::music::end_on_hit_ops(&scene, &song, &hit, 0.8, &HashMap::new()).ops_text();
    assert!(
        ops.contains(r#""name":"Hit","start":7.98,"duration":0.02"#),
        "{ops}"
    );
    assert!(
        ops.contains(r#""from":{"volume":0.8},"to":{"volume":0}"#),
        "{ops}"
    );
    // The fade kino gives every new song is no last hit, though it sounds after the stop.
    let faded = |name: &str| {
        let mut song = song.clone();
        song.animations = serde_json::from_value(serde_json::json!([
            { "id": "stop", "kind": "custom", "name": "stop", "start": 5.9, "duration": 0.1,
              "easing": "linear", "from": { "volume": 0.8 }, "to": { "volume": 0 } },
            { "id": "tail", "kind": "out", "name": name, "start": 9.75, "duration": 0.25,
              "easing": "ease-out", "from": { "volume": 0.8 }, "to": { "volume": 0 } }
        ]))
        .unwrap();
        crate::music::hit_after_silence(&scene, &[&song]).is_some()
    };
    assert!(faded("last") && !faded("Auto tail fade"));
    // Without the silence it is a plain fade.
    song.animations.drain(..2);
    assert!(crate::music::hit_after_silence(&scene, &[&song]).is_none());
}

// ============================================================================
// 3. Beats & Music Tests
// ============================================================================

/// A kick on every beat, the hardest on the third, and a new chord on every first beat.
#[test]
fn the_bar_starts_where_the_chord_changes_not_on_the_hardest_kick() {
    let sr = 22_050.0;
    let chords = [[261.6, 329.6, 392.0], [220.0, 277.2, 370.0]];
    let samples: Vec<f32> = (0..(sr * 24.0) as usize)
        .map(|i| {
            let t = i as f64 / sr - 0.1;
            if t < 0.0 {
                return 0.0;
            }
            let (beat, into) = ((t / 0.5) as usize, t % 0.5);
            let hard = if beat % 4 == 2 { 0.7 } else { 0.4 };
            let kick = hard * (-into * 30.0).exp() * (2.0 * PI * 60.0 * into).sin();
            let chord = chords[beat / 4 % 2].map(|hz| (2.0 * PI * hz * t).sin());
            (kick + 0.05 * chord.iter().sum::<f64>()) as f32
        })
        .collect();
    let analysis = analyze_beats(&samples, sr);
    let bars = bar_lines(&analysis, &[]).unwrap();
    assert!((bars.bar - 2.0).abs() < 0.02, "bar of {} s", bars.bar);
    let off = (bars.lines[3] - 0.1).rem_euclid(2.0);
    assert!(off < 0.1 || off > 1.9, "bar line {off} s into the bar");
}

#[test]
fn beats_analyze_synthetic_120_bpm_click_track_and_bar_grid() {
    let sr = 22_050.0;
    let duration = 8.0;
    let total = (sr * duration) as usize;
    let mut samples = vec![0.0_f32; total];
    for beat_idx in 0..16 {
        let start_s = beat_idx as f64 * 0.5 + 0.1;
        let start = (start_s * sr) as usize;
        let amp = if beat_idx % 4 == 0 { 0.95 } else { 0.55 };
        for i in 0..900 {
            if start + i < total {
                let env = (-(i as f64) / 220.0).exp();
                let freq = if beat_idx % 4 == 0 { 120.0 } else { 800.0 };
                samples[start + i] += (amp * env * (2.0 * PI * freq * i as f64 / sr).sin()) as f32;
            }
        }
    }

    let analysis = analyze_beats(&samples, sr);
    let bpm = analysis.bpm.expect("expected detected BPM");
    assert!((bpm - 120.0).abs() <= 3.0, "expected ~120 BPM, got {bpm}");
    assert!(analysis.beats.len() >= 12);
    assert!(analysis.confidence > 0.3);

    let phase = downbeat_phase(&analysis, &[]);
    assert!(phase < 4);
    let bars = bar_lines(&analysis, &[]).unwrap();
    assert!(!bars.lines.is_empty());
    let grid = bar_grid(&analysis, &[]).unwrap();
    assert!(grid.bar > 1.5 && grid.bar < 2.5);

    let (mut doc, sid) = make_doc_with_scene(8.0);
    doc.scenes[0]
        .layers
        .push(make_audio_layer("m1", "Track", "track.mp3", 0.0, 8.0));
    let res = apply_detect_beats(
        &mut doc,
        &DetectBeatsOp {
            scene_id: sid,
            layer_id: "m1".to_string(),
            part: None,
            part_onsets: Vec::new(),
            analysis,
            onsets: Some(true),
            rhythm: Some(true),
        },
    )
    .unwrap();
    assert!(res.beats >= 12);
    assert!(doc.rhythm.is_some());
    assert!(
        doc.cues
            .as_ref()
            .unwrap()
            .iter()
            .any(|c| c.kind == CueKind::Beat)
    );

    let mut starts_before = HashMap::new();
    starts_before.insert("m1".to_string(), 0.0);
    doc.scenes[0].layers[0].media_start = 1.0;
    let moved = move_beat_cues(&mut doc, "s1", &starts_before, 8.0, None);
    assert!(moved.is_some());
}

#[test]
fn beats_three_two_harmonic_locks_fast_dnb_without_promoting_slow_grooves() {
    let sr = 22_050.0;
    let dur = 12.0;
    let total = (sr * dur) as usize;

    let synth_groove = |bpm: f64,
                        subdivisions: usize,
                        kicks: &[usize],
                        snares: &[usize],
                        hats: &[usize],
                        seed: u64| {
        let mut samples = vec![0.0_f32; total];
        let step_s = (60.0 / bpm) / subdivisions as f64;
        let bar_steps = 4 * subdivisions;
        let mut state = seed;
        let mut next_noise = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((state >> 33) as f64 / (1u64 << 31) as f64) * 2.0 - 1.0
        };
        let mut t = 0.1;
        let mut idx = 0usize;
        while t < dur - 0.1 {
            let step = idx % bar_steps;
            let start = (t * sr) as usize;
            if kicks.contains(&step) {
                for i in 0..1800 {
                    if start + i < total {
                        let env = (-(i as f64) / 450.0).exp();
                        let freq = 55.0 + 95.0 * (-(i as f64) / 250.0).exp();
                        samples[start + i] +=
                            (0.9 * env * (2.0 * PI * freq * i as f64 / sr).sin()) as f32;
                    }
                }
            }
            if snares.contains(&step) {
                for i in 0..1500 {
                    if start + i < total {
                        let env = (-(i as f64) / 350.0).exp();
                        let body = (2.0 * PI * 210.0 * i as f64 / sr).sin();
                        samples[start + i] +=
                            (0.85 * env * (0.6 * body + 0.4 * next_noise())) as f32;
                    }
                }
            }
            if hats.contains(&step) {
                for i in 0..350 {
                    if start + i < total {
                        let env = (-(i as f64) / 85.0).exp();
                        let n = next_noise();
                        samples[start + i] += (0.24 * env * n) as f32;
                    }
                }
            }
            t += step_s;
            idx += 1;
        }
        samples
    };

    // Classic 170 BPM DnB 2-step breakbeat (kick on 1 and 3.5, snare on 2 and 4, 8th hats):
    // must lock onto ~170 BPM instead of the 113.33 BPM (2/3) dotted-quarter sub-harmonic.
    let dnb_170 = synth_groove(
        170.0,
        2,
        &[0, 5],
        &[2, 6],
        &[0, 1, 2, 3, 4, 5, 6, 7],
        123_456_789,
    );
    let r170 = analyze_beats(&dnb_170, sr);
    let bpm170 = r170.bpm.expect("expected BPM for 170 BPM DnB");
    assert!(
        (bpm170 - 170.0).abs() <= 1.5,
        "expected ~170 BPM for DnB breakbeat, got {bpm170}"
    );
    assert!(r170.confidence >= 0.8);

    // 174 BPM DnB breakbeat must lock onto ~174 BPM, not 116 BPM.
    let dnb_174 = synth_groove(
        174.0,
        2,
        &[0, 5],
        &[2, 6],
        &[0, 1, 2, 3, 4, 5, 6, 7],
        223_456_789,
    );
    let r174 = analyze_beats(&dnb_174, sr);
    let bpm174 = r174.bpm.expect("expected BPM for 174 BPM DnB");
    assert!(
        (bpm174 - 174.0).abs() <= 1.5,
        "expected ~174 BPM for DnB breakbeat, got {bpm174}"
    );

    // Genuine 115 BPM 4/4 track must stay ~115 BPM (not falsely promoted to 172.5 BPM).
    let groove_115 = synth_groove(
        115.0,
        2,
        &[0, 4],
        &[2, 6],
        &[0, 1, 2, 3, 4, 5, 6, 7],
        987_654_321,
    );
    let r115 = analyze_beats(&groove_115, sr);
    let bpm115 = r115.bpm.expect("expected BPM for 115 BPM 4/4");
    assert!(
        (bpm115 - 115.0).abs() <= 1.5,
        "expected ~115 BPM for 4/4 groove, got {bpm115}"
    );

    // Genuine 120 BPM 12/8 triplet shuffle must stay ~120 BPM (not promoted to 180 BPM).
    let shuffle_120 = synth_groove(
        120.0,
        3,
        &[0, 6, 8],
        &[3, 9],
        &[0, 2, 3, 5, 6, 8, 9, 11],
        555_555_555,
    );
    let r120 = analyze_beats(&shuffle_120, sr);
    let bpm120 = r120.bpm.expect("expected BPM for 120 BPM shuffle");
    assert!(
        (bpm120 - 120.0).abs() <= 1.5,
        "expected ~120 BPM for triplet shuffle, got {bpm120}"
    );
}

#[test]
fn music_fit_music_map_keys_song_moves_and_peak_trim() {
    // C major chroma profile (C, E, G strong) vs G major (G, B, D) vs A minor (A, C, E)
    let c_maj = [1.0, 0.0, 0.2, 0.0, 0.8, 0.3, 0.0, 0.9, 0.0, 0.2, 0.0, 0.2];
    let g_maj = [0.2, 0.0, 0.9, 0.0, 0.2, 0.0, 0.2, 1.0, 0.0, 0.2, 0.0, 0.8];
    let a_min = [0.8, 0.0, 0.2, 0.0, 0.9, 0.2, 0.0, 0.2, 0.0, 1.0, 0.0, 0.2];
    let kc = key_of(&c_maj).expect("C major key");
    let kg = key_of(&g_maj).expect("G major key");
    let ka = key_of(&a_min).expect("A minor key");
    assert_eq!(kc.name, "C");
    assert_eq!(kg.name, "G");
    assert_eq!(ka.name, "Am");
    assert_eq!(key_distance(Some(&kc), Some(&kg)), Some(1));
    assert_eq!(key_distance(Some(&kc), Some(&ka)), Some(0));

    let beats = BeatAnalysis {
        version: 1,
        duration: 20.0,
        bpm: Some(120.0),
        alt: None,
        period: Some(0.5),
        beats: (0..40).map(|i| i as f64 * 0.5).collect(),
        onsets: Vec::new(),
        confidence: 0.9,
        bar_votes: None,
        note: None,
    };
    let bar_times: Vec<f64> = (0..10).map(|i| i as f64 * 2.0).collect();
    let shape = SongShape {
        sections: vec![
            SongSection {
                kind: "intro".into(),
                at: 0.0,
                weight: Some(0.4),
                bar: Some(0),
            },
            SongSection {
                kind: "drop".into(),
                at: 8.0,
                weight: Some(0.95),
                bar: Some(4),
            },
            SongSection {
                kind: "outro".into(),
                at: 16.0,
                weight: Some(0.3),
                bar: Some(8),
            },
        ],
        seams: Vec::new(),
        seconds: Some(20.0),
        whole: true,
        bars: Some(SongBars {
            lines: bar_times,
            all: vec![
                -18.0, -18.0, -16.0, -14.0, -9.0, -9.0, -10.0, -10.0, -16.0, -18.0,
            ],
            out: Vec::new(),
            hits: Vec::new(),
            last: None,
        }),
        voice: Vec::new(),
        vocals: None,
        chroma: None,
        marks: Vec::new(),
    };
    let map = build_music_map(&shape, "Song").expect("expected music map");
    assert!(!map.lines.is_empty());

    let (mut doc, sid) = make_doc_with_scene(10.0);
    let mut song = make_audio_layer("song", "Song", "song.mp3", 0.0, 20.0);
    song.media_source_duration = 20.0;
    doc.scenes[0].layers.push(song);

    let fit_op = FitMusicOp {
        scene_id: sid.clone(),
        layer_id: "song".to_string(),
        payoff: Some(4.0),
        turn: None,
        end: Some(10.0),
        plan: None,
        recut: false,
        drop: None,
        pinned: None,
        shape,
        analysis: beats,
    };
    let receipt = apply_fit_music(&mut doc, &fit_op).unwrap();
    assert!(receipt.pieces >= 1);

    doc.rhythm = Some(Rhythm {
        bpm: 120.0,
        offset: 0.0,
    });
    let grid = song_grid(&doc);
    assert_eq!(grid.bpm, Some(120.0));
    let _ = snap_to_song(&grid, 2.05, 30.0);

    let move_res = apply_song_moves(
        &mut doc,
        &SongMoveOp {
            scene_id: sid,
            layer_id: Some("song".to_string()),
            auto: false,
            moves: vec![
                SongMoveSpec {
                    r#move: SongMoveKind::Gap,
                    at: 4.0,
                    beats: Some(0.5),
                    slice: None,
                    snap: Some(false),
                    why: None,
                },
                SongMoveSpec {
                    r#move: SongMoveKind::Muffle,
                    at: 6.0,
                    beats: Some(2.0),
                    slice: None,
                    snap: Some(false),
                    why: None,
                },
            ],
            actions: vec![SongMoveActionHint {
                at: 4.0,
                kind: "impact".to_string(),
            }],
            fps: Some(30.0),
        },
    )
    .unwrap();
    assert_eq!(move_res.moves.len(), 2);

    // Dominant loud layer ("song") alone causes peak -> peak_causes identifies "song"
    let place = PeakPlace {
        at: 1.0,
        from: 0.9,
        to: 1.2,
        factor: 0.75,
        over_db: 2.0,
        peak_dbtp: Some(1.0),
        rest_dbfs: Vec::new(),
        playing: vec![
            PeakPlayingClip {
                layer_id: "song".into(),
                name: Some("Song".into()),
                peak_dbfs: Some(0.0),
            },
            PeakPlayingClip {
                layer_id: "sfx".into(),
                name: Some("SFX".into()),
                peak_dbfs: Some(-10.0),
            },
        ],
    };
    let causes = peak_causes(&place).expect("expected single dominant cause");
    assert!(causes.contains_key("song"));
    assert!(!causes.contains_key("sfx"));

    // Two equally hot layers: neither alone can fix peak within MIN_CAUSE_FACTOR -> None
    let both_hot = PeakPlace {
        playing: vec![
            PeakPlayingClip {
                layer_id: "song".into(),
                name: Some("Song".into()),
                peak_dbfs: Some(-1.0),
            },
            PeakPlayingClip {
                layer_id: "sfx".into(),
                name: Some("SFX".into()),
                peak_dbfs: Some(-2.0),
            },
        ],
        ..place
    };
    assert!(peak_causes(&both_hot).is_none());

    // With the layers known, the effect gives way and the song keeps its level.
    let mut scene = create_scene_with_id("mix");
    scene.duration = 5.0;
    scene.layers = vec![
        make_audio_layer("song", "Song", "song.mp3", 0.0, 5.0),
        make_audio_layer("sfx", "SFX", "sfx.wav", 0.5, 1.0),
    ];
    let loud_effect = PeakPlace {
        playing: vec![
            PeakPlayingClip {
                layer_id: "song".into(),
                name: Some("Song".into()),
                peak_dbfs: Some(-6.0),
            },
            PeakPlayingClip {
                layer_id: "sfx".into(),
                name: Some("SFX".into()),
                peak_dbfs: Some(-3.0),
            },
        ],
        ..both_hot
    };
    let trims = crate::peak_trim::peak_trims(&scene, &[loud_effect]);
    let turned: Vec<&str> = (trims.trimmed[0].layers.iter())
        .map(|layer| layer.name.as_str())
        .collect();
    assert_eq!(turned, ["SFX"], "{:?}", trims.trimmed);

    let layer_for_dip = make_audio_layer("d1", "D1", "d1.mp3", 0.0, 5.0);
    let dip_anims = dip_at(&layer_for_dip, 1.0, 1.5, 0.5, 5.0).unwrap();
    assert!(!dip_anims.is_empty());
    let follow_anims = follow_dip(&layer_for_dip, &[(1.0, 1.5, 0.5)], 5.0).unwrap();
    assert!(!follow_anims.is_empty());
    let _ = (fade_length, apply_song_move_operation);

    // The mix's limiter places (limiterPlaces): windows over the ceiling under 0.3 s apart are one
    // place, at its loudest window, with the factor that clears it; "auto"'s gain shifts them.
    use crate::peaks::{self, PeakWindow, RoomEntry};
    let windows: Vec<PeakWindow> = [(0.0, -5.5), (0.1, 1.3), (0.2, 0.1), (0.3, -8.5), (1.0, 2.5)]
        .iter()
        .map(|&(t, peak)| PeakWindow { t, peak, m: -20.0 })
        .collect();
    let places = peaks::limiter_places(&windows, peaks::LIMITER_CEILING_DB);
    assert_eq!(places.len(), 2);
    assert_eq!(
        (places[0].at, places[0].from, places[0].to),
        (0.1, 0.1, 0.3)
    );
    assert_eq!((places[0].over_db, places[0].factor), (2.3, 0.76));
    assert_eq!(peaks::peak_over(&windows, 0.1, 0.3), Some(1.3));
    assert_eq!(
        peaks::shifted_limiter_summary(&windows, -3.0),
        (1, Some((1.0, 0.5)))
    );
    assert_eq!(
        (peaks::signed(0.0), peaks::signed(1.5)),
        ("0".to_string(), "+1.5".to_string())
    );
    let mix = peaks::MixPeaks {
        integrated_lufs: Some(-12.0),
        true_peak_dbtp: Some(2.5),
        limited_lufs: None,
        places,
        auto: None,
        windows,
        heard: None,
    };
    assert_eq!(
        peaks::describe_mix_peaks(&mix, 1, "; all of them: look", "mix"),
        "mix: -12 LUFS, true peak +2.5 dBTP with render loudness \"off\"; the limiter (ceiling -1 dBFS) works at 2 places, worst 1: 1 s +2.5 dBTP, 3.5 dB over x0.66 (xN: multiply the volumes playing there by N to clear it); all of them: look"
    );
    // "auto" following the saved references says why after its target (describeMixPeaks); its own
    // lead's why is left out.
    let auto = |target: &str| peaks::AutoGain {
        target: target.into(),
        target_lufs: -10.6,
        gain_db: 1.4,
        held: false,
        places: 0,
        worst: None,
        fitted: None,
        why: Some("median of 2 saved references (r2 -12.25, r1 -9)".into()),
    };
    let quiet = peaks::MixPeaks {
        places: Vec::new(),
        auto: Some(auto("references")),
        ..mix.clone()
    };
    assert!(
        peaks::describe_mix_peaks(&quiet, 3, "", "mix").ends_with(
            "never works; loudness \"auto\" (the render default, target -10.6 references: median of 2 saved references (r2 -12.25, r1 -9)) adds +1.4 dB first, then the limiter never works"
        )
    );
    let own = peaks::MixPeaks {
        auto: Some(auto("music")),
        ..quiet
    };
    assert!(
        peaks::describe_mix_peaks(&own, 3, "", "mix")
            .contains("(the render default, target -10.6 music) adds")
    );
    // place_sounds' receipt clause for one effect (roomLine).
    let entry = RoomEntry {
        layer: "sfx-hit-1".into(),
        at: 0.5,
        own_dbfs: Some(-1.0),
        rest_dbfs: Some(-26.0),
        over_db: Some(25.0),
        factor: 0.91,
        volume: 0.91,
        why: "alone it passes the ceiling".into(),
    };
    assert_eq!(
        peaks::room_line(&entry),
        "sfx-hit-1 -1 dBFS, +25 dB over the rest of the mix (-26 dBFS) at 0.5 s: x0.91 -> volume 0.91 (alone it passes the ceiling)"
    );
    // keep_line's peak cap (capLinePeak): the line's share of the peak over the ceiling, none
    // when the rest of the mix alone is over it; and its ways clause (linePeakText).
    assert_eq!(peaks::line_peak_cut(-0.2, Some(-10.0), -1.0), Some(-1.3));
    assert_eq!(peaks::line_peak_cut(0.4, None, -1.0), Some(-1.5));
    assert_eq!(peaks::line_peak_cut(0.4, Some(-0.5), -1.0), None);
    let capped = peaks::LinePeak {
        peak_dbfs: -1.1,
        auto_db: 0.0,
        ceiling_dbfs: peaks::LIMITER_CEILING_DB,
        lowered: Some(peaks::LineLowered {
            db: -1.3,
            from: 6.0,
            to: 4.7,
            before_dbfs: -0.2,
        }),
        rest: None,
        limiter_db: None,
    };
    assert_eq!(
        peaks::line_peak_text(&capped),
        "peak at the line -1.1 dBFS, measured; limiter ceiling -1 dBFS; the lift sent it to -0.2 dBFS, so the line came down -1.3 dB (voiceLevel 6 -> 4.7)"
    );
    let kept = peaks::LinePeak {
        peak_dbfs: -3.0,
        auto_db: 2.5,
        lowered: None,
        rest: Some(-0.5),
        limiter_db: Some(1.4),
        ..capped
    };
    assert_eq!(
        peaks::line_peak_text(&kept),
        "peak at the line -3 dBFS (-0.5 after the render's \"auto\" +2.5 dB), measured; limiter ceiling -1 dBFS; the rest of the mix alone peaks -0.5 dBFS there; the gain stage stays, so the limiter takes about 1.4 dB there"
    );
}

// ============================================================================
// 4. SFX, Clip Sync, B-Roll, Footage Cues, Sequence Tests
// ============================================================================

#[test]
fn sfx_features_classification_families_and_place_sounds() {
    let sr = 22_050.0;
    let sine: Vec<f32> = (0..11_025)
        .map(|i| (0.8 * (2.0 * PI * 1000.0 * i as f64 / sr).sin()) as f32)
        .collect();
    let feat = sound_features(&sine, sr).unwrap();
    assert!(feat.tonality >= 0.35);
    assert_eq!(classify_effect(&feat), Some("tone"));
    assert!(!is_laser_sweep(feat.tonality, feat.fall));

    let chirp: Vec<f32> = (0..3_000)
        .map(|i| {
            let t = i as f64 / sr;
            let freq = 3000.0 * (0.1_f64).powf(t / 0.13);
            (0.8 * (2.0 * PI * freq * t).sin()) as f32
        })
        .collect();
    let cfeat = sound_features(&chirp, sr).unwrap();
    assert!(
        cfeat.fall >= 12,
        "expected laser fall >= 12 st, got {}",
        cfeat.fall
    );
    assert!(is_laser_sweep(cfeat.tonality, cfeat.fall));

    let track = centroid_track(&sine, sr, 0.1, 0.5);
    let c_at = centroid_at(Some(&track), 0.2);
    assert!((c_at - 1000).abs() < 150);
    assert!(octaves_apart(1000.0, 2000.0) > 0.99);
    let cands = vec![
        HitCandidate {
            id: "dark".into(),
            centroid: Some(300.0),
        },
        HitCandidate {
            id: "mid".into(),
            centroid: Some(1050.0),
        },
    ];
    let picked = pick_for_hit(&cands, 1000.0, &HashMap::new(), None, 2).unwrap();
    assert_eq!(picked.id, "mid");

    let themes = themes_called_for("retro gaming vibe, no lasers please", "cartoon");
    assert_eq!(themes.asked, vec!["game"]);
    assert!(themes.refused.contains(&"sci-fi".to_string()));
    assert!(themes.refused.contains(&"cartoon".to_string()));

    let fam = sound_family(
        "cinematic bass boom",
        &[("boom".to_string(), 0.9)],
        Some(&SoundFacts {
            seconds: 0.8,
            tonality: 0.1,
            centroid: 200,
            fall: 0,
            kind: Some("impact".to_string()),
        }),
    );
    assert_eq!(fam, "impact");
    assert_eq!(family_of_sound("laser_01", "zap", None), "sci-fi");

    let voice_rec = HeardRecord {
        words: "child giggling".into(),
        family: "whoosh".into(),
        ..HeardRecord::default()
    };
    assert!(voice_words(&voice_rec).contains("laugh"));
    assert!(heard_text(&voice_rec).unwrap().starts_with("whoosh:"));

    let mut found = HashMap::new();
    found.insert(
        "whip-pan".to_string(),
        vec![TechniqueUse {
            at: 2.0,
            item_id: Some("l1".to_string()),
        }],
    );
    let events = vec![ClipActionEvent {
        kind: "impact".to_string(),
        at: 4.0,
        from: None,
        layer: Some("l2".to_string()),
    }];
    let cues = vec![
        Cue {
            name: "onset-1".into(),
            time: 2.02,
            kind: CueKind::Onset,
            weight: Some(0.9),
            layer: None,
            media: None,
            band: None,
            rank: None,
            downbeat: None,
            fitted: None,
            extra: BTreeMap::new(),
        },
        Cue {
            name: "onset-2".into(),
            time: 4.0,
            kind: CueKind::Accent,
            weight: Some(0.95),
            layer: None,
            media: None,
            band: None,
            rank: None,
            downbeat: None,
            fitted: None,
            extra: BTreeMap::new(),
        },
    ];
    let va = visible_actions(&found, &events, &cues, 30.0, 12);
    assert_eq!(va.actions.len(), 2);
    assert!(va.actions[0].song_hit);
    let plan = plan_sound_pass(&va.all, &cues, 30.0, 10.0, &[], None);
    assert_eq!(plan.place.len(), 2);

    let peaks = WaveformPeaks {
        peaks: vec![0.1, 0.3, 1.0, 0.4, 0.1],
        seconds_per_peak: 0.05,
    };
    assert_eq!(transient_of(Some(&peaks)), 0.1);
    // 0.3 of room for a share of 0.5; a rest that leaves none keeps the effect 12 dB under it.
    let room = effect_room(1.2, 0.7, 1.0).unwrap();
    assert!((0.599..=0.6).contains(&room.factor) && !room.tight);
    let room = effect_room(1.5, 1.0, 0.9).unwrap();
    assert!((0.5..0.503).contains(&room.factor) && room.tight);
    assert_eq!(catalog_level(None, Some(-2.0)), Some(-14.0));

    let (mut doc, sid) = make_doc_with_scene(10.0);
    doc.scenes[0]
        .layers
        .push(make_audio_layer("song", "Song", "song.mp3", 0.0, 10.0));
    let mut levels = HashMap::new();
    levels.insert("song".to_string(), flat_curve(10.0, -14.0));
    let place_res = apply_place_sounds(
        &mut doc,
        &PlaceSoundsOp {
            scene_id: sid,
            sounds: vec![PlaceSoundItem {
                at: 2.0,
                kind: Some("whoosh".into()),
                action: Some("a1".into()),
                tags: vec!["whip-pan".into()],
                src: "whoosh.wav".into(),
                name: Some("Whoosh".into()),
                duration: Some(0.8),
                peaks: Some(peaks),
                curve: Some(flat_curve(1.0, -18.0)),
                peak: Some(-4.0),
                level: Some(-18.0),
                under: None,
                swell: false,
                pool: vec![PoolSound {
                    id: "big-whoosh".into(),
                    level: Some(-10.0),
                    family: Some("whoosh".into()),
                }],
                heard: None,
                theme_asked: false,
            }],
            beds: vec!["song".into()],
            levels,
            under: None,
            pass: None,
            pump: true,
            song: Some("song".into()),
            song_moves: None,
        },
    )
    .unwrap();
    assert_eq!(place_res.placed, 1);
    assert!(doc.scenes[0].layers.iter().any(|l| l.id == "sfx-whoosh-1"));

    let _ = (
        sound_placement,
        louder_sound,
        short_of,
        duck_offer,
        BedSpec {
            curve: &flat_curve(2.0, -14.0),
            layer: &doc.scenes[0].layers[0],
            range: kino_anim::MediaPlaybackRange {
                start: 0.0,
                end: 2.0,
                offset: 0.0,
                duration: 2.0,
                remapped: false,
            },
        },
    );
}

#[test]
fn sync_envelopes_matches_time_shifted_signal_and_applies_sync_clips() {
    let sr = SYNC_SAMPLE_RATE;
    let total = sr * 6;
    let pulse_times = [0.4, 1.15, 1.6, 2.35, 3.1, 4.05, 4.7];
    let mut base = vec![0.0_f32; total];
    for (idx, &pt) in pulse_times.iter().enumerate() {
        let start = (pt * sr as f64) as usize;
        let freq = 400.0 + idx as f64 * 350.0;
        for i in 0..800 {
            if start + i < total {
                let env = (-(i as f64) / 200.0).exp();
                base[start + i] +=
                    (0.8 * env * (2.0 * PI * freq * i as f64 / sr as f64).sin()) as f32;
            }
        }
    }
    let shift_samples = (0.75 * sr as f64) as usize;
    let shifted: Vec<f32> = base[shift_samples..total].to_vec();

    let env_a = sync_envelopes(&base, sr).unwrap();
    let env_b = sync_envelopes(&shifted, sr).unwrap();
    let matched = match_envelopes(&env_a, &env_b, MatchOptions::default());
    let offset = matched.offset.expect("expected valid sync offset");
    assert!(
        (offset - 0.75).abs() < 0.05,
        "expected offset ~0.75s, got {offset}"
    );
    assert!(
        matched.confidence >= 0.4,
        "expected confidence >= 0.4, got {}",
        matched.confidence
    );

    let (mut doc, sid) = make_doc_with_scene(10.0);
    let cam_a = make_video_layer("cam_a", "Cam A", "cam_a.mp4", 0.0, 8.0);
    let cam_b = make_video_layer("cam_b", "Cam B", "cam_b.mp4", 0.0, 8.0);
    doc.scenes[0].layers.push(cam_a);
    doc.scenes[0].layers.push(cam_b);

    let receipt = apply_sync_clips(
        &mut doc,
        &SyncClipsOp {
            scene_id: sid,
            layer_id: "cam_b".into(),
            to_id: "cam_a".into(),
            at: Some(SyncPoint {
                layer: 2.5,
                to: 1.0,
            }),
            envelope_match: None,
        },
    )
    .unwrap();
    assert_eq!(receipt.by, "at");
    let cam_b_after = doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "cam_b")
        .unwrap();
    let cam_a_after = doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "cam_a")
        .unwrap();
    assert!((current_lag(cam_b_after, cam_a_after) - 1.5).abs() < 1e-3);
    assert_eq!(
        link_lag(doc.clip_links.as_deref(), "cam_a.mp4", "cam_b.mp4"),
        Some(1.5)
    );

    alias_clip_links(&mut doc, "cam_b.mp4", "cam_b_clean.mp4");
    assert_eq!(
        link_lag(doc.clip_links.as_deref(), "cam_a.mp4", "cam_b_clean.mp4"),
        Some(1.5)
    );
    let _ = (
        EnvelopeMatch {
            offset: None,
            confidence: 0.0,
            overlap: 0.0,
            reason: None,
        },
        record_clip_link,
    );
}

#[test]
fn broll_footage_cues_set_cues_and_sequence_work_end_to_end() {
    assert_eq!(stem("running"), "run");
    assert_eq!(stem("Cities'"), "city");
    assert_eq!(
        concept_stems("Fresh coffee beans in the morning"),
        vec!["fresh", "coffe", "bean", "morn"]
    );

    let (mut doc, sid) = make_doc_with_scene(10.0);
    let voice = make_audio_layer("vo", "Voice", "vo.wav", 0.0, 10.0);
    let broll = make_video_layer("br1", "Coffee Shot", "coffee.mp4", 0.0, 3.0);
    doc.scenes[0].layers.push(voice);
    doc.scenes[0].layers.push(broll);

    let tx = Transcript {
        words: vec![
            make_word("Start", 0.2, 0.5, 0.99),
            make_word("with", 0.6, 0.8, 0.99),
            make_word("roasted", 2.0, 2.4, 0.99),
            make_word("coffee", 2.5, 2.9, 0.99),
            make_word("beans.", 3.0, 3.5, 0.99),
            make_word("Next", 5.0, 5.4, 0.99),
        ],
        ..Transcript::default()
    };
    let mut shots = HashMap::new();
    shots.insert(
        "br1".to_string(),
        vec![
            ShotSpan {
                start: 0.0,
                end: 0.8,
            },
            ShotSpan {
                start: 2.0,
                end: 6.0,
            },
        ],
    );
    let res = apply_place_broll(
        &mut doc,
        &PlaceBrollOp {
            scene_id: sid,
            speech_id: "vo".into(),
            layer_ids: vec!["br1".into()],
            about: vec!["coffee beans".into()],
            lead: Some(0.2),
            transcript: Some(tx),
            shots,
        },
    )
    .unwrap();
    assert_eq!(res.placed.len(), 1);
    let br_after = doc.scenes[0].layers.iter().find(|l| l.id == "br1").unwrap();
    assert!((br_after.media_start - 2.3).abs() < 0.05);
    assert!((br_after.media_offset - 2.04).abs() < 0.05);

    let placed = footage_cue_time(&doc, "br1", 3.04).unwrap();
    assert!(placed.shown);
    assert!((placed.time - (br_after.media_start + 1.0)).abs() < 0.05);

    apply_set_cues(
        &mut doc,
        &SetCuesOp {
            cues: vec![
                SetCueInput {
                    name: "intro".into(),
                    time: Some(0.5),
                    kind: Some(CueKind::Marker),
                    layer: None,
                    media: None,
                },
                SetCueInput {
                    name: "pour".into(),
                    time: None,
                    kind: Some(CueKind::Marker),
                    layer: Some("br1".into()),
                    media: Some(3.04),
                },
            ],
            replace: Some(CueReplace::All(true)),
            remove: Vec::new(),
        },
    )
    .unwrap();
    assert_eq!(doc.cues.as_ref().unwrap().len(), 2);

    let mut seq_doc = create_document();
    let mut s1 = create_scene_with_id("s1");
    s1.name = "Part 1".into();
    s1.width = 1920.0;
    s1.height = 1080.0;
    s1.duration = 4.0;
    let mut s2 = create_scene_with_id("s2");
    s2.name = "Part 2".into();
    s2.width = 1920.0;
    s2.height = 1080.0;
    s2.duration = 5.0;
    seq_doc.scenes = vec![s1, s2];

    let seq_op = AddSequenceOp {
        scenes: vec!["s1".into(), "s2".into()],
        transition: Some(TransitionInput::Config(TransitionConfig {
            kind: Some("whip".into()),
            duration: Some(0.5),
            direction: Some("left".into()),
            ..TransitionConfig::default()
        })),
        transitions: None,
        background: None,
        properties: SequenceSceneProps {
            id: Some("seq1".into()),
            name: Some("Master Cut".into()),
        },
    };
    let plan = plan_sequence(&seq_doc, &seq_op).unwrap();
    assert_eq!(plan.scene.duration, 8.5);
    assert_eq!(plan.scene.layers.len(), 2);
    let rep = apply_add_sequence(&mut seq_doc, &seq_op).unwrap();
    assert_eq!(rep.duration, 8.5);
    assert_eq!(seq_doc.scenes.len(), 3);
    assert!(seq_doc.scenes[0].is_component);
    assert!(seq_doc.scenes[1].is_component);
}

#[test]
fn a_sequence_joins_its_scenes_with_a_program() {
    use serde_json::{Value, json};
    let mut doc = create_document();
    doc.scenes = vec![
        kino_schema::create_scene_with_id("s1"),
        kino_schema::create_scene_with_id("s2"),
    ];
    let plan = |transition: Value| {
        let op = json!({ "scenes": ["s1", "s2"], "transition": transition });
        plan_sequence(&doc, &serde_json::from_value(op).expect("an op"))
    };
    let code = "//! param heat 0..4 = 2\nfn paint(uv: vec2f) -> vec4f { return mix(from_shot(uv), to_shot(uv) * heat, progress); }";
    let made =
        plan(json!({ "type": "program", "code": code, "params": { "heat": 3 }, "duration": 0.6 }))
            .expect("a sequence");
    let [first, second] = &made.scene.layers[..] else {
        panic!("two parts");
    };
    let effect = |layer: &Layer| {
        layer.animations.iter().find_map(|a| match a {
            Animation::Effect(effect) => Some(effect.clone()),
            _ => None,
        })
    };
    assert!(effect(first).is_none(), "the arriving part carries it");
    let effect = effect(second).expect("a program");
    let begins = doc.scenes[0].duration - 0.6;
    assert_eq!((effect.start, effect.duration), (begins, 0.6));
    assert_eq!(effect.inputs["from_shot"], first.id);
    assert_eq!(effect.to["heat"], 3.0);

    let with_model = |file: &str| {
        plan(
            json!({ "type": "program", "code": format!("//! model bust\n{code}"),
            "models": { "bust": file } }),
        )
    };
    let made = with_model("/api/media/a.glb").expect("a sequence");
    let models = made.scene.layers[1]
        .animations
        .iter()
        .find_map(|a| match a {
            Animation::Effect(effect) => Some(effect.models.clone()),
            _ => None,
        });
    assert_eq!(models.expect("a program")["bust"], "/api/media/a.glb");
    let error = with_model("bust").expect_err("not a file").to_string();
    assert!(error.contains("models.bust"), "{error}");

    for (transition, words) in [
        (json!("program"), "needs code"),
        (
            json!({ "type": "program", "code": code, "ease": "linear" }),
            "leave out ease",
        ),
        (
            json!({ "type": "program", "code": "fn paint(uv: vec2f) -> vec4f { return layer(uv); }" }),
            "from_shot(uv)",
        ),
        (
            json!({ "type": "program", "code": "fn paint(uv: vec2f) -> vec4f {\n  return from_shot(uv) * wrong;\n}" }),
            "line 2",
        ),
    ] {
        let error = plan(transition).expect_err("refused").to_string();
        assert!(error.contains(words), "{error}");
    }
}

// ============================================================================
// 5. Captions, Subtitles, Paging & Lyrics Tests
// ============================================================================

#[test]
fn subtitles_srt_and_vtt_parse_and_format_round_trip() {
    assert_eq!(parse_timestamp("01:02:03,450"), Some(3723.45));
    assert_eq!(parse_timestamp("02:03.5"), Some(123.5));
    assert_eq!(parse_timestamp("bad"), None);

    let srt = "1\n00:00:01,000 --> 00:00:03,500\n<i>Hello</i> world!\n\n2\n00:00:04,000 --> 00:00:06,250\nSecond line\nwith two rows\n";
    assert_eq!(subtitle_format(srt), SubtitleFormat::Srt);
    let parsed_srt = parse_srt(srt).unwrap();
    assert_eq!(parsed_srt.len(), 2);
    assert_eq!(parsed_srt[0].text, "Hello world!");
    assert_eq!(parsed_srt[1].text, "Second line\nwith two rows");

    let out_srt = format_srt(&parsed_srt);
    let reparsed = parse_srt(&out_srt).unwrap();
    assert_eq!(reparsed.len(), 2);
    assert_eq!(reparsed[0].start, 1.0);
    assert_eq!(reparsed[0].end, 3.5);

    let vtt = "WEBVTT\n\nNOTE ignore me\n\n00:00:00.500 --> 00:00:02.000\nHello <00:00:01.000>world &amp; friends\n";
    assert_eq!(subtitle_format(vtt), SubtitleFormat::Vtt);
    let parsed_vtt = parse_vtt(vtt).unwrap();
    assert_eq!(parsed_vtt.len(), 1);
    assert_eq!(parsed_vtt[0].text, "Hello world & friends");
    let inline = parsed_vtt[0].words.as_ref().unwrap();
    assert_eq!(inline.len(), 4);
    assert_eq!(inline[0].start, 0.5);
    assert_eq!(inline[1].start, 1.0);

    let out_vtt = format_vtt(&[SubtitleEvent {
        start: 1.0,
        end: 2.5,
        text: "A -> B & <tag>".into(),
        words: None,
    }]);
    assert!(out_vtt.starts_with("WEBVTT\n\n"));
    assert!(out_vtt.contains("&amp;"));
    assert!(out_vtt.contains("&lt;tag&gt;"));
}

#[test]
fn caption_paging_wrapping_looks_and_apply_add_captions() {
    let wrapped = wrap_caption(
        &[
            "This", "is", "a", "slightly", "longer", "caption", "that", "needs", "two", "lines.",
        ],
        SUBTITLE_LIMITS,
        |_| true,
    )
    .unwrap();
    assert_eq!(wrapped.len(), 2);

    let pages = split_into_pages(
        "This is a very long sentence with plenty of words so that it definitely has to be split across multiple two-line subtitle pages for comfortable reading.",
        SUBTITLE_LIMITS,
        |_| true,
    )
    .unwrap();
    assert!(pages.len() >= 2);

    let ev_paged = page_events(
        &[SubtitleEvent {
            start: 0.0,
            end: 3.0,
            text: "Short subtitle event".into(),
            words: None,
        }],
        30.0,
        "fit",
        SUBTITLE_LIMITS,
        |_| true,
    )
    .unwrap();
    assert_eq!(ev_paged.pages.len(), 1);

    let script = page_script(
        "First short line.\n\nSecond short line.",
        0.0,
        6.0,
        30.0,
        SUBTITLE_LIMITS,
        |_| true,
    )
    .unwrap();
    assert_eq!(script.pages.len(), 2);

    let words = vec![
        CaptionWord {
            text: "Ship".into(),
            start: 0.2,
            end: 0.4,
        },
        CaptionWord {
            text: "fast".into(),
            start: 0.42,
            end: 0.6,
        },
        CaptionWord {
            text: "every".into(),
            start: 0.65,
            end: 0.85,
        },
        CaptionWord {
            text: "single".into(),
            start: 0.9,
            end: 1.1,
        },
        CaptionWord {
            text: "day.".into(),
            start: 1.15,
            end: 1.4,
        },
        CaptionWord {
            text: "Now.".into(),
            start: 2.5,
            end: 2.8,
        },
    ];
    let pw = page_words(&words, 30.0, SUBTITLE_LIMITS, None, |_| true).unwrap();
    assert!(!pw.pages.is_empty());

    let grouped = phrases_of(&words, 3);
    assert_eq!(grouped.len(), 3);
    let readable = readable_phrases(&grouped, 3, |_| 0.2, 0.0, 2.0 / 30.0);
    assert!(!readable.is_empty());

    let (mut doc, sid) = make_doc_with_scene(6.0);
    assert!(caption_look_spec("pop").is_some());
    let rep_page = apply_add_captions(
        &mut doc,
        &AddCaptionsOp {
            scene_id: sid.clone(),
            name: Some("subs".into()),
            words: Some(words.clone()),
            look: Some("subtitle".into()),
            ..AddCaptionsOp::default()
        },
        30.0,
        None,
        &DefaultTextMeasurer,
    )
    .unwrap();
    assert!(rep_page.pages >= 1);
    assert!(!rep_page.replaced);
    let slug = cue_slug("subs", 80);
    assert!(
        doc.cues
            .as_ref()
            .unwrap()
            .iter()
            .any(|c| is_caption_cue(c, &slug))
    );

    let rep_phrase = apply_add_captions(
        &mut doc,
        &AddCaptionsOp {
            scene_id: sid,
            name: Some("subs".into()),
            words: Some(words),
            look: Some("pop".into()),
            box_opt: Some(CaptionBoxOption::Disabled(false)),
            ..AddCaptionsOp::default()
        },
        30.0,
        None,
        &DefaultTextMeasurer,
    )
    .unwrap();
    assert!(rep_phrase.replaced);
    assert!(rep_phrase.phrases.unwrap_or(0) >= 1);
}

#[test]
fn lyrics_placeholders_lrc_parsing_and_whisper_repair() {
    assert_eq!(
        placeholder_text("Lyric line 1"),
        Some("a numbered stand-in")
    );
    assert_eq!(placeholder_text("Lorem ipsum dolor"), Some("lorem ipsum"));
    assert_eq!(placeholder_text("Timeline"), None);

    let ph = placeholders_in(&[
        ("l1".into(), "Item 1".into()),
        ("l2".into(), "Item 2".into()),
        ("l3".into(), "Real headline".into()),
    ]);
    assert_eq!(ph.len(), 2);

    let lrc =
        "[ar:Artist]\n[00:01.50]First sung line.\n[00:04.00][00:08.00]Chorus line!\n[00:10.00]♪\n";
    let synced = parse_synced_lyrics(lrc);
    assert_eq!(synced.len(), 3);
    assert_eq!(synced[0].text, "First sung line");
    assert_eq!(synced[0].start, 1.5);
    assert_eq!(synced[2].start, 8.0);

    let mut bad_words: Vec<TranscriptWord> = ["we", "run", "the", "night", "with", "fire"]
        .iter()
        .enumerate()
        .map(|(i, w)| make_word(w, i as f64 * 0.4, (i + 1) as f64 * 0.4, 0.95))
        .collect();
    for (i, w) in [
        "we", "run", "the", "night", "with", "fire", "now", "forever",
    ]
    .iter()
    .enumerate()
    {
        let s = 3.0 + i as f64 * 0.02;
        bad_words.push(make_word(w, s, s + 0.02, 0.8));
    }
    let repaired = repair_sung_words(&bad_words);
    assert_eq!(repaired.looped, 6);
    assert_eq!(repaired.spread, 2);

    let (mut doc, sid) = make_doc_with_scene(10.0);
    let song = make_audio_layer("song", "Song", "song.mp3", 0.0, 10.0);
    let mut t1 = create_layer(LayerType::Text);
    t1.id = "t1".into();
    t1.name = "Lyric 1".into();
    t1.text = "Lyric line 1".into();
    t1.width = 800.0;
    t1.height = 120.0;
    t1.font_size = 48.0;
    let mut t2 = t1.clone();
    t2.id = "t2".into();
    t2.name = "Lyric 2".into();
    t2.text = "Lyric line 2".into();
    t2.animations
        .push(crate::common::make_visibility_anim(true, 4.0));
    doc.scenes[0].layers.extend([song, t1, t2]);

    let receipt = apply_placeholder_lyrics(
        &mut doc,
        &AddCaptionsOp {
            scene_id: sid,
            speech_id: Some("song".into()),
            replace: Some("placeholders".into()),
            lyrics: Some(SyncedLyricsInput {
                source: "lrclib".into(),
                title: Some("Track".into()),
                artist: Some("Band".into()),
                lines: vec![
                    SyncedLyricLine {
                        text: "First sung line".into(),
                        start: 1.0,
                    },
                    SyncedLyricLine {
                        text: "Second sung line".into(),
                        start: 4.5,
                    },
                ],
            }),
            ..AddCaptionsOp::default()
        },
        &DefaultTextMeasurer,
    )
    .unwrap();
    assert_eq!(receipt.replaced, 2);
    assert_eq!(
        doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.id == "t1")
            .unwrap()
            .text,
        "First sung line"
    );
    assert_eq!(
        doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.id == "t2")
            .unwrap()
            .text,
        "Second sung line"
    );
    let _ = (sung_lines, clip_lines, plain_word);
}

#[test]
fn keep_line_dropout_beat_return_and_gain_lift() {
    let (mut doc, sid) = make_doc_with_scene(10.0);
    let clip = make_video_layer("clip1", "Actor", "actor.mp4", 0.0, 10.0);
    let music = make_audio_layer("song1", "Music", "song.mp3", 0.0, 10.0);
    doc.scenes[0].layers.extend([clip, music]);

    let tx = Transcript {
        words: vec![
            make_word("Watch", 2.0, 2.3, 0.99),
            make_word("this", 2.35, 2.6, 0.99),
            make_word("now!", 2.65, 3.0, 0.99),
        ],
        ..Transcript::default()
    };
    let mut levels = HashMap::new();
    levels.insert("clip1".to_string(), flat_curve(10.0, -30.0));
    levels.insert("song1".to_string(), flat_curve(10.0, -10.0));
    let mut beats = HashMap::new();
    beats.insert(
        "song1".to_string(),
        BeatAnalysis {
            version: 1,
            duration: 10.0,
            bpm: Some(120.0),
            alt: None,
            period: Some(0.5),
            beats: (0..20).map(|i| i as f64 * 0.5).collect(),
            onsets: Vec::new(),
            confidence: 0.9,
            bar_votes: None,
            note: None,
        },
    );

    // 1) dropout:true with beat return
    let dropout_res = apply_keep_line(
        &mut doc,
        &KeepLineOp {
            scene_id: sid.clone(),
            layer_id: "clip1".into(),
            line: Some("Watch this now".into()),
            dropout: Some(true),
            dip: Some(0.0),
            transcript: Some(tx.clone()),
            levels: levels.clone(),
            beats: beats.clone(),
            ..KeepLineOp::default()
        },
        &DefaultTextMeasurer,
    )
    .unwrap();
    assert!(dropout_res.duck.is_some());
    assert!(
        dropout_res
            .notes
            .iter()
            .any(|n| n.contains("downbeat") || n.contains("beat"))
    );

    // 2) lift:"gain" keeps song untouched and sets voice_lift
    let gain_res = apply_keep_line(
        &mut doc,
        &KeepLineOp {
            scene_id: sid,
            layer_id: "clip1".into(),
            line: Some("Watch this now".into()),
            lift: Some(crate::keep_line::KeepLineLift::Mode("gain".into())),
            transcript: Some(tx),
            levels,
            beats,
            ..KeepLineOp::default()
        },
        &DefaultTextMeasurer,
    )
    .unwrap();
    assert!(gain_res.gain.is_some());
    let clip_after = doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "clip1")
        .unwrap();
    assert!(clip_after.voice_lift.is_some());
}

#[test]
fn cut_speech_restore_restores_original_clip() {
    let (mut doc, sid) = make_doc_with_scene(8.0);
    let mut voice = make_video_layer("v1", "Speaker", "speaker.mp4", 0.0, 5.0);
    voice.media_source_duration = 5.0;
    doc.scenes[0].layers.push(voice);

    let tx = Transcript {
        words: vec![
            make_word("One", 0.2, 0.5, 0.99),
            make_word("um", 0.6, 1.4, 0.99),
            make_word("two", 1.5, 2.0, 0.99),
        ],
        duration: Some(5.0),
        ..Transcript::default()
    };

    let cut_res = apply_cut_speech(
        &mut doc,
        &CutSpeechOp {
            scene_id: sid.clone(),
            layer_id: "v1".into(),
            words: Some(vec![1]),
            spans: None,
            pauses: None,
            restore: None,
            ripple: Some(false),
            morph: None,
            transcript: tx.clone(),
        },
    )
    .unwrap();
    assert!(cut_res.pieces >= 2);

    let restore_res = apply_cut_speech(
        &mut doc,
        &CutSpeechOp {
            scene_id: sid,
            layer_id: "v1".into(),
            words: None,
            spans: None,
            pauses: None,
            restore: Some(crate::speech::RestoreSpec::All),
            ripple: Some(false),
            morph: None,
            transcript: tx,
        },
    )
    .unwrap();
    assert_eq!(restore_res.pieces, 1);
}

#[test]
fn captions_srt_input_and_bold_look_with_hook_and_highlight_look() {
    let (mut doc, sid) = make_doc_with_scene(8.0);
    let srt = "1\n00:00:00,500 --> 00:00:02,500\nBuild faster with kino.\n\n2\n00:00:03,000 --> 00:00:05,500\nEvery frame stays crisp.\n";
    let rep_srt = apply_add_captions(
        &mut doc,
        &AddCaptionsOp {
            scene_id: sid.clone(),
            name: Some("srt-subs".into()),
            text: Some(srt.into()),
            look: Some("editorial".into()),
            ..AddCaptionsOp::default()
        },
        30.0,
        None,
        &DefaultTextMeasurer,
    )
    .unwrap();
    assert_eq!(rep_srt.format, "srt");
    assert_eq!(rep_srt.pages, 2);

    let words = vec![
        CaptionWord {
            text: "Ship".into(),
            start: 0.2,
            end: 0.5,
        },
        CaptionWord {
            text: "now.".into(),
            start: 0.6,
            end: 1.0,
        },
        CaptionWord {
            text: "Zero".into(),
            start: 2.5,
            end: 2.9,
        },
        CaptionWord {
            text: "fluff".into(),
            start: 3.0,
            end: 3.4,
        },
        CaptionWord {
            text: "here.".into(),
            start: 3.5,
            end: 4.0,
        },
    ];
    let rep_bold = apply_add_captions(
        &mut doc,
        &AddCaptionsOp {
            scene_id: sid.clone(),
            name: Some("bold-subs".into()),
            words: Some(words.clone()),
            look: Some("bold".into()),
            ..AddCaptionsOp::default()
        },
        30.0,
        None,
        &DefaultTextMeasurer,
    )
    .unwrap();
    assert!(rep_bold.hook.is_some());

    let rep_hl = apply_add_captions(
        &mut doc,
        &AddCaptionsOp {
            scene_id: sid,
            name: Some("hl-subs".into()),
            words: Some(words),
            look: Some("highlight".into()),
            ..AddCaptionsOp::default()
        },
        30.0,
        None,
        &DefaultTextMeasurer,
    )
    .unwrap();
    assert!(rep_hl.phrases.unwrap_or(0) >= 1);
}

#[test]
fn sequence_supports_all_transition_types() {
    let mut doc = create_document();
    let mut scenes = Vec::new();
    for i in 1..=7 {
        let mut s = create_scene_with_id(format!("p{i}"));
        s.name = format!("Part {i}");
        s.width = 1280.0;
        s.height = 720.0;
        s.duration = 3.0;
        scenes.push(s);
    }
    doc.scenes = scenes;

    let transitions = vec![
        TransitionInput::Name("cut".into()),
        TransitionInput::Name("crossfade".into()),
        TransitionInput::Config(TransitionConfig {
            kind: Some("push".into()),
            duration: Some(0.4),
            direction: Some("right".into()),
            ..TransitionConfig::default()
        }),
        TransitionInput::Config(TransitionConfig {
            kind: Some("wipe".into()),
            duration: Some(0.5),
            knobs: BTreeMap::from([("shape".into(), serde_json::json!("iris"))]),
            ..TransitionConfig::default()
        }),
        TransitionInput::Name("zoom".into()),
        TransitionInput::Name("spin".into()),
    ];
    let rep = apply_add_sequence(
        &mut doc,
        &AddSequenceOp {
            scenes: (1..=7).map(|i| format!("p{i}")).collect(),
            transition: None,
            transitions: Some(transitions),
            background: None,
            properties: SequenceSceneProps {
                id: Some("all-trans".into()),
                name: Some("All Transitions".into()),
            },
        },
    )
    .unwrap();
    assert_eq!(rep.parts.len(), 7);
    assert_eq!(rep.transitions.len(), 6);
    assert!(rep.transitions[3].contains("iris"));
    // 7 * 3.0 - (0 + 0.5 + 0.4 + 0.5 + 0.5 + 0.5) = 18.6
    assert!((rep.duration - 18.6).abs() < 1e-3);
}

#[test]
fn auto_mix_plan_levels_voice_sets_music_bed_ducks_and_respects_locks() {
    let (mut doc, sid) = make_doc_with_scene(10.0);
    let voice = make_audio_layer("vo", "Voiceover", "vo.wav", 1.0, 5.0);
    let mut locked_voice = make_audio_layer("vo-locked", "Locked Voice", "vo2.wav", 6.0, 2.0);
    locked_voice
        .extra
        .insert("volumeLocked".into(), serde_json::json!(true));
    let mut music = make_audio_layer("bgm", "Music", "song.mp3", 0.0, 10.0);
    music.volume = 1.0;
    doc.scenes[0].layers.extend([voice, locked_voice, music]);

    let mut voice_lufs = HashMap::new();
    voice_lufs.insert("vo".to_string(), -22.0);
    voice_lufs.insert("vo-locked".to_string(), -24.0);
    let mut music_lufs = HashMap::new();
    music_lufs.insert("bgm".to_string(), -12.0);

    let receipt = crate::auto_mix_plan(
        &mut doc,
        &sid,
        &crate::AutoMixOptions {
            voice_lufs,
            music_lufs,
            locked_layers: std::collections::HashSet::new(),
            speech_spans: HashMap::new(),
            target_voice_lufs: crate::mix::VOICE_TARGET_LUFS,
        },
    )
    .expect("auto_mix_plan succeeds");

    let vo = doc.scenes[0].layers.iter().find(|l| l.id == "vo").unwrap();
    assert_eq!(vo.voice_level, Some(-16.0));
    assert!((vo.voice_lift.unwrap_or(0.0) - 6.0).abs() < 0.2);

    let vo_locked = doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "vo-locked")
        .unwrap();
    assert!(vo_locked.voice_level.is_none());
    assert!(vo_locked.voice_lift.is_none());

    let bgm = doc.scenes[0].layers.iter().find(|l| l.id == "bgm").unwrap();
    assert!(
        bgm.volume < 1.0 && bgm.volume >= crate::mix::DIP_FLOOR,
        "music bed should be lowered under speech, got {}",
        bgm.volume
    );
    assert!(
        receipt.ducked_music.contains(&"bgm".to_string()),
        "music overlapping speech should be ducked"
    );
    assert!(
        bgm.animations
            .iter()
            .any(|a| a.name().contains("Duck") || a.name().contains("duck")),
        "ducking animations should be added to overlapping music"
    );

    // Muted music (volume == 0.0) must stay muted and never clamp up to DIP_FLOOR.
    let (mut muted_doc, msid) = make_doc_with_scene(10.0);
    let m_voice = make_audio_layer("vo", "Voiceover", "vo.wav", 1.0, 4.0);
    let mut m_music = make_audio_layer("bgm-muted", "Music", "song.mp3", 0.0, 10.0);
    m_music.volume = 0.0;
    muted_doc.scenes[0].layers.extend([m_voice, m_music]);
    let mut m_lufs = HashMap::new();
    m_lufs.insert("bgm-muted".to_string(), -10.0);
    let mut locked = std::collections::HashSet::new();
    locked.insert("vo".to_string());
    let mut speech_spans = HashMap::new();
    speech_spans.insert(
        "vo".to_string(),
        vec![TimeSpan {
            start: 1.5,
            end: 3.5,
        }],
    );
    let muted_receipt = crate::auto_mix_plan(
        &mut muted_doc,
        &msid,
        &crate::AutoMixOptions {
            voice_lufs: HashMap::new(),
            music_lufs: m_lufs,
            locked_layers: locked,
            speech_spans,
            target_voice_lufs: crate::mix::VOICE_TARGET_LUFS,
        },
    )
    .expect("auto_mix_plan succeeds on muted music");
    let bgm_muted = muted_doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.id == "bgm-muted")
        .unwrap();
    assert_eq!(bgm_muted.volume, 0.0, "muted music must not be unmuted");
    assert!(muted_receipt.leveled_voices.is_empty());

    // Invalid scene_id returns an error cleanly.
    assert!(crate::auto_mix_plan(&mut doc, "no-such-scene", &Default::default()).is_err());
}

#[test]
fn editorial_sfx_excludes_kenney_game_packs_and_flash_never_picks_laser() {
    use crate::sfx::{is_editorial_sfx_allowed, is_game_pack_sfx_id, kind_words};

    // flash kind words must never map to zap/laser.
    let flash_words = kind_words("flash").expect("flash kind words");
    assert!(
        !flash_words.contains("zap") && !flash_words.contains("laser"),
        "flash search words must not map to zap/laser: {flash_words}"
    );

    // Kenney game-UI and sci-fi SFX IDs are recognized as game packs.
    assert!(is_game_pack_sfx_id("sfx:laser-small-1"));
    assert!(is_game_pack_sfx_id("laser-small-1"));
    assert!(is_game_pack_sfx_id("click-1"));
    assert!(is_game_pack_sfx_id("glitch-2"));
    assert!(!is_game_pack_sfx_id("camera-shutter"));
    assert!(!is_game_pack_sfx_id("air-whoosh"));
    assert!(!is_game_pack_sfx_id("cinematic-flash-boom"));

    // Automatic pick_for_hit skips laser-small-1 even when its centroid is an exact match.
    let raw_cands = vec![
        HitCandidate {
            id: "laser-small-1".to_string(),
            centroid: Some(1000.0),
        },
        HitCandidate {
            id: "sfx:laser-small-2".to_string(),
            centroid: Some(1000.0),
        },
        HitCandidate {
            id: "cinematic-flash-boom".to_string(),
            centroid: Some(420.0),
        },
    ];
    let picked = pick_for_hit(&raw_cands, 1000.0, &HashMap::new(), None, 2).unwrap();
    assert_eq!(picked.id, "cinematic-flash-boom");

    // Kenney packs are left out by default, and come back by exact ID or a sci-fi/game tag.
    let allowed = |tags: &[&str]| {
        is_editorial_sfx_allowed(
            "laser-small-1",
            Some("kenney-scifi"),
            Some("sci-fi"),
            None,
            tags,
        )
    };
    assert!(!allowed(&["flash"]));
    assert!(allowed(&["sci-fi"]));

    // Explicit exact ID or sci-fi tag opts back in.
    assert!(is_editorial_sfx_allowed(
        "laser-small-1",
        Some("kenney-scifi"),
        Some("sci-fi"),
        Some("sfx:laser-small-1"),
        &[],
    ));
}

#[test]
fn layered_sfx_choreography_and_echo_out_dsp_delay() {
    use crate::sfx::{SfxChoreographySpec, build_layered_sfx_hit};

    let (mut doc, sid) = make_doc_with_scene(10.0);
    doc.rhythm = Some(Rhythm {
        bpm: 120.0,
        offset: 0.0,
    });
    let song = make_audio_layer("song", "Track", "/media/song.wav", 0.0, 10.0);
    doc.scenes[0].layers.push(song);

    // 1. Multi-layer SFX choreography macro: riser -> Align::Land transient -> sub body + reverb -> room tone.
    let choreo = build_layered_sfx_hit(
        &SfxChoreographySpec {
            id_prefix: "sfx-drop-1".to_string(),
            land_at: 2.01, // snaps cleanly to 30 fps frame boundary (2.0s)
            fps: 30.0,
            transient_src: "/sfx/impact-crack.wav".to_string(),
            transient_peak_offset_s: 0.04,
            transient_duration_s: 0.45,
            riser_src: Some("/sfx/breath-riser.wav".to_string()),
            riser_duration_s: 0.5,
            riser_reverse: false,
            sub_body_src: Some("/sfx/sub-boom.wav".to_string()),
            sub_duration_s: 0.7,
            reverb_tail: Some(kino_schema::ReverbFx {
                mix: 0.35,
                decay_s: 1.4,
                damping: 0.35,
                pre_delay_ms: 12.0,
                room_size: 1.1,
                tail_s: Some(1.6),
            }),
            room_tone_src: Some("/sfx/room-air.wav".to_string()),
            room_tone_span: Some((0.0, 10.0)),
            room_tone_volume: 0.07,
            base_volume: 0.85,
        },
        10.0,
    )
    .expect("build_layered_sfx_hit");

    assert_eq!(choreo.layers.len(), 4);
    assert!((choreo.land_at - 2.0).abs() < 0.02);
    let riser = &choreo.layers[0];
    let transient = &choreo.layers[1];
    let sub = &choreo.layers[2];
    let room = &choreo.layers[3];
    assert_eq!(riser.extra["sfxRole"], "riser");
    assert!((riser.media_start + riser.media_duration - choreo.land_at).abs() < 0.01);
    assert_eq!(transient.extra["sfxRole"], "transient");
    assert_eq!(transient.extra["align"], "land");
    assert!((transient.media_start + 0.04 - choreo.land_at).abs() < 0.01);
    assert!(
        transient
            .audio_fx
            .as_ref()
            .and_then(|fx| fx.reverb)
            .is_some()
    );
    assert_eq!(sub.extra["sfxRole"], "sub-body");
    assert!((sub.media_start - choreo.land_at).abs() < 0.01);
    assert_eq!(room.extra["sfxRole"], "room-tone");
    assert!(room.animations.len() >= 2);

    // 2. song_move echo_out emits a single tempo-synced DSP delay layer instead of duplicate slices.
    let echo_res = apply_song_moves(
        &mut doc,
        &SongMoveOp {
            scene_id: sid.clone(),
            layer_id: Some("song".to_string()),
            auto: false,
            moves: vec![SongMoveSpec {
                r#move: SongMoveKind::EchoOut,
                at: 4.0,
                beats: Some(4.0),
                slice: Some("1/8".to_string()),
                snap: Some(false),
                why: None,
            }],
            actions: Vec::new(),
            fps: Some(30.0),
        },
    )
    .expect("echo_out song move");
    assert_eq!(echo_res.moves.len(), 1);
    let echo_layers: Vec<&Layer> = doc.scenes[0]
        .layers
        .iter()
        .filter(|l| l.id.starts_with("song-echo-"))
        .collect();
    assert_eq!(
        echo_layers.len(),
        1,
        "echo_out should emit a single DSP-delay layer"
    );
    let delay = echo_layers[0]
        .audio_fx
        .as_ref()
        .and_then(|fx| fx.delay)
        .expect("echo_out layer must carry real DelayFx");
    assert!(delay.ping_pong);
    assert_eq!(delay.beats, Some(0.5));
    assert_eq!(delay.bpm, Some(120.0));
    assert!(delay.tail_s.unwrap_or(0.0) >= 0.5);
}

#[test]
fn words_whisper_writes_on_noise_are_not_speech() {
    // What it wrote on trains, wind and traffic, with its own times and probabilities.
    let line = |text: &str, each: f64, p: f64| -> Vec<TranscriptWord> {
        let words = text.split(' ').enumerate();
        words
            .map(|(at, word)| {
                let start = at as f64 * each;
                make_word(word, start, start + each, p)
            })
            .collect()
    };
    let speech = |words: Vec<TranscriptWord>| {
        let mut heard = Transcript {
            words,
            ..Transcript::default()
        };
        let count = heard.words.len();
        heard.doubt_noise();
        assert_eq!(heard.words.len(), count, "cut words are positions here");
        heard.has_speech()
    };
    let good = "I think it's going to be a good one for you.";
    for (text, each, p) in [
        ("Mhm.", 14.96, 0.14),
        ("Yeah.", 1.0, 0.41),
        ("you.", 0.4, 0.25),
        (good, 0.05, 0.37),
        (good, 0.05, 0.94),
        ("[wind howling]", 1.0, 0.9),
        ("[BLANK_AUDIO]", 1.0, 0.9),
    ] {
        assert!(!speech(line(text, each, p)), "{text} {each} {p}");
    }
    for (text, each, p) in [
        (good, 0.2, 0.9),
        ("Stop.", 0.4, 0.5),
        ("Yeah.", 0.4, 0.9),
        ("Bear right a little!", 0.05, 0.7),
    ] {
        assert!(speech(line(text, each, p)), "{text} {each} {p}");
    }
}

#[test]
fn a_made_sound_is_music_only_when_something_says_so() {
    let mut scene = create_scene_with_id("Scene");
    scene.duration = 20.0;
    let mut layer = make_audio_layer("a", "Paper", "/api/media/paper.wav", 0.0, 20.0);
    let long = is_music_layer(&layer, &scene, None, false);
    assert!(long, "a long found sound without words");
    layer
        .extra
        .insert("soundCode".to_string(), serde_json::json!("fn sound() {}"));
    assert!(!is_music_layer(&layer, &scene, Some(false), false));
    assert!(
        !is_music_layer(&layer, &scene, Some(true), false),
        "bites keep a steady beat too"
    );
    layer.name = "Night theme".to_string();
    assert!(is_music_layer(&layer, &scene, Some(false), false));
    layer.role = Some(LayerRole::Sfx);
    assert!(!is_music_layer(&layer, &scene, Some(true), false));

    // Beside a song it is a second song only with the role music.
    layer.name = "what he hits".to_string();
    let song = make_audio_layer("b", "Song", "/api/media/song.mp3", 0.0, 20.0);
    let map = crate::MusicMap {
        name: "map".into(),
        bpm: 120.0,
        seconds: 20.0,
        bar: 2.0,
        phrase: crate::music::PhraseGrid { four: 0, eight: 0 },
        lines: (0..10).map(|i| f64::from(i) * 2.0).collect(),
        energy: vec![50; 20],
        key: None,
        sections: Vec::new(),
        voice: Vec::new(),
        vocals_measured: true,
        chroma: None,
    };
    let maps = HashMap::from([layer.src.clone(), song.src.clone()].map(|src| (src, map.clone())));
    let mut joins = |role: Option<LayerRole>| {
        layer.role = role;
        scene.layers = vec![layer.clone(), song.clone()];
        crate::music::song_joins(&scene, &maps).len()
    };
    assert_eq!(joins(None), 0);
    assert_eq!(joins(Some(LayerRole::Sfx)), 0);
    assert_eq!(joins(Some(LayerRole::Music)), 1);
}

/// A 120 bpm song of 2 s bars with drops at bars 8 and 16, and the document it is fitted in.
fn song_to_fit(end: f64, payoff: f64) -> (kino_schema::Document, FitMusicOp) {
    let section = |kind: &str, bar: usize, weight: f64| SongSection {
        kind: kind.into(),
        at: bar as f64 * 2.0,
        weight: Some(weight),
        bar: Some(bar),
    };
    let shape = SongShape {
        sections: vec![
            section("intro", 0, 0.4),
            section("build", 4, 0.5),
            section("drop", 8, 0.95),
            section("break", 24, 0.5),
            section("drop", 32, 0.9),
        ],
        seams: Vec::new(),
        seconds: Some(100.0),
        whole: true,
        bars: Some(SongBars {
            lines: (0..50).map(|i| f64::from(i) * 2.0).collect(),
            all: vec![-10.0; 50],
            out: Vec::new(),
            hits: Vec::new(),
            last: None,
        }),
        voice: Vec::new(),
        vocals: None,
        chroma: None,
        marks: Vec::new(),
    };
    let analysis = BeatAnalysis {
        version: 1,
        duration: 100.0,
        bpm: Some(120.0),
        alt: None,
        period: Some(0.5),
        beats: (0..200).map(|i| f64::from(i) * 0.5).collect(),
        onsets: Vec::new(),
        confidence: 0.9,
        note: None,
        bar_votes: None,
    };
    let (mut doc, scene_id) = make_doc_with_scene(end);
    let mut song = make_audio_layer("song", "Night Walk", "song.mp3", 0.0, 100.0);
    song.media_source_duration = 100.0;
    doc.scenes[0].layers.push(song);
    let op = FitMusicOp {
        scene_id,
        layer_id: "song".to_string(),
        payoff: Some(payoff),
        turn: None,
        end: None,
        plan: None,
        recut: false,
        drop: None,
        pinned: None,
        shape,
        analysis,
    };
    (doc, op)
}

/// What `check` says against the song's cuts in the document's first scene.
fn cut_defects(doc: &kino_schema::Document, op: &FitMusicOp) -> Vec<crate::music::JoinDefect> {
    let map = build_music_map(&op.shape, "song").expect("map");
    let maps = HashMap::from([("song.mp3".to_string(), map)]);
    let joins = crate::music::song_joins(&doc.scenes[0], &maps);
    joins.iter().flat_map(crate::music::join_defects).collect()
}

#[test]
fn fit_music_names_a_payoff_that_check_passes() {
    // The video ends 9 bars after the drop: the song stops in the middle of a phrase.
    let (mut doc, mut op) = song_to_fit(30.0, 12.0);
    let notes = apply_fit_music(&mut doc, &op).unwrap().notes.unwrap();
    assert_eq!(
        cut_defects(&doc, &op),
        [crate::music::JoinDefect::ExitsOffPhrase]
    );
    let note = (notes.iter())
        .find(|note| note.contains("song_join_defect"))
        .unwrap_or_else(|| panic!("{notes:?}"));
    let offered = note.split("payoff ").nth(1).expect(note);
    let offered: f64 = offered.split(' ').next().unwrap().parse().expect(note);
    op.payoff = Some(offered);
    let again = apply_fit_music(&mut doc, &op).unwrap().notes;
    assert_eq!(cut_defects(&doc, &op), []);
    assert!(!format!("{again:?}").contains("song_join_defect"));
}

#[test]
fn fit_music_takes_a_strong_drop_whose_cut_passes() {
    // The first drop is 2 bars off the song's phrases, so a whole phrase after it ends off them.
    let (mut doc, mut op) = song_to_fit(20.0, 12.0);
    op.shape.sections[2].at = 20.0;
    op.shape.sections[2].bar = Some(10);
    op.shape.sections[3].weight = Some(2.0);
    op.shape.marks = vec![8.0, 24.0, 32.0, 48.0, 72.0, 80.0];
    let receipt = apply_fit_music(&mut doc, &op).unwrap();
    assert_eq!(cut_defects(&doc, &op), [], "{receipt:?}");
    assert_eq!(doc.scenes[0].layers[0].media_offset, 52.0, "{receipt:?}");
    let notes = format!("{:?}", receipt.notes);
    assert!(notes.contains("drop 64 s"), "{notes}");

    // A drop the agent names is kept, and the note says what check will find.
    op.drop = Some(20.0);
    let receipt = apply_fit_music(&mut doc, &op).unwrap();
    assert_eq!(doc.scenes[0].layers[0].media_offset, 8.0, "{receipt:?}");
    let notes = format!("{:?}", receipt.notes);
    assert!(notes.contains("song_join_defect"), "{notes}");
}

#[test]
fn turning_peaks_down_never_churns_the_song() {
    // A song named only by its title and cut in pieces under half the scene, and long loud
    // sounds over it.
    let mut scene = create_scene_with_id("mix");
    scene.duration = 60.0;
    scene.layers = vec![make_audio_layer(
        "song",
        "Night Walk",
        "song.mp3",
        0.0,
        20.0,
    )];
    let mut places = Vec::new();
    for at in [2.0, 6.0, 10.0, 14.0] {
        let id = format!("sfx-{at}");
        let sound = make_audio_layer(&id, &format!("Hit {at}"), "hit.wav", at, 2.0);
        scene.layers.push(sound);
        let clip = |layer_id: &str, peak: f64| PeakPlayingClip {
            layer_id: layer_id.into(),
            name: None,
            peak_dbfs: Some(peak),
        };
        places.push(PeakPlace {
            at,
            from: at,
            to: at + 1.9,
            factor: 0.632,
            over_db: 4.0,
            peak_dbtp: Some(2.7),
            rest_dbfs: Vec::new(),
            playing: vec![clip("song", -4.44), clip(&id, -3.0)],
        });
    }
    let song_changed = |plan: &crate::peak_trim::PeakTrimsResult| {
        (plan.ops.iter()).any(|op| op["layerId"] == "song")
    };
    let one = crate::peak_trim::peak_trims(&scene, &places[..1]);
    let all = crate::peak_trim::peak_trims(&scene, &places);
    assert!(song_changed(&one), "one dip is fine: {:?}", one.fixed);
    assert!(!song_changed(&all), "{:?}", all.fixed);
    // The sounds give way instead, at every place, and the receipt names only them.
    assert_eq!(all.trimmed.len(), 4, "{all:?}");
    assert!(!format!("{:?}{:?}", all.fixed, all.trimmed).contains("Night Walk"));
}
