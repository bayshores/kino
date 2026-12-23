use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::creative::{edit_kind, kind_faces};
use crate::deck::{DealOptions, TECHNIQUES, deal_deck, deck_line, project_seed};
use crate::draw::{
    DOODLE_KINDS, DoodleOptions, DrawPoint, HatchOptions, PenOptions, PenSample, SplatterOptions,
    doodle_path, hatch_path, pen_path, splatter_path,
};
use crate::formats::{
    FORMATS, NAMED_SLOTS, dimensions_for_format, parse_format, parse_slot, recommended_hold,
    safe_area, slot_box,
};
use crate::looks::{LOOK_NAMES, STYLE_POOL_NAMES, look_of};

#[test]
fn all_4_formats_safe_zones_and_slots() {
    assert_eq!(FORMATS.len(), 4);
    for f in FORMATS {
        let parsed = parse_format(Some(f.id)).expect("preset format parses");
        assert_eq!(parsed.width, f.width);
        assert_eq!(parsed.height, f.height);
        let safe = safe_area(f.width as f64, f.height as f64);
        assert!(safe.width > 0.0 && safe.height > 0.0);
        assert!(safe.right() <= f.width as f64);
        assert!(safe.bottom() <= f.height as f64);
    }
    assert_eq!(parse_format(Some("16:9")).unwrap().id, "1920x1080");
    assert_eq!(parse_format(Some("9:16")).unwrap().id, "1080x1920");
    assert_eq!(parse_format(Some("1:1")).unwrap().id, "1080x1080");
    assert_eq!(parse_format(Some("4:5")).unwrap().id, "1080x1350");
    assert_eq!(parse_format(Some("800x600")).unwrap().width, 800);
    assert_eq!(
        dimensions_for_format("16:9", "1080p").unwrap(),
        (1920, 1080)
    );
    assert_eq!(dimensions_for_format("9:16", "720p").unwrap(), (720, 1280));

    for (name, _) in NAMED_SLOTS {
        let r = parse_slot(name).expect("named slot parses");
        assert!(r.col0 <= r.col1 && r.row0 <= r.row1);
        let b = slot_box(1920.0, 1080.0, name, 24.0).expect("slot_box succeeds");
        assert!(b.width > 0.0 && b.height > 0.0);
    }
    assert!(recommended_hold("Save 40% every month") > recommended_hold("Hello world"));
    assert!(parse_format(Some("not-a-format")).is_err());
}

#[test]
fn all_5_looks_have_zero_eyebrow_labels() {
    assert_eq!(LOOK_NAMES.len(), 5);
    for look in LOOK_NAMES {
        let spec = look_of(Some(look)).expect("look resolves");
        assert!(
            !spec.eyebrow_labels,
            "look {look} must never enable eyebrow labels"
        );
    }
    assert!(look_of(Some("nonexistent-look")).is_err());
}

#[test]
fn a_deal_has_no_shared_material_and_kinds_pick_faces() {
    assert_eq!(TECHNIQUES.len(), 16);
    assert_eq!(project_seed("demo-proj"), 6551);
    let deck = deal_deck(&DealOptions {
        seed: project_seed("project-alpha"),
        count: 3,
        prefer_tags: vec!["clean".to_string()],
        exclude_ids: vec![],
        max_loud: Some(1),
    });
    assert_eq!(deck.cards.len(), 3);
    assert!(deck_line(&deck).contains("Deck #"));
    let materials: BTreeSet<_> = deck.cards.iter().map(|c| c.material).collect();
    assert_eq!(materials.len(), 3, "no two cards share material");

    assert_eq!(edit_kind("a lyric video cut to the beat"), Some("lyric"));
    assert_eq!(edit_kind("metrics dashboard chart"), None);
    // seedOf("") is 0x811c9dc5, odd: the second pair.
    assert_eq!(kind_faces("product", "").unwrap().1.display.family, "Syne");
    assert!(kind_faces("editorial", "").is_none());
}

#[test]
fn procedural_drawing_ops_are_deterministic_and_valid() {
    for kind in DOODLE_KINDS {
        let opts = DoodleOptions {
            kind: kind.to_string(),
            width: 240.0,
            height: 80.0,
            seed: 42,
            roughness: 1.0,
            passes: 1,
        };
        let p1 = doodle_path(&opts);
        let p2 = doodle_path(&opts);
        assert_eq!(p1, p2, "doodle {kind} must be deterministic");
        assert!(
            p1.starts_with('M'),
            "doodle {kind} must emit valid SVG path"
        );
    }

    // Pen
    let samples = vec![
        PenSample {
            x: 0.0,
            y: 0.0,
            pressure: 0.5,
        },
        PenSample {
            x: 40.0,
            y: 12.0,
            pressure: 0.8,
        },
        PenSample {
            x: 90.0,
            y: 24.0,
            pressure: 0.9,
        },
        PenSample {
            x: 140.0,
            y: 18.0,
            pressure: 0.4,
        },
    ];
    let pen = pen_path(&samples, &PenOptions::default());
    assert!(pen.starts_with('M') && pen.ends_with('Z'));

    // Hatch
    let poly = vec![
        DrawPoint::new(0.0, 0.0),
        DrawPoint::new(120.0, 0.0),
        DrawPoint::new(120.0, 80.0),
        DrawPoint::new(0.0, 80.0),
    ];
    let hatch = hatch_path(
        &poly,
        &HatchOptions {
            cross: true,
            seed: 9,
            ..Default::default()
        },
    );
    assert!(hatch.starts_with('M'));
    assert_eq!(
        hatch,
        hatch_path(
            &poly,
            &HatchOptions {
                cross: true,
                seed: 9,
                ..Default::default()
            }
        )
    );

    // Splatter
    let sp1 = splatter_path(&SplatterOptions {
        seed: 12,
        ..Default::default()
    });
    let sp2 = splatter_path(&SplatterOptions {
        seed: 12,
        ..Default::default()
    });
    assert_eq!(sp1, sp2);
    assert!(sp1.starts_with('M'));
}

