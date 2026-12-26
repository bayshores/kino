//! Comprehensive unit and Node-oracle parity tests for `kino-anim`.

use std::collections::BTreeMap;

use kino_schema::{
    Animation, AnimationKey, AudioBehavior, BoxStyleKind, ComponentPlayback, ComponentVisibility,
    ComposedAnimation, EasingSpec, EffectAnimation, Handle2D, KeepStill, LayerPin, LayerType,
    MaskMode, MediaFreeze, MotionPath, MotionPathPoint, OscillateBehavior, OvershootBehavior,
    Paint, PlaybackWindow, RampBehavior, RandomizeBehavior, RandomizeMode, ResizeAnchor,
    SceneFinish, Shadow, ShadowChannel, TextRangeStyle, TextStyleRange, TextUnit, TextUnitOrder,
    TimedAnimation, VisibilityAnimation, WaveShape, WiggleBehavior, create_document,
    create_layer_with_id, create_scene_with_id,
};
use serde_json::json;

use crate::*;

fn approx(a: f64, b: f64, eps: f64) {
    assert!(
        (a - b).abs() <= eps,
        "expected {b} (+/- {eps}), got {a} (diff = {})",
        (a - b).abs()
    );
}

fn timed(
    id: &str,
    start: f64,
    duration: f64,
    easing: &str,
    from: BTreeMap<String, serde_json::Value>,
    to: BTreeMap<String, serde_json::Value>,
) -> TimedAnimation {
    TimedAnimation {
        id: id.to_string(),
        name: id.to_string(),
        start,
        duration,
        easing: EasingSpec::Named(easing.to_string()),
        intensity: None,
        from,
        to,
        unit: Some(TextUnit::Layer),
        stagger: Some(0.0),
        delays: None,
        order: Some(TextUnitOrder::Forward),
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
        extra: BTreeMap::new(),
    }
}

#[test]
fn easings_match_node_oracle_1e9() {
    let check = |name: &str, intensity: u32, expected: [f64; 3]| {
        let spec = EasingSpec::Named(name.to_string());
        for (i, t) in [0.25, 0.5, 0.75].iter().enumerate() {
            let got = easing_at(&spec, *t, intensity).unwrap();
            approx(got, expected[i], 1e-9);
        }
    };
    check(
        "smooth",
        50,
        [0.22456656235350075, 0.8508035730291919, 0.9738228223248115],
    );
    check(
        "natural",
        100,
        [0.029724605505393357, 0.5, 0.9702753944946066],
    );
    approx(
        easing_at(&EasingSpec::Named("ease-in".into()), 0.5, 75).unwrap(),
        0.0645161324231648,
        1e-9,
    );
    check(
        "elastic",
        50,
        [1.0744632050292084, 1.0021989484229323, 0.9993642311966797],
    );
    check("bounce", 50, [0.5625, 0.75, 0.9375]);
    assert_eq!(
        easing_breakpoints(&EasingSpec::Named("bounce".into()), 50)
            .unwrap()
            .unwrap()
            .len(),
        105
    );
    check(
        "overshoot",
        50,
        [1.2018879508389084, 1.0861499909887797, 1.0163099807809042],
    );
    check(
        "impulse",
        50,
        [
            -0.17868276056256577,
            0.37749100519743994,
            0.8966273333968904,
        ],
    );
    check(
        "swing",
        50,
        [-0.159709529506297, 1.0371147022786598, 1.0499596539384213],
    );
    check(
        "spring",
        50,
        [0.8541316499203886, 1.0678135725107245, 0.994673550327432],
    );
    check("back-out", 50, [0.8174096875, 1.0876975, 1.0641365625]);
    approx(
        easing_at(&EasingSpec::Named("steps".into()), 0.5, 5).unwrap(),
        0.5,
        1e-12,
    );
}

#[test]
fn behaviors_match_node_oracle_1e9() {
    let w = WiggleBehavior {
        amount: kino_schema::AmountSpec::Scalar(20.0),
        rate: Some(2.5),
        seed: Some(42),
        decay: Some(0.3),
    };
    approx(wiggle_offset(&w, "x", 0.7, 2.0), -1.212759147734759, 1e-9);

    let osc_sine = OscillateBehavior {
        amount: kino_schema::AmountSpec::Scalar(15.0),
        period: Some(0.8),
        phase: Some(0.1),
        wave: Some(WaveShape::Sine),
        decay: Some(0.2),
    };
    approx(
        oscillate_offset(&osc_sine, "y", 0.6, 2.0),
        -10.763005589439466,
        1e-9,
    );

    let osc_tri = OscillateBehavior {
        wave: Some(WaveShape::Triangle),
        decay: None,
        ..osc_sine.clone()
    };
    approx(oscillate_offset(&osc_tri, "y", 0.6, 2.0), -9.0, 1e-9);

    let osc_sq = OscillateBehavior {
        wave: Some(WaveShape::Square),
        decay: None,
        ..osc_sine.clone()
    };
    approx(oscillate_offset(&osc_sq, "y", 0.6, 2.0), -15.0, 1e-9);

    let osc_saw = OscillateBehavior {
        wave: Some(WaveShape::Saw),
        decay: None,
        ..osc_sine
    };
    approx(oscillate_offset(&osc_saw, "y", 0.6, 2.0), -4.5, 1e-9);

    let ramp = RampBehavior {
        from: Some(kino_schema::AmountSpec::Scalar(2.0)),
        to: kino_schema::AmountSpec::Scalar(18.0),
        start: Some(0.2),
        duration: Some(1.0),
        ease: Some(EasingSpec::Named("smooth".into())),
    };
    approx(ramp_offset(&ramp, "x", 0.7, 2.0), 15.61285716846707, 1e-9);

    let rand_smooth = RandomizeBehavior {
        amount: kino_schema::AmountSpec::Scalar(12.0),
        rate: Some(3.0),
        seed: Some(9),
        mode: Some(RandomizeMode::Smooth),
    };
    approx(
        randomize_offset(&rand_smooth, "rotation", 0.85, 2.0),
        -2.410166926598454,
        1e-9,
    );

    let rand_step = RandomizeBehavior {
        mode: Some(RandomizeMode::Stepped),
        ..rand_smooth
    };
    approx(
        randomize_offset(&rand_step, "rotation", 0.85, 2.0),
        -9.033979458043813,
        1e-9,
    );

    let ov = OvershootBehavior {
        bounce: Some(0.4),
        settle: Some(0.8),
    };
    approx(
        overshoot_offset(&ov, 0.15, 200.0, 350.0),
        63.57502205558771,
        1e-9,
    );

    let audio = AudioBehavior {
        layer: "bgm".into(),
        band: None,
        amount: kino_schema::AmountSpec::Scalar(10.0),
        smoothing: Some(0.2),
        hits: None,
        lead: None,
        attack: None,
        release: None,
        shake: Some(6.0),
        levels: Some(json!({ "rate": 10.0, "values": [0.0, 1.0, 0.2, 0.0, 0.0] })),
    };
    approx(
        audio_offset(&audio, "x", 0.25, 1.0),
        0.6486596463829242,
        1e-9,
    );
}

#[test]
fn playback_speed_integral_reverse_and_framerate_match_node_oracle() {
    let mut vid = create_layer_with_id(LayerType::Video, "v1");
    vid.media_start = 1.0;
    vid.media_offset = 0.5;
    vid.media_duration = 3.0;
    vid.media_source_duration = 10.0;
    vid.media_freeze = MediaFreeze::Both;
    vid.media_speed = Some(1.0);
    vid.media_reverse = Some(true);
    vid.media_frame_rate = Some(12.0);
    vid.animations.push(Animation::Custom(timed(
        "sp1",
        1.0,
        2.0,
        "smooth",
        BTreeMap::from([("speed".into(), json!(0.5))]),
        BTreeMap::from([("speed".into(), json!(2.5))]),
    )));

    approx(file_seconds_played(&vid, 1.5), 2.3582015374432057, 1e-6);
    approx(play_seconds_for(&vid, 2.0), 1.352435779443942, 1e-6);
    let st = media_frame_state(&vid, 2.25);
    assert!(st.visible && st.playing);
    approx(st.source_time, 4.8442562418696635, 1e-6);
    approx(media_sound_time(&vid, 2.25), 4.8442562418696635, 1e-6);
    approx(media_scene_time(&vid, 2.0).unwrap(), 3.4, 1e-6);
    let clock = MediaClock::new(&vid);
    for time in [0.0, 1.3, 2.25, 3.4, 9.0] {
        assert_eq!(clock.sound_time(time), media_sound_time(&vid, time));
        assert_eq!(clock.scene_time(time), media_scene_time(&vid, time));
    }

    // The kept speed map is not read for a clip whose speed changed.
    if let Animation::Custom(ramp) = &mut vid.animations[0] {
        ramp.from.insert("speed".into(), json!(1.0));
        ramp.to.insert("speed".into(), json!(1.0));
    }
    approx(file_seconds_played(&vid, 1.5), 1.5, 1e-9);
}

