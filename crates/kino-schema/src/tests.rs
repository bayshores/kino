use serde_json::{Value, json};

use crate::*;

#[test]
fn exact_constants_match_kino_js() {
    assert_eq!(DOCUMENT_VERSION, 6);
    assert_eq!(STORE_VERSION, 1);
    assert_eq!(MAX_UPLOAD_BYTES, 100 * 1024 * 1024);
    assert_eq!(MAX_TIME, 600.0);
    assert_eq!(MAX_MEDIA_SECONDS, 86_400.0);
    assert_eq!(MAX_SCENES, 100);
    assert_eq!(MAX_LAYERS_PER_SCENE, 5_000);
    assert_eq!(MAX_LAYERS_TOTAL, 10_000);
    assert_eq!(MAX_ANIMATIONS_PER_LAYER, 256);
    assert_eq!(MAX_ANIMATIONS_TOTAL, 50_000);
    assert_eq!(MAX_TREE_NODES, 250_000);
    assert_eq!(MAX_TREE_DEPTH, 64);
    assert_eq!(MAX_STRING_LENGTH, 2_000_000);
    assert_eq!(MAX_COORDINATE, 1_000_000.0);
    assert_eq!(MAX_DIMENSION, 65_536.0);
    assert_eq!(MAX_ANIMATION_GROUP_DEPTH, 8);
}

#[test]
fn rational_fps_parsing_math_and_round_trip() {
    for rate in [24u32, 25, 30, 60, 1, 120] {
        let parsed: FrameRate = serde_json::from_value(json!(rate)).unwrap();
        assert_eq!(parsed, FrameRate { num: rate, den: 1 });
        assert_eq!(parsed.ffmpeg_rate(), rate.to_string());
        let serialized = serde_json::to_value(parsed).unwrap();
        assert_eq!(serialized, json!(rate));
    }

    let inputs_23 = [
        json!(23.976),
        json!(23.98),
        json!(24000.0 / 1001.0),
        json!("23.976"),
        json!("24000/1001"),
        json!({"num": 24000, "den": 1001}),
    ];
    for v in inputs_23 {
        let fr: FrameRate = serde_json::from_value(v).unwrap();
        assert_eq!(fr, FrameRate::FPS_23_976);
        assert_eq!(fr.ffmpeg_rate(), "24000/1001");
        assert_eq!(fr.label(), "23.976");
        let rt: FrameRate = serde_json::from_value(serde_json::to_value(fr).unwrap()).unwrap();
        assert_eq!(rt, FrameRate::FPS_23_976);
    }

    let inputs_29 = [
        json!(29.97),
        json!("29.97"),
        json!("30000 / 1001"),
        json!({"num": 30000, "den": 1001}),
    ];
    for v in inputs_29 {
        let fr: FrameRate = serde_json::from_value(v).unwrap();
        assert_eq!(fr, FrameRate::FPS_29_97);
        assert_eq!(fr.ffmpeg_rate(), "30000/1001");
        assert!((fr.frame_to_time(300) - 10.01).abs() < 1e-12);
        assert_eq!(fr.nearest_frame(10.01), 300);
        assert!(fr.on_frame(10.01));
    }

    let fr_59: FrameRate = serde_json::from_value(json!({"num": 60000, "den": 1001})).unwrap();
    assert_eq!(fr_59, FrameRate::FPS_59_94);
    assert_eq!(fr_59.label(), "59.94");
    assert_eq!(fr_59.to_rational_json(), json!({"num": 60000, "den": 1001}));

    for bad in [
        json!(0),
        json!(121),
        json!(29.5),
        json!("60/2"),
        json!({"num": 25000, "den": 1001}),
    ] {
        assert!(serde_json::from_value::<FrameRate>(bad).is_err());
    }
}