#[test]
fn expanded_looks_resolve_and_seeds_vary_a_video_format() {
    assert!(STYLE_POOL_NAMES.len() >= 10);
    for name in STYLE_POOL_NAMES {
        let spec = look_of(Some(name)).expect("look resolves in looks.rs");
        assert!(!spec.eyebrow_labels);
        let s = crate::scene::style::look_named(name).expect("look resolves in scene::style");
        assert_eq!(s.name, name);
    }

    // Video format expansion supports seeded look/feel variation when not explicitly specified.
    let slots = crate::scene::values::object(json!({
        "name": "Orbit",
        "hook": "Build videos in code.",
        "product": "hero.png",
        "words": ["Fast", "Local", "Clean"],
        "cta": "Try Orbit",
    }));
    let a = crate::scene::video_formats::expand_video_format_with_options(
        "social-promo",
        &slots,
        None,
        None,
        None,
        Some(1),
        None,
        &[],
    )
    .unwrap();
    let b = crate::scene::video_formats::expand_video_format_with_options(
        "social-promo",
        &slots,
        None,
        None,
        None,
        Some(9),
        None,
        &[],
    )
    .unwrap();
    assert!(a.compose["look"] != b.compose["look"] || a.compose["feel"] != b.compose["feel"]);
}

#[test]
fn footage_plan_layout_defaults_to_full_frame_cover_not_blur_fill_card() {
    use crate::footage_plan::input::Clip;
    use crate::footage_plan::layout::{Partner, Salient, shot_layout as plan_shot_layout};

    // Landscape clip placed into portrait frame should default to full-frame fill (radius 0),
    // never a floating rounded-corner blur-fill card.
    let clip = Clip::read(&json!({
        "width": 1920,
        "height": 1080,
        "kind": "camera",
        "name": "wide.mp4",
    }));
    let salient = Salient {
        center: [0.65, 0.4],
        bx: [0.55, 0.2, 0.2, 0.4],
    };
    let layout = plan_shot_layout(
        &clip,
        (1080.0, 1920.0),
        None,
        None,
        Some(salient),
        None,
        0,
        1.0,
        false,
    );
    assert_eq!(layout.kind, "fill");
    assert_eq!(
        layout
            .json
            .get("radius")
            .map(|v| v.to_value())
            .and_then(|v| v.as_f64()),
        Some(0.0)
    );
    assert!(layout.json.get("backdrop").is_none());

    // Screen recording with an explicit camera partner keeps screen-over opt-in working.
    let screen = Clip::read(&json!({
        "width": 1920,
        "height": 1080,
        "kind": "screen",
        "name": "demo.mp4",
    }));
    let partner = Partner {
        width: 1920.0,
        height: 1080.0,
        focus: Some([0.5, 0.4]),
    };
    let over = plan_shot_layout(
        &screen,
        (1920.0, 1080.0),
        None,
        None,
        None,
        Some(&partner),
        1,
        1.0,
        false,
    );
    assert_eq!(over.kind, "screen-over");
}

#[test]
fn compose_scene_auto_stretches_and_auto_promotes_hero_and_snaps_to_cues() {
    use crate::scene::compose::{ComposeOptions, ComposeTiming, compose_scene_with_timing};
    use crate::scene::values::{Fields, object};

    let fonts = kino_text::FontRegistry::with_bundled();
    let media_fn = |_: &str| Err(crate::BlocksError::InvalidInput("no media".into()));
    let options = ComposeOptions {
        fonts: &fonts,
        media: &media_fn,
        brand: None,
        faces: None,
        logo: None,
        scene_id: "s1",
        taken: Default::default(),
        suffix: "",
        renumber: false,
        reduced: false,
        own_roles: Default::default(),
    };

    // Promo with NO explicit hero beat, NO feature-callout, dur too short, and total too short:
    // should auto-stretch and auto-promote a hero beat instead of refusing.
    let input = object(json!({
        "type": "promo",
        "format": "1920x1080",
        "duration": 2.0,
        "beats": [
            { "recipe": "logo-sting", "text": "Orbit", "dur": 0.6 },
            { "recipe": "headline-reveal", "text": "Edit videos with code", "dur": 0.6 },
        ]
    }));
    let rhythm = kino_schema::Rhythm {
        bpm: 120.0,
        offset: 0.0,
    };
    let cues = vec![kino_schema::Cue {
        name: "hit".to_string(),
        time: 2.0,
        kind: kino_schema::CueKind::Marker,
        layer: None,
        media: None,
        weight: None,
        band: None,
        rank: None,
        downbeat: None,
        fitted: None,
        extra: BTreeMap::new(),
    }];
    let made = compose_scene_with_timing(
        &input,
        &options,
        ComposeTiming {
            rhythm: Some(&rhythm),
            cues: &cues,
        },
    )
    .expect("compose_scene should auto-repair instead of refusing");

    assert!(made.duration > 2.0, "expected duration auto-stretch");
    assert!(
        made.notes.iter().any(|n| n.contains("stretched")),
        "expected stretch note, got {:?}",
        made.notes
    );
    assert!(
        made.notes.iter().any(|n| n.contains("promoted to hero")),
        "expected hero promotion note, got {:?}",
        made.notes
    );
    assert!(
        made.layers.iter().any(|l| l.string("role") == "hero"),
        "expected at least one layer promoted to role=hero"
    );

    // Direct check of beat/cue boundary snapping helper.
    let mut bounds = vec![0.0, 2.18, 4.0];
    let delays = crate::scene::compose::snap_bounds_to_hits(
        &mut bounds,
        4.0,
        Some(&rhythm),
        &cues,
        30.0,
        &[1.0, 1.0],
    );
    assert!(
        (bounds[1] - 2.0).abs() < 1e-3,
        "boundary should snap to cue at 2.0 s, got {}",
        bounds[1]
    );
    assert!(delays[1] <= 0.35 && delays[1] >= 0.0);
}

