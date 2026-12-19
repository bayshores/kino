//! Real cross-crate weak-agent craft tests:
//! 1. Minimal-field creation defaults (`kino-ops`).
//! 2. Executability of real `kino-quality` `auto: true` `auto_fixes` ops via `kino_ops::apply_operations`.
//! 3. `kino-audio-plan` `auto_mix_plan` voice leveling, ducking, locks, and muted-bed protection.

use std::collections::{HashMap, HashSet};

use kino_audio_plan::mix::{AutoMixOptions, auto_mix_plan};
use kino_audio_plan::speech::TimeSpan;
use kino_geom::safe_area;
use kino_geom::style::apca_contrast;
use kino_ops::{OperationContext, apply_operations};
use kino_quality::{
    AudioLevelsData, CheckContext, CheckOptions, FrameProvider, MediaSize, PeopleData,
    PeopleSample, QualityError, RgbaFrame, SpeechEntry, check_scene,
};
use kino_schema::{
    Animation, Document, FrameRate, Layer, LayerRole, LayerType, Paint, Rhythm, Scene,
    TimedAnimation, VisibilityAnimation, create_document, create_layer, create_scene_with_id,
};
use kino_text::FontRegistry;
use serde_json::json;

struct FnFrameProvider {
    func: fn(&str, f64, u32, u32) -> Result<RgbaFrame, QualityError>,
}

impl FrameProvider for FnFrameProvider {
    fn render_rgba(
        &self,
        scene_id: &str,
        time: f64,
        width: u32,
        height: u32,
    ) -> Result<RgbaFrame, QualityError> {
        (self.func)(scene_id, time, width, height)
    }
}

fn hex_to_rgb(hex: &str) -> [u8; 3] {
    let h = hex.trim().trim_start_matches('#');
    assert!(h.len() >= 6, "expected hex color, got {hex:?}");
    let r = u8::from_str_radix(&h[0..2], 16).expect("red");
    let g = u8::from_str_radix(&h[2..4], 16).expect("green");
    let b = u8::from_str_radix(&h[4..6], 16).expect("blue");
    [r, g, b]
}

fn solid_hex(paint: &Paint) -> String {
    match paint {
        Paint::Solid(s) => s.clone(),
        other => panic!("expected solid paint, got {other:?}"),
    }
}

fn make_doc_and_scene(duration: f64, bg_hex: &str) -> (Document, Scene) {
    let mut doc = create_document();
    doc.fps = Some(FrameRate::from_f64(30.0).expect("30fps"));
    let mut scene = create_scene_with_id("s1");
    scene.name = "Scene 1".to_string();
    scene.width = 1920.0;
    scene.height = 1080.0;
    scene.duration = duration;
    scene.background = Paint::solid(bg_hex);
    doc.scenes = vec![scene.clone()];
    (doc, scene)
}

fn make_text(id: &str, text: &str, x: f64, y: f64, size: f64, dur: f64) -> Layer {
    let mut l = create_layer(LayerType::Text);
    l.id = id.to_string();
    l.name = id.to_string();
    l.text = text.to_string();
    l.x = x;
    l.y = y;
    l.width = (text.len() as f64 * size * 0.58).max(200.0);
    l.height = (size * 1.3).max(40.0);
    l.font_family = "Inter".to_string();
    l.font_size = size;
    l.font_weight = 700.0;
    l.fill = Paint::solid("#f4f4f0");
    l.animations.push(Animation::Show(VisibilityAnimation {
        id: format!("{id}.show"),
        name: "show".to_string(),
        start: 0.0,
        enabled: Some(true),
        extra: Default::default(),
    }));
    l.animations.push(Animation::Hide(VisibilityAnimation {
        id: format!("{id}.hide"),
        name: "hide".to_string(),
        start: dur,
        enabled: Some(true),
        extra: Default::default(),
    }));
    l
}

fn make_timed_anim(
    id: &str,
    prop: &str,
    from: f64,
    to: f64,
    start: f64,
    end: f64,
    easing: &str,
) -> Animation {
    serde_json::from_value::<TimedAnimation>(json!({
        "id": id,
        "type": "custom",
        "name": id,
        "start": start,
        "duration": (end - start).max(0.01),
        "easing": easing,
        "from": { prop: from },
        "to": { prop: to },
    }))
    .map(Animation::Custom)
    .expect("valid timed animation")
}

