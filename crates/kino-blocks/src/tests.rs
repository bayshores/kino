use std::collections::BTreeMap;

use kino_ops::{OperationContext, apply_operations};
use kino_schema::{Document, create_document, parse_document, serialize_document};
use serde_json::{Map, Value, json};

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
    LOOK_NAMES, STYLE_POOL_NAMES, TimingContext, backdrop_layers, duration_of, easing_of,
    is_light_palette, look_of, parse_at, resolve_at, seeded_look, seeded_style_look, style_for,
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
    assert_eq!(edit_kind("a lyric video cut to the beat"), Some("lyric"));
    assert_eq!(edit_kind("metrics dashboard chart"), None);
    // seedOf("") is 0x811c9dc5, odd: the second pair.
    assert_eq!(kind_faces("product", "").unwrap().1.display.family, "Syne");
    assert!(kind_faces("editorial", "").is_none());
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
    use crate::looks::with_alpha;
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

    // Unknown format / look error cleanly
    assert!(parse_format(Some("not-a-format")).is_err());
    assert!(look_of(Some("nonexistent-look")).is_err());
}

#[test]
fn expanded_looks_include_light_paper_tinted_and_high_contrast_palettes() {
    assert!(STYLE_POOL_NAMES.len() >= 10);
    let mut light_count = 0usize;
    let mut dark_count = 0usize;
    for name in STYLE_POOL_NAMES {
        let spec = look_of(Some(name)).expect("look resolves in looks.rs");
        assert!(!spec.eyebrow_labels);
        if is_light_palette(&spec.palette) {
            light_count += 1;
        } else {
            dark_count += 1;
        }
        let s = crate::scene::style::look_named(name).expect("look resolves in scene::style");
        assert_eq!(s.name, name);
    }
    assert!(light_count >= 5, "expected light/paper/tinted looks");
    assert!(dark_count >= 5, "expected dark/high-contrast looks");

    // Seeded picker hits both light and dark looks deterministically.
    let mut saw_light = false;
    let mut saw_dark = false;
    for seed in 1u32..=60 {
        let picked = seeded_style_look(seed);
        assert_eq!(picked, seeded_style_look(seed));
        let spec = look_of(Some(picked)).unwrap();
        if is_light_palette(&spec.palette) {
            saw_light = true;
        } else {
            saw_dark = true;
        }
    }
    assert!(
        saw_light && saw_dark,
        "seeded pool must pick both light and dark looks"
    );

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
    use crate::scene::style::{contrast_ratio, parse_hex_rgb};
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
    assert!(parse_hex_rgb(text_fill).is_some());
    assert!(
        contrast_ratio("#F6F1E7", text_fill).unwrap() >= 4.5,
        "text fill {text_fill} must have WCAG >= 4.5 contrast against light bg #F6F1E7"
    );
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
    use crate::footage_plan::{
        EXPANDED_ACCENTS, EXPANDED_TYPE_PAIRS, footage_brand_with_direction, footage_ops, plan_edit,
    };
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