#[test]
fn rhythm_arc_varies_every_consecutive_two_bar_phrase_deterministically() {
    use crate::footage_plan::pace::{RhythmArcInput, Section, phrase_plan, solve_rhythm_arc};

    let beat_times: Vec<f64> = (0..=48).map(|i| i as f64 * 0.5).collect();
    let sections = vec![
        Section {
            from: 0.0,
            to: 8.0,
            kind: "intro".into(),
            energy: 0.2,
            smooth: true,
            beats: [4.0, 8.0],
            starts: true,
        },
        Section {
            from: 8.0,
            to: 16.0,
            kind: "drop".into(),
            energy: 0.9,
            smooth: false,
            beats: [1.0, 2.0],
            starts: true,
        },
        Section {
            from: 16.0,
            to: 24.0,
            kind: "verse".into(),
            energy: 0.5,
            smooth: false,
            beats: [2.0, 4.0],
            starts: true,
        },
    ];
    let input = RhythmArcInput {
        pace: "promo",
        total_beats: 48,
        beats_per_bar: 4,
        beat_times: &beat_times,
        onsets: &[8.0, 8.15, 8.3, 8.5, 8.75, 9.0, 9.25, 9.5, 9.75],
        sections: &sections,
        seed: 42,
    };
    let a = solve_rhythm_arc(&input);
    let b = solve_rhythm_arc(&input);
    assert_eq!(a, b, "rhythm arc must be deterministic per seed");
    assert!(a.len() >= 6, "expected 2-bar phrases across 48 beats");
    for w in a.windows(2) {
        assert_ne!(
            w[0].beats, w[1].beats,
            "consecutive 2-bar phrases must not share inter-cut spacing: {a:?}"
        );
    }

    let default_arc = phrase_plan("promo", 40);
    assert!(default_arc.len() >= 5);
    for w in default_arc.windows(2) {
        assert_ne!(w[0].beats, w[1].beats);
    }

    let vel_arc = phrase_plan("velocity", 40);
    assert!(vel_arc.len() >= 5);
    for p in &vel_arc {
        assert!(p.beats <= 3.0, "velocity arc should stay <= 3 beats: {p:?}");
    }
    for w in vel_arc.windows(2) {
        assert_ne!(w[0].beats, w[1].beats);
    }
}