fn rects_overlap(a: &Layer, b: &Layer) -> bool {
    a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y
}

#[test]
fn minimal_field_creation_produces_craft_safe_defaults() {
    let fonts = FontRegistry::with_bundled();
    let ctx = OperationContext {
        fonts: Some(&fonts),
        ..OperationContext::default()
    };
    let mut doc = create_document();
    doc.fps = Some(FrameRate::from_f64(30.0).expect("30fps"));
    doc.scenes.clear();

    // 1. Bare add_scene {} gets 1920x1080 and 30fps.
    let res = apply_operations(&doc, &[json!({"type": "add_scene"})], &ctx).expect("add_scene {}");
    let doc = res.document;
    assert_eq!(doc.scenes.len(), 1);
    let scene = &doc.scenes[0];
    assert_eq!(scene.width, 1920.0);
    assert_eq!(scene.height, 1080.0);
    assert!((doc.fps.expect("fps").as_f64() - 30.0).abs() < 1e-6);
    assert!(scene.duration > 0.0 && scene.duration.is_finite());

    let scene_id = scene.id.clone();
    let bg_rgb = hex_to_rgb(&solid_hex(&scene.background));
    let safe = safe_area(1920.0, 1080.0);

    // 2. Bare video, image, two text layers, and a rectangle with omitted coords/colors/sizes/volumes.
    let ops = vec![
        json!({
            "type": "add_layer",
            "sceneId": scene_id,
            "layerType": "video",
            "properties": { "name": "vid1", "src": "/media/clip.mp4" }
        }),
        json!({
            "type": "add_layer",
            "sceneId": scene_id,
            "layerType": "image",
            "properties": { "name": "img1", "src": "/media/photo.png" }
        }),
        json!({
            "type": "add_layer",
            "sceneId": scene_id,
            "layerType": "text",
            "properties": { "name": "txt1", "text": "Launch day" }
        }),
        json!({
            "type": "add_layer",
            "sceneId": scene_id,
            "layerType": "text",
            "properties": { "name": "txt2", "text": "Watch it run" }
        }),
        json!({
            "type": "add_layer",
            "sceneId": scene_id,
            "layerType": "rectangle",
            "properties": { "name": "rect1" }
        }),
    ];
    let res = apply_operations(&doc, &ops, &ctx).expect("minimal add_layer batch");
    let scene = &res.document.scenes[0];
    let by_name = |name: &str| scene.layers.iter().find(|l| l.name == name).expect(name);

    // Video and image default to full-frame cover (radius 0, no blur card).
    for name in ["vid1", "img1"] {
        let media = by_name(name);
        assert_eq!(media.x, 0.0, "{name}.x");
        assert_eq!(media.y, 0.0, "{name}.y");
        assert_eq!(media.width, 1920.0, "{name}.width");
        assert_eq!(media.height, 1080.0, "{name}.height");
        assert_eq!(media.radius, 0.0, "{name}.radius");
        assert_eq!(media.blur, 0.0, "{name}.blur");
    }

    // Both text layers pass APCA |Lc| >= 60 against the scene background, stay inside safe_area,
    // and do not overlap each other.
    let txt1 = by_name("txt1");
    let txt2 = by_name("txt2");
    for t in [txt1, txt2] {
        let fg_rgb = hex_to_rgb(&solid_hex(&t.fill));
        let lc = apca_contrast(fg_rgb, bg_rgb).abs();
        assert!(
            lc >= 60.0,
            "{} APCA |Lc|={lc:.1} < 60 against bg={:?} (fg={:?})",
            t.id,
            scene.background,
            t.fill
        );
        assert!(
            t.x >= safe.x - 1.0 && t.y >= safe.y - 1.0,
            "{} top-left ({}, {}) outside safe_area {:?}",
            t.id,
            t.x,
            t.y,
            safe
        );
        assert!(
            t.x + t.width <= safe.x + safe.width + 1.0
                && t.y + t.height <= safe.y + safe.height + 1.0,
            "{} bottom-right ({}, {}) outside safe_area {:?}",
            t.id,
            t.x + t.width,
            t.y + t.height,
            safe
        );
    }
    assert!(
        !rects_overlap(txt1, txt2),
        "auto-placed text layers must not overlap: txt1=({}, {}, {}x{}) txt2=({}, {}, {}x{})",
        txt1.x,
        txt1.y,
        txt1.width,
        txt1.height,
        txt2.x,
        txt2.y,
        txt2.width,
        txt2.height
    );

    // Bare rectangle gets a seeded non-#6c7cff fill.
    let rect = by_name("rect1");
    let fill = solid_hex(&rect.fill).to_ascii_lowercase();
    assert_ne!(
        fill, "#6c7cff",
        "bare rectangle must not fall back to default #6c7cff"
    );
    assert!(rect.width > 0.0 && rect.height > 0.0);
}

