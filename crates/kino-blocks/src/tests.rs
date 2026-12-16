use std::collections::BTreeMap;

use kino_ops::{OperationContext, apply_operations};
use kino_schema::{Document, create_document, parse_document, serialize_document};
use serde_json::{Map, Value, json};

use crate::compose::{BeatInput, CompositionInput, compose, expand_video_format};
use crate::creative::{
    ShotMeasureInput, ask_line, ask_matches, ask_words, beat_line, board_picks, crop_on_source,
    cut_facts, cut_lines, cuts_on_beats, direction_lock, edit_kind, inside_share, kind_faces,
    pace_line, plan_around, scene_shots, shot_measures, shot_tiles, style_context, subject_box,
    subject_on_scene, subject_room,
};
use crate::deck::{
    DealOptions, TECHNIQUES, apply_swap, deal_deck, deal_seed, deck_line, deck_use, material_of,
    project_seed, shares_material, swap_problem,
};
use crate::draw::{
    DOODLE_KINDS, DoodleOptions, DrawPoint, HatchOptions, PenOptions, PenSample, SplatterOptions,
    doodle_box, doodle_path, hatch_path, line_art_frame_at, pen_path, splatter_path, trace_image,
    trace_lines, trace_svg, with_doodle, with_splatter,
};
use crate::footage::{
    BurnedRegion, DeckCardInput, FootageAudio, FootageClip, FootageMoment, FootagePlanInput,
    NormBox, SubjectKind, WordTiming, burned_text_facts, compose_footage, cover_box,
    crop_past_marks, face_part_point, fit_box, pick_face, sentences, shot_layout, snap_to_impact,
};
use crate::formats::{
    FORMATS, NAMED_SLOTS, dimensions_for_format, image_facts, parse_format, parse_slot,
    recommended_hold, safe_area, slot_box,
};
use crate::looks::{
    LOOK_NAMES, TimingContext, backdrop_layers, duration_of, easing_of, look_of, parse_at,
    resolve_at, seeded_look, style_for,
};
use crate::moves::{
    ALL_MOVE_NAMES, CANONICAL_MOVE_COUNT, ClickEvent, CursorSample, MoveContext,
    RESOLVED_MOVE_COUNT, RecordingData, auto_zooms, compact_recording, list_moves, move_info,
    place_move_ops, remove_move_ops, resolve_move_name, run_move, smooth_cursor, spring_ease,
    spring_seconds, typing_runs,
};
use crate::recipes::{
    ALL_RECIPE_NAMES, BEAT_RECIPE_NAMES, RecipeContext, TRANSITION_NAMES, list_recipes,
    recipe_info, run_recipe,
};

fn base_doc() -> (Document, String) {
    let doc = create_document();
    let scene_id = doc.scenes[0].id.clone();
    (doc, scene_id)
}

fn apply_and_roundtrip(doc: &Document, ops: &[Value]) -> Document {
    let ctx = OperationContext::default();
    let res = apply_operations(doc, ops, &ctx)
        .unwrap_or_else(|e| panic!("apply_operations failed: {e}\nops: {ops:#?}"));
    let json_text = serialize_document(&res.document).expect("serialize_document");
    parse_document(&json_text).expect("parse_document roundtrip")
}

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

    // Image facts on a simple sharp-edge pattern
    let mut gray = vec![20u8; 32 * 32];
    for y in 8..24 {
        for x in 8..24 {
            gray[y * 32 + x] = 220;
        }
    }
    let facts = image_facts(&gray, 32, 32, None);
    assert!(facts.edges > 0.0);
    assert!(facts.flat > 0.5);
}