#[test]
fn footage_ops_uses_song_fitted_fades_and_opt_out_sound_design() {
    let empty_clips = serde_json::Map::new();
    let plan = json!({
        "width": 1920,
        "height": 1080,
        "fps": 30,
        "duration": 12.0,
        "bpm": 120.0,
        "shots": [
            { "n": 1, "src": "a.mp4", "start": 0.0, "dur": 12.0, "in": 0.0, "duration": 12.0,
              "layout": { "kind": "fill", "main": { "x": 0, "y": 0, "width": 1920, "height": 1080 } } }
        ],
        "music": { "src": "song.mp3", "start": 0.0, "offset": 0.0, "duration": 20.0, "volume": 0.8 },
        "hits": [
            { "at": 0.0, "weight": 0.99 },
            { "at": 6.0, "weight": 0.95 },
            { "at": 2.0, "weight": 0.7 }
        ],
        "sfx": [{ "src": "whoosh.wav", "kind": "whoosh" }],
    });
    let ops = crate::footage_plan::footage_ops(&plan, &empty_clips, None);
    let music_op = ops
        .iter()
        .find(|o| o.get("name").and_then(|v| v.as_str()) == Some("music"))
        .expect("music layer op");
    let anims = music_op["animations"].as_array().unwrap();
    let fade_in = anims[0]["duration"].as_f64().unwrap();
    let fade_out = anims[1]["duration"].as_f64().unwrap();
    let fade_out_ease = anims[1]["easing"].as_str().unwrap();
    assert!(
        fade_in.is_finite() && (0.05..=0.5).contains(&fade_in),
        "fade_in out of song-fitted bounds: {fade_in}"
    );
    assert!(
        fade_out.is_finite() && (0.25..=1.2).contains(&fade_out),
        "fade_out out of song-fitted bounds: {fade_out}"
    );
    assert!(
        matches!(fade_out_ease, "quart-out" | "ease-in"),
        "unexpected fade_out easing: {fade_out_ease}"
    );
    assert!(
        ops.iter()
            .any(|o| o.get("op").and_then(|v| v.as_str()) == Some("place_sounds")),
        "expected place_sounds when real sfx and strong hits are present"
    );
    // song_move must pick the strongest non-opening peak hit (6.0 s), never t = 0.0.
    let song_move = ops
        .iter()
        .find(|o| o.get("op").and_then(|v| v.as_str()) == Some("song_move"))
        .expect("expected song_move on peak hit");
    assert_eq!(song_move["at"].as_f64(), Some(6.0));

    // (a) Real SFX present + soundDesign: false must suppress place_sounds and song_move.
    let opt_out_plan = json!({
        "width": 1920,
        "height": 1080,
        "fps": 30,
        "duration": 12.0,
        "bpm": 120.0,
        "shots": [
            { "n": 1, "src": "a.mp4", "start": 0.0, "dur": 12.0, "in": 0.0, "duration": 12.0,
              "layout": { "kind": "fill", "main": { "x": 0, "y": 0, "width": 1920, "height": 1080 } } }
        ],
        "music": { "src": "song.mp3", "start": 0.0, "offset": 0.0, "duration": 20.0, "volume": 0.8 },
        "hits": [{ "at": 4.0, "weight": 0.9 }],
        "sfx": [{ "src": "whoosh.wav", "kind": "whoosh" }],
        "soundDesign": false,
    });
    let opt_out_ops = crate::footage_plan::footage_ops(&opt_out_plan, &empty_clips, None);
    assert!(
        !opt_out_ops
            .iter()
            .any(|o| o.get("op").and_then(|v| v.as_str()) == Some("place_sounds"))
    );
    assert!(
        !opt_out_ops
            .iter()
            .any(|o| o.get("op").and_then(|v| v.as_str()) == Some("song_move"))
    );

    // (b) No SFX assets + default soundDesign must not invent fake place_sounds ops.
    let no_sfx_plan = json!({
        "width": 1920,
        "height": 1080,
        "fps": 30,
        "duration": 12.0,
        "bpm": 120.0,
        "shots": [
            { "n": 1, "src": "a.mp4", "start": 0.0, "dur": 12.0, "in": 0.0, "duration": 12.0,
              "layout": { "kind": "fill", "main": { "x": 0, "y": 0, "width": 1920, "height": 1080 } } }
        ],
        "music": { "src": "song.mp3", "start": 0.0, "offset": 0.0, "duration": 20.0, "volume": 0.8 },
        "hits": [{ "at": 4.0, "weight": 0.9 }],
    });
    let no_sfx_ops = crate::footage_plan::footage_ops(&no_sfx_plan, &empty_clips, None);
    assert!(
        !no_sfx_ops
            .iter()
            .any(|o| o.get("op").and_then(|v| v.as_str()) == Some("place_sounds"))
    );

    // Omitted music.volume defaults to a finite numeric volume (never JSON null).
    let no_vol_plan = json!({
        "width": 1920,
        "height": 1080,
        "fps": 30,
        "duration": 10.0,
        "bpm": 120.0,
        "shots": [
            { "n": 1, "src": "a.mp4", "start": 0.0, "dur": 10.0, "in": 0.0, "duration": 10.0,
              "layout": { "kind": "fill", "main": { "x": 0, "y": 0, "width": 1920, "height": 1080 } } }
        ],
        "music": { "src": "song.mp3", "start": 0.0, "offset": 0.0, "duration": 20.0 },
    });
    let no_vol_ops = crate::footage_plan::footage_ops(&no_vol_plan, &empty_clips, None);
    let no_vol_music = no_vol_ops
        .iter()
        .find(|o| o.get("name").and_then(|v| v.as_str()) == Some("music"))
        .unwrap();
    assert_eq!(no_vol_music["properties"]["volume"].as_f64(), Some(1.0));
    assert_eq!(
        no_vol_music["animations"][0]["to"]["volume"].as_f64(),
        Some(1.0)
    );
    assert_eq!(
        no_vol_music["animations"][1]["from"]["volume"].as_f64(),
        Some(1.0)
    );

    // offset >= source duration produces mediaDuration == 0 and no zero/negative fades.
    let past_end_plan = json!({
        "width": 1920,
        "height": 1080,
        "fps": 30,
        "duration": 10.0,
        "bpm": 120.0,
        "shots": [
            { "n": 1, "src": "a.mp4", "start": 0.0, "dur": 10.0, "in": 0.0, "duration": 10.0,
              "layout": { "kind": "fill", "main": { "x": 0, "y": 0, "width": 1920, "height": 1080 } } }
        ],
        "music": { "src": "song.mp3", "start": 0.0, "offset": 25.0, "duration": 20.0, "volume": 0.8 },
    });
    let past_end_ops = crate::footage_plan::footage_ops(&past_end_plan, &empty_clips, None);
    let past_end_music = past_end_ops
        .iter()
        .find(|o| o.get("name").and_then(|v| v.as_str()) == Some("music"))
        .unwrap();
    assert_eq!(
        past_end_music["properties"]["mediaDuration"].as_f64(),
        Some(0.0)
    );
    assert!(past_end_music["animations"].as_array().unwrap().is_empty());
}