#[test]
fn validation_rejects_depth_nodes_unsafe_keys_and_bad_numbers() {
    // Depth > 64 rejected before migration
    let mut deep = json!(1);
    for _ in 0..=MAX_TREE_DEPTH {
        deep = json!({ "a": deep });
    }
    let err = parse_document_value(deep).unwrap_err();
    assert!(err.to_string().contains("nested too deeply"));

    // Node count > 250_000 rejected before migration
    let big_array = Value::Array(vec![Value::Null; MAX_TREE_NODES]);
    let err = validate_json_tree(&big_array).unwrap_err();
    assert!(err.to_string().contains("too many values"));

    // Unsafe object keys rejected
    for unsafe_key in ["__proto__", "constructor", "prototype"] {
        let mut bad_obj = serde_json::Map::new();
        bad_obj.insert(unsafe_key.to_string(), json!("boom"));
        let err = parse_document_value(Value::Object(bad_obj)).unwrap_err();
        assert!(err.to_string().contains("unsafe field name"));
    }

    // NaN / Infinity rejected at JSON parse time
    assert!(parse_document(r#"{"version":6,"id":"d1","name":"n","scenes":[],"x":NaN}"#).is_err());
    assert!(
        parse_document(r#"{"version":6,"id":"d1","name":"n","scenes":[],"x":Infinity}"#).is_err()
    );

    // |n| > 1e12 rejected
    let huge = json!({
        "version": 6,
        "id": "d1",
        "name": "huge",
        "scenes": [],
        "extraNum": 1.5e12
    });
    let err = parse_document_value(huge).unwrap_err();
    assert!(err.to_string().contains("supported range"));

    // Unknown schema versions rejected
    for bad_ver in [0, 7] {
        let bad = json!({ "version": bad_ver, "id": "d1", "name": "n", "scenes": [] });
        assert!(parse_document_value(bad).is_err());
    }
}

#[test]
fn sequential_migrations_v1_through_v6() {
    let v1 = json!({
        "version": 1,
        "id": "doc-v1",
        "name": "Legacy Doc",
        "scenes": [
            {
                "id": "comp-scene",
                "name": "Card",
                "width": 300,
                "height": 200,
                "duration": 2,
                "background": "#11223300",
                "isComponent": true,
                "layers": [
                    {
                        "id": "photo",
                        "type": "image",
                        "src": "/api/media/photo.png"
                    },
                    {
                        "id": "grp",
                        "type": "group"
                    }
                ]
            },
            {
                "id": "main",
                "name": "Main",
                "width": 640,
                "height": 360,
                "duration": 4,
                "background": "#00000000",
                "layers": [
                    {
                        "id": "title",
                        "type": "text",
                        "text": "Hello",
                        "fontSize": 40,
                        "letterSpacing": 4
                    },
                    {
                        "id": "subtitle",
                        "type": "text",
                        "text": "Default 48",
                        "letterSpacing": 4.8
                    },
                    {
                        "id": "vid",
                        "type": "video",
                        "src": "/api/media/clip.mp4"
                    },
                    {
                        "id": "card-inst",
                        "type": "component",
                        "componentSceneId": "comp-scene",
                        "componentOverrides": {
                            "photo": { "radius": 24, "opacity": 0.5 },
                            "grp": { "clipContent": true }
                        }
                    }
                ]
            }
        ]
    });

    let migrated_raw = migrate_document_value(v1.clone());
    assert_eq!(migrated_raw["version"], json!(6));
    assert_eq!(migrated_raw["scenes"][0]["background"], json!("#112233"));
    assert_eq!(migrated_raw["scenes"][0]["backgroundEnabled"], json!(false));
    assert_eq!(migrated_raw["scenes"][0]["backgroundAnimations"], json!([]));
    assert_eq!(migrated_raw["scenes"][1]["background"], json!("#ffffff"));
    assert_eq!(migrated_raw["scenes"][1]["backgroundEnabled"], json!(false));
    assert_eq!(
        migrated_raw["scenes"][0]["layers"][0]["inactiveBoxStyles"],
        json!(["stroke", "corners"])
    );
    assert_eq!(
        migrated_raw["scenes"][0]["layers"][1]["inactiveBoxStyles"],
        json!(["fill", "stroke", "corners"])
    );
    assert_eq!(
        migrated_raw["scenes"][1]["layers"][3]["legacyStyleOverrides"],
        json!(true)
    );

    let doc = parse_document_value(v1).unwrap();
    assert_eq!(doc.version, 6);
    let main = &doc.scenes[1];
    assert!(!main.background_enabled);
    assert_eq!(main.background, Paint::Solid("#ffffff".to_string()));
    assert!((main.layers[0].letter_spacing - 10.0).abs() < 1e-9);
    assert!((main.layers[1].letter_spacing - 10.0).abs() < 1e-9);
    assert_eq!(main.layers[2].media_freeze, MediaFreeze::Both);
    assert_eq!(main.layers[0].media_freeze, MediaFreeze::None);
    let inst = &main.layers[3];
    assert_eq!(inst.width, 300.0);
    assert_eq!(inst.height, 200.0);
    let overrides = inst.component_overrides.as_ref().unwrap();
    assert!(!overrides.contains_key("grp"));
    assert!(!overrides["photo"].contains_key("radius"));
    assert_eq!(overrides["photo"]["opacity"], json!(0.5));

    // Also verify v4 and v5 pass through cleanly to v6
    for old_ver in [4u32, 5u32] {
        let m = migrate_document_value(json!({
            "version": old_ver,
            "id": "d",
            "name": "N",
            "scenes": []
        }));
        assert_eq!(m["version"], json!(6));
    }
}

#[test]
fn video_media_freeze_null_becomes_none() {
    let raw = json!({
        "version": 6,
        "id": "doc-mf",
        "name": "Media Freeze",
        "scenes": [{
            "id": "s1",
            "layers": [
                { "id": "v-default", "type": "video" },
                { "id": "v-null", "type": "video", "mediaFreeze": null },
                { "id": "v-first", "type": "video", "mediaFreeze": "first" }
            ]
        }]
    });
    let doc = parse_document_value(raw).unwrap();
    assert_eq!(doc.scenes[0].layers[0].media_freeze, MediaFreeze::Both);
    assert_eq!(doc.scenes[0].layers[1].media_freeze, MediaFreeze::None);
    assert_eq!(doc.scenes[0].layers[2].media_freeze, MediaFreeze::First);
}

#[test]
fn all_eleven_layer_types_and_all_animation_kinds_and_gradients() {
    let mut doc = create_document();
    doc.id = "all-types".to_string();
    doc.fps = Some(FrameRate::FPS_29_97);

    let mut comp_scene = create_scene_with_id("comp-main");
    comp_scene.is_component = true;
    comp_scene
        .layers
        .push(create_layer_with_id(LayerType::Rectangle, "comp-bg"));

    let mut main_scene = create_scene_with_id("main");
    let mut layers = Vec::new();
    for (idx, ty) in LayerType::ALL.iter().enumerate() {
        let mut l = create_layer_with_id(*ty, format!("layer-{idx}"));
        match ty {
            LayerType::Rectangle => {
                l.fill = Paint::Gradient(Gradient {
                    kind: GradientType::Linear,
                    angle: 45.0,
                    stops: vec![
                        GradientStop {
                            id: Some("s0".into()),
                            offset: 0.0,
                            color: "#ff0000".into(),
                            extra: Default::default(),
                        },
                        GradientStop {
                            id: Some("s1".into()),
                            offset: 1.0,
                            color: "#0000ff".into(),
                            extra: Default::default(),
                        },
                    ],
                    extra: Default::default(),
                });
                l.animations = vec![
                    Animation::In(TimedAnimation {
                        id: "anim-in".into(),
                        name: "Fade in".into(),
                        start: 0.0,
                        duration: 0.5,
                        easing: EasingSpec::Named("smooth".into()),
                        intensity: Some(50),
                        from: [("opacity".into(), json!(0.0))].into(),
                        to: [("opacity".into(), json!(1.0))].into(),
                        unit: None,
                        stagger: None,
                        delays: None,
                        order: None,
                        order_seed: None,
                        scatter: None,
                        range: None,
                        smoothing: None,
                        smoothing_intensity: None,
                        text_anchor: None,
                        text_clip: None,
                        anchor: None,
                        motion_path: None,
                        enabled: None,
                        shadow_channels: None,
                        from_current: None,
                        preset: None,
                        discrete: None,
                        keys: None,
                        behavior: None,
                        fill: None,
                        extra: Default::default(),
                    }),
                    Animation::Out(TimedAnimation {
                        id: "anim-out".into(),
                        name: "Fade out".into(),
                        start: 3.0,
                        duration: 0.5,
                        easing: EasingSpec::CubicBezier([0.2, 0.0, 0.8, 1.0]),
                        intensity: None,
                        from: [("opacity".into(), json!(1.0))].into(),
                        to: [("opacity".into(), json!(0.0))].into(),
                        unit: None,
                        stagger: None,
                        delays: None,
                        order: None,
                        order_seed: None,
                        scatter: None,
                        range: None,
                        smoothing: None,
                        smoothing_intensity: None,
                        text_anchor: None,
                        text_clip: None,
                        anchor: None,
                        motion_path: None,
                        enabled: None,
                        shadow_channels: None,
                        from_current: None,
                        preset: None,
                        discrete: None,
                        keys: None,
                        behavior: None,
                        fill: None,
                        extra: Default::default(),
                    }),
                    Animation::Custom(TimedAnimation {
                        id: "anim-custom".into(),
                        name: "Move".into(),
                        start: 0.5,
                        duration: 1.0,
                        easing: EasingSpec::Named("expo-out".into()),
                        intensity: None,
                        from: [("x".into(), json!(0.0))].into(),
                        to: [("x".into(), json!(200.0))].into(),
                        unit: None,
                        stagger: None,
                        delays: None,
                        order: None,
                        order_seed: None,
                        scatter: None,
                        range: None,
                        smoothing: None,
                        smoothing_intensity: None,
                        text_anchor: None,
                        text_clip: None,
                        anchor: None,
                        motion_path: None,
                        enabled: None,
                        shadow_channels: None,
                        from_current: None,
                        preset: None,
                        discrete: None,
                        keys: Some(vec![
                            AnimationKey {
                                t: 0.0,
                                value: [("x".into(), json!(0.0))].into(),
                                ease: None,
                            },
                            AnimationKey {
                                t: 0.5,
                                value: [("x".into(), json!(120.0))].into(),
                                ease: Some(EasingSpec::Named("linear".into())),
                            },
                            AnimationKey {
                                t: 1.0,
                                value: [("x".into(), json!(200.0))].into(),
                                ease: None,
                            },
                        ]),
                        behavior: Some(BehaviorSpec {
                            wiggle: Some(WiggleBehavior {
                                amount: AmountSpec::Scalar(4.0),
                                rate: Some(2.0),
                                seed: Some(7),
                                decay: None,
                            }),
                            ..Default::default()
                        }),
                        fill: Some(AnimationFillMode::Both),
                        extra: Default::default(),
                    }),
                    Animation::Hide(VisibilityAnimation {
                        id: "anim-hide".into(),
                        name: "Hide".into(),
                        start: 2.0,
                        enabled: None,
                        extra: Default::default(),
                    }),
                    Animation::Show(VisibilityAnimation {
                        id: "anim-show".into(),
                        name: "Show".into(),
                        start: 2.5,
                        enabled: None,
                        extra: Default::default(),
                    }),
                    Animation::Composed(ComposedAnimation {
                        id: "anim-comp".into(),
                        name: "Group".into(),
                        start: 1.0,
                        enabled: None,
                        animations: vec![Animation::Effect(EffectAnimation {
                            id: "anim-fx".into(),
                            name: "Glow".into(),
                            effect: "glow".into(),
                            start: 0.2,
                            duration: 0.8,
                            easing: EasingSpec::Named("smooth".into()),
                            intensity: None,
                            from: None,
                            to: [("intensity".into(), json!(0.8))].into(),
                            code: None,
                            inputs: Default::default(),
                            data: Default::default(),
                            models: Default::default(),
                            keep_still: Some(KeepStill::End),
                            behavior: None,
                            peak: None,
                            return_duration: None,
                            enabled: None,
                            extra: Default::default(),
                        })],
                        extra: Default::default(),
                    }),
                ];
            }
            LayerType::Ellipse => {
                l.fill = Paint::Gradient(Gradient {
                    kind: GradientType::Radial,
                    angle: 0.0,
                    stops: vec![
                        GradientStop {
                            id: None,
                            offset: 0.0,
                            color: "#ffffff".into(),
                            extra: Default::default(),
                        },
                        GradientStop {
                            id: None,
                            offset: 1.0,
                            color: "#000000".into(),
                            extra: Default::default(),
                        },
                    ],
                    extra: Default::default(),
                });
            }
            LayerType::Star => {
                l.fill = Paint::Gradient(Gradient {
                    kind: GradientType::Conic,
                    angle: 90.0,
                    stops: vec![
                        GradientStop {
                            id: None,
                            offset: 0.0,
                            color: "#ff00ff".into(),
                            extra: Default::default(),
                        },
                        GradientStop {
                            id: None,
                            offset: 1.0,
                            color: "#00ffff".into(),
                            extra: Default::default(),
                        },
                    ],
                    extra: Default::default(),
                });
            }
            LayerType::Text => {
                l.text = "Score: 100 😀".into();
                l.text_style_ranges = Some(vec![TextStyleRange {
                    start: 7,
                    end: 13,
                    style: TextRangeStyle {
                        font_weight: Some(700.0),
                        fill: Some(Paint::solid("#ff3300")),
                        ..Default::default()
                    },
                }]);
                l.animations = vec![
                    Animation::ChangeText(TextChangeAnimation {
                        id: "anim-ct".into(),
                        name: "Swap".into(),
                        start: 1.0,
                        text: "Score: 200".into(),
                        overlap: false,
                        out: None,
                        in_effect: None,
                        enabled: None,
                        extra: Default::default(),
                    }),
                    Animation::Counter(CounterAnimation {
                        id: "anim-cnt".into(),
                        name: "Count".into(),
                        start: 1.5,
                        duration: 1.5,
                        easing: EasingSpec::Named("ease-out".into()),
                        intensity: Some(60),
                        from: 0.0,
                        to: 100.0,
                        step: 1.0,
                        out: None,
                        in_effect: None,
                        enabled: None,
                        extra: Default::default(),
                    }),
                ];
            }
            LayerType::Component => {
                l.component_scene_id = Some("comp-main".into());
            }
            LayerType::Path => {
                l.path = "M 0 0 L 100 0 L 50 100 Z".into();
            }
            LayerType::Script => {
                l.script = Some("export default function draw() {}".into());
            }
            _ => {}
        }
        layers.push(l);
    }
    main_scene.layers = layers;
    doc.scenes = vec![comp_scene, main_scene];

    let json_text = serialize_document(&doc).unwrap();
    let parsed = parse_document(&json_text).unwrap();
    assert_eq!(parsed.scenes[1].layers.len(), 12);
    assert_eq!(parsed.fps, Some(FrameRate::FPS_29_97));
    assert_eq!(parsed.scenes[1].layers[0].animations.len(), 6);
    assert_eq!(parsed.scenes[1].layers[3].animations.len(), 2);
}

#[test]
fn composed_animation_depth_limit_enforced() {
    let mut inner = json!({
        "id": "leaf",
        "name": "Leaf",
        "kind": "hide",
        "start": 0.1
    });
    for depth in 0..9 {
        inner = json!({
            "id": format!("grp-{depth}"),
            "name": format!("Group {depth}"),
            "kind": "composed",
            "start": 0.0,
            "animations": [inner]
        });
    }
    let doc = json!({
        "version": 6,
        "id": "d-comp-depth",
        "name": "Too Deep",
        "scenes": [{
            "id": "s1",
            "layers": [{
                "id": "l1",
                "type": "rectangle",
                "animations": [inner]
            }]
        }]
    });
    let err = parse_document_value(doc).unwrap_err();
    assert!(err.to_string().contains("8 levels"));
}

#[test]
fn lossless_unknown_field_round_trip() {
    let input = json!({
        "version": 6,
        "id": "doc-rt",
        "name": "RoundTrip",
        "futureDocFlag": { "enabled": true, "score": 42 },
        "scenes": [{
            "id": "s1",
            "futureSceneMeta": ["a", "b"],
            "layers": [{
                "id": "l1",
                "type": "rectangle",
                "futureLayerProp": 123.5,
                "fill": {
                    "type": "linear",
                    "angle": 90,
                    "futureGradProp": "ok",
                    "stops": [
                        { "offset": 0, "color": "#000000", "futureStopMeta": 1 },
                        { "offset": 1, "color": "#ffffff" }
                    ]
                },
                "animations": [{
                    "id": "a1",
                    "name": "Fade",
                    "kind": "in",
                    "start": 0,
                    "duration": 1,
                    "easing": "smooth",
                    "from": { "opacity": 0 },
                    "to": { "opacity": 1 },
                    "futureAnimTag": "keep-me"
                }]
            }]
        }]
    });

    let parsed = parse_document_value(input).unwrap();
    assert_eq!(
        parsed.extra["futureDocFlag"],
        json!({ "enabled": true, "score": 42 })
    );
    assert_eq!(parsed.scenes[0].extra["futureSceneMeta"], json!(["a", "b"]));
    assert_eq!(
        parsed.scenes[0].layers[0].extra["futureLayerProp"],
        json!(123.5)
    );

    let reserialized = serialize_document(&parsed).unwrap();
    let reparsed = parse_document(&reserialized).unwrap();
    assert_eq!(parsed, reparsed);
}

#[test]
fn parent_hierarchy_and_component_cycle_rejections() {
    // Non-group parent rejected
    let non_group = json!({
        "version": 6,
        "id": "d-parent",
        "name": "Parent",
        "scenes": [{
            "id": "s1",
            "layers": [
                { "id": "r1", "type": "rectangle" },
                { "id": "r2", "type": "rectangle", "parentId": "r1" }
            ]
        }]
    });
    assert!(
        parse_document_value(non_group)
            .unwrap_err()
            .to_string()
            .contains("group layer")
    );

    // Group cycle rejected
    let group_cycle = json!({
        "version": 6,
        "id": "d-cycle",
        "name": "Cycle",
        "scenes": [{
            "id": "s1",
            "layers": [
                { "id": "g1", "type": "group", "parentId": "g2" },
                { "id": "g2", "type": "group", "parentId": "g1" }
            ]
        }]
    });
    assert!(
        parse_document_value(group_cycle)
            .unwrap_err()
            .to_string()
            .contains("cycle")
    );

    // Component self-cycle rejected
    let comp_cycle = json!({
        "version": 6,
        "id": "d-ccycle",
        "name": "CompCycle",
        "scenes": [{
            "id": "c1",
            "isComponent": true,
            "layers": [{
                "id": "inst",
                "type": "component",
                "componentSceneId": "c1"
            }]
        }]
    });
    assert!(
        parse_document_value(comp_cycle)
            .unwrap_err()
            .to_string()
            .contains("cycle")
    );
}

#[test]
fn easing_aliases_and_security_and_text_range_rejections() {
    assert_eq!(
        EasingSpec::Named("Slow down".into()).normalize().unwrap(),
        EasingSpec::Named("ease-out".into())
    );
    assert_eq!(
        EasingSpec::Named("snap".into()).normalize().unwrap(),
        EasingSpec::Named("expo-out".into())
    );
    assert_eq!(
        EasingSpec::Named("custom".into()).normalize().unwrap(),
        EasingSpec::CubicBezier([0.5, 0.0, 0.5, 1.0])
    );
    // The names CSS and animation libraries share, in any spelling, and cubic-bezier().
    for family in [
        "Sine", "Quad", "Cubic", "Quart", "Quint", "Expo", "Circ", "Back",
    ] {
        for way in ["In", "Out", "InOut"] {
            let name = format!("ease{way}{family}");
            assert!(
                EasingSpec::Named(name.clone()).normalize().is_ok(),
                "{name}"
            );
        }
    }
    let curve = |x1, y1, x2, y2| EasingSpec::CubicBezier([x1, y1, x2, y2]);
    for (word, meant) in [
        ("easeOutCubic", curve(0.33, 1.0, 0.68, 1.0)),
        ("ease-in-out-quad", curve(0.45, 0.0, 0.55, 1.0)),
        ("power2.out", curve(0.33, 1.0, 0.68, 1.0)),
        ("cubic-bezier(0.35,0.12,0.2,1)", curve(0.35, 0.12, 0.2, 1.0)),
    ] {
        assert_eq!(
            EasingSpec::Named(word.into()).normalize().unwrap(),
            meant,
            "{word}"
        );
    }
    let refused = EasingSpec::Named("wobbly".into()).normalize().unwrap_err();
    assert!(refused.contains("easeOutCubic"), "{refused}");
    assert!(
        EasingSpec::CubicBezier([1.5, 0.0, 0.5, 1.0])
            .normalize()
            .is_err()
    );

    // Script URL in src rejected
    let bad_src = json!({
        "version": 6,
        "id": "d-xss",
        "name": "XSS",
        "scenes": [{
            "id": "s1",
            "layers": [{ "id": "img", "type": "image", "src": "javascript:alert(1)" }]
        }]
    });
    assert!(
        parse_document_value(bad_src)
            .unwrap_err()
            .to_string()
            .contains("script URLs")
    );

    // Path traversal in fontSource rejected
    let bad_font = json!({
        "version": 6,
        "id": "d-font",
        "name": "Font",
        "scenes": [{
            "id": "s1",
            "layers": [{ "id": "t1", "type": "text", "fontSource": "/api/fonts/../../etc/passwd.ttf" }]
        }]
    });
    assert!(parse_document_value(bad_font).is_err());

    // Overlapping textStyleRanges rejected
    let bad_ranges = json!({
        "version": 6,
        "id": "d-ranges",
        "name": "Ranges",
        "scenes": [{
            "id": "s1",
            "layers": [{
                "id": "t1",
                "type": "text",
                "text": "Hello world",
                "textStyleRanges": [
                    { "start": 0, "end": 5, "style": { "fontWeight": 700 } },
                    { "start": 4, "end": 8, "style": { "fontStyle": "italic" } }
                ]
            }]
        }]
    });
    assert!(
        parse_document_value(bad_ranges)
            .unwrap_err()
            .to_string()
            .contains("overlap")
    );
}

#[test]
fn backdrop_styles_stacked_shadows_and_strokes() {
    let raw = json!({
        "version": 6,
        "id": "d-styles",
        "name": "Styles",
        "scenes": [{
            "id": "s1",
            "layers": [{
                "id": "r1",
                "type": "rectangle",
                "backgroundBlur": { "enabled": true, "radius": 12 },
                "glass": { "enabled": true, "frost": 25 },
                "shadows": [{ "color": "#00000080", "x": 2, "y": 4, "blur": 8, "opacity": 0.5 }],
                "strokes": [{ "color": "#ffffff", "width": 4, "align": "outside", "taper": 0.2, "dash": [8, 4] }]
            }]
        }]
    });
    let doc = parse_document_value(raw).unwrap();
    let layer = &doc.scenes[0].layers[0];
    let bg = layer.background_blur.as_ref().unwrap();
    assert!(bg.enabled);
    assert_eq!(bg.radius, 12.0);
    assert_eq!(bg.blend, 20.0); // filled default
    let glass = layer.glass.as_ref().unwrap();
    assert_eq!(glass.refraction, 50.0); // filled default
    assert_eq!(glass.frost, 25.0);
    let stroke = &layer.strokes.as_ref().unwrap()[0];
    assert_eq!(
        stroke.taper,
        Some(StrokeTaper {
            start: 0.2,
            end: 0.2
        })
    );
}

#[test]
fn board_recording_pin_finish_cues_and_golden_like_document() {
    let board = json!({
        "rev": 2,
        "music": "none",
        "calls": ["Keep cuts tight"],
        "open": ["Check end logo"],
        "shots": [{
            "id": "S1",
            "cue": 0.0,
            "dur": 2.0,
            "pacing": "beat_cut",
            "media": "/api/media/clip.mp4",
            "in": 1.25,
            "crop": [10, 10, 80, 80],
            "subject": { "what": "speaker", "boxes": [[20, 15, 40, 60]], "eyes": 30 },
            "follow": "track",
            "text": {
                "text": "Hello",
                "family": "Inter",
                "weight": 700,
                "size": 72,
                "y": 50,
                "fill": "#ffffff",
                "more": [{ "text": "Sub", "family": "Inter", "weight": 400, "size": 32, "y": 62, "fill": "#cccccc" }]
            },
            "sound": { "keep": [1.0, 2.5] },
            "move": { "kind": "transition", "name": "zoom-through", "ref": "app-trailer@3.2" },
            "why": "Hook shot",
            "alts": [],
            "lift": true,
            "drop": true
        }]
    });

    let recording = json!({
        "version": 1,
        "frame": [1440, 900],
        "scale": 2,
        "duration": 2.0,
        "moves": [[0.0, 100.0, 200.0, 0]],
        "shapes": ["arrow"],
        "clicks": [[0.5, 120.0, 220.0, "left", "person"]],
        "drags": [],
        "keys": [[1.0, "letter", 0]],
        "marks": [[0.2, "start"]],
        "carets": [],
        "scrolls": []
    });

    let scene = json!({
        "id": "main",
        "name": "rectangle-corners",
        "width": 640,
        "height": 360,
        "duration": 2,
        "background": "#f4f1ea",
        "finish": true,
        "letterbox": 2.35,
        "tracks": [{
            "name": "face",
            "layerId": "vid1",
            "src": "/api/media/clip.mp4",
            "at": 0.0,
            "samples": [[0.0, 320.0, 180.0, 100.0, 100.0, 0.95]]
        }],
        "layers": [
            {
                "id": "rounded",
                "name": "rounded",
                "type": "rectangle",
                "x": 40,
                "y": 70,
                "width": 160,
                "height": 120,
                "radius": 28,
                "fill": "#2f6fdf",
                "pin": {
                    "track": "face",
                    "offset": [0, -40],
                    "scale": false,
                    "path": [[0.0, 320.0, 180.0, 100.0, 100.0, 0.95]]
                },
                "animations": [{
                    "id": "rounded-resize",
                    "name": "rounded-resize",
                    "kind": "custom",
                    "start": 0,
                    "duration": 1.2,
                    "easing": "smooth",
                    "from": { "width": 40, "height": 30 },
                    "to": { "width": 160, "height": 120 },
                    "anchor": "center"
                }]
            },
            {
                "id": "vid1",
                "name": "Screen",
                "type": "video",
                "src": "/api/media/clip.mp4",
                "recording": recording
            }
        ]
    });

    let golden_doc = json!({
        "version": 6,
        "id": "golden-rectangle-corners",
        "name": "rectangle-corners",
        "fps": "24000/1001",
        "videoType": "promo",
        "rhythm": { "bpm": 120, "offset": 0.25 },
        "cues": [
            { "name": "drop", "time": 2.0, "kind": "accent", "weight": 0.9, "band": "low", "rank": 1, "downbeat": true },
            { "name": "intro", "time": 0.5, "kind": "marker" }
        ],
        "clipLinks": [
            { "a": "/api/media/cam-a.mp4", "b": "/api/media/cam-b.mp4", "lag": -0.125, "confidence": 0.98 }
        ],
        "brands": [{
            "name": "acme",
            "colors": { "bg": "#111111", "accent": "#FF6B4A" },
            "fonts": [{ "family": "Inter", "weight": 700 }],
            "motion": "snappy"
        }],
        "sources": [
            { "name": "brief", "text": "Launch video for kino." },
            { "name": "BRIEF", "text": "duplicate ignored" }
        ],
        "board": board,
        "scenes": [scene]
    });

    let doc = parse_document_value(golden_doc).unwrap();
    assert_eq!(doc.fps, Some(FrameRate::FPS_23_976));
    let cues = doc.cues.as_ref().unwrap();
    assert_eq!(cues[0].name, "intro");
    assert_eq!(cues[1].name, "drop");
    assert_eq!(doc.sources.as_ref().unwrap().len(), 1);
    assert_eq!(doc.scenes[0].finish, Some(SceneFinish::start_preset()));
    assert_eq!(doc.scenes[0].letterbox, Some(2.35));
    assert_eq!(doc.board.as_ref().unwrap().shots.len(), 1);
    assert!(doc.scenes[0].layers[1].recording.is_some());
}

#[test]
fn piece_settings_and_store_schemas() {
    let piece_val = json!({
        "format": "kino.piece",
        "version": 1,
        "name": "Lower Third",
        "description": "Reusable speaker title",
        "kind": "layers",
        "envelope": { "format": "kino.clipboard", "kind": "layers", "layers": [] },
        "canvas": { "width": 1920, "height": 1080 },
        "length": 2.5,
        "layerNames": ["Title"],
        "layerCount": 1,
        "media": []
    });
    let piece = parse_piece_value(&piece_val).unwrap();
    assert_eq!(piece.version, PIECE_VERSION);
    assert_eq!(piece.kind, PieceKind::Layers);

    // Invalid piece rejected
    assert!(parse_piece_value(&json!({"format": "wrong", "version": 1})).is_err());

    let (settings, dropped) = load_settings(&json!({
        "exports": { "fps": "29.97", "format": "mov", "resolution": "4K" },
        "compute": { "framesAtOnce": 4, "draftWidth": 640, "maxHelperAgents": 4 },
        "appearance": {
            "appIcon": "film-frame",
            "dockLayout": "split-islands",
            "stageMode": "pinned",
            "pinnedStageId": "seascape",
            "scrimOpacity": 35,
            "stageMotion": "still",
            "easterEggs": false,
            "unlockedStages": ["angel-hour", "angel-hour", "late-night-cut"],
            "disabledStages": ["concrete"]
        },
        "agents": {
            "models": { "codex": "gpt-a", "agy": "two words", "other": "x" },
            "efforts": { "codex": "xhigh", "agy": "High!" }
        },
        "unknownTopKey": 123
    }));
    // A model per agent app is kept; a bad id or an unknown app is dropped.
    assert_eq!(settings.agents.models.len(), 1);
    assert_eq!(settings.agents.models["codex"], "gpt-a");
    assert!(
        dropped
            .iter()
            .any(|d| d == "agents.models.agy: invalid model")
    );
    // A level per agent app likewise.
    assert_eq!(settings.agents.efforts.len(), 1);
    assert_eq!(settings.agents.efforts["codex"], "xhigh");
    assert_eq!(settings.exports.fps, FrameRate::FPS_29_97);
    assert_eq!(settings.exports.format, ExportFormat::Mov);
    assert_eq!(settings.exports.resolution, "4k");
    assert_eq!(settings.compute.frames_at_once, FramesAtOnce::Count(4));
    assert_eq!(settings.compute.max_helper_agents, 4);
    let (_, bad_helpers_dropped) = load_settings(&json!({
        "compute": { "maxHelperAgents": 99 }
    }));
    assert!(
        bad_helpers_dropped
            .iter()
            .any(|d| d == "compute.maxHelperAgents: out of bounds")
    );
    let (_, zero_helpers_dropped) = load_settings(&json!({
        "compute": { "maxHelperAgents": 0 }
    }));
    assert!(
        zero_helpers_dropped
            .iter()
            .any(|d| d == "compute.maxHelperAgents: out of bounds")
    );
    assert_eq!(settings.appearance.dock_layout, DockLayoutId::SplitIslands);
    assert_eq!(settings.appearance.stage_mode, StageMode::Pinned);
    assert_eq!(settings.appearance.pinned_stage_id, "seascape");
    assert_eq!(settings.appearance.scrim_opacity, 35);
    assert_eq!(settings.appearance.stage_motion, StageMotion::Still);
    assert_eq!(settings.appearance.app_icon, AppIcon::FilmFrame);
    for icon in AppIcon::ALL {
        assert_eq!(serde_json::to_value(icon).unwrap(), json!(icon.id()));
    }
    let (odd, said) = load_settings(&json!({ "appearance": { "appIcon": "chrome" } }));
    assert_eq!(odd.appearance.app_icon, AppIcon::Countdown);
    assert!(said[0].contains("jump-cut"), "{said:?}");
    assert!(!settings.appearance.easter_eggs);
    assert_eq!(
        settings.appearance.unlocked_stages,
        vec!["angel-hour".to_string(), "late-night-cut".to_string()]
    );
    assert_eq!(
        settings.appearance.disabled_stages,
        vec!["concrete".to_string()]
    );
    assert_eq!(dropped.len(), 4);
    assert_eq!(SettingsBounds::FRAMES_AT_ONCE.max, 8);
    assert_eq!(SettingsBounds::SCRIM_OPACITY.max, 70);

    let store_json = json!({
        "version": 1,
        "folders": [{
            "id": "folder-1",
            "name": "Clients",
            "createdAt": "2026-01-01T00:00:00Z"
        }],
        "projects": [{
            "document": {
                "version": 1,
                "id": "proj-1",
                "name": "Demo",
                "scenes": [{
                    "id": "s1",
                    "background": "#00000000",
                    "layers": []
                }]
            },
            "revision": 2,
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-02T00:00:00Z",
            "folderId": "folder-1",
            "trashedAt": null,
            "comments": [
                {
                    "id": "c1",
                    "text": "Looks sharp",
                    "author": "Sean",
                    "createdAt": "2026-01-02T00:00:00Z",
                    "resolved": false,
                    "sceneId": "s1",
                    "time": 0.5
                },
                {
                    "id": "c2",
                    "text": "Agreed",
                    "author": "Guest",
                    "createdAt": "2026-01-02T00:01:00Z",
                    "resolved": false,
                    "parentId": "c1"
                }
            ]
        }]
    });
    let (store, projects) = read_store(store_json).unwrap();
    assert_eq!(store.version, STORE_VERSION);
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].document.version, DOCUMENT_VERSION);
    assert!(!projects[0].document.scenes[0].background_enabled);
    assert_eq!(projects[0].comments.len(), 2);

    // Reply-to-reply rejected in store comments
    let bad_reply = json!({
        "version": 1,
        "folders": [],
        "projects": [{
            "document": { "version": 6, "id": "p1", "name": "Demo", "scenes": [] },
            "revision": 1,
            "createdAt": "2026-01-01T00:00:00Z",
            "updatedAt": "2026-01-01T00:00:00Z",
            "folderId": null,
            "trashedAt": null,
            "comments": [
                { "id": "c1", "text": "a", "author": "A", "createdAt": "t", "resolved": false },
                { "id": "c2", "text": "b", "author": "B", "createdAt": "t", "resolved": false, "parentId": "c1" },
                { "id": "c3", "text": "c", "author": "C", "createdAt": "t", "resolved": false, "parentId": "c2" }
            ]
        }]
    });
    assert!(read_store(bad_reply).is_err());
}

#[test]
fn parse_real_kino_golden_scenes_when_present() {
    let fixture_path = std::path::Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/golden-scenes.json"
    ));
    let raw = std::fs::read(fixture_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", fixture_path.display()));
    let fixtures: Vec<Value> =
        serde_json::from_slice(&raw).expect("valid JSON in golden-scenes.json");
    assert!(
        fixtures.len() >= 38,
        "expected at least 38 frozen golden fixtures, got {}",
        fixtures.len()
    );
    for entry in fixtures {
        let name = entry["name"].as_str().unwrap_or("unknown");
        let doc_val = entry["document"].clone();
        let parsed = parse_document_value(doc_val)
            .unwrap_or_else(|e| panic!("failed to parse frozen golden scene '{name}': {e}"));
        let serialized = serialize_document(&parsed)
            .unwrap_or_else(|e| panic!("failed to serialize frozen golden scene '{name}': {e}"));
        let reparsed = parse_document(&serialized)
            .unwrap_or_else(|e| panic!("failed to re-parse frozen golden scene '{name}': {e}"));
        assert_eq!(
            parsed, reparsed,
            "round-trip mismatch on golden scene '{name}'"
        );
    }
}