/// 20 + 0.4 is a little more than 20.4, and frame 612 of a 30 fps film is at 20.4.
#[test]
fn clips_and_switches_that_meet_never_share_a_frame() {
    let clip = |id: &str, start: f64, length: f64| {
        let mut clip = create_layer_with_id(LayerType::Video, id);
        clip.src = "/api/media/a.mp4".into();
        clip.media_start = start;
        clip.media_duration = length;
        clip.media_source_duration = 60.0;
        clip.media_freeze = MediaFreeze::None;
        clip
    };
    let switched = |id: &str, kind: &str, at: f64| {
        let mut card = create_layer_with_id(LayerType::Rectangle, id);
        card.animations =
            serde_json::from_value(json!([{"id": id, "name": id, "kind": kind, "start": at}]))
                .unwrap();
        card
    };
    let mut scene = create_scene_with_id("s1");
    scene.duration = 21.0;
    scene.layers = vec![
        clip("first", 20.0, 0.4),
        clip("next", 20.4, 0.6),
        switched("before", "hide", 20.0 + 0.4),
        switched("after", "show", 20.4),
    ];
    let shown = |time: f64| -> Vec<String> {
        let states = evaluate_scene(&scene, time).unwrap();
        let on = states.layers.iter().filter(|state| state.visible);
        on.map(|state| state.id.clone()).collect()
    };
    assert_eq!(shown(611.0 / 30.0), ["first", "before"]);
    assert_eq!(shown(612.0 / 30.0), ["next", "after"]);
    // Nothing comes after the end of the scene, so what ends there stays.
    assert_eq!(shown(21.0), ["next", "after"]);
}

#[test]
fn clip_time_keys_choose_the_shown_file_second_and_leave_the_sound_alone() {
    let mut clip = create_layer_with_id(LayerType::Video, "v1");
    clip.media_start = 1.0;
    clip.media_offset = 2.0;
    clip.media_duration = 4.0;
    clip.media_source_duration = 5.0;
    clip.media_freeze = MediaFreeze::None;
    let mut keys = timed(
        "ct",
        1.0,
        2.0,
        "linear",
        BTreeMap::from([("clipTime".into(), json!(2.0))]),
        BTreeMap::from([("clipTime".into(), json!(2.5))]),
    );
    keys.keys = serde_json::from_value(json!([
        {"t": 0.0, "value": {"clipTime": 2.0}},
        {"t": 0.5, "value": {"clipTime": 3.0}},
        {"t": 1.0, "value": {"clipTime": 2.5}},
    ]))
    .unwrap();
    clip.animations.push(Animation::Custom(keys));
    // Forward to 3 s of the file, a step back to 2.5 s, and the last key holds after its end.
    for (time, second) in [(1.0, 2.0), (1.5, 2.5), (2.0, 3.0), (2.5, 2.75), (3.5, 2.5)] {
        let state = media_frame_state(&clip, time);
        assert!(state.visible && state.playing);
        approx(state.source_time, second, 1e-9);
    }
    // The file would run out after 3 s; the keys hold a frame, so the picture stays to its end.
    assert!(media_frame_state(&clip, 4.9).visible);
    approx(media_sound_time(&clip, 2.5), 3.5, 1e-9);
}

#[test]
fn audio_equal_power_fade_and_octave_filters_match_node_oracle() {
    let mut aud = create_layer_with_id(LayerType::Audio, "a1");
    aud.volume = 1.0;
    aud.lowpass = Some(20_000.0);
    aud.highpass = Some(20.0);
    aud.animations.push(Animation::In(timed(
        "vol1",
        0.0,
        1.0,
        "linear",
        BTreeMap::from([("volume".into(), json!(0.0))]),
        BTreeMap::from([("volume".into(), json!(1.0))]),
    )));
    aud.animations.push(Animation::Custom(timed(
        "lp1",
        0.0,
        1.0,
        "linear",
        BTreeMap::from([("lowpass".into(), json!(400.0))]),
        BTreeMap::from([("lowpass".into(), json!(1600.0))]),
    )));
    aud.animations.push(Animation::Custom(timed(
        "hp1",
        0.0,
        1.0,
        "linear",
        BTreeMap::from([("highpass".into(), json!(100.0))]),
        BTreeMap::from([("highpass".into(), json!(400.0))]),
    )));

    approx(volume_at(&aud, 0.5), 0.7071067811865475, 1e-9);
    approx(lowpass_at(&aud, 0.5), 800.0, 1e-9);
    approx(highpass_at(&aud, 0.5), 200.0, 1e-9);
}