#[test]
fn optical_transitions_overlap_and_apply_edge_fill_protection() {
    use crate::scene::build::Media;
    use crate::scene::compose::{ComposeOptions, compose_scene};
    use crate::scene::style::contrast_ratio;
    use crate::scene::transitions::TRANSITIONS;
    use kino_text::FontRegistry;

    let fonts = FontRegistry::with_bundled();
    let no_media = |_name: &str| -> Result<Media, crate::BlocksError> {
        Err(crate::BlocksError::Recipe("no media".into()))
    };
    let opts = ComposeOptions {
        fonts: &fonts,
        media: &no_media,
        brand: None,
        faces: None,
        logo: None,
        scene_id: "opt",
        taken: Default::default(),
        suffix: "",
        renumber: false,
        reduced: false,
        own_roles: Default::default(),
    };

    // Catalog exposes legacy + all Phase 2 optical transitions.
    for expected in [
        "cut-on-motion",
        "push",
        "mask-wipe",
        "whip-pan",
        "whip-zoom",
        "whip-spin",
        "subject-matte-wipe",
        "clock-wipe",
        "diamond-wipe",
        "barn-wipe",
        "film-burn",
        "light-leak",
        "match-motion",
    ] {
        assert!(
            TRANSITIONS.iter().any(|(name, _)| *name == expected),
            "missing transition {expected}"
        );
    }

    // 1. Overlapping whip-pan / whip-zoom / whip-spin with edge-fill mirror + blur + fringe.
    for (transition, blur_key) in [
        ("whip-pan", "directional-blur"),
        ("whip-zoom", "zoom-blur"),
        ("whip-spin", "spin-blur"),
    ] {
        let input = json!({
            "look": "daylight",
            "beats": [
                { "recipe": "headline-reveal", "copy": "First beat", "id": "b1" },
                { "recipe": "headline-reveal", "copy": "Second beat", "id": "b2", "transition": transition }
            ]
        });
        let composed = compose_scene(input.as_object().unwrap(), &opts)
            .unwrap_or_else(|e| panic!("{transition} failed: {e}"));
        let at = composed.beats[1].start;
        let b1_layers: Vec<_> = composed
            .layers
            .iter()
            .filter(|l| l["id"].as_str().unwrap_or("").starts_with("b1"))
            .collect();
        let b2_layers: Vec<_> = composed
            .layers
            .iter()
            .filter(|l| l["id"].as_str().unwrap_or("").starts_with("b2"))
            .collect();
        assert!(!b1_layers.is_empty() && !b2_layers.is_empty());

        // True overlap: outgoing continues past `at` and incoming starts before `at`.
        let out_end = b1_layers
            .iter()
            .flat_map(|l| l["animations"].as_array().into_iter().flatten())
            .filter(|a| a["kind"] == "out")
            .map(|a| a["start"].as_f64().unwrap() + a["duration"].as_f64().unwrap())
            .fold(0.0_f64, f64::max);
        let in_start = b2_layers
            .iter()
            .flat_map(|l| l["animations"].as_array().into_iter().flatten())
            .filter(|a| a["kind"] == "in")
            .map(|a| a["start"].as_f64().unwrap())
            .fold(f64::INFINITY, f64::min);
        assert!(
            out_end > at + 0.01 && in_start < at - 0.01,
            "{transition} must overlap boundary at={at} (out_end={out_end}, in_start={in_start})"
        );

        // Edge-fill mirror protection + velocity blur + subtle chromatic fringe on both sides.
        for (side, group) in [("outgoing", &b1_layers), ("incoming", &b2_layers)] {
            let anims: Vec<&Value> = group
                .iter()
                .flat_map(|l| l["animations"].as_array().into_iter().flatten())
                .collect();
            assert!(
                anims
                    .iter()
                    .any(|a| { a["effect"] == "edge-fill" && a["to"]["mode"] == "mirror" }),
                "{transition} {side} missing mirror edge-fill protection"
            );
            assert!(
                anims.iter().any(|a| a["effect"] == blur_key),
                "{transition} {side} missing {blur_key}"
            );
            assert!(
                anims.iter().any(|a| a["effect"] == "rgb-shift"),
                "{transition} {side} missing chromatic fringe"
            );
        }

        // No extra opaque wipe bar rectangles added.
        assert!(
            !composed
                .layers
                .iter()
                .any(|l| l["name"].as_str() == Some("Wipe bar")),
            "{transition} must not emit flat wipe bar"
        );
    }

    // 2. Feathered GPU general wipes (subject-matte-wipe, clock-wipe, diamond-wipe, barn-wipe):
    //    overlapping windows, glowing optical edge, zero flat cover rectangle.
    for (transition, shape) in [
        ("subject-matte-wipe", "iris"),
        ("clock-wipe", "clock"),
        ("diamond-wipe", "diamond"),
        ("barn-wipe", "barn"),
    ] {
        let input = json!({
            "look": "paper",
            "beats": [
                { "recipe": "headline-reveal", "copy": "Paper one", "id": "w1" },
                { "recipe": "headline-reveal", "copy": "Paper two", "id": "w2", "transition": transition }
            ]
        });
        let composed = compose_scene(input.as_object().unwrap(), &opts).unwrap();
        let has_reveal = composed
            .layers
            .iter()
            .filter(|l| l["id"].as_str().unwrap_or("").starts_with("w2"))
            .flat_map(|l| l["animations"].as_array().into_iter().flatten())
            .any(|a| {
                a["to"]["reveal"]["shape"] == shape
                    && a["to"]["reveal"]["edgeWidth"].as_f64().unwrap_or(0.0) > 0.0
                    && a["to"]["reveal"]["softness"].as_f64().unwrap_or(0.0) > 0.0
            });
        assert!(
            has_reveal,
            "{transition} missing GPU general reveal shape={shape}"
        );
        assert!(
            !composed
                .layers
                .iter()
                .any(|l| l["name"].as_str() == Some("Wipe bar")),
            "{transition} must not emit flat opaque Wipe bar"
        );
    }

    // 3. Film-burn & light-leak in compose emit optical effects directly with zero flat rectangles.
    for (transition, fx) in [("film-burn", "film-burn"), ("light-leak", "light-leaks")] {
        let input = json!({
            "look": "linen",
            "beats": [
                { "recipe": "headline-reveal", "copy": "Scene A", "id": "fb1" },
                { "recipe": "headline-reveal", "copy": "Scene B", "id": "fb2", "transition": transition }
            ]
        });
        let composed = compose_scene(input.as_object().unwrap(), &opts).unwrap();
        let all_anims: Vec<&Value> = composed
            .layers
            .iter()
            .flat_map(|l| l["animations"].as_array().into_iter().flatten())
            .collect();
        assert!(all_anims.iter().any(|a| a["effect"] == fx));
        assert!(all_anims.iter().any(|a| a["effect"] == "color-grade"));
        assert!(all_anims.iter().any(|a| a["effect"] == "glow"));
        assert!(
            !composed.layers.iter().any(|l| {
                l.get("recipe")
                    .and_then(|r| r.get("name"))
                    .and_then(Value::as_str)
                    == Some(transition)
            }),
            "{transition} must not add flat cover rectangle layer"
        );
    }

    // 4. Match-motion zero-frame velocity & scale continuity cut.
    let mm_input = json!({
        "look": "cobalt",
        "beats": [
            { "recipe": "headline-reveal", "copy": "Momentum in", "id": "m1" },
            { "recipe": "headline-reveal", "copy": "Momentum out", "id": "m2", "transition": "match-motion" }
        ]
    });
    let mm = compose_scene(mm_input.as_object().unwrap(), &opts).unwrap();
    let mm_at = mm.beats[1].start;
    let m1_hide = mm
        .layers
        .iter()
        .filter(|l| l["id"].as_str().unwrap_or("").starts_with("m1"))
        .flat_map(|l| l["animations"].as_array().into_iter().flatten())
        .find(|a| a["kind"] == "hide")
        .expect("m1 hides at cut");
    assert!((m1_hide["start"].as_f64().unwrap() - mm_at).abs() < 0.002);
    let m2_in = mm
        .layers
        .iter()
        .filter(|l| l["id"].as_str().unwrap_or("").starts_with("m2"))
        .flat_map(|l| l["animations"].as_array().into_iter().flatten())
        .find(|a| a["kind"] == "in")
        .expect("m2 enters at cut");
    assert!((m2_in["start"].as_f64().unwrap() - mm_at).abs() < 0.002);
    assert!(m2_in["from"]["scaleX"].as_f64().unwrap_or(1.0) < 1.0);

    // 5. High-contrast guard when a light brand bg overrides a dark look (and vice versa).
    let light_brand = json!({ "name": "Studio", "colors": { "bg": "#F6F1E7" } });
    let contrast_opts = ComposeOptions {
        brand: Some(&light_brand),
        ..opts
    };
    let light_scene = compose_scene(
        json!({
            "look": "crisp",
            "beats": [{ "recipe": "headline-reveal", "copy": "Readable light world" }]
        })
        .as_object()
        .unwrap(),
        &contrast_opts,
    )
    .unwrap();
    assert_eq!(light_scene.background, "#F6F1E7");
    let text_fill = light_scene.style.paint("text");
    assert!(kino_schema::color::hex_rgba(text_fill).is_some());
    assert!(
        contrast_ratio("#F6F1E7", text_fill).unwrap() >= 4.5,
        "text fill {text_fill} must have WCAG >= 4.5 contrast against light bg #F6F1E7"
    );
}