#[test]
fn change_text_and_effect_animation_defaults_match_node() {
    let raw = json!({
        "version": 6,
        "id": "doc-defaults",
        "name": "Defaults",
        "scenes": [{
            "id": "s1",
            "layers": [{
                "id": "t1",
                "type": "text",
                "text": "Hello World",
                "animations": [
                    {
                        "id": "chg_1",
                        "kind": "change-text",
                        "name": "Swap",
                        "start": 1.0,
                        "text": "Goodbye Moon",
                        "out": { "preset": "fade-out", "duration": 0.25 },
                        "in": { "preset": "fade-in", "duration": 0.3 }
                    },
                    {
                        "id": "fx_1",
                        "name": "Glow",
                        "kind": "effect",
                        "effect": "glow",
                        "start": 0.0,
                        "duration": 2.0,
                        "to": { "radius": 18, "strength": 0.8 }
                    }
                ]
            }]
        }]
    });

    let doc = parse_document_value(raw).unwrap();
    let anims = &doc.scenes[0].layers[0].animations;
    match &anims[0] {
        Animation::ChangeText(ct) => {
            assert!(!ct.overlap);
            let out = ct.out.as_ref().unwrap();
            assert_eq!(out.preset, "fade-out");
            assert_eq!(out.easing, EasingSpec::Named("smooth".into()));
            assert_eq!(out.unit, TextUnit::Layer);
            assert_eq!(out.stagger, 0.0);
            assert_eq!(out.order, TextUnitOrder::Forward);
            let in_fx = ct.in_effect.as_ref().unwrap();
            assert_eq!(in_fx.preset, "fade-in");
            assert_eq!(in_fx.easing, EasingSpec::Named("smooth".into()));
        }
        other => panic!("expected ChangeText, got {other:?}"),
    }
    match &anims[1] {
        Animation::Effect(fx) => {
            assert_eq!(fx.easing, EasingSpec::Named("linear".into()));
            assert_eq!(fx.keep_still, Some(KeepStill::Both));
            assert_eq!(fx.to["radius"], json!(18));
            assert_eq!(fx.to["strength"], json!(0.8));
            assert_eq!(fx.to["passes"], json!(1));
            assert_eq!(fx.to["threshold"], json!("auto"));
            assert_eq!(fx.to["softness"], json!(0.2));
            assert_eq!(fx.to["color"], json!("#FFFFFF"));
            assert_eq!(fx.to["colorMix"], json!(0));
        }
        other => panic!("expected Effect, got {other:?}"),
    }
}