#[test]
fn quality_auto_fixes_execute_cleanly_through_kino_ops_apply_operations() {
    let fonts = FontRegistry::with_bundled();
    let op_ctx = OperationContext {
        fonts: Some(&fonts),
        ..OperationContext::default()
    };

    let mut verified_rules: HashSet<String> = HashSet::new();
    let mut deferred_frame_shot_rules: HashSet<String> = HashSet::new();

    let execute_rule_fixes = |doc: &Document,
                              scene: &Scene,
                              rule_code: &str,
                              opts: CheckOptions,
                              ctx: &CheckContext<'_>,
                              verified: &mut HashSet<String>,
                              deferred: &mut HashSet<String>| {
        let rep = check_scene(doc, scene, &opts, ctx)
            .unwrap_or_else(|e| panic!("check_scene failed for {rule_code}: {e}"));
        let sugs: Vec<_> = rep
            .auto_fixes
            .iter()
            .filter(|s| s.rule == rule_code && s.auto && !s.ops.is_empty())
            .collect();
        assert!(
            !sugs.is_empty(),
            "expected at least one auto:true suggestion for {rule_code}; findings={:?}, fixes={:?}",
            rep.findings,
            rep.auto_fixes
        );
        for sug in sugs {
            if sug.ops.iter().any(|op| op["op"] == "frame_shot") {
                // `frame_shot` is translated to `update_layer` by `kino-agent::frame_op` (Layer 4).
                // Validate its emitted JSON contract here so Layer 1 stays strict.
                for op in &sug.ops {
                    assert_eq!(op["op"], "frame_shot", "{rule_code} op={op}");
                    assert!(
                        op.get("layerId").or_else(|| op.get("layer")).is_some(),
                        "{rule_code} frame_shot missing layer target: {op}"
                    );
                }
                deferred.insert(rule_code.to_string());
                continue;
            }
            // Normalize agent-facing `"op"` discriminator to internal `"type"` key, matching
            // `kino_agent::footage_compose` before passing emitted ops into `apply_operations`.
            let ops: Vec<_> = sug
                .ops
                .iter()
                .map(|raw| {
                    let mut v = raw.clone();
                    if let Some(map) = v.as_object_mut() {
                        if !map.contains_key("type")
                            && let Some(name) = map.get("op").cloned()
                        {
                            map.insert("type".to_string(), name);
                        }
                        if !map.contains_key("sceneId") {
                            map.insert("sceneId".to_string(), json!(scene.id));
                        }
                    }
                    v
                })
                .collect();
            let applied = apply_operations(doc, &ops, &op_ctx).unwrap_or_else(|err| {
                panic!(
                    "kino_ops::apply_operations rejected auto_fix for {rule_code}: {err}\nops={:#}",
                    json!(ops)
                )
            });
            assert_eq!(applied.document.scenes.len(), doc.scenes.len());
            verified.insert(rule_code.to_string());
        }
    };

    // 1. contrast (with pixel provider returning dark bg + faint dark text)
    {
        let (mut doc, mut scene) = make_doc_and_scene(3.0, "#101218");
        let mut t = make_text("lowc", "Hard to read", 200.0, 200.0, 72.0, 3.0);
        t.fill = Paint::solid("#20242d");
        scene.layers = vec![t];
        doc.scenes = vec![scene.clone()];
        let provider = FnFrameProvider {
            func: |_, _, w, h| {
                let mut pixels = vec![0u8; (w * h * 4) as usize];
                for px in pixels.as_chunks_mut::<4>().0 {
                    px.copy_from_slice(&[16, 18, 24, 255]);
                }
                Ok(RgbaFrame {
                    width: w,
                    height: h,
                    pixels,
                    cover: None,
                    script_issues: Vec::new(),
                })
            },
        };
        execute_rule_fixes(
            &doc,
            &scene,
            "contrast",
            CheckOptions {
                codes: Some(vec!["contrast".to_string()]),
                pixels: true,
                ..CheckOptions::default()
            },
            &CheckContext::new().with_frame_provider(&provider),
            &mut verified_rules,
            &mut deferred_frame_shot_rules,
        );
    }

    // 2. text_collision, stacked_label, reading_time
    {
        let (mut doc, mut scene) = make_doc_and_scene(6.0, "#111114");
        let mut eyebrow = make_text("eyebrow", "INTRODUCING", 400.0, 355.0, 22.0, 6.0);
        eyebrow.role = Some(LayerRole::Label);
        let mut head = make_text("head", "Main Title", 400.0, 420.0, 72.0, 6.0);
        head.role = Some(LayerRole::Headline);
        // Grazing overlap at bottom edge triggers `text_collision` with auto:true separation.
        let twin = make_text("twin", "Clash Title", 400.0, 491.0, 72.0, 6.0);
        let mut quick = make_text(
            "quick",
            "This headline disappears way too fast to finish reading",
            200.0,
            820.0,
            42.0,
            6.0,
        );
        quick.animations.clear();
        quick.animations.push(Animation::Show(VisibilityAnimation {
            id: "quick.show".to_string(),
            name: "show".to_string(),
            start: 0.5,
            enabled: Some(true),
            extra: Default::default(),
        }));
        quick.animations.push(Animation::Hide(VisibilityAnimation {
            id: "quick.hide".to_string(),
            name: "hide".to_string(),
            start: 1.0,
            enabled: Some(true),
            extra: Default::default(),
        }));
        if let Animation::Custom(a) =
            make_timed_anim("quick.out", "opacity", 1.0, 0.0, 1.0, 1.2, "easeIn")
        {
            quick.animations.push(Animation::Out(a));
        }
        scene.layers = vec![eyebrow, head, twin, quick];
        doc.scenes = vec![scene.clone()];
        let ctx = CheckContext::new();
        for code in ["text_collision", "stacked_label", "reading_time"] {
            execute_rule_fixes(
                &doc,
                &scene,
                code,
                CheckOptions {
                    codes: Some(vec![code.to_string()]),
                    ..CheckOptions::data_only()
                },
                &ctx,
                &mut verified_rules,
                &mut deferred_frame_shot_rules,
            );
        }
    }

    // 3. small_on_empty
    {
        let (mut doc, mut scene) = make_doc_and_scene(3.0, "#000000");
        let mut island = create_layer(LayerType::Image);
        island.id = "island".to_string();
        island.name = "Island".to_string();
        island.src = "/api/media/island.png".to_string();
        island.x = 640.0;
        island.y = 360.0;
        island.width = 640.0;
        island.height = 360.0;
        scene.layers = vec![island];
        doc.scenes = vec![scene.clone()];
        let empty_p = FnFrameProvider {
            func: |_, _, w, h| {
                let mut pixels = vec![0u8; (w * h * 4) as usize];
                for y in 0..h {
                    for x in 0..w {
                        let inside =
                            x >= w * 2 / 5 && x < w * 3 / 5 && y >= h * 2 / 5 && y < h * 3 / 5;
                        let rgb = if inside {
                            [220, 80, 40, 255]
                        } else {
                            [0, 0, 0, 255]
                        };
                        let i = ((y * w + x) * 4) as usize;
                        pixels[i..i + 4].copy_from_slice(&rgb);
                    }
                }
                Ok(RgbaFrame {
                    width: w,
                    height: h,
                    pixels,
                    cover: None,
                    script_issues: Vec::new(),
                })
            },
        };
        execute_rule_fixes(
            &doc,
            &scene,
            "small_on_empty",
            CheckOptions {
                codes: Some(vec!["small_on_empty".to_string()]),
                pixels: true,
                ..CheckOptions::default()
            },
            &CheckContext::new().with_frame_provider(&empty_p),
            &mut verified_rules,
            &mut deferred_frame_shot_rules,
        );
    }

    // 4. overlay_covers_subject
    {
        let (mut doc, mut scene) = make_doc_and_scene(3.0, "#111114");
        let mut bg = create_layer(LayerType::Video);
        bg.id = "bg".to_string();
        bg.name = "bg".to_string();
        bg.src = "/api/media/bg.mp4".to_string();
        bg.width = 1920.0;
        bg.height = 1080.0;
        bg.media_duration = 3.0;
        bg.extra.insert("cutoutOf".to_string(), json!("bg-source"));
        bg.extra
            .insert("subjectBox".to_string(), json!([0.35, 0.25, 0.30, 0.50]));
        let mut badge = create_layer(LayerType::Rectangle);
        badge.id = "badge".to_string();
        badge.name = "Badge".to_string();
        badge.x = 750.0;
        badge.y = 380.0;
        badge.width = 420.0;
        badge.height = 320.0;
        badge.opacity = 1.0;
        badge.fill = Paint::solid("#e11d48");
        scene.layers = vec![bg, badge];
        doc.scenes = vec![scene.clone()];
        execute_rule_fixes(
            &doc,
            &scene,
            "overlay_covers_subject",
            CheckOptions {
                codes: Some(vec!["overlay_covers_subject".to_string()]),
                ..CheckOptions::data_only()
            },
            &CheckContext::new(),
            &mut verified_rules,
            &mut deferred_frame_shot_rules,
        );
    }

    // 5. speech_cut
    {
        let (mut doc, mut scene) = make_doc_and_scene(4.0, "#111114");
        let mut voice = create_layer(LayerType::Audio);
        voice.id = "voice".to_string();
        voice.name = "Voice".to_string();
        voice.src = "/api/media/voice.wav".to_string();
        voice.media_offset = 0.8;
        voice.media_duration = 2.0;
        voice.media_source_duration = 6.0;
        scene.layers = vec![voice];
        doc.scenes = vec![scene.clone()];
        let mut ctx = CheckContext::new();
        ctx.speech.push(SpeechEntry {
            layer_id: "voice".to_string(),
            src: "/api/media/voice.wav".to_string(),
            music: false,
            transcript: Some(
                serde_json::from_value(json!({
                    "words": [{ "text": "hello", "start": 0.6, "end": 1.1, "p": 0.99 }]
                }))
                .unwrap(),
            ),
            missing: None,
            loudness: None,
            levels: None,
            change: None,
        });
        execute_rule_fixes(
            &doc,
            &scene,
            "speech_cut",
            CheckOptions {
                codes: Some(vec!["speech_cut".to_string()]),
                ..CheckOptions::data_only()
            },
            &ctx,
            &mut verified_rules,
            &mut deferred_frame_shot_rules,
        );
    }

    // 6. voice_under_bed
    {
        let (mut doc, mut scene) = make_doc_and_scene(6.0, "#111114");
        let mut voice_l = create_layer(LayerType::Audio);
        voice_l.id = "v".to_string();
        voice_l.name = "Voice".to_string();
        voice_l.src = "/api/media/v.wav".to_string();
        voice_l.media_duration = 6.0;
        let mut loud_bed = create_layer(LayerType::Audio);
        loud_bed.id = "loud_bed".to_string();
        loud_bed.name = "Loud".to_string();
        loud_bed.src = "/api/media/l.wav".to_string();
        loud_bed.media_duration = 6.0;
        loud_bed.volume = 0.6;
        scene.layers = vec![voice_l, loud_bed];
        doc.scenes = vec![scene.clone()];
        let make_curve = |f: fn(f64) -> f64| -> AudioLevelsData {
            let lufs: Vec<f64> = (0..60).map(|i| f(i as f64 * 0.1)).collect();
            AudioLevelsData {
                step: 0.1,
                duration: 6.0,
                lufs,
                integrated: Some(-16.0),
            }
        };
        let mut ctx = CheckContext::new();
        ctx.speech = vec![
            SpeechEntry {
                layer_id: "v".to_string(),
                src: "/api/media/v.wav".to_string(),
                music: false,
                transcript: Some(
                    serde_json::from_value(json!({
                        "words": [
                            { "text": "We", "start": 0.5, "end": 0.8, "p": 0.99 },
                            { "text": "keep", "start": 0.8, "end": 1.1, "p": 0.99 },
                            { "text": "going", "start": 1.1, "end": 1.5, "p": 0.99 },
                            { "text": "anyway.", "start": 1.5, "end": 2.0, "p": 0.99 }
                        ]
                    }))
                    .unwrap(),
                ),
                missing: None,
                loudness: None,
                levels: Some(make_curve(|t| if t >= 1.1 { -28.0 } else { -12.0 })),
                change: None,
            },
            SpeechEntry {
                layer_id: "loud_bed".to_string(),
                src: "/api/media/l.wav".to_string(),
                music: true,
                transcript: None,
                missing: None,
                loudness: None,
                levels: Some(make_curve(|_| -25.0)),
                change: None,
            },
        ];
        execute_rule_fixes(
            &doc,
            &scene,
            "voice_under_bed",
            CheckOptions {
                codes: Some(vec!["voice_under_bed".to_string()]),
                ..CheckOptions::data_only()
            },
            &ctx,
            &mut verified_rules,
            &mut deferred_frame_shot_rules,
        );
    }

    // 7. head_cut_off (emits frame_shot)
    {
        let (mut doc, mut scene) = make_doc_and_scene(3.0, "#111114");
        let mut person_vid = create_layer(LayerType::Video);
        person_vid.id = "person".to_string();
        person_vid.name = "Person".to_string();
        person_vid.src = "/api/media/person.mp4".to_string();
        person_vid.width = 1920.0;
        person_vid.height = 1080.0;
        person_vid.media_duration = 3.0;
        scene.layers = vec![person_vid];
        doc.scenes = vec![scene.clone()];
        let mut ctx = CheckContext::new();
        ctx.media_sizes.insert(
            "/api/media/person.mp4".to_string(),
            MediaSize {
                width: 1920.0,
                height: 1080.0,
                is_screenshot: false,
            },
        );
        ctx.people.insert(
            "/api/media/person.mp4".to_string(),
            PeopleData {
                samples: vec![
                    PeopleSample {
                        t: 0.0,
                        faces: Vec::new(),
                        bodies: vec![[0.2, 0.0, 0.4, 0.8]],
                        head_cut: true,
                        saliency: Vec::new(),
                    },
                    PeopleSample {
                        t: 1.5,
                        faces: Vec::new(),
                        bodies: vec![[0.2, 0.0, 0.4, 0.8]],
                        head_cut: true,
                        saliency: Vec::new(),
                    },
                ],
            },
        );
        execute_rule_fixes(
            &doc,
            &scene,
            "head_cut_off",
            CheckOptions {
                codes: Some(vec!["head_cut_off".to_string()]),
                ..CheckOptions::data_only()
            },
            &ctx,
            &mut verified_rules,
            &mut deferred_frame_shot_rules,
        );
    }

    // 8. off_beat (50ms near-miss snaps auto:true onto beat grid)
    {
        let (mut doc, mut scene) = make_doc_and_scene(4.0, "#111114");
        doc.rhythm = Some(Rhythm {
            bpm: 120.0,
            offset: 0.0,
        });
        let mut card = make_text("card", "Beat Title", 400.0, 300.0, 64.0, 4.0);
        card.role = Some(LayerRole::Headline);
        card.animations.push(make_timed_anim(
            "card.mv", "x", 400.0, 600.0, 1.05, 1.45, "easeOut",
        ));
        scene.layers = vec![card];
        doc.scenes = vec![scene.clone()];
        let mut ctx = CheckContext::new();
        ctx.output_fps = 30.0;
        execute_rule_fixes(
            &doc,
            &scene,
            "off_beat",
            CheckOptions {
                codes: Some(vec!["off_beat".to_string()]),
                ..CheckOptions::data_only()
            },
            &ctx,
            &mut verified_rules,
            &mut deferred_frame_shot_rules,
        );
    }

    for rule in [
        "contrast",
        "text_collision",
        "stacked_label",
        "reading_time",
        "small_on_empty",
        "overlay_covers_subject",
        "speech_cut",
        "voice_under_bed",
        "off_beat",
    ] {
        assert!(
            verified_rules.contains(rule),
            "rule {rule} was not executed through kino_ops::apply_operations (got {verified_rules:?})"
        );
    }
    assert!(
        deferred_frame_shot_rules.contains("head_cut_off"),
        "expected head_cut_off frame_shot contract check"
    );
}