/// A recipe measures a text with the same reading of its fields as the picture.
#[test]
fn a_scene_measures_text_as_it_is_drawn() {
    use crate::scene::build::layout_input;
    use crate::scene::values::create_layer;

    let layer = create_layer(
        kino_schema::LayerType::Text,
        json!({ "text": "WIDE", "textCase": "lower", "tabularNumbers": true, "letterSpacing": 2 }),
    );
    let drawn: kino_schema::Layer =
        serde_json::from_value(serde_json::Value::Object(layer.clone())).unwrap();
    let mut drawn = kino_anim::layer_to_text_style(&drawn);
    drawn.text_resize = kino_text::TextResize::Height;
    assert_eq!(layout_input(&layer).unwrap(), drawn);
}

/// `#fff` is white and `#f80` is orange wherever a scene takes a color apart.
#[test]
fn a_three_digit_color_reads_like_its_long_form() {
    use crate::scene::moves::{backdrop, kit, split};
    use crate::scene::style::contrast_ratio;

    assert_eq!(contrast_ratio("#fff", "#000"), Some(21.0));
    assert_eq!(kit::contrast("#fff", "#000"), 21.0);
    assert_eq!(
        kit::mix("#f80", "#fff", 0.5),
        kit::mix("#ff8800", "#ffffff", 0.5)
    );
    assert_eq!(
        backdrop::hex_to_hsl("#f80"),
        backdrop::hex_to_hsl("#ff8800")
    );
    let (short, long) = (
        split::field_tone("#f80", true),
        split::field_tone("#ff8800", true),
    );
    assert_eq!(short["shadowColor"], long["shadowColor"]);
}