#[test]
fn all_5_looks_tokens_and_zero_eyebrow_labels() {
    assert_eq!(LOOK_NAMES.len(), 5);
    for look in LOOK_NAMES {
        let spec = look_of(Some(look)).expect("look resolves");
        assert!(
            !spec.eyebrow_labels,
            "look {look} must never enable eyebrow labels"
        );
        let style = style_for(Some(look), None, 1920.0, 1080.0, 42).expect("style_for");
        assert!(!style.eyebrow_labels);
        assert!(style.typography.display_size > style.typography.body_size);
        let bg = backdrop_layers(&style, 1920.0, 1080.0, "bg");
        assert!(!bg.is_empty());
    }
    assert_eq!(seeded_look(7), seeded_look(7));
    assert!(duration_of("fast").is_some());
    assert_eq!(easing_of("enter"), "expo-out");

    let tctx = TimingContext {
        scene_duration: 10.0,
        rhythm: Some(kino_schema::Rhythm {
            bpm: 120.0,
            offset: 0.0,
        }),
        cues: Vec::new(),
        last_end: 2.0,
    };
    let beat5 = parse_at(&json!("beat:5")).unwrap();
    assert!((resolve_at(&beat5, &tctx) - 2.0).abs() < 1e-6);
}

#[test]
fn all_64_moves_resolve_and_apply_cleanly_with_deterministic_seeds() {
    assert_eq!(list_moves().len(), CANONICAL_MOVE_COUNT);
    assert_eq!(ALL_MOVE_NAMES.len(), RESOLVED_MOVE_COUNT);
    assert_eq!(resolve_move_name("kicker-headline"), Some("headline-write"));

    for &name in &ALL_MOVE_NAMES {
        assert!(move_info(name).is_some(), "move_info missing for {name}");
        let (doc, scene_id) = base_doc();
        let ctx = MoveContext::default_for(&scene_id, 1920.0, 1080.0, Some("crisp"), 1337)
            .expect("MoveContext");
        let mut params = BTreeMap::new();
        params.insert("text".to_string(), json!("Ship faster"));
        params.insert("kicker".to_string(), json!("RETIRED EYEBROW"));

        let res1 =
            run_move(name, &params, &ctx).unwrap_or_else(|e| panic!("move {name} failed: {e}"));
        let res2 = run_move(name, &params, &ctx).unwrap();
        assert_eq!(
            res1.seed, res2.seed,
            "move {name} seed must be deterministic"
        );
        assert_eq!(
            res1.operations, res2.operations,
            "move {name} ops must be deterministic"
        );
        assert!(
            !res1.layers.is_empty(),
            "move {name} must produce at least one layer"
        );
        assert!(
            !res1.operations.is_empty(),
            "move {name} must emit kino_ops"
        );

        // Ensure retired kicker eyebrow text is never rendered
        for layer in &res1.layers {
            if let Some(txt) = layer.get("text").and_then(Value::as_str) {
                assert_ne!(
                    txt, "RETIRED EYEBROW",
                    "move {name} emitted retired eyebrow label"
                );
            }
        }

        // Apply through kino_ops + schema roundtrip
        let (placed, ops) = place_move_ops(&doc.scenes[0], name, &params, &ctx).unwrap();
        let next = apply_and_roundtrip(&doc, &ops);
        assert!(
            next.scenes[0]
                .moves
                .as_ref()
                .is_some_and(|m| m.iter().any(|r| r.id == placed.id)),
            "move {name} should persist re-runnable SceneMove record"
        );

        // Remove move cleanly
        let rem_ops = remove_move_ops(&next.scenes[0], &placed.id);
        let after_rem = apply_and_roundtrip(&next, &rem_ops);
        assert!(
            after_rem.scenes[0]
                .layers
                .iter()
                .all(|l| l.move_ref.as_ref().is_none_or(|m| m.instance != placed.id)),
            "remove_move_ops should clean up all layers for {name}"
        );
    }
}