#[test]
fn stage_themes_catalog_dock_layouts_and_manifest_validation() {
    assert_eq!(STAGE_THEME_SCHEMA_VERSION, 1);
    assert_eq!(DOCK_LAYOUTS.len(), 5);
    assert_eq!(DOCK_LAYOUTS[0].id, DockLayoutId::TahoeGlass);
    assert_eq!(DOCK_LAYOUTS[4].id, DockLayoutId::WhisperRail);

    let packs = builtin_stage_themes();
    assert_eq!(packs.len(), 12);
    assert_eq!(packs.iter().filter(|p| !p.easter_egg).count(), 10);
    assert_eq!(packs.iter().filter(|p| p.easter_egg).count(), 2);

    // Every built-in pack must pass manifest v1 validation cleanly.
    for pack in &packs {
        let val = serde_json::to_value(pack).unwrap();
        let validated = validate_stage_theme_manifest(&val).unwrap_or_else(|errs| {
            panic!("built-in pack '{}' failed validation: {errs:?}", pack.id)
        });
        assert_eq!(validated.id, pack.id);
        assert_eq!(validated.version, STAGE_THEME_SCHEMA_VERSION);
    }

    // Reject invalid manifest fields (kino in tagline, banned CTA arrow, scrim > 0.7, traversal filename)
    let bad = json!({
        "version": 1,
        "id": "bad-pack",
        "name": "Bad Pack",
        "tagline": "welcome to kino studio",
        "placeholder": "type here",
        "cta": "Make it ->",
        "mode": "dark",
        "dock": "tahoe-glass",
        "alignment": "center",
        "accent": "#8ab4f8",
        "scrim": 0.9,
        "video": "../escape.mp4",
        "poster": "poster.webp",
        "hero": "hero.svg",
        "author": "tester"
    });
    let errs = validate_stage_theme_manifest(&bad).unwrap_err();
    assert!(errs.iter().any(|e| e.contains("kino")));
    assert!(errs.iter().any(|e| e.contains("cta")));
    assert!(errs.iter().any(|e| e.contains("scrim")));
    assert!(errs.iter().any(|e| e.contains("video")));

    // Out-of-bounds appearance scrimOpacity dropped by load_settings
    let (settings, dropped) = load_settings(&json!({
        "appearance": { "scrimOpacity": 75, "pinnedStageId": "INVALID_ID" }
    }));
    assert_eq!(settings.appearance.scrim_opacity, 22);
    assert_eq!(settings.appearance.pinned_stage_id, "rain-glass");
    assert_eq!(dropped.len(), 2);
}