#[test]
fn moves_optical_transitions_eliminate_flat_rectangles_and_add_edge_fill() {
    use crate::scene::build::Media;
    use crate::scene::moves::fields::read_input;
    use crate::scene::moves::runner::{Align, Facts, MoveOptions};
    use crate::scene::moves::stage::MoveScene;
    use crate::scene::moves::{run_named, sheet_named};
    use crate::scene::style::{Frame, style_with};
    use crate::scene::values::create_layer;
    use kino_schema::LayerType;
    use kino_text::FontRegistry;

    let frame = Frame {
        width: 1920.0,
        height: 1080.0,
    };
    let style = style_with("daylight", None, frame, None, None).unwrap();
    let fonts = FontRegistry::with_bundled();
    let scene = MoveScene {
        width: 1920.0,
        height: 1080.0,
        duration: 6.0,
        layers: vec![
            create_layer(
                LayerType::Image,
                json!({ "id": "shot-a", "name": "shot-a", "src": "/a.png", "x": 0.0, "y": 0.0, "width": 1920.0, "height": 1080.0 }),
            ),
            create_layer(
                LayerType::Image,
                json!({ "id": "shot-b", "name": "shot-b", "src": "/b.png", "x": 0.0, "y": 0.0, "width": 1920.0, "height": 1080.0 }),
            ),
        ],
        moves: Vec::new(),
    };
    let no_media = |_name: &str| -> Result<Media, crate::BlocksError> {
        Err(crate::BlocksError::Recipe("none".into()))
    };
    let facts = Facts::default();

    let run = |name: &str, raw: Value| {
        let sheet = sheet_named(name).unwrap_or_else(|| panic!("missing sheet for {name}"));
        let parsed = read_input(sheet, raw.as_object().unwrap()).unwrap();
        run_named(
            name,
            &MoveOptions {
                id: "t1",
                input: &parsed,
                scene: &scene,
                style: &style,
                fonts: &fonts,
                start: 1.5,
                align: Align::Center,
                dur: None,
                media: &no_media,
                logo: None,
                reduced: false,
                seed: 3.0,
                brand_fonts: false,
                fps: 30.0,
                facts: &facts,
            },
        )
        .unwrap_or_else(|e| panic!("move {name} failed: {e}"))
    };

    // 1. light-leak & film-burn emit ZERO flat colored rectangles/ellipses, using real optical
    //    effects (light-leaks / film-burn + color-grade + glow) with overlapping cross-blend.
    for (name, fx) in [("light-leak", "light-leaks"), ("film-burn", "film-burn")] {
        let made = run(
            name,
            json!({ "from": "shot-a", "to": "shot-b", "side": "left" }),
        );
        assert!(
            made.added.is_empty(),
            "{name} must not emit flat colored rectangle/ellipse layers (got {})",
            made.added.len()
        );
        let has_fx = made
            .animations
            .iter()
            .any(|e| e.animation.get("effect").and_then(Value::as_str) == Some(fx));
        let has_grade = made
            .animations
            .iter()
            .any(|e| e.animation.get("effect").and_then(Value::as_str) == Some("color-grade"));
        let has_glow = made
            .animations
            .iter()
            .any(|e| e.animation.get("effect").and_then(Value::as_str) == Some("glow"));
        assert!(has_fx, "{name} missing GPU {fx} effect");
        assert!(has_grade, "{name} missing exposure color-grade effect");
        assert!(has_glow, "{name} missing halation glow effect");
    }

    // 2. whip-pan, whip-zoom, whip-spin emit mirror edge-fill + chromatic fringe + blur.
    for (name, blur_fx) in [
        ("whip-pan", "directional-blur"),
        ("whip-zoom", "zoom-blur"),
        ("whip-spin", "spin-blur"),
    ] {
        let made = run(name, json!({ "from": "shot-a", "to": "shot-b" }));
        let has_edge_fill = made.animations.iter().any(|e| {
            e.animation.get("effect").and_then(Value::as_str) == Some("edge-fill")
                && e.animation
                    .get("to")
                    .and_then(|t| t.get("mode"))
                    .and_then(Value::as_str)
                    == Some("mirror")
        });
        let has_blur = made
            .animations
            .iter()
            .any(|e| e.animation.get("effect").and_then(Value::as_str) == Some(blur_fx));
        let has_fringe = made
            .animations
            .iter()
            .any(|e| e.animation.get("effect").and_then(Value::as_str) == Some("rgb-shift"));
        assert!(has_edge_fill, "{name} missing mirror edge-fill protection");
        assert!(has_blur, "{name} missing {blur_fx}");
        assert!(has_fringe, "{name} missing chromatic fringe");
    }

    // 3. subject-matte-wipe & shape-wipe (barn / clock) emit GPU general reveal, zero rectangles.
    let matte = run(
        "subject-matte-wipe",
        json!({ "from": "shot-a", "to": "shot-b", "shape": "diamond", "point": [60, 40] }),
    );
    assert!(
        matte.added.is_empty(),
        "subject-matte-wipe adds no flat cover"
    );
    assert!(matte.animations.iter().any(|e| {
        e.animation
            .get("to")
            .and_then(|t| t.get("reveal"))
            .and_then(|r| r.get("shape"))
            .and_then(Value::as_str)
            == Some("diamond")
    }));

    let barn = run(
        "shape-wipe",
        json!({ "from": "shot-a", "to": "shot-b", "shape": "barn" }),
    );
    assert!(barn.added.is_empty(), "barn shape-wipe adds no flat cover");
    assert!(barn.animations.iter().any(|e| {
        e.animation
            .get("to")
            .and_then(|t| t.get("reveal"))
            .and_then(|r| r.get("shape"))
            .and_then(Value::as_str)
            == Some("barn")
    }));

    // 4. match-motion carries momentum across 0-frame cut with edge-fill protection.
    let mm = run(
        "match-motion",
        json!({ "from": "shot-a", "to": "shot-b", "direction": "up" }),
    );
    assert!(mm.added.is_empty());
    assert!(
        mm.animations
            .iter()
            .any(|e| e.animation.get("effect").and_then(Value::as_str) == Some("edge-fill"))
    );
}