#[test]
fn screen_recording_move_zooms_cursor_rings_and_typing() {
    let (doc, scene_id) = base_doc();
    let mut ctx = MoveContext::default_for(&scene_id, 1920.0, 1080.0, Some("crisp"), 99).unwrap();
    ctx.duration = Some(5.0);

    let rec = RecordingData {
        width: Some(1920.0),
        height: Some(1080.0),
        duration: Some(5.0),
        cursor: vec![
            CursorSample {
                t: 0.0,
                x: 0.15,
                y: 0.2,
            },
            CursorSample {
                t: 1.0,
                x: 0.52,
                y: 0.45,
            },
            CursorSample {
                t: 2.5,
                x: 0.78,
                y: 0.62,
            },
            CursorSample {
                t: 4.5,
                x: 0.35,
                y: 0.55,
            },
        ],
        clicks: vec![
            ClickEvent {
                t: 1.0,
                x: 0.52,
                y: 0.45,
                button: Some("left".to_string()),
            },
            ClickEvent {
                t: 3.2,
                x: 0.78,
                y: 0.62,
                button: Some("left".to_string()),
            },
        ],
        key_times: vec![1.5, 1.65, 1.8, 1.95, 2.1],
    };

    let compact = compact_recording(&rec);
    let smoothed = smooth_cursor(&compact.cursor, 0.5);
    assert_eq!(smoothed.len(), compact.cursor.len());
    let settle = spring_seconds(190.0, 26.0);
    assert!((0.18..=1.25).contains(&settle));
    let ease = spring_ease(190.0, 26.0);
    assert!(ease[0] >= 0.0 && ease[0] <= 1.0 && ease[2] >= 0.0 && ease[2] <= 1.0);
    let zooms = auto_zooms(&compact.clicks, 5.0, 1.9, 1.0, settle);
    assert_eq!(zooms.len(), 2);
    let runs = typing_runs(&compact.key_times, 0.55);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].keys, 5);

    let mut params = BTreeMap::new();
    params.insert("src".to_string(), json!("demo-capture.mp4"));
    params.insert("recording".to_string(), serde_json::to_value(&rec).unwrap());
    let res = run_move("screen-recording", &params, &ctx).unwrap();
    assert!(
        res.layers.len() >= 4,
        "frame + video + click rings + cursor"
    );
    assert!(res.cues.len() >= 3, "2 click cues + 1 typing cue");

    let next = apply_and_roundtrip(&doc, &res.operations);
    assert!(
        next.scenes[0]
            .layers
            .iter()
            .any(|l| l.name == "Screen Recording")
    );
    assert!(
        next.scenes[0]
            .layers
            .iter()
            .any(|l| l.name == "Pointer Cursor")
    );
}

#[test]
fn all_27_recipes_apply_and_roundtrip_without_eyebrows() {
    assert_eq!(BEAT_RECIPE_NAMES.len(), 24);
    assert_eq!(TRANSITION_NAMES.len(), 3);
    assert_eq!(ALL_RECIPE_NAMES.len(), 27);
    assert_eq!(list_recipes().len(), 27);

    for &name in &ALL_RECIPE_NAMES {
        assert!(recipe_info(name).is_some());
        let (doc, scene_id) = base_doc();
        let ctx = RecipeContext::default_for(&scene_id, 1920.0, 1080.0, Some("editorial"), 2026)
            .expect("RecipeContext");
        let mut params = BTreeMap::new();
        params.insert("title".to_string(), json!("Kino Studio"));
        params.insert("body".to_string(), json!("Motion graphics built by agents"));
        params.insert("kicker".to_string(), json!("NO EYEBROW ALLOWED"));

        let res =
            run_recipe(name, &params, &ctx).unwrap_or_else(|e| panic!("recipe {name} failed: {e}"));
        assert!(!res.operations.is_empty(), "recipe {name} must produce ops");
        for l in &res.layers {
            if let Some(t) = l.get("text").and_then(Value::as_str) {
                assert_ne!(t, "NO EYEBROW ALLOWED");
            }
        }
        let next = apply_and_roundtrip(&doc, &res.operations);
        assert!(!next.scenes[0].layers.is_empty());
    }
}