#[test]
fn auto_mode_allows_its_kinds_and_a_saved_rule_wins() {
    // Settings saved before the mode, and a value kino does not know, load as Ask.
    let (old, dropped) = load_settings(&json!({ "approvals": { "final-render": "ask" } }));
    assert_eq!((old.approval_mode, dropped.len()), (ApprovalMode::Ask, 0));
    let (odd, dropped) = load_settings(&json!({ "approvalMode": "yolo" }));
    assert_eq!((odd.approval_mode, dropped.len()), (ApprovalMode::Ask, 1));
    assert_eq!(odd.policy_for("final-render"), ApprovalPolicy::Ask);

    let (auto, _) = load_settings(&json!({
        "approvalMode": "auto",
        "approvals": { "delete-scene": "deny", "large-import": "allow" }
    }));
    assert_eq!(serde_json::to_value(&auto).unwrap()["approvalMode"], "auto");
    for (kind, policy, by_auto) in [
        ("final-render", ApprovalPolicy::Allow, true),
        ("checkpoint-rough", ApprovalPolicy::Allow, true),
        ("large-import", ApprovalPolicy::Allow, false),
        ("delete-scene", ApprovalPolicy::Deny, false),
        ("share-link", ApprovalPolicy::Ask, false),
        ("delete-project", ApprovalPolicy::Ask, false),
        ("overwrite-export", ApprovalPolicy::Ask, false),
        ("film-site", ApprovalPolicy::Allow, true),
        ("film-app", ApprovalPolicy::Ask, false),
        ("film-risky", ApprovalPolicy::Ask, false),
    ] {
        assert_eq!(auto.policy_for(kind), policy, "{kind}");
        assert_eq!(auto.allowed_by_auto(kind), by_auto, "{kind}");
    }

    // A risky button asks every time: an Allow for it is dropped with a reason when read, and
    // counts as Ask when set in memory. Never holds.
    let (read, dropped) = load_settings(&json!({ "approvals": { "film-risky": "allow" } }));
    assert!(
        dropped.len() == 1 && dropped[0].contains("always asks"),
        "{dropped:?}"
    );
    assert_eq!(read.policy_for("film-risky"), ApprovalPolicy::Ask);
    let mut set = read.clone();
    set.approvals
        .insert("film-risky".into(), ApprovalPolicy::Allow);
    assert_eq!(set.policy_for("film-risky"), ApprovalPolicy::Ask);
    let (never, dropped) = load_settings(&json!({ "approvals": { "film-risky": "deny" } }));
    assert!(dropped.is_empty() && never.policy_for("film-risky") == ApprovalPolicy::Deny);

    // The rules only the person changes: the mode, the approvals and the limits, not the looks.
    let mut looks = old.clone();
    looks.channels = !old.channels;
    looks.approvals.clear();
    assert!(old.same_rules(&looks));
    let mut longer = old.clone();
    longer.limits.final_render_frames += 1;
    assert!(!old.same_rules(&longer) && !old.same_rules(&auto));
}