#[test]
fn footage_plan_supports_daylight_paper_chromatic_worlds_without_dark_cards() {
    use crate::footage_plan::treatments::{
        EXPANDED_ACCENTS, EXPANDED_TYPE_PAIRS, footage_brand_with_direction,
    };
    use crate::footage_plan::{footage_ops, plan_edit};
    use crate::scene::style::contrast_ratio;

    assert!(EXPANDED_TYPE_PAIRS.len() >= 12);
    assert!(EXPANDED_ACCENTS.len() >= 14);

    let make_samples = |dur: f64, k: f64| -> Vec<Value> {
        let mut out = Vec::new();
        let mut t = 0.0;
        while t < dur {
            out.push(json!({
                "t": t,
                "luma": 0.62,
                "motion": 0.25 + 0.2 * (t + k).sin().abs(),
                "change": 0.08,
                "dx": 0.02,
            }));
            t += 0.5;
        }
        out
    };
    let make_clip = |key: &str, dur: f64, k: f64| {
        json!({
            "key": key,
            "name": format!("{key}.mp4"),
            "kind": "video",
            "width": 1920,
            "height": 1080,
            "duration": dur,
            "rate": 24,
            "samples": make_samples(dur, k),
            "shots": [{ "start": 0, "end": dur }],
            "events": [],
        })
    };
    let mut clips_map = Map::new();
    for key in ["a", "b", "c"] {
        clips_map.insert(
            key.into(),
            json!({ "key": key, "src": format!("/media/{key}.mp4"), "duration": 10.0, "mediaId": format!("m-{key}") }),
        );
    }

    for (world_label, world_patch, expected_bg) in [
        ("daylight", json!({ "world": "daylight" }), "#F7F8FA"),
        ("paper", json!({ "look": "paper" }), "#F6F1E7"),
        (
            "chromatic",
            json!({ "palette": { "bg": "#F2DFD3", "accent": "#B83B1D" } }),
            "#F2DFD3",
        ),
    ] {
        let mut input = json!({
            "clips": [make_clip("a", 10.0, 0.2), make_clip("b", 10.0, 1.3), make_clip("c", 10.0, 2.4)],
            "frame": { "width": 1920, "height": 1080 },
            "treatment": "punchy",
            "seed": 5,
            "title": "Launch",
            "duration": 16,
            "lines": false,
            "typography": { "display": "Fraunces", "body": "IBM Plex Mono" },
            "grammar": {
                "transitions": ["whip-zoom", "film-burn", "subject-matte-wipe"],
                "density": 1.0
            }
        });
        for (k, v) in world_patch.as_object().unwrap() {
            input[k] = v.clone();
        }
        let plan = plan_edit(&input).expect("plan_edit succeeds");
        assert_eq!(
            plan["palette"]["bg"].as_str(),
            Some(expected_bg),
            "{world_label} palette bg"
        );
        let text_hex = plan["palette"]["text"].as_str().unwrap();
        assert!(
            contrast_ratio(expected_bg, text_hex).unwrap() >= 4.5,
            "{world_label} text {text_hex} must meet WCAG contrast against {expected_bg}"
        );
        // Custom typography honored (not trapped in Space Grotesk / Archivo).
        let fonts = plan["brand"]["fonts"].as_array().unwrap();
        assert_eq!(fonts[0]["family"].as_str(), Some("Fraunces"));
        assert_eq!(fonts[1]["family"].as_str(), Some("IBM Plex Mono"));

        let ops = footage_ops(&plan, &clips_map, None);
        // Zero `#0A0A0C` dark rectangle emitted in daylight/paper/chromatic worlds!
        for op in &ops {
            let fill = op
                .get("properties")
                .and_then(|p| p.get("fill"))
                .and_then(Value::as_str);
            assert_ne!(
                fill,
                Some("#0A0A0C"),
                "{world_label} must never emit a hardcoded #0A0A0C dark rectangle: {op}"
            );
        }
        if let Some(card) = ops.iter().find(|o| o["name"] == "title-card") {
            assert_eq!(card["properties"]["fill"].as_str(), Some(expected_bg));
        }
        if let Some(title_op) = ops
            .iter()
            .find(|o| o["op"] == "move" && o["name"] == "push-through-type")
        {
            assert_eq!(title_op["color"].as_str(), Some(text_hex));
        }
        // Optical transitions from grammar are emitted with overlapping handles.
        let optical_moves: Vec<&str> = ops
            .iter()
            .filter(|o| o["op"] == "move")
            .filter_map(|o| o["name"].as_str())
            .filter(|n| matches!(*n, "whip-zoom" | "film-burn" | "subject-matte-wipe"))
            .collect();
        assert!(
            !optical_moves.is_empty(),
            "{world_label} expected optical transition moves from grammar"
        );
    }

    // transparentTitleCard suppresses the solid title-card rectangle altogether.
    let transparent_input = json!({
        "clips": [make_clip("a", 10.0, 0.2), make_clip("b", 10.0, 1.3)],
        "frame": { "width": 1920, "height": 1080 },
        "treatment": "punchy",
        "seed": 5,
        "title": "Open",
        "duration": 12,
        "lines": false,
        "palette": { "bg": "#ECF1F8", "transparentTitleCard": true }
    });
    let transparent_plan = plan_edit(&transparent_input).unwrap();
    let transparent_ops = footage_ops(&transparent_plan, &clips_map, None);
    assert!(
        !transparent_ops.iter().any(|o| o["name"] == "title-card"),
        "transparentTitleCard must omit solid title-card rectangle"
    );

    // Direction-aware brand rotates across more than 2 font pairs and 3 accents.
    let mut seen_displays = std::collections::BTreeSet::new();
    let mut seen_accents = std::collections::BTreeSet::new();
    for seed in 1..=40 {
        let dir = json!({ "world": "paper" });
        let kit = footage_brand_with_direction("punchy", seed as f64, true, Some(&dir));
        assert_eq!(kit["colors"]["bg"].as_str(), Some("#F6F1E7"));
        seen_displays.insert(kit["fonts"][0]["family"].as_str().unwrap().to_string());
        let dir_dark = json!({ "motion": "snappy" });
        let kit_dark = footage_brand_with_direction("punchy", seed as f64, true, Some(&dir_dark));
        seen_accents.insert(kit_dark["colors"]["accent"].as_str().unwrap().to_string());
    }
    assert!(
        seen_displays.len() > 4,
        "expected >4 distinct display font families, got {seen_displays:?}"
    );
    assert!(
        seen_accents.len() > 5,
        "expected >5 distinct accents, got {seen_accents:?}"
    );
}