#[test]
fn auto_mix_plan_levels_voice_ducks_music_and_respects_locks_and_mutes() {
    let (mut doc, mut scene) = make_doc_and_scene(10.0, "#101218");

    let mut voice = create_layer(LayerType::Audio);
    voice.id = "voice".to_string();
    voice.name = "Voice".to_string();
    voice.src = "/media/voice.wav".to_string();
    voice.media_duration = 10.0;
    voice.volume = 0.5;

    let mut bed = create_layer(LayerType::Audio);
    bed.id = "music".to_string();
    bed.name = "music".to_string();
    bed.src = "/media/bed.mp3".to_string();
    bed.media_duration = 10.0;
    bed.volume = 0.9;

    let mut locked_bed = create_layer(LayerType::Audio);
    locked_bed.id = "music_locked".to_string();
    locked_bed.name = "music locked".to_string();
    locked_bed.src = "/media/bed2.mp3".to_string();
    locked_bed.media_duration = 10.0;
    locked_bed.volume = 0.77;

    let mut muted_bed = create_layer(LayerType::Audio);
    muted_bed.id = "music_muted".to_string();
    muted_bed.name = "music muted".to_string();
    muted_bed.src = "/media/bed3.mp3".to_string();
    muted_bed.media_duration = 10.0;
    muted_bed.volume = 0.0;

    scene.layers = vec![voice, bed, locked_bed, muted_bed];
    doc.scenes = vec![scene];

    let mut voice_lufs = HashMap::new();
    voice_lufs.insert("voice".to_string(), -24.0);
    let mut music_lufs = HashMap::new();
    music_lufs.insert("music".to_string(), -12.0);
    music_lufs.insert("music_locked".to_string(), -12.0);
    music_lufs.insert("music_muted".to_string(), -12.0);
    let mut speech_spans = HashMap::new();
    speech_spans.insert(
        "voice".to_string(),
        vec![TimeSpan {
            start: 1.0,
            end: 4.0,
        }],
    );
    let mut locked_layers = HashSet::new();
    locked_layers.insert("music_locked".to_string());

    let receipt = auto_mix_plan(
        &mut doc,
        "s1",
        &AutoMixOptions {
            voice_lufs,
            music_lufs,
            locked_layers,
            speech_spans,
            target_voice_lufs: -16.0,
        },
    )
    .expect("auto_mix_plan");

    let by_id = |id: &str| doc.scenes[0].layers.iter().find(|l| l.id == id).expect(id);
    let voice_layer = by_id("voice");
    assert_eq!(
        voice_layer.voice_level,
        Some(-16.0),
        "quiet voice (-24 LUFS) should target -16.0 LUFS"
    );
    assert!(
        voice_layer.voice_lift.is_some_and(|db| db > 0.0),
        "quiet voice (-24 LUFS) must get positive voice_lift dB toward -16 LUFS, got {:?}",
        voice_layer.voice_lift
    );
    assert!(
        receipt
            .leveled_voices
            .iter()
            .any(|(id, db)| id == "voice" && *db > 0.0),
        "receipt should record leveled voice: {:?}",
        receipt
    );
    assert!(
        by_id("music").volume < 0.9,
        "unlocked music bed must be lowered relative to speech, got {}",
        by_id("music").volume
    );
    assert!(
        !by_id("music").animations.is_empty(),
        "unlocked music overlapping speech_spans should receive ducking animations"
    );
    assert!(
        receipt.ducked_music.iter().any(|id| id == "music"),
        "receipt should record ducked music layer: {:?}",
        receipt
    );
    assert!(
        (by_id("music_locked").volume - 0.77).abs() < 1e-6,
        "locked music bed must stay untouched at 0.77, got {}",
        by_id("music_locked").volume
    );
    assert_eq!(
        by_id("music_muted").volume,
        0.0,
        "muted music bed (0.0) must never be unmuted"
    );
}