#[test]
fn linked_components_deterministic_ids_and_overrides_match_node_oracle() {
    let mut comp_scene = create_scene_with_id("comp-1");
    comp_scene.name = "Card".into();
    comp_scene.is_component = true;
    comp_scene.width = 300.0;
    comp_scene.height = 200.0;
    comp_scene.duration = 3.0;
    comp_scene.background = Paint::Solid("#112233".into());
    let mut title = create_layer_with_id(LayerType::Text, "title");
    title.name = "Title".into();
    title.x = 10.0;
    title.y = 20.0;
    title.width = 200.0;
    title.height = 50.0;
    title.text = "Default".into();
    title.animations.push(Animation::In(timed(
        "t-in",
        0.2,
        0.5,
        "linear",
        BTreeMap::from([("opacity".into(), json!(0.0))]),
        BTreeMap::from([("opacity".into(), json!(1.0))]),
    )));
    comp_scene.layers.push(title);

    let mut main_scene = create_scene_with_id("main-1");
    main_scene.name = "Main".into();
    main_scene.width = 640.0;
    main_scene.height = 360.0;
    main_scene.duration = 4.0;
    let mut inst = create_layer_with_id(LayerType::Component, "inst-1");
    inst.name = "Card Inst".into();
    inst.x = 50.0;
    inst.y = 40.0;
    inst.width = 300.0;
    inst.height = 200.0;
    inst.component_scene_id = Some("comp-1".into());
    inst.component_start = Some(1.0);
    inst.component_overrides = Some(BTreeMap::from([(
        "title".into(),
        BTreeMap::from([
            ("text".into(), json!("Hello Rust")),
            ("x".into(), json!(30.0)),
        ]),
    )]));
    main_scene.layers.push(inst);

    let mut doc = create_document();
    doc.scenes = vec![comp_scene, main_scene];

    let expanded = expand_components(
        &doc,
        "main-1",
        &ExpandComponentsOptions {
            camera: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(expanded.layers.len(), 3);
    assert_eq!(expanded.layers[0].id, "inst-1");
    assert_eq!(expanded.layers[0].layer_type, LayerType::Group);
    assert_eq!(expanded.layers[1].id, "c-42b4e2b4-2bcadb89");
    assert_eq!(expanded.layers[2].id, "c-4a36f391-127b512e");
    assert_eq!(expanded.layers[2].text, "Hello Rust");
    assert_eq!(expanded.layers[2].x, 30.0);
    assert_eq!(expanded.layers[2].animations[0].id(), "c-16c1e07247bf65f6");
    approx(expanded.layers[2].animations[0].start(), 1.2, 1e-12);
    approx(expanded.layers[2].playback_windows[0].start, 1.0, 1e-12);
    approx(expanded.layers[2].playback_windows[0].end, 1.7, 1e-12);
    assert!(expanded.layers[2].playback_windows[0].hold);

    // Component playback clock: `scene` uses full scene duration (3.0) instead of content (0.7).
    doc.scenes[0].component_playback = Some(ComponentPlayback::Scene);
    let dur_scene = get_scene_playback_duration(&doc, "comp-1", None, None).unwrap();
    approx(dur_scene, 3.0, 1e-12);

    // A program inside a component reads the instance's own copy of a layer.
    let title = &mut doc.scenes[0].layers[0];
    let program = crate::create_program_animation(
        "//! input word\nfn paint(uv: vec2f) -> vec4f { return word(uv); }",
        BTreeMap::from([("word".to_string(), "title".to_string())]),
        title,
        3.0,
        "p",
        &BTreeMap::new(),
    )
    .unwrap();
    title.animations.push(Animation::Effect(program));
    let expanded = expand_components(&doc, "main-1", &ExpandComponentsOptions::default()).unwrap();
    let Animation::Effect(copy) = &expanded.layers[2].animations[1] else {
        panic!("a program");
    };
    assert_eq!(copy.inputs["word"], expanded.layers[2].id);
}

#[test]
fn evaluate_composed_keys_resize_anchor_and_shadow_channels_match_node_oracle() {
    let mut rect = create_layer_with_id(LayerType::Rectangle, "r1");
    rect.x = 100.0;
    rect.y = 100.0;
    rect.width = 100.0;
    rect.height = 50.0;
    rect.rotation = 90.0;
    rect.shadow = Some(Shadow {
        color: "#00000080".into(),
        x: 0.0,
        y: 4.0,
        blur: 10.0,
        extra: BTreeMap::new(),
    });

    let mut keyed = timed(
        "k1",
        0.2,
        1.0,
        "linear",
        BTreeMap::from([("opacity".into(), json!(0.0))]),
        BTreeMap::from([("opacity".into(), json!(1.0))]),
    );
    keyed.keys = Some(vec![
        AnimationKey {
            t: 0.0,
            value: BTreeMap::from([("opacity".into(), json!(0.0))]),
            ease: None,
        },
        AnimationKey {
            t: 0.5,
            value: BTreeMap::from([("opacity".into(), json!(0.8))]),
            ease: None,
        },
        AnimationKey {
            t: 1.0,
            value: BTreeMap::from([("opacity".into(), json!(0.2))]),
            ease: None,
        },
    ]);
    rect.animations.push(Animation::Composed(ComposedAnimation {
        id: "c1".into(),
        name: "Group".into(),
        start: 0.5,
        animations: vec![Animation::Custom(keyed)],
        enabled: None,
        extra: BTreeMap::new(),
    }));

    let mut resize = timed(
        "rs1",
        0.0,
        1.0,
        "linear",
        BTreeMap::from([
            ("width".into(), json!(100.0)),
            ("height".into(), json!(50.0)),
        ]),
        BTreeMap::from([
            ("width".into(), json!(200.0)),
            ("height".into(), json!(50.0)),
        ]),
    );
    resize.anchor = Some(ResizeAnchor::TopLeft);
    rect.animations.push(Animation::Custom(resize));

    let mut sh = timed(
        "sh1",
        0.0,
        1.0,
        "linear",
        BTreeMap::from([(
            "shadow".into(),
            json!({ "color": "#ff0000ff", "x": 10.0, "y": 20.0, "blur": 30.0 }),
        )]),
        BTreeMap::from([(
            "shadow".into(),
            json!({ "color": "#0000ffff", "x": 20.0, "y": 40.0, "blur": 50.0 }),
        )]),
    );
    sh.shadow_channels = Some(vec![ShadowChannel::Blur]);
    rect.animations.push(Animation::Custom(sh));

    let ev = evaluate_layer(&rect, 1.2, &EvalContext::layer_default()).unwrap();
    approx(ev.x, 50.0, 1e-9);
    approx(ev.y, 150.0, 1e-9);
    approx(ev.width, 200.0, 1e-9);
    approx(ev.opacity, 0.8, 1e-9);
    let shadow = ev.shadow.unwrap();
    assert_eq!(shadow.color.to_ascii_lowercase(), "#00000080");
    approx(shadow.x, 0.0, 1e-9);
    approx(shadow.y, 4.0, 1e-9);
    approx(shadow.blur, 50.0, 1e-9);
}

#[test]
fn from_current_disabled_skip_and_resolve_initial_animations() {
    let mut layer = create_layer_with_id(LayerType::Rectangle, "r1");
    layer.x = 10.0;
    let first = timed(
        "a1",
        0.0,
        1.0,
        "linear",
        BTreeMap::from([("x".into(), json!(10.0))]),
        BTreeMap::from([("x".into(), json!(110.0))]),
    );
    let mut disabled = timed(
        "a_off",
        0.2,
        0.5,
        "linear",
        BTreeMap::from([("x".into(), json!(999.0))]),
        BTreeMap::from([("x".into(), json!(999.0))]),
    );
    disabled.enabled = Some(false);
    let mut second = timed(
        "a2",
        0.5,
        1.0,
        "linear",
        BTreeMap::from([("x".into(), json!(0.0))]),
        BTreeMap::from([("x".into(), json!(260.0))]),
    );
    second.from_current = Some(true);
    layer.animations = vec![
        Animation::Custom(first),
        Animation::Custom(disabled),
        Animation::Custom(second),
    ];

    let resolved = resolve_initial_animations(&layer, &EvalContext::layer_default()).unwrap();
    if let Animation::Custom(t) = &resolved[2] {
        approx(t.from.get("x").unwrap().as_f64().unwrap(), 60.0, 1e-9);
    } else {
        panic!("expected custom animation");
    }
    let mid = evaluate_layer(&layer, 1.0, &EvalContext::layer_default()).unwrap();
    approx(mid.x, 160.0, 1e-9);
}

/// What the guide says of keys (`references/behaviors.md`): the layer's own place until the start,
/// the first key's value from there to that key, the last one's after it.
#[test]
fn keys_leave_the_layer_alone_until_the_animation_starts() {
    let mut layer = create_layer_with_id(LayerType::Rectangle, "box");
    layer.y = 700.0;
    let key = |t: f64, y: f64| AnimationKey {
        t,
        value: BTreeMap::from([("y".to_string(), json!(y))]),
        ease: None,
    };
    let mut keyed = timed(
        "keyed",
        1.0,
        1.0,
        "linear",
        BTreeMap::from([("y".to_string(), json!(100.0))]),
        BTreeMap::from([("y".to_string(), json!(500.0))]),
    );
    keyed.keys = Some(vec![key(0.25, 100.0), key(0.5, 300.0), key(0.75, 500.0)]);
    layer.animations = vec![Animation::Custom(keyed)];
    for (time, y) in [
        (0.0, 700.0),
        (0.96, 700.0),
        (1.0, 100.0),
        (1.2, 100.0),
        (1.5, 300.0),
        (1.9, 500.0),
        (3.0, 500.0),
    ] {
        let shown = evaluate_layer(&layer, time, &EvalContext::layer_default()).unwrap();
        approx(shown.y, y, 1e-9);
    }
}

#[test]
fn motion_path_auto_orient_pin_last_and_inactive_box_styles() {
    let mut grp = create_layer_with_id(LayerType::Group, "g1");
    grp.fill_enabled = true;
    grp.stroke_width = 5.0;
    grp.radius = 12.0;
    grp.inactive_box_styles = Some(vec![
        BoxStyleKind::Fill,
        BoxStyleKind::Stroke,
        BoxStyleKind::Corners,
    ]);
    let ev_grp = evaluate_layer(&grp, 0.0, &EvalContext::layer_default()).unwrap();
    assert!(!ev_grp.fill_enabled);
    assert_eq!(ev_grp.stroke_width, 0.0);
    assert_eq!(ev_grp.radius, 0.0);

    // Motion path + alignToPath + Pin applied LAST using scene time before hold window.
    let mut layer = create_layer_with_id(LayerType::Rectangle, "m1");
    layer.x = 0.0;
    layer.y = 0.0;
    layer.width = 20.0;
    layer.height = 20.0;
    layer.playback_windows.push(PlaybackWindow {
        start: 0.0,
        end: 1.0,
        visibility: ComponentVisibility::Both,
        hold: true,
    });
    let mut mp_anim = timed(
        "mp1",
        0.0,
        1.0,
        "linear",
        BTreeMap::from([("x".into(), json!(0.0)), ("y".into(), json!(0.0))]),
        BTreeMap::from([("x".into(), json!(100.0)), ("y".into(), json!(100.0))]),
    );
    mp_anim.motion_path = Some(MotionPath {
        points: vec![MotionPathPoint {
            x: 50.0,
            y: 50.0,
            in_handle: Handle2D { x: -10.0, y: -10.0 },
            out_handle: Handle2D { x: 10.0, y: 10.0 },
        }],
        bezier_controls: true,
        align_to_path: true,
        alignment_offset: Some(15.0),
        extra: BTreeMap::new(),
    });
    layer.animations.push(Animation::Custom(mp_anim));
    layer.pin = Some(LayerPin {
        track: "obj".into(),
        offset: [5.0, -5.0],
        scale: true,
        base: Some([100.0, 100.0]),
        path: vec![
            [0.0, 10.0, 10.0, 100.0, 100.0, 1.0],
            [2.0, 210.0, 110.0, 200.0, 200.0, 1.0],
        ],
        surface: None,
        camera: None,
        fill: None,
        extra: BTreeMap::new(),
    });

    // At scene time 2.0, playback window holds motion clock at 1.0 (x=100, y=100, angle=45+15=60),
    // while pin reads scene time 2.0 (cx=210, cy=110, scale=2.0).
    let ev = evaluate_layer(&layer, 2.0, &EvalContext::layer_default()).unwrap();
    // Layer saved center is (10, 10); pin delta is (210 + 5 - 10, 110 - 5 - 10) = (205, 95).
    approx(ev.x, 305.0, 1e-6);
    approx(ev.y, 195.0, 1e-6);
    approx(ev.rotation, 60.0, 1e-6);
    approx(ev.scale_x, 2.0, 1e-6);
    approx(ev.scale_y, 2.0, 1e-6);

    // On a surface twice the size at (300, 200), the layer's own place is measured along it.
    layer.animations.clear();
    let pin = layer.pin.as_mut().unwrap();
    pin.surface = Some(vec![[2.0, 0.0, 300.0, 0.0, 2.0, 200.0, 0.0, 0.0]; 2]);
    let ev = evaluate_layer(&layer, 1.0, &EvalContext::layer_default()).unwrap();
    approx(ev.scale_x, 2.0, 1e-6);
    let center = (ev.x + layer.width / 2.0, ev.y + layer.height / 2.0);
    approx(center.0, 310.0, 1e-6);
    approx(center.1, 190.0, 1e-6);
}

#[test]
fn text_style_range_rest_fill_substitution() {
    let mut text = create_layer_with_id(LayerType::Text, "t1");
    text.text = "Hello".into();
    text.fill = Paint::Solid("#ffffff".into());
    text.text_style_ranges = Some(vec![TextStyleRange {
        start: 0,
        end: 2,
        style: TextRangeStyle {
            fill: Some(Paint::Solid("#ff8800".into())),
            ..Default::default()
        },
    }]);
    text.animations.push(Animation::In(timed(
        "col1",
        0.0,
        1.0,
        "linear",
        BTreeMap::from([("fill".into(), json!("#ff0000"))]),
        BTreeMap::from([("fill".into(), json!("#ffffff"))]),
    )));
    let ev = evaluate_layer(&text, 1.0, &EvalContext::layer_default()).unwrap();
    assert_eq!(ev.fill, Paint::Solid("#ffffff".into()));
    let range_fill = ev.text_style_ranges.unwrap()[0].style.fill.clone().unwrap();
    assert_eq!(range_fill, Paint::Solid("#ff8800".into()));
}

#[test]
fn effects_at_value_chaining_hold_false_and_pulse() {
    let mut layer = create_layer_with_id(LayerType::Rectangle, "r1");
    let mut fx1 = create_effect_animation(
        "bulge",
        &layer,
        0.0,
        4.0,
        "e1",
        &BTreeMap::from([("amount".into(), json!(1.0))]),
    )
    .unwrap();
    fx1.easing = EasingSpec::Named("linear".into());
    fx1.duration = 1.0;

    let mut fx2 = create_effect_animation(
        "bulge",
        &layer,
        1.0,
        4.0,
        "e2",
        &BTreeMap::from([("amount".into(), json!(2.0))]),
    )
    .unwrap();
    fx2.easing = EasingSpec::Named("linear".into());
    fx2.duration = 1.0;
    fx2.extra.insert("hold".into(), json!(false));

    layer.animations.push(Animation::Effect(fx1));
    layer.animations.push(Animation::Effect(fx2));

    let mid = effects_at(&layer, 1.5).unwrap();
    assert_eq!(mid.len(), 1);
    approx(
        mid[0].parameters.get("amount").unwrap().as_f64().unwrap(),
        1.5,
        1e-9,
    );

    // At t = 2.0, `hold: false` releases the value effect so stack is empty.
    let end = effects_at(&layer, 2.0).unwrap();
    assert!(end.is_empty());

    // Pulse (`peak: 0.5`) on ranged effect
    let mut glow = EffectAnimation {
        id: "g1".into(),
        name: "Glow".into(),
        effect: "glow".into(),
        start: 0.0,
        duration: 2.0,
        easing: EasingSpec::Named("linear".into()),
        intensity: None,
        from: Some(BTreeMap::from([("strength".into(), json!(0.0))])),
        to: BTreeMap::from([("strength".into(), json!(2.0))]),
        code: None,
        inputs: BTreeMap::new(),
        data: BTreeMap::new(),
        models: BTreeMap::new(),
        keep_still: Some(KeepStill::Off),
        behavior: None,
        peak: Some(0.5),
        return_duration: None,
        enabled: None,
        extra: BTreeMap::new(),
    };
    glow.to.insert("radius".into(), json!(24.0));
    let mut layer2 = create_layer_with_id(LayerType::Rectangle, "r2");
    layer2.animations.push(Animation::Effect(glow));
    let at_peak = effects_at(&layer2, 1.0).unwrap();
    approx(
        at_peak[0].parameters["strength"].as_f64().unwrap(),
        2.0,
        1e-9,
    );
    let at_three_quarter = effects_at(&layer2, 1.5).unwrap();
    approx(
        at_three_quarter[0].parameters["strength"].as_f64().unwrap(),
        1.0,
        1e-9,
    );
}

#[test]
fn a_held_program_keeps_its_last_settings_while_its_clock_runs_on() {
    let mut layer = create_layer_with_id(LayerType::Rectangle, "r");
    let code = "//! param heat 0..4 = 0\nfn paint(uv: vec2f) -> vec4f { return layer(uv) * heat; }";
    let to = BTreeMap::from([("heat".into(), json!(4.0))]);
    let made = crate::create_program_animation(code, BTreeMap::new(), &layer, 6.0, "p", &to);
    let mut made = made.unwrap();
    (made.start, made.duration) = (1.0, 2.0);
    made.from = Some(BTreeMap::from([("heat".into(), json!(0.0))]));
    made.keep_still = Some(KeepStill::Off);
    layer.animations = vec![Animation::Effect(made.clone())];
    assert!(effects_at(&layer, 5.0).unwrap().is_empty(), "it stops");
    made.extra.insert("hold".into(), json!(true));
    layer.animations = vec![Animation::Effect(made)];
    assert!(effects_at(&layer, 0.5).unwrap().is_empty(), "not before");
    let held = &effects_at(&layer, 5.0).unwrap()[0];
    assert_eq!(held.parameters["heat"], json!(4.0));
    assert_eq!((held.time, held.progress), (4.0, 1.0));
}

#[test]
fn render_tree_covers_components_masks_tilt_wipes_finish_and_bounds() {
    let mut scene = create_scene_with_id("s1");
    scene.width = 1920.0;
    scene.height = 1080.0;
    scene.duration = 4.0;
    scene.background = Paint::Solid("#101010".into());
    scene.background_animations.push(Animation::Custom(timed(
        "bg1",
        0.0,
        2.0,
        "linear",
        BTreeMap::from([("fill".into(), json!("#000000"))]),
        BTreeMap::from([("fill".into(), json!("#ffffff"))]),
    )));
    scene.finish = Some(SceneFinish::start_preset());
    scene.letterbox = Some(2.35);

    // Mask + masked tilted layer with wipe
    let mut mask = create_layer_with_id(LayerType::Ellipse, "mask1");
    mask.is_mask = true;
    mask.mask_mode = Some(MaskMode::Alpha);
    mask.x = 100.0;
    mask.y = 100.0;
    mask.width = 200.0;
    mask.height = 200.0;

    let mut hero = create_layer_with_id(LayerType::Rectangle, "hero1");
    hero.x = 100.0;
    hero.y = 100.0;
    hero.width = 400.0;
    hero.height = 200.0;
    hero.rotate_x = Some(25.0);
    hero.rotate_y = Some(-15.0);
    hero.animations.push(Animation::In(timed(
        "wipe1",
        0.0,
        1.0,
        "linear",
        BTreeMap::from([(
            "reveal".into(),
            json!({ "progress": 0.0, "direction": "right", "softness": 10.0, "shape": "radial" }),
        )]),
        BTreeMap::from([(
            "reveal".into(),
            json!({ "progress": 1.0, "direction": "right", "softness": 10.0, "shape": "radial" }),
        )]),
    )));

    // Above-letterbox root layer
    let mut badge = create_layer_with_id(LayerType::Text, "badge1");
    badge.text = "LIVE".into();
    badge.above_letterbox = Some(true);

    // Hidden by visibility op
    let mut ghost = create_layer_with_id(LayerType::Rectangle, "ghost1");
    ghost.animations.push(Animation::Hide(VisibilityAnimation {
        id: "h1".into(),
        name: "Hide".into(),
        start: 0.5,
        enabled: None,
        extra: BTreeMap::new(),
    }));

    scene.layers = vec![mask, hero, badge, ghost];
    let mut doc = create_document();
    doc.scenes = vec![scene];

    let tree = build_render_tree(&doc, "s1", 0.5, &RenderTreeOptions::render_default()).unwrap();

    // For drawing, a layer that does not show within a moment is left out and the rest is as it was.
    let opts = RenderTreeOptions::render_default();
    let ready = ReadyScene::of(&doc, "s1", &opts, false).unwrap();
    let drawn = ready.picture(0.7, 0.1, &opts).unwrap().nodes;
    let mut whole = ready.tree(0.7, &opts).unwrap().nodes;
    assert_eq!(whole.iter().filter(|n| n.id == "ghost1").count(), 1);
    whole.retain(|n| n.id != "ghost1");
    assert_eq!(json!(drawn), json!(whole));
    let edge = ready.picture(0.55, 0.1, &opts).unwrap().nodes;
    assert!(
        edge.iter().any(|n| n.id == "ghost1"),
        "it was there just now"
    );
    assert_eq!(tree.width, 1920.0);
    assert_eq!(tree.height, 1080.0);
    assert!(tree.letterbox_bar_px > 100.0);
    assert!(tree.background.is_some());

    // Hero is masked, tilted (4x4 tilt matrix), has radial wipe field/edges, and world bounds.
    let hero_node = tree.nodes.iter().find(|n| n.id == "hero1").unwrap();
    assert!(hero_node.mask.is_some());
    assert_eq!(hero_node.mask.as_ref().unwrap().mode, MaskMode::Alpha);
    assert!(hero_node.transform.has_tilt);
    assert!(hero_node.transform.tilt_matrix.is_some());
    let rev = hero_node.reveal.as_ref().unwrap();
    assert!(rev.is_general);
    assert!(rev.field.is_some());
    assert!(rev.edges.is_some());
    assert!(hero_node.world_bounds.is_some());

    // Ghost is hidden by Hide op at t = 0.5.
    let node = |id: &str| tree.nodes.iter().find(|n| n.id == id).unwrap();
    assert!(!node("ghost1").visible);

    // Badge is lifted to the top and marked. The finish and the bars are not in the tree as layers.
    let ids: Vec<_> = tree.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, ["hero1", "ghost1", "badge1"]);
    let marked = |id: &str| node(id).extra.get(OVER_FINISH).is_some();
    assert!(marked("badge1") && !marked("hero1"));
}

#[test]
fn stagger_plan_center_and_random_deterministic() {
    let items: Vec<StaggerItem> = (0..4)
        .map(|i| StaggerItem {
            key: format!("a{i}"),
            label: format!("Anim {i}"),
            position: i,
            parts: vec![StaggerPart {
                layer_id: format!("l{i}"),
                animation_id: format!("a{i}"),
                start: 0.0,
                duration: Some(0.5),
                length: 0.5,
            }],
        })
        .collect();
    let center = stagger_plan(&items, 0.2, StaggerOrder::Center, 1, 4.0);
    assert!(center.problem.is_none());
    assert_eq!(center.places, Some(2));
    approx(center.last_start.unwrap(), 0.2, 1e-9);

    let r1 = stagger_plan(&items, 0.2, StaggerOrder::Random, 42, 4.0);
    let r2 = stagger_plan(&items, 0.2, StaggerOrder::Random, 42, 4.0);
    assert_eq!(r1.changes, r2.changes);
}

#[test]
fn star_spikes_animates_fractionally_in_evaluate_and_render_tree() {
    let mut star = create_layer_with_id(LayerType::Star, "growing");
    star.spikes = 3.0;
    star.animations.push(Animation::Custom(timed(
        "sp1",
        0.0,
        2.0,
        "linear",
        BTreeMap::from([("spikes".into(), json!(3.0))]),
        BTreeMap::from([("spikes".into(), json!(9.0))]),
    )));
    let ev = evaluate_layer(&star, 0.5, &EvalContext::layer_default()).unwrap();
    approx(ev.spikes, 4.5, 1e-12);

    let mut scene = create_scene_with_id("stars");
    scene.layers.push(star);
    let mut doc = create_document();
    doc.scenes = vec![scene];
    let tree = build_render_tree(&doc, "stars", 0.5, &RenderTreeOptions::render_default()).unwrap();
    match &tree.nodes[0].kind {
        RenderNodeKind::Star { spikes, .. } => approx(*spikes, 4.5, 1e-12),
        other => panic!("expected Star node, got {other:?}"),
    }
}

#[test]
fn preset_travel_scales_by_frame_scale_and_uses_snappy_defaults() {
    let mut rect = create_layer_with_id(LayerType::Rectangle, "card");
    rect.x = 200.0;
    rect.y = 300.0;
    rect.width = 100.0;
    rect.height = 100.0;

    let s_hd = preset_animation_for_frame("slide-up", &rect, 0.0, "a-hd", 1920.0, 1080.0).unwrap();
    let s_4k = preset_animation_for_frame("slide-up", &rect, 0.0, "a-4k", 3840.0, 2160.0).unwrap();
    let s_sm = preset_animation_for_frame("slide-up", &rect, 0.0, "a-sm", 640.0, 360.0).unwrap();

    let delta_y = |a: &Animation| match a {
        Animation::In(t) => t.from["y"].as_f64().unwrap() - t.to["y"].as_f64().unwrap(),
        other => panic!("expected In animation, got {other:?}"),
    };
    approx(delta_y(&s_hd), 84.0, 1e-6);
    approx(delta_y(&s_4k), 168.0, 1e-6);
    approx(delta_y(&s_sm), 28.0, 1e-6);

    let Animation::In(slide_t) = s_hd else {
        panic!("expected In");
    };
    assert_eq!(slide_t.easing, EasingSpec::Named("expo-out".to_string()));
    assert!((0.32..=0.42).contains(&slide_t.duration));

    let whip_4k =
        preset_animation_for_frame("whip-in", &rect, 0.0, "w-4k", 3840.0, 2160.0).unwrap();
    let whip_hd =
        preset_animation_for_frame("whip-in", &rect, 0.0, "w-hd", 1920.0, 1080.0).unwrap();
    approx(delta_y(&whip_hd), 180.0, 1e-6);
    approx(delta_y(&whip_4k), 360.0, 1e-6);

    let fade = preset_animation_for_frame("fade-in", &rect, 0.0, "f1", 1920.0, 1080.0).unwrap();
    let Animation::In(fade_t) = fade else {
        panic!("expected In");
    };
    assert_eq!(fade_t.easing, EasingSpec::Named("quart-out".to_string()));
    assert!((0.32..=0.42).contains(&fade_t.duration));

    // Discrete appear keeps linear easing.
    let appear = preset_animation_for_frame("appear", &rect, 0.0, "ap1", 1920.0, 1080.0).unwrap();
    let Animation::In(appear_t) = appear else {
        panic!("expected In");
    };
    assert_eq!(appear_t.easing, EasingSpec::Named("linear".to_string()));

    // Custom distance override still scales relative to layer extent.
    let custom_preset = resolve_preset(
        "slide-up",
        None,
        &BTreeMap::from([("distance".to_string(), json!(200.0))]),
        None,
    )
    .unwrap()
    .unwrap();
    let custom_vals = preset_values_for_frame(&custom_preset, &rect, 3840.0, 2160.0).unwrap();
    approx(
        custom_vals.from["y"].as_f64().unwrap() - custom_vals.to["y"].as_f64().unwrap(),
        200.0,
        1e-6,
    );
}

#[test]
fn scene_drift_applies_only_to_large_media_and_respects_reduced_motion() {
    let mut scene = create_scene_with_id("drift-scene");
    scene.width = 1920.0;
    scene.height = 1080.0;
    scene.duration = 4.0;
    scene.drift = Some(json!({ "amount": 0.04, "direction": "pan-right" }));

    let mut hero = create_layer_with_id(LayerType::Image, "hero");
    hero.x = 0.0;
    hero.y = 0.0;
    hero.width = 1920.0;
    hero.height = 1080.0;

    let mut text = create_layer_with_id(LayerType::Text, "title");
    text.x = 120.0;
    text.y = 120.0;
    text.width = 1200.0;
    text.height = 200.0;

    let mut ui_img = create_layer_with_id(LayerType::Image, "ui-shot");
    ui_img.x = 0.0;
    ui_img.y = 0.0;
    ui_img.width = 1920.0;
    ui_img.height = 1080.0;
    ui_img.extra.insert("role".to_string(), json!("ui"));

    let mut thumb = create_layer_with_id(LayerType::Image, "thumb");
    thumb.x = 100.0;
    thumb.y = 100.0;
    thumb.width = 300.0;
    thumb.height = 200.0;

    let mut animated = create_layer_with_id(LayerType::Video, "anim-vid");
    animated.x = 0.0;
    animated.y = 0.0;
    animated.width = 1920.0;
    animated.height = 1080.0;
    animated.animations.push(Animation::Custom(timed(
        "manual-scale",
        0.0,
        2.0,
        "linear",
        BTreeMap::from([("scaleX".into(), json!(1.0))]),
        BTreeMap::from([("scaleX".into(), json!(1.2))]),
    )));

    scene.layers = vec![hero, text, ui_img, thumb, animated];

    let start = evaluate_scene(&scene, 0.0).unwrap();
    let end = evaluate_scene(&scene, 4.0).unwrap();

    // Hero image drifted smoothly with scale > 1 and zero frame edge gaps.
    let h0 = &start.layers[0];
    let h1 = &end.layers[0];
    assert!(h1.scale_x > 1.0 && h1.scale_x <= 1.06);
    assert!((h1.x - h0.x).abs() > 0.5);
    assert!(h1.x <= 0.0 && h1.x + h1.width * h1.scale_x >= scene.width - 1e-3);
    assert!(h1.y <= 0.0 && h1.y + h1.height * h1.scale_y >= scene.height - 1e-3);

    // Text, UI-role image, small thumbnail, and explicitly animated video are untouched.
    assert_eq!(end.layers[1].scale_x, 1.0);
    assert_eq!(end.layers[1].x, 120.0);
    assert_eq!(end.layers[2].scale_x, 1.0);
    assert_eq!(end.layers[3].scale_x, 1.0);
    assert_eq!(end.layers[4].x, 0.0);

    // Explicit reduced_motion parameter suppresses drift completely.
    let reduced = evaluate_scene_with_reduced_motion(&scene, 4.0, true).unwrap();
    assert_eq!(reduced.layers[0].scale_x, 1.0);
    assert_eq!(reduced.layers[0].x, 0.0);

    // Scene-level reducedMotion flag in drift object or scene.extra suppresses drift.
    let mut scene_flag = scene.clone();
    scene_flag.drift = Some(json!({ "amount": 0.04, "reducedMotion": true }));
    assert!(parse_scene_drift(&scene_flag).is_none());
    let flagged = evaluate_scene(&scene_flag, 4.0).unwrap();
    assert_eq!(flagged.layers[0].scale_x, 1.0);

    let mut scene_extra = scene.clone();
    scene_extra
        .extra
        .insert("reducedMotion".to_string(), json!(true));
    assert!(parse_scene_drift(&scene_extra).is_none());
    let extra_flagged = evaluate_scene(&scene_extra, 4.0).unwrap();
    assert_eq!(extra_flagged.layers[0].scale_x, 1.0);

    // Hidden media is never drifted.
    let mut scene_hidden = scene.clone();
    scene_hidden.layers[0].visible = false;
    let hidden_eval = evaluate_scene(&scene_hidden, 4.0).unwrap();
    assert_eq!(hidden_eval.layers[0].scale_x, 1.0);

    // Render tree applies drift in render mode and skips it in design / reduced_motion modes.
    let render_tree =
        build_render_tree_for_scene(&scene, 4.0, &RenderTreeOptions::render_default()).unwrap();
    let reduced_tree = build_render_tree_for_scene_with_reduced_motion(
        &scene,
        4.0,
        &RenderTreeOptions::render_default(),
        true,
    )
    .unwrap();
    let design_opts = RenderTreeOptions {
        design: true,
        ..RenderTreeOptions::render_default()
    };
    let design_tree = build_render_tree_for_scene(&scene, 4.0, &design_opts).unwrap();
    assert!(render_tree.nodes[0].transform.scale_x > 1.0);
    assert_eq!(reduced_tree.nodes[0].transform.scale_x, 1.0);
    assert_eq!(design_tree.nodes[0].transform.scale_x, 1.0);
}

/// A text change reads `range` the way `text_range_progress` (animations) does: by name, as an
/// object, with the documented camelCase fields. An unreadable range is no range.
#[test]
fn text_effects_and_animations_read_the_same_range() {
    let fonts = kino_text::FontRegistry::with_bundled();
    let opts = RenderTreeOptions {
        design: false,
        include_finish: false,
        fonts: Some(&fonts),
        shape_text: true,
    };
    for range in [
        json!("typewriter"),
        json!("center-out"),
        json!("random"),
        json!("wave"),
        json!({ "preset": "typewriter" }),
        json!({ "preset": "random", "seed": 7 }),
        json!([{ "shape": "ramp-up", "easeHigh": 0.8, "easeLow": 0.5 }]),
        json!("no-such-preset"),
    ] {
        let mut layer = create_layer_with_id(LayerType::Text, "swap");
        layer.text = "OLD".into();
        layer.font_family = "Inter".into();
        let change = json!({
            "kind": "change-text", "id": "ct", "name": "Swap", "start": 0.0, "text": "ABCDEF",
            "overlap": true,
            "in": {
                "preset": "fade-in", "duration": 1.0, "easing": "linear", "unit": "letters",
                "stagger": 0.0, "order": "forward", "range": range
            }
        });
        layer
            .animations
            .push(serde_json::from_value(change).unwrap());
        let mut scene = create_scene_with_id("s-range");
        scene.layers.push(layer);
        let tree = build_render_tree_for_scene(&scene, 0.4, &opts).unwrap();
        let RenderNodeKind::Text(text) = &tree.nodes[0].kind else {
            panic!("expected Text node");
        };
        for (i, letter) in ["A", "B", "C", "D", "E", "F"].iter().enumerate() {
            let shown = (text.units.iter())
                .find(|u| u.text == *letter)
                .map_or(0.0, |u| u.opacity);
            let expected = crate::text_range_progress(&range, 0.4, i, 6);
            assert!(
                (shown - expected).abs() < 1e-6,
                "{range}: letter {letter} drew at {shown}, not {expected}"
            );
        }
    }
    assert_eq!(
        crate::text_range_progress(&json!("no-such-preset"), 0.4, 0, 6),
        0.4
    );
}

/// A misspelled range is no range: the letters keep their stagger, in the picture and in the
/// length, for animations and for text changes.
#[test]
fn a_misspelled_range_keeps_the_stagger() {
    let mut layer = create_layer_with_id(LayerType::Text, "title");
    layer.text = "ABCDEF".into();
    let played = |range: Option<serde_json::Value>| {
        let mut fade = json!({
            "kind": "in", "id": "a", "name": "Fade", "start": 0.0, "duration": 1.0,
            "easing": "linear", "unit": "letters", "stagger": 0.1, "order": "forward",
            "from": { "opacity": 0.0 }, "to": { "opacity": 1.0 }
        });
        let mut change = json!({
            "kind": "change-text", "id": "c", "name": "Swap", "start": 0.0, "text": "ABCDEF",
            "in": { "preset": "fade-in", "duration": 1.0, "easing": "linear",
                    "unit": "letters", "stagger": 0.1, "order": "forward" }
        });
        if let Some(range) = range {
            fade["range"] = range.clone();
            change["in"]["range"] = range;
        }
        let fade: Animation = serde_json::from_value(fade).unwrap();
        let change: Animation = serde_json::from_value(change).unwrap();
        let Animation::In(timed) = &fade else {
            panic!("expected an in animation");
        };
        (
            crate::unit_delay(timed, 5, 6),
            crate::animation_playback_length(&layer, &fade, None).unwrap(),
            crate::animation_playback_length(&layer, &change, None).unwrap(),
        )
    };
    let staggered = played(None);
    assert!((staggered.0 - 0.5).abs() < 1e-9, "{staggered:?}");
    for wrong in [
        json!("typewritter"),
        json!({ "preset": "typewritter", "seed": 2 }),
    ] {
        assert_eq!(played(Some(wrong.clone())), staggered, "{wrong}");
    }
    let ranged = played(Some(json!("typewriter")));
    assert_eq!(ranged, (0.0, 1.0, 1.0), "a real range replaces the stagger");
}

#[test]
fn per_unit_kinetic_text_stagger_scatter_clip_loop_and_change_text() {
    use kino_schema::{CounterAnimation, ScatterSpec, TextChangeAnimation, TextEffect, TextLoop};
    use kino_text::FontRegistry;

    let fonts = FontRegistry::with_bundled();
    let opts = RenderTreeOptions {
        design: false,
        include_finish: false,
        fonts: Some(&fonts),
        shape_text: true,
    };

    // 1. Per-letter stagger + scatter + textClip baseline polygons
    let mut kinetic = create_layer_with_id(LayerType::Text, "kinetic");
    kinetic.text = "KINO".into();
    kinetic.font_family = "Inter".into();
    kinetic.font_size = 64.0;
    kinetic.x = 100.0;
    kinetic.y = 120.0;
    kinetic.width = 400.0;
    kinetic.height = 100.0;
    let mut anim = timed(
        "letters-in",
        0.0,
        0.4,
        "linear",
        BTreeMap::from([("y".into(), json!(180.0)), ("opacity".into(), json!(0.0))]),
        BTreeMap::from([("y".into(), json!(120.0)), ("opacity".into(), json!(1.0))]),
    );
    anim.unit = Some(TextUnit::Letters);
    anim.stagger = Some(0.1);
    anim.scatter = Some(ScatterSpec {
        x: Some(15.0),
        y: Some(10.0),
        rotation: None,
        scale: None,
        seed: Some(7.0),
    });
    anim.text_clip = Some(true);
    kinetic.animations.push(Animation::In(anim));

    let mut scene = create_scene_with_id("s-kinetic");
    scene.layers.push(kinetic);
    let tree_early = build_render_tree_for_scene(&scene, 0.15, &opts).unwrap();
    let tree_later = build_render_tree_for_scene(&scene, 0.35, &opts).unwrap();

    let RenderNodeKind::Text(td_early) = &tree_early.nodes[0].kind else {
        panic!("expected Text node");
    };
    let RenderNodeKind::Text(td_later) = &tree_later.nodes[0].kind else {
        panic!("expected Text node");
    };
    assert_eq!(td_early.units.len(), 4);
    assert!(
        td_early.units[0].opacity > td_early.units[3].opacity + 0.1,
        "first letter should lead last letter in stagger"
    );
    assert!(
        !td_early.units[0].clip_polygons.is_empty(),
        "textClip must emit baseline clip polygons"
    );
    assert!(
        (td_early.units[1].opacity - td_later.units[1].opacity).abs() > 0.1,
        "unit opacity must advance across time"
    );

    // 2. textLoop wave gives distinct vertical offsets per letter
    let mut wave = create_layer_with_id(LayerType::Text, "wave");
    wave.text = "WAVE".into();
    wave.font_family = "Inter".into();
    wave.font_size = 48.0;
    wave.x = 50.0;
    wave.y = 80.0;
    wave.width = 300.0;
    wave.height = 80.0;
    wave.text_loop = Some(TextLoop {
        style: "wave".into(),
        amount: Some(20.0),
        speed: Some(1.0),
        unit: Some("letters".into()),
        stagger: Some(0.2),
        ramp: Some(0.0),
        seed: None,
        extra: BTreeMap::new(),
    });
    let mut wave_scene = create_scene_with_id("s-wave");
    wave_scene.layers.push(wave);
    let wave_tree = build_render_tree_for_scene(&wave_scene, 0.25, &opts).unwrap();
    let RenderNodeKind::Text(td_wave) = &wave_tree.nodes[0].kind else {
        panic!("expected Text node");
    };
    assert_eq!(td_wave.units.len(), 4);
    let ys: Vec<f64> = td_wave.units.iter().map(|u| u.local_matrix.0[5]).collect();
    assert!(
        (ys[0] - ys[1]).abs() > 0.5 || (ys[1] - ys[2]).abs() > 0.5,
        "textLoop wave should offset letters vertically by different amounts: {ys:?}"
    );

    // 3. ChangeText overlap + Counter + inline textStyleRanges
    let mut change = create_layer_with_id(LayerType::Text, "change");
    change.text = "OLD".into();
    change.font_family = "Inter".into();
    change.font_size = 48.0;
    change.x = 50.0;
    change.y = 50.0;
    change.width = 300.0;
    change.height = 80.0;
    change
        .animations
        .push(Animation::ChangeText(TextChangeAnimation {
            id: "ct1".into(),
            name: "Swap".into(),
            start: 0.5,
            text: "NEW".into(),
            overlap: true,
            out: Some(TextEffect {
                preset: "fade-out".into(),
                duration: 0.4,
                easing: EasingSpec::Named("linear".into()),
                intensity: None,
                unit: TextUnit::Layer,
                stagger: 0.0,
                order: TextUnitOrder::Forward,
                order_seed: None,
                smoothing: None,
                smoothing_intensity: None,
                range: None,
                distance: None,
                extra: BTreeMap::new(),
            }),
            in_effect: Some(TextEffect {
                preset: "fade-in".into(),
                duration: 0.4,
                easing: EasingSpec::Named("linear".into()),
                intensity: None,
                unit: TextUnit::Layer,
                stagger: 0.0,
                order: TextUnitOrder::Forward,
                order_seed: None,
                smoothing: None,
                smoothing_intensity: None,
                range: None,
                distance: None,
                extra: BTreeMap::new(),
            }),
            enabled: Some(true),
            extra: BTreeMap::new(),
        }));
    let mut counter = create_layer_with_id(LayerType::Text, "cnt");
    counter.text = "$0".into();
    counter.font_family = "Inter".into();
    counter.font_size = 48.0;
    counter.x = 50.0;
    counter.y = 140.0;
    counter.width = 300.0;
    counter.height = 80.0;
    counter
        .animations
        .push(Animation::Counter(CounterAnimation {
            id: "cnt1".into(),
            name: "Count".into(),
            start: 0.0,
            duration: 1.0,
            easing: EasingSpec::Named("linear".into()),
            intensity: None,
            from: 0.0,
            to: 100.0,
            step: 1.0,
            out: None,
            in_effect: None,
            enabled: Some(true),
            extra: BTreeMap::new(),
        }));
    let mut styled = create_layer_with_id(LayerType::Text, "styled");
    styled.text = "HI RED".into();
    styled.font_family = "Inter".into();
    styled.font_size = 48.0;
    styled.fill = Paint::solid("#ffffff");
    styled.text_style_ranges = Some(vec![TextStyleRange {
        start: 3,
        end: 6,
        style: TextRangeStyle {
            fill: Some(Paint::solid("#ff0000")),
            font_weight: Some(700.0),
            ..Default::default()
        },
    }]);

    let mut mix_scene = create_scene_with_id("s-mix");
    mix_scene.layers = vec![change, counter, styled];
    let mix_tree = build_render_tree_for_scene(&mix_scene, 0.7, &opts).unwrap();

    let RenderNodeKind::Text(td_change) = &mix_tree.nodes[0].kind else {
        panic!("expected Text");
    };
    assert_eq!(
        td_change.units.len(),
        2,
        "overlapping ChangeText should draw both outgoing OLD and incoming NEW"
    );
    assert_eq!(td_change.units[0].text, "OLD");
    assert_eq!(td_change.units[1].text, "NEW");

    let RenderNodeKind::Text(td_cnt) = &mix_tree.nodes[1].kind else {
        panic!("expected Text");
    };
    assert_eq!(td_cnt.units.len(), 1);
    assert_eq!(td_cnt.units[0].text, "$70");

    let RenderNodeKind::Text(td_styled) = &mix_tree.nodes[2].kind else {
        panic!("expected Text");
    };
    let li = td_styled
        .layout_input
        .as_ref()
        .expect("layout_input present");
    assert_eq!(li.text_style_ranges.len(), 1);
    let shaped = td_styled.shaped.as_ref().expect("shaped present");
    assert!(
        shaped
            .lines
            .iter()
            .flat_map(|l| l.glyphs.iter())
            .any(|g| g.fill.as_deref() == Some("#ff0000")),
        "inline textStyleRanges fill must propagate to shaped glyphs"
    );
}

#[test]
fn general_wipes_diamond_barn_and_repeater_bounds() {
    let diamond = RevealState {
        progress: 0.5,
        shape: Some("diamond".into()),
        center_x: Some(0.5),
        center_y: Some(0.5),
        edge_color: Some("#ff0000".into()),
        edge_width: Some(12.0),
        ..RevealState::default()
    };
    let df = wipe_field(200.0, 100.0, &diamond);
    approx(wipe_field_at(&df, 100.0, 50.0), 0.0, 1e-9);
    approx(wipe_field_at(&df, 0.0, 0.0), 1.0, 1e-9);

    let barn = RevealState {
        progress: 0.5,
        shape: Some("barn".into()),
        angle: Some(0.0),
        center_x: Some(0.5),
        center_y: Some(0.5),
        ..RevealState::default()
    };
    let bf = wipe_field(200.0, 100.0, &barn);
    approx(wipe_field_at(&bf, 100.0, 50.0), 0.0, 1e-9);
    approx(wipe_field_at(&bf, 0.0, 50.0), 1.0, 1e-9);
    approx(wipe_field_at(&bf, 200.0, 50.0), 1.0, 1e-9);

    let mut rect = create_layer_with_id(LayerType::Rectangle, "rep");
    rect.x = 10.0;
    rect.y = 20.0;
    rect.width = 30.0;
    rect.height = 30.0;
    rect.extra.insert("repeatCopies".into(), json!(4.0));
    rect.extra.insert("repeatX".into(), json!(50.0));
    let mut scene = create_scene_with_id("s-rep");
    scene.layers.push(rect);
    let tree =
        build_render_tree_for_scene(&scene, 0.0, &RenderTreeOptions::render_default()).unwrap();
    let wb = tree.nodes[0].world_bounds.expect("world bounds");
    assert!(
        wb.width >= 179.0,
        "repeater world_bounds should cover all 4 copies (got width {})",
        wb.width
    );
}

#[test]
fn continuous_velocity_spring_preserves_momentum_across_chained_targets() {
    let mut layer = create_layer_with_id(LayerType::Rectangle, "spring-box");
    layer.x = 0.0;
    layer.y = 100.0;
    let spring = kino_schema::SpringPhysicsSpec {
        stiffness: 180.0,
        damping: 14.0,
        mass: 1.0,
        initial_velocity: 0.0,
    };
    let mut anim1 = TimedAnimation {
        id: "sp1".into(),
        name: "Move Right".into(),
        start: 0.0,
        duration: 1.0,
        easing: EasingSpec::spring(),
        intensity: None,
        from: BTreeMap::from([("x".into(), json!(0.0))]),
        to: BTreeMap::from([("x".into(), json!(400.0))]),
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
        enabled: Some(true),
        shadow_channels: None,
        from_current: None,
        preset: None,
        discrete: None,
        keys: None,
        behavior: None,
        fill: None,
        extra: BTreeMap::new(),
    };
    anim1.set_spring_physics(Some(spring));

    // Interrupt mid-flight at t = 0.18s while moving briskly right, reversing target to x = 0.
    let mut anim2 = anim1.clone();
    anim2.id = "sp2".into();
    anim2.name = "Reverse Left".into();
    anim2.start = 0.18;
    anim2.from = BTreeMap::new();
    anim2.from_current = Some(true);
    anim2.to = BTreeMap::from([("x".into(), json!(0.0))]);
    layer.animations = vec![Animation::Custom(anim1), Animation::Custom(anim2)];

    let ctx = EvalContext::default();
    let x_before = evaluate_layer(&layer, 0.175, &ctx).unwrap().x;
    let x_handoff = evaluate_layer(&layer, 0.18, &ctx).unwrap().x;
    let x_after = evaluate_layer(&layer, 0.205, &ctx).unwrap().x;
    let x_later = evaluate_layer(&layer, 2.5, &ctx).unwrap().x;

    assert!(
        x_handoff > x_before && x_handoff > 50.0,
        "first spring should be moving right before handoff (before={x_before}, handoff={x_handoff})"
    );
    assert!(
        x_after > x_handoff + 5.0,
        "continuous velocity handoff must carry momentum past handoff point before reversing (handoff={x_handoff}, after={x_after})"
    );
    assert!(
        x_later.abs() < 2.0,
        "interrupted spring must settle cleanly at new target 0.0 (got {x_later})"
    );
}

#[test]
fn camera_rig_evaluation_and_component_camera_option() {
    let mut cam = create_layer_with_id(LayerType::Camera, "main-cam");
    cam.x = 0.0;
    cam.y = 0.0;
    cam.z = 0.0;
    cam.camera = Some(kino_schema::CameraSpec {
        fov_deg: 50.0,
        focal_length_mm: 50.0,
        focus_distance: 0.0,
        aperture_fstop: 2.0,
        dof_strength: 0.8,
        handheld_shake: 0.35,
        handheld_freq_hz: 2.0,
        ..Default::default()
    });
    cam.animations.push(Animation::Custom(TimedAnimation {
        id: "cam-move".into(),
        name: "Pan".into(),
        start: 0.0,
        duration: 1.0,
        easing: EasingSpec::Named("linear".into()),
        intensity: None,
        from: BTreeMap::from([
            ("x".into(), json!(0.0)),
            ("panDeg".into(), json!(0.0)),
            ("focusDistance".into(), json!(0.0)),
        ]),
        to: BTreeMap::from([
            ("x".into(), json!(200.0)),
            ("panDeg".into(), json!(12.0)),
            ("focusDistance".into(), json!(400.0)),
        ]),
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
        enabled: Some(true),
        shadow_channels: None,
        from_current: None,
        preset: None,
        discrete: None,
        keys: None,
        behavior: None,
        fill: None,
        extra: BTreeMap::new(),
    }));

    let mut near = create_layer_with_id(LayerType::Rectangle, "near");
    near.z = 0.0;
    let mut far = create_layer_with_id(LayerType::Rectangle, "far");
    far.z = 400.0;

    let mut scene = create_scene_with_id("s-cam");
    scene.width = 1280.0;
    scene.height = 720.0;
    scene.layers = vec![cam, near, far];
    let mut doc = create_document();
    doc.scenes = vec![scene];

    let no_cam = expand_components(
        &doc,
        "s-cam",
        &ExpandComponentsOptions {
            camera: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(
        !no_cam
            .layers
            .iter()
            .any(|l| l.layer_type == LayerType::Camera),
        "options.camera = false must exclude camera layers"
    );

    let opts = RenderTreeOptions::render_default();
    let tree_reduced =
        build_render_tree_with_reduced_motion(&doc, "s-cam", 0.5, &opts, true).unwrap();
    let rc = tree_reduced.camera.expect("active camera evaluated");
    approx(rc.state.x, 100.0, 1e-6);
    approx(rc.state.pan_deg, 6.0, 1e-6);
    approx(rc.state.focus_distance, 200.0, 1e-6);
    approx(rc.state.dof_strength, 0.8, 1e-6);

    let tree_live =
        build_render_tree_with_reduced_motion(&doc, "s-cam", 0.5, &opts, false).unwrap();
    let rc_live = tree_live.camera.expect("active camera evaluated");
    assert!(
        (rc_live.state.x - rc.state.x).abs() > 1e-3
            || (rc_live.state.roll_deg - rc.state.roll_deg).abs() > 1e-3,
        "handheld shake should perturb live camera while reduced_motion suppresses it"
    );

    let far_node = tree_reduced
        .nodes
        .iter()
        .find(|n| n.id == "far")
        .expect("far node");
    approx(far_node.transform.world_z, 400.0, 1e-6);
}

#[test]
fn variable_font_axes_and_text_path_flow_through_render_tree() {
    let fonts = kino_text::FontRegistry::with_bundled();
    let mut title = create_layer_with_id(LayerType::Text, "vf-title");
    title.text = "WAVEFORM".into();
    title.font_family = "Inter".into();
    title.font_size = 48.0;
    title.font_weight = 400.0;
    title.width = 500.0;
    title.height = 180.0;
    title.text_path = Some(kino_schema::TextPathSpec {
        kind: kino_schema::TextPathKind::Arc,
        radius: 220.0,
        align_to_tangent: true,
        ..Default::default()
    });
    title.animations.push(Animation::Custom(TimedAnimation {
        id: "vf1".into(),
        name: "Weight Sweep".into(),
        start: 0.0,
        duration: 1.0,
        easing: EasingSpec::Named("linear".into()),
        intensity: None,
        from: BTreeMap::from([
            ("fontWght".into(), json!(400.0)),
            ("fontWdth".into(), json!(85.0)),
        ]),
        to: BTreeMap::from([
            ("fontWght".into(), json!(700.0)),
            ("fontWdth".into(), json!(125.0)),
        ]),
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
        enabled: Some(true),
        shadow_channels: None,
        from_current: None,
        preset: None,
        discrete: None,
        keys: None,
        behavior: None,
        fill: None,
        extra: BTreeMap::new(),
    }));

    let mut scene = create_scene_with_id("s-vf");
    scene.layers = vec![title];
    let opts = RenderTreeOptions {
        design: false,
        include_finish: false,
        fonts: Some(&fonts),
        shape_text: true,
    };
    let t0 = build_render_tree_for_scene(&scene, 0.0, &opts).unwrap();
    let t1 = build_render_tree_for_scene(&scene, 1.0, &opts).unwrap();

    let RenderNodeKind::Text(td0) = &t0.nodes[0].kind else {
        panic!("expected text");
    };
    let RenderNodeKind::Text(td1) = &t1.nodes[0].kind else {
        panic!("expected text");
    };
    let li0 = td0.layout_input.as_ref().unwrap();
    let li1 = td1.layout_input.as_ref().unwrap();
    assert!(li0.font.animated_axes && li1.font.animated_axes);
    approx(li0.font.axes["wght"], 400.0, 1e-6);
    approx(li1.font.axes["wght"], 700.0, 1e-6);
    approx(li0.font.axes["wdth"], 85.0, 1e-6);
    approx(li1.font.axes["wdth"], 125.0, 1e-6);
    assert!(td1.text_path.is_some());
    let shaped1 = td1.shaped.as_ref().unwrap();
    assert!(
        shaped1.lines[0]
            .glyphs
            .iter()
            .any(|g| g.rotation.abs() > 5.0),
        "arc textPath should rotate glyphs along the curve tangent"
    );
}