#[test]
fn compose_and_video_formats_apply_cleanly() {
    let (doc, scene_id) = base_doc();
    let mut input = expand_video_format("product-launch", "Kino 2.0", Some("Try Kino")).unwrap();
    input.scene_id = Some(scene_id.clone());

    let result = compose(&input).expect("compose product-launch");
    assert_eq!(result.beats.len(), 5);
    assert!(result.duration > 8.0);
    let next = apply_and_roundtrip(&doc, &result.operations);
    assert_eq!(next.scenes[0].width, 1920.0);
    assert_eq!(next.scenes[0].height, 1080.0);
    assert!(next.scenes[0].composition.is_some());

    // Custom vertical composition with explicit beats
    let custom = CompositionInput {
        scene_id: Some(scene_id),
        name: Some("Vertical Teaser".to_string()),
        format: Some("1080x1920".to_string()),
        look: Some("bold".to_string()),
        video_format: None,
        seed: Some(77),
        brand: None,
        backdrop: Some(true),
        default_transition: Some("mask-wipe".to_string()),
        beats: vec![
            BeatInput {
                recipe: "hook-slam".to_string(),
                slot: None,
                duration: Some(2.0),
                transition: None,
                params: BTreeMap::from([("title".to_string(), json!("Stop guessing"))]),
            },
            BeatInput {
                recipe: "follow-cta".to_string(),
                slot: None,
                duration: Some(2.2),
                transition: None,
                params: BTreeMap::from([("handle".to_string(), json!("@kino"))]),
            },
        ],
    };
    let vres = compose(&custom).unwrap();
    let vdoc = apply_and_roundtrip(&doc, &vres.operations);
    assert_eq!(vdoc.scenes[0].width, 1080.0);
    assert_eq!(vdoc.scenes[0].height, 1920.0);
}

#[test]
fn compose_footage_planner_cuts_impacts_burned_crop_cards_and_framing() {
    let (doc, scene_id) = base_doc();
    let clip_a = FootageClip {
        id: "clip-a".to_string(),
        src: "studio-a.mp4".to_string(),
        width: 1920.0,
        height: 1080.0,
        duration: 8.0,
        subjects: vec![NormBox {
            x: 0.55,
            y: 0.18,
            w: 0.22,
            h: 0.34,
            weight: 1.0,
            kind: Some(SubjectKind::Face),
        }],
        burned: vec![BurnedRegion {
            x: 0.1,
            y: 0.84,
            w: 0.8,
            h: 0.12,
            start: 0.0,
            end: 8.0,
            kind: "subtitle".to_string(),
        }],
        moments: vec![FootageMoment {
            start: 1.2,
            end: 3.4,
            energy: 0.9,
            motion: 0.8,
            face_score: 0.95,
            speech_score: 0.7,
            sharpness: 0.9,
            label: Some("hero laugh".to_string()),
        }],
        words: vec![
            WordTiming {
                word: "Build".to_string(),
                start: 0.2,
                end: 0.5,
            },
            WordTiming {
                word: "fast.".to_string(),
                start: 0.55,
                end: 0.9,
            },
            WordTiming {
                word: "Ship".to_string(),
                start: 1.5,
                end: 1.8,
            },
            WordTiming {
                word: "clean.".to_string(),
                start: 1.85,
                end: 2.2,
            },
        ],
        tags: vec!["talking".to_string(), "studio".to_string()],
    };
    let clip_b = FootageClip {
        id: "clip-b".to_string(),
        src: "broll-b.mp4".to_string(),
        width: 1920.0,
        height: 1080.0,
        duration: 6.0,
        subjects: vec![],
        burned: vec![],
        moments: vec![],
        words: vec![],
        tags: vec!["action".to_string()],
    };

    // Unit-check framing & burned cropping helpers
    let face = pick_face(&clip_a.subjects).unwrap();
    let (ex, ey) = face_part_point(face, "eyes");
    assert!(ex > 0.55 && ey > 0.18 && ey < 0.52);
    let bfacts = burned_text_facts(&clip_a.burned);
    assert!(bfacts.has_subtitles && bfacts.bottom_band >= 0.15);
    let base_cov = cover_box(1920.0, 1080.0, 1080.0, 1920.0, ex, ey);
    assert!(crop_past_marks(base_cov, 1080.0, 1920.0, &clip_a.burned).is_some());
    let (_, did_crop) = shot_layout(&clip_a, 1080.0, 1920.0, true);
    assert!(did_crop);
    assert_eq!(fit_box(1920.0, 1080.0, 1080.0, 1080.0).width, 1080.0);
    assert_eq!(sentences(&clip_a.words, 0.3).len(), 2);
    let (snapped, hit) = snap_to_impact(2.05, &[2.0, 4.0], &[0.5, 1.0, 1.5, 2.0], 0.15);
    assert!(hit && (snapped - 2.0).abs() < 1e-6);

    let plan = FootagePlanInput {
        scene_id: Some(scene_id),
        format: Some("1080x1920".to_string()),
        look: Some("bold".to_string()),
        brand: None,
        seed: Some(55),
        target_duration: Some(9.0),
        pace: Some("music".to_string()),
        clips: vec![clip_a, clip_b],
        audio: Some(FootageAudio {
            src: Some("track.mp3".to_string()),
            bpm: Some(120.0),
            offset: 0.0,
            beats: vec![],
            onsets: vec![2.0, 2.25, 2.5, 2.75, 3.0],
            impacts: vec![2.0, 4.0, 6.0],
        }),
        cards: vec![
            DeckCardInput {
                title: "Built in Rust".to_string(),
                body: None,
                duration: Some(1.4),
                position: Some("opening".to_string()),
            },
            DeckCardInput {
                title: "Try Kino".to_string(),
                body: Some("kino.dev".to_string()),
                duration: Some(1.6),
                position: Some("closing".to_string()),
            },
        ],
        lines: vec!["Fast cuts".to_string(), "Clean framing".to_string()],
        crop_burned: Some(true),
    };

    let res = compose_footage(&plan).expect("compose_footage");
    assert!(res.shots.iter().any(|s| s.kind == "card"));
    assert!(res.shots.iter().any(|s| s.kind == "clip"));
    assert!(res.shots.iter().any(|s| s.cropped_burned == Some(true)));
    // Verify cuts are strictly seam-locked (no gaps or overlaps)
    for w in res.shots.windows(2) {
        assert!(
            (w[0].end - w[1].start).abs() < 0.01,
            "shots must be seam-locked"
        );
    }

    let next = apply_and_roundtrip(&doc, &res.operations);
    assert_eq!(next.scenes[0].width, 1080.0);
    assert_eq!(next.scenes[0].height, 1920.0);
    assert!(next.rhythm.is_some());
    assert!(next.cues.as_ref().is_some_and(|c| !c.is_empty()));

    // Check scene_shots extraction on the resulting scene
    let extracted = scene_shots(&next.scenes[0]);
    assert!(!extracted.is_empty());
    assert_eq!(shot_tiles(&extracted).len(), extracted.len());
}