#[test]
fn project_stub_backward_compatibility() {
    let stub =
        ProjectStub::from_json(r#"{"id":"p1","name":"Test","width":1920,"height":1080,"fps":30}"#)
            .unwrap();
    assert_eq!(stub.width, 1920);
}

#[test]
fn phase5_schema_types_roundtrip_and_omit_defaults_on_legacy_layers() {
    // 1. Legacy layer with zero z and None Phase 5 fields must NOT emit any new JSON keys.
    let legacy_rect = create_layer_with_id(LayerType::Rectangle, "legacy-rect");
    let legacy_json = serde_json::to_value(&legacy_rect).unwrap();
    let legacy_obj = legacy_json.as_object().unwrap();
    for key in [
        "z",
        "camera",
        "material",
        "procedural",
        "textPath",
        "depthCut",
        "stemMix",
    ] {
        assert!(
            !legacy_obj.contains_key(key),
            "legacy layer should omit default Phase 5 field {key}"
        );
    }

    // 2. Full Phase 5 document roundtrip covering Camera, z-depth, LayerMaterialSpec,
    //    ProceduralBackdropSpec, TextPathSpec, DepthCutSpec, StemMixSpec, SpringPhysicsSpec,
    //    and variable-font axis animation channels.
    let mut doc = create_document();
    doc.id = "phase5-roundtrip".into();
    let mut scene = create_scene_with_id("main");

    let mut cam = create_layer_with_id(LayerType::Camera, "cam-1");
    cam.z = -120.0;
    cam.camera = Some(CameraSpec {
        fov_deg: 42.0,
        focal_length_mm: 50.0,
        focus_distance: 240.0,
        aperture_fstop: 1.8,
        handheld_shake: 0.15,
        handheld_freq_hz: 2.2,
        pan_deg: 12.5,
        tilt_deg: -4.0,
        roll_deg: 1.5,
        dof_strength: 0.65,
    });

    let mut backdrop = create_layer_with_id(LayerType::Rectangle, "bg-proc");
    backdrop.z = 400.0;
    backdrop.procedural = Some(ProceduralBackdropSpec {
        preset: ProceduralBackdropPreset::OpticalCaustics,
        speed: 1.4,
        scale: 2.5,
        detail: 0.75,
        contrast: 1.3,
        seed: 42,
        color_a: "#0f172a".into(),
        color_b: "#38bdf8".into(),
        color_c: Some("#f472b6".into()),
        intensity: 0.9,
    });

    let mut headline = create_layer_with_id(LayerType::Text, "hero-text");
    headline.text = "Kinetic Depth".into();
    headline.z = 85.0;
    headline.set_material_spec(Some(LayerMaterialSpec {
        kind: LayerMaterialKind::Chrome,
        depth_px: 14.0,
        bevel_px: 3.5,
        light_angle_deg: 290.0,
        roughness: 0.12,
        metallic: 0.95,
        refraction: 0.0,
        tint: Some("#e2e8f0".into()),
        intensity: 1.25,
    }));
    headline.text_path = Some(TextPathSpec {
        kind: TextPathKind::Bezier,
        radius: 300.0,
        amplitude: 20.0,
        frequency: 1.5,
        offset: 0.1,
        align_to_tangent: true,
        points: vec![[0.0, 0.0], [160.0, -80.0], [320.0, 0.0]],
    });
    headline.depth_cut = Some(DepthCutSpec {
        z_threshold: 0.42,
        feather: 0.06,
        invert: false,
        dof_from_depth: 0.5,
        media_layer_id: Some("vid-fg".into()),
    });
    let spring = SpringPhysicsSpec {
        stiffness: 260.0,
        damping: 20.0,
        mass: 1.1,
        initial_velocity: 3.2,
    };
    assert!(spring.validate().is_ok());
    assert!(spring.damping_ratio() > 0.0);
    let mut anim = TimedAnimation {
        id: "anim-spring-varfont".into(),
        name: "Spring Weight".into(),
        start: 0.2,
        duration: 0.9,
        easing: EasingSpec::spring(),
        intensity: None,
        from: [
            ("fontWght".into(), json!(300.0)),
            ("fontWdth".into(), json!(85.0)),
            ("fontOpsz".into(), json!(14.0)),
            ("fontSlnt".into(), json!(-8.0)),
        ]
        .into(),
        to: [
            ("fontWght".into(), json!(800.0)),
            ("fontWdth".into(), json!(115.0)),
            ("fontOpsz".into(), json!(72.0)),
            ("fontSlnt".into(), json!(0.0)),
        ]
        .into(),
        unit: None,
        stagger: None,
        delays: None,
        order: None,
        order_seed: None,
        scatter: None,
        range: None,
        smoothing: None,
        smoothing_intensity: None,
        text_anchor: None,
        text_clip: None,
        anchor: None,
        motion_path: None,
        enabled: None,
        shadow_channels: None,
        from_current: None,
        preset: None,
        discrete: None,
        keys: None,
        behavior: None,
        fill: None,
        extra: Default::default(),
    };
    anim.set_spring_physics(Some(spring));
    assert!(anim.easing.is_spring());
    assert_eq!(anim.spring_physics(), Some(spring));
    let axes_from = animated_variable_font_axes(&anim.from);
    assert_eq!(axes_from.get("wght"), Some(&300.0));
    assert_eq!(axes_from.get("wdth"), Some(&85.0));
    assert_eq!(axes_from.get("opsz"), Some(&14.0));
    assert_eq!(axes_from.get("slnt"), Some(&-8.0));
    for ch in VARIABLE_FONT_AXIS_CHANNELS {
        assert!(is_variable_font_axis_channel(ch));
        let tag = variable_font_axis_tag(ch).unwrap();
        assert_eq!(variable_font_axis_property(tag), Some(ch));
        assert!(variable_font_axis_bounds(ch).is_some());
    }
    headline.animations.push(Animation::Custom(anim));

    let mut music = create_layer_with_id(LayerType::Audio, "bgm-stems");
    music.src = "/api/media/track.wav".into();
    music.stem_mix = Some(StemMixSpec {
        vocals_db: -18.0,
        drums_db: 1.5,
        bass_db: -2.0,
        other_db: 0.0,
        duck_vocals_under_voice_db: 12.0,
        drum_dropout_windows: vec![(1.5, 2.25), (4.0, 4.5)],
    });

    scene.layers = vec![cam, backdrop, headline, music];
    doc.scenes = vec![scene];

    let json_text = serialize_document(&doc).expect("serialize phase5 doc");
    let reparsed = parse_document(&json_text).expect("parse phase5 doc");
    let layers = &reparsed.scenes[0].layers;
    assert_eq!(layers.len(), 4);

    assert_eq!(layers[0].layer_type, LayerType::Camera);
    assert_eq!(layers[0].z, -120.0);
    assert_eq!(layers[0].camera.unwrap().fov_deg, 42.0);
    assert_eq!(layers[0].camera.unwrap().dof_strength, 0.65);

    assert_eq!(layers[1].z, 400.0);
    assert_eq!(
        layers[1].procedural.as_ref().unwrap().preset,
        ProceduralBackdropPreset::OpticalCaustics
    );
    assert_eq!(
        layers[1].procedural.as_ref().unwrap().color_c.as_deref(),
        Some("#f472b6")
    );

    assert_eq!(layers[2].z, 85.0);
    assert_eq!(
        layers[2].material_spec().unwrap().kind,
        LayerMaterialKind::Chrome
    );
    assert_eq!(
        layers[2].text_path.as_ref().unwrap().kind,
        TextPathKind::Bezier
    );
    assert_eq!(layers[2].text_path.as_ref().unwrap().points.len(), 3);
    assert_eq!(
        layers[2]
            .depth_cut
            .as_ref()
            .unwrap()
            .media_layer_id
            .as_deref(),
        Some("vid-fg")
    );
    assert_eq!(layers[2].animations[0].spring_physics(), Some(spring));

    let sm = layers[3].stem_mix.as_ref().unwrap();
    assert_eq!(sm.vocals_db, -18.0);
    assert_eq!(sm.duck_vocals_under_voice_db, 12.0);
    assert_eq!(sm.drum_dropout_windows, vec![(1.5, 2.25), (4.0, 4.5)]);
}

#[test]
fn a_document_keeps_lists_of_rows_and_a_followed_object_reads_like_one() {
    let with = |lists: Value| {
        parse_document_value(json!({
            "version": 6, "id": "d", "name": "d", "dataLists": lists,
            "scenes": [{
                "id": "main", "name": "main", "width": 640, "height": 360, "duration": 2,
                "background": "#000000", "layers": [],
                "tracks": [{"name": "lamp", "layerId": "v", "src": "/api/media/v.mp4", "at": 0.0,
                    "samples": [[0.0, 320.0, 180.0, 90.0, 60.0, 0.9], [0.5, 9.0, 9.0, 9.0, 9.0, 0.1]]}]
            }]
        }))
    };
    let doc = with(json!({"bites": [[1.2, 300, 80], 1.9]})).unwrap();
    let rows = |name| doc.data_rows("main", name).map(|r| r.into_owned());
    assert_eq!(rows("bites"), Some(vec![vec![1.2, 300.0, 80.0], vec![1.9]]));
    // Where the object was not really seen, the path has no row.
    assert_eq!(rows("lamp"), Some(vec![vec![0.0, 320.0, 180.0, 90.0]]));
    assert_eq!(rows("none"), None);
    let kept = parse_document(&serialize_document(&doc).unwrap()).unwrap();
    assert_eq!(kept.data_lists, doc.data_lists);
    for (bad, says) in [
        (json!({"bites": [[1, 2, 3, 4, 5]]}), "row 0"),
        (json!({"bites": vec![1; MAX_DATA_ROWS + 1]}), "at most 4096"),
        (json!({"2nd": [[1]]}), "starting with a letter"),
    ] {
        let refused = with(bad).unwrap_err().to_string();
        assert!(refused.contains(says), "{refused}");
    }
}

/// The document takes as many layers for one program as the program engine reads.
#[test]
fn a_program_reads_eight_other_layers_and_no_more() {
    let with = |count: usize| {
        let inputs: std::collections::BTreeMap<String, String> = (0..count)
            .map(|i| (format!("in{i}"), format!("layer-{i}")))
            .collect();
        parse_document_value(json!({
            "version": 6, "id": "d", "name": "d",
            "scenes": [{
                "id": "main", "name": "main", "width": 640, "height": 360, "duration": 2,
                "background": "#000000",
                "layers": [{"id": "a", "type": "rectangle", "name": "a", "width": 9, "height": 9,
                    "animations": [{"id": "p", "name": "p", "kind": "effect", "effect": "program", "start": 0, "duration": 2, "to": {},
                        "code": "fn paint(uv: vec2f) -> vec4f { return vec4f(uv, 0.0, 1.0); }",
                        "inputs": inputs}]}]
            }]
        }))
    };
    with(8).expect("eight layers");
    let refused = with(9).unwrap_err().to_string();
    assert!(refused.contains("at most 8 other layers"), "{refused}");
}

#[test]
fn a_solved_camera_has_one_row_for_each_sample() {
    let with = |rows: usize| {
        let sample = |t: usize| json!([t, 9.0, 9.0, 9.0, 9.0, 1.0]);
        parse_document_value(json!({
            "version": 6, "id": "d", "name": "d",
            "scenes": [{
                "id": "main", "name": "main", "width": 640, "height": 360, "duration": 2,
                "background": "#000000", "layers": [],
                "tracks": [{"name": "street", "layerId": "v", "src": "/api/media/v.mp4", "at": 0.0,
                    "samples": [sample(0), sample(1)],
                    "camera": {"rows": vec![[1.0; 12]; rows], "up": [0.0, -1.0, 0.0], "points": []}}]
            }]
        }))
    };
    with(2).expect("a row for each sample");
    let refused = with(1).unwrap_err().to_string();
    assert!(refused.contains("one row of twelve numbers"), "{refused}");
}

/// The store without its projects, then every project by itself.
fn read_store(mut store: Value) -> Result<(StoreFile, Vec<ProjectRecord>), SchemaError> {
    let projects = store["projects"].take();
    let frame = parse_store_frame(store)?;
    let read = |project: &Value| parse_store_project(project.clone(), &frame.folders);
    let projects = projects
        .as_array()
        .unwrap()
        .iter()
        .map(read)
        .collect::<Result<_, _>>()?;
    Ok((frame, projects))
}

/// Many projects do not lock the store: only one that is too large by itself is refused.
#[test]
fn a_store_holds_many_large_projects() {
    let store = |projects: usize, values: usize| {
        let project = |n: usize| {
            json!({
                "document": { "version": 6, "id": format!("p{n}"), "name": "Demo", "scenes": [] },
                "revision": 1,
                "createdAt": "2026-01-01T00:00:00Z",
                "updatedAt": "2026-01-01T00:00:00Z",
                "folderId": null,
                "trashedAt": null,
                "comments": [],
                "filler": vec![Value::Null; values],
            })
        };
        let projects: Vec<Value> = (0..projects).map(project).collect();
        read_store(json!({ "version": 1, "folders": [], "projects": projects }))
    };
    let opened = store(3, MAX_TREE_NODES / 2).expect("three projects of half the limit each");
    assert_eq!(opened.1.len(), 3);
    let refused = store(1, MAX_TREE_NODES).unwrap_err().to_string();
    assert!(refused.contains("document.filler"), "{refused}");
}