#[test]
fn creative_deck_style_board_measure_cut_facts_and_source_view() {
    assert_eq!(TECHNIQUES.len(), 16);
    assert_eq!(project_seed("demo-proj"), 6551);
    assert_eq!(deal_seed("demo-proj", 0), 6551);
    assert_eq!(deal_seed("demo-proj", 1), 6552);
    let seed = deal_seed("project-alpha", 0);
    assert_eq!(seed, deal_seed("project-alpha", 0));
    assert_eq!(project_seed("project-alpha"), project_seed("project-alpha"));

    let deck = deal_deck(&DealOptions {
        seed,
        count: 3,
        prefer_tags: vec!["clean".to_string()],
        exclude_ids: vec![],
        max_loud: Some(1),
    });
    assert_eq!(deck.cards.len(), 3);
    assert!(deck_line(&deck).contains("Deck #"));
    // Material diversity: no two cards share material
    assert!(!shares_material(deck.cards[0].id, deck.cards[1].id));

    let usage = deck_use(&deck, &[deck.cards[0].moves[0].to_string()]);
    assert_eq!(usage.used.len(), 1);

    // Find a valid replacement card with unused material
    let drop_id = deck.cards[0].id;
    let take = TECHNIQUES
        .iter()
        .find(|t| {
            t.id != drop_id
                && !deck.cards.iter().any(|c| c.id == t.id)
                && !deck
                    .cards
                    .iter()
                    .any(|c| c.id != drop_id && c.material == t.material)
        })
        .unwrap();
    assert!(swap_problem(&deck, drop_id, take.id).is_none());
    let swapped = apply_swap(&deck, drop_id, take.id).unwrap();
    assert!(swapped.cards.iter().any(|c| c.id == take.id));
    assert_eq!(material_of(take.id), take.material);

    // Style spec + ask words + type kinds
    let sc = style_context("Make a bold kinetic launch video with punchy cuts");
    assert_eq!(sc.lock.family, "bold");
    assert_eq!(
        direction_lock("warm editorial serif story").family,
        "editorial"
    );
    assert_eq!(edit_kind("metrics dashboard chart"), "data");
    assert_eq!(kind_faces("editorial").0, "Noto Serif");
    let words = ask_words("Make a fast kinetic promo with clean typography");
    let matches = ask_matches(
        "Make a fast kinetic promo with clean typography",
        &["kinetic", "typography"],
    );
    assert!(!words.is_empty() && matches.len() == 2);
    assert!(ask_line("test", &matches).contains("kinetic"));

    // Subject room & board measure
    let sub = subject_box(1920.0, 1080.0, [0.55, 0.2, 0.3, 0.5]);
    let room = subject_room(1920.0, 1080.0, sub);
    assert_eq!(room.best_side, "left");
    let text_box = plan_around(1920.0, 1080.0, sub, 24.0);
    assert!(text_box.width > 100.0);

    let measures = shot_measures(
        1080.0,
        1920.0,
        &[ShotMeasureInput {
            id: "s1".to_string(),
            start: 0.0,
            end: 2.5,
            words: 4,
            subject: Some(sub),
        }],
    );
    assert_eq!(measures.len(), 1);
    assert!(measures[0].portrait && measures[0].fits_reading);

    // Move picks + cut facts + source view
    let picks = board_picks(&[vec!["screen".to_string()], vec!["action".to_string()]]);
    assert!(picks[0].contains(&"screen-recording"));
    let cuts = [0.0, 1.5, 3.0, 4.5, 6.0];
    let cf = cut_facts(&cuts);
    assert_eq!(cf.shot_count, 4);
    assert!(pace_line(&cf).contains("4 shots"));
    assert_eq!(cut_lines(&cuts).len(), 4);
    let bf = cuts_on_beats(&cuts, &[0.0, 1.5, 3.0, 4.5, 6.0], 0.08);
    assert_eq!(bf.on_beat, 3);
    assert!(beat_line(&bf).contains("100%"));

    let (doc, _) = base_doc();
    let mut layer = kino_schema::create_layer(kino_schema::LayerType::Video);
    layer.x = -100.0;
    layer.y = 0.0;
    layer.width = 2120.0;
    layer.height = 1080.0;
    let on_scene = subject_on_scene(&layer, [0.25, 0.25, 0.5, 0.5]);
    assert!(inside_share(on_scene, safe_area(1920.0, 1080.0)) > 0.7);
    let crop = crop_on_source(
        crate::formats::RectBox::new(layer.x, layer.y, layer.width, layer.height),
        1920.0,
        1080.0,
    );
    assert!(crop[0] > 0.0 && crop[2] < 1.0);
    let _ = doc;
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
    let db = doodle_box(
        crate::formats::RectBox::new(100.0, 100.0, 200.0, 60.0),
        12.0,
    );
    assert_eq!(db.x, 88.0);
    let mut props = Map::new();
    props.insert("doodle".to_string(), json!({ "kind": "circle", "seed": 5 }));
    let expanded = with_doodle(&props);
    assert!(expanded.get("path").and_then(Value::as_str).is_some());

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

    // Line art + trace image
    let mut gray = vec![0u8; 20 * 20];
    let mut rgba = vec![0u8; 20 * 20 * 4];
    for y in 4..16 {
        for x in 4..16 {
            gray[y * 20 + x] = 240;
            let idx = (y * 20 + x) * 4;
            rgba[idx] = 250;
            rgba[idx + 1] = 200;
            rgba[idx + 2] = 40;
            rgba[idx + 3] = 255;
        }
    }
    let lines = trace_lines(&gray, 20, 20, 40.0, 1.0);
    assert!(!lines.is_empty());
    let progress = line_art_frame_at(0.5, 0.0, 1.0, 4);
    assert_eq!(progress.len(), 4);
    let traced = trace_image(&rgba, 20, 20, 4);
    assert!(traced.len() >= 2);
    let svg = trace_svg(&rgba, 20, 20, 4);
    assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"));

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
    let mut sp_props = Map::new();
    sp_props.insert("splatter".to_string(), json!({ "drops": 10, "seed": 12 }));
    assert!(with_splatter(&sp_props).contains_key("path"));
}

#[test]
fn brand_overrides_timing_anchors_and_error_paths() {
    use crate::compose::{VIDEO_FORMATS, deck_composition, deck_finish};
    use crate::looks::with_alpha;
    use crate::moves::{clamp_zoom_offset, cursor_hidden};
    use kino_schema::{Brand, BrandColors, BrandFont, Cue, CueKind, MotionFeel};

    let brand = Brand {
        name: "Acme".to_string(),
        colors: Some(BrandColors {
            bg: Some("#FFFFFF".to_string()),
            surface: Some("#F4F4F5".to_string()),
            text: Some("#EEEEEE".to_string()), // intentionally low contrast -> auto-fixed
            accent: Some("#2563EB".to_string()),
            accent2: Some("#06B6D4".to_string()),
            extra: BTreeMap::new(),
        }),
        fonts: Some(vec![BrandFont {
            family: "DM Sans".to_string(),
            weight: Some(700),
        }]),
        logos: None,
        motion: Some(MotionFeel::Calm),
        extra: BTreeMap::new(),
    };
    let style = style_for(Some("crisp"), Some(&brand), 1920.0, 1080.0, 11).unwrap();
    assert_eq!(
        style.palette.text, "#111318",
        "low contrast brand text must be corrected"
    );
    assert_eq!(style.typography.display_family, "DM Sans");
    assert_eq!(style.motion.feel, "calm");
    assert_eq!(with_alpha("#3B82F6", 0.5), "#3B82F680");

    // Timing anchors: cue, after, end
    let tctx = TimingContext {
        scene_duration: 12.0,
        rhythm: None,
        cues: vec![Cue {
            name: "drop".to_string(),
            time: 4.25,
            kind: CueKind::Marker,
            layer: None,
            media: None,
            weight: None,
            band: None,
            rank: None,
            downbeat: None,
            fitted: None,
            extra: BTreeMap::new(),
        }],
        last_end: 3.0,
    };
    assert_eq!(
        resolve_at(&parse_at(&json!("cue:drop")).unwrap(), &tctx),
        4.25
    );
    assert_eq!(
        resolve_at(&parse_at(&json!("after:0.5")).unwrap(), &tctx),
        3.5
    );
    assert_eq!(
        resolve_at(&parse_at(&json!("end:-1.5")).unwrap(), &tctx),
        10.5
    );

    // All 5 video formats expand cleanly
    for vf in VIDEO_FORMATS {
        let inp = expand_video_format(vf.name, "Launch", Some("Start")).unwrap();
        let res = compose(&inp).unwrap();
        assert!(!res.beats.is_empty());
        let var = deck_composition(&inp, Some("calm"), 5);
        assert_eq!(var.look.as_deref(), Some("calm"));
    }
    assert!(deck_finish("film-grain").is_some());
    assert!(deck_finish("halation").is_some());
    assert!(deck_finish("vintage").is_some());

    // Screen recording cursor idle and zoom clamping
    let idle_samples = vec![
        CursorSample {
            t: 0.0,
            x: 0.5,
            y: 0.5,
        },
        CursorSample {
            t: 0.5,
            x: 0.5,
            y: 0.5,
        },
        CursorSample {
            t: 1.0,
            x: 0.5,
            y: 0.5,
        },
    ];
    assert!(cursor_hidden(&idle_samples, 1.0, 0.8));
    let box_rect = crate::formats::RectBox::new(0.0, 0.0, 1920.0, 1080.0);
    let (zx, zy) = clamp_zoom_offset(box_rect, 0.0, 0.0, 2.0);
    assert!(zx.abs() <= 960.0 && zy.abs() <= 540.0);

    // Unknown move / recipe / format / look error cleanly
    let ctx = MoveContext::default_for("s1", 1920.0, 1080.0, None, 1).unwrap();
    assert!(run_move("does-not-exist", &BTreeMap::new(), &ctx).is_err());
    let rctx = RecipeContext::default_for("s1", 1920.0, 1080.0, None, 1).unwrap();
    assert!(run_recipe("does-not-exist", &BTreeMap::new(), &rctx).is_err());
    assert!(parse_format(Some("not-a-format")).is_err());
    assert!(look_of(Some("nonexistent-look")).is_err());
}
