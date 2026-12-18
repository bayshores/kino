use kino_parity::{assert_json_approx_eq, read_fixture_json, repo_root};
use kino_text::{
    CounterOp, CounterSpec, Easing, FontRegistrationMetadata, FontRegistry, FontSpec, FontStyle,
    LetterJitter, NamedEasing, TextAlign, TextCase, TextChangeOp, TextEffect, TextEffectPreset,
    TextLayoutInput, TextResize, TextStyleOverrides, TextStyleRange, TextTimelineOp, TextUnitMode,
    TextUnitOrder, TextUnitVisualState, VerticalAlign, apply_text_effect, apply_text_style_range,
    counter_format_of, counter_index_at, counter_state_at, counter_steps, counter_text_at,
    counter_value_at, decimal_places, easing_pieces, fitted_effect, format_counter_value,
    layout_text, letter_jitter_at, letter_spacing_percent, letter_spacing_pixels,
    line_height_pixels, normalize_text_style_ranges, parse_counter_text,
    remap_ranges_for_edited_text, slice_text_style_ranges, slide_distance, text_change_schedule,
    text_change_spans, text_effect_length, text_schedule_at, text_units, units_without_fonts,
};
use serde_json::{Value, json};

fn inter_registry() -> FontRegistry {
    let fonts_dir = repo_root().join("assets").join("fonts");
    let mut reg = FontRegistry::new();
    reg.register_file(
        fonts_dir.join("Inter-400.ttf"),
        FontRegistrationMetadata {
            family: Some("Inter".to_string()),
            weight: Some(400.0),
            style: Some(FontStyle::Normal),
            ..Default::default()
        },
    )
    .expect("load Inter-400.ttf");
    reg.register_file(
        fonts_dir.join("Inter-700.ttf"),
        FontRegistrationMetadata {
            family: Some("Inter".to_string()),
            weight: Some(700.0),
            style: Some(FontStyle::Normal),
            ..Default::default()
        },
    )
    .expect("load Inter-700.ttf");
    reg
}

fn style_to_json(s: &TextStyleOverrides) -> Value {
    let mut map = serde_json::Map::new();
    if let Some(ref v) = s.font_family {
        map.insert("fontFamily".into(), json!(v));
    }
    if let Some(ref v) = s.font_source {
        map.insert("fontSource".into(), json!(v));
    }
    if let Some(v) = s.font_weight {
        map.insert("fontWeight".into(), json!(v));
    }
    if let Some(v) = s.font_style {
        map.insert(
            "fontStyle".into(),
            json!(match v {
                FontStyle::Normal => "normal",
                FontStyle::Italic => "italic",
            }),
        );
    }
    if let Some(v) = s.font_size {
        map.insert("fontSize".into(), json!(v));
    }
    if let Some(ref v) = s.fill {
        map.insert("fill".into(), json!(v));
    }
    if let Some(v) = s.letter_spacing {
        map.insert("letterSpacing".into(), json!(v));
    }
    if let Some(v) = s.rotation {
        map.insert("rotation".into(), json!(v));
    }
    if let Some(v) = s.baseline_shift {
        map.insert("baselineShift".into(), json!(v));
    }
    if let Some(v) = s.scale_x {
        map.insert("scaleX".into(), json!(v));
    }
    if let Some(v) = s.scale_y {
        map.insert("scaleY".into(), json!(v));
    }
    Value::Object(map)
}

#[test]
fn text_style_ranges_parity() {
    let fixture = read_fixture_json("text_parity.json");
    let node = &fixture["style_ranges"];

    let text = "Hello 🇺🇸 world";
    let bold = TextStyleOverrides {
        font_weight: Some(700.0),
        ..Default::default()
    };
    let raw_ranges = vec![
        TextStyleRange {
            start: 0,
            end: 5,
            style: bold.clone(),
        },
        TextStyleRange {
            start: 5,
            end: 10,
            style: bold,
        },
    ];
    let normalized = normalize_text_style_ranges(text, &raw_ranges).expect("normalize");
    let red = TextStyleOverrides {
        fill: Some("#ff0000".into()),
        ..Default::default()
    };
    let patched = apply_text_style_range(text, &normalized, 6, 16, &red).expect("apply");
    let segments = slice_text_style_ranges(text, &patched, 0, 16, true).expect("slice");
    let edited = remap_ranges_for_edited_text(text, "Hello! 🇺🇸 world", &patched).expect("remap");

    let ranges_json = |rs: &[TextStyleRange]| -> Value {
        Value::Array(
            rs.iter()
                .map(
                    |r| json!({ "start": r.start, "end": r.end, "style": style_to_json(&r.style) }),
                )
                .collect(),
        )
    };
    let segs_json: Vec<Value> = segments
        .iter()
        .map(
            |s| json!({ "start": s.start, "end": s.end, "overrides": style_to_json(&s.overrides) }),
        )
        .collect();

    let rust = json!({
        "normalized": ranges_json(&normalized),
        "patched": ranges_json(&patched),
        "segments": segs_json,
        "edited": ranges_json(&edited),
    });

    assert_json_approx_eq(node, &rust, 1e-9, "textStyleRanges")
        .expect("textStyleRanges parity failed");
}

#[test]
fn text_counter_format_and_schedule_parity() {
    let samples = [
        "$1,234.50",
        "-$42.00",
        "+99%",
        "0042",
        ".5",
        "\u{2212}100.25 km/h",
        "1 000,00",
        "Score: 0",
        "No digits here",
    ];

    let fixture = read_fixture_json("text_parity.json");
    let node = &fixture["counter"];

    let fmt_to_json = |f: &kino_text::CounterFormat| -> Value {
        json!({
            "value": f.value,
            "prefix": f.prefix,
            "suffix": f.suffix,
            "signAt": f.sign_at,
            "minus": f.minus,
            "plus": f.plus,
            "separator": f.separator,
            "minDigits": f.min_digits,
            "decimals": f.decimals,
        })
    };

    let format_values = [
        -12345.67, -0.5, -0.25, 0.0, 0.25, 0.5, 1.005, 2.5, 7.0, 42.5, 1000000.0,
    ];
    let rust_parsed: Vec<Value> = samples
        .iter()
        .map(|s| match parse_counter_text(s) {
            Some(f) => fmt_to_json(&f),
            None => Value::Null,
        })
        .collect();
    let rust_formatted: Vec<Value> = samples
        .iter()
        .map(|s| match parse_counter_text(s) {
            Some(f) => Value::Array(
                format_values
                    .iter()
                    .map(|&v| Value::String(format_counter_value(&f, v, None)))
                    .collect(),
            ),
            None => Value::Null,
        })
        .collect();
    let rust_decimals: Vec<usize> = [0.0, 1.0, 0.1, 0.25, 12.3456, 1e-5]
        .iter()
        .map(|&v| decimal_places(v))
        .collect();

    let rust_counters = [
        CounterSpec {
            id: "c1".into(),
            start: 0.5,
            duration: 2.0,
            easing: Easing::Named(NamedEasing::Linear),
            intensity: 50,
            from: 0.0,
            to: 100.0,
            step: 1.0,
            enabled: true,
        },
        CounterSpec {
            id: "c2".into(),
            start: 0.0,
            duration: 1.5,
            easing: Easing::Named(NamedEasing::ExpoOut),
            intensity: 50,
            from: 10.0,
            to: -5.0,
            step: 0.5,
            enabled: true,
        },
        CounterSpec {
            id: "c3".into(),
            start: 1.0,
            duration: 2.0,
            easing: Easing::Named(NamedEasing::Bounce),
            intensity: 70,
            from: 0.0,
            to: 10.0,
            step: 1.0,
            enabled: true,
        },
        CounterSpec {
            id: "c4".into(),
            start: 0.0,
            duration: 1.0,
            easing: Easing::Named(NamedEasing::Overshoot),
            intensity: 80,
            from: 0.0,
            to: 50.0,
            step: 5.0,
            enabled: true,
        },
    ];
    let layer_texts = ["$0.00", "10.0 kg", "0", "+0%"];
    let times = [0.0, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 2.5, 3.0];

    let rust_counter_results: Vec<Value> = rust_counters
        .iter()
        .enumerate()
        .map(|(idx, c)| {
            let steps = counter_steps(c.from, c.to, c.step);
            let fmt = counter_format_of(layer_texts[idx], c);
            let progress_samples: Vec<Value> = [0.0, 0.1, 0.35, 0.5, 0.85, 1.0]
                .iter()
                .map(|&p| {
                    let i = counter_index_at(p, steps);
                    json!({
                        "index": i,
                        "value": counter_value_at(i, steps),
                        "text": counter_text_at(&fmt, i, steps),
                    })
                })
                .collect();
            let states: Vec<Value> = times
                .iter()
                .map(|&t| {
                    let st = counter_state_at(c, t);
                    json!({
                        "index": st.index,
                        "previous": st.previous,
                        "since": if st.since.is_finite() { json!(st.since) } else { Value::Null },
                        "next": if st.next.is_finite() { json!(st.next) } else { Value::Null },
                    })
                })
                .collect();
            json!({
                "count": steps.count,
                "direction": steps.direction,
                "pieces": easing_pieces(&c.easing, c.intensity),
                "progressSamples": progress_samples,
                "states": states,
            })
        })
        .collect();

    let rust = json!({
        "parsed": rust_parsed,
        "formatted": rust_formatted,
        "decimals": rust_decimals,
        "counterResults": rust_counter_results,
        "plain2": fmt_to_json(&kino_text::plain_counter_format(2)),
    });

    let mut failures = Vec::new();
    for key in [
        "parsed",
        "formatted",
        "decimals",
        "counterResults",
        "plain2",
    ] {
        if let Err(e) =
            assert_json_approx_eq(&node[key], &rust[key], 1e-6, &format!("counter.{key}"))
        {
            failures.push(e);
        }
    }
    assert!(
        failures.is_empty(),
        "Counter parity failures ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn text_change_and_schedule_parity() {
    let fixture = read_fixture_json("text_parity.json");
    let node = &fixture["text_change"];

    let base_input = TextLayoutInput {
        text: "Alpha Beta".into(),
        text_case: TextCase::None,
        ..Default::default()
    };
    let ops = vec![
        TextChangeOp {
            id: "chg1".into(),
            start: 1.0,
            text: "Gamma Delta".into(),
            overlap: false,
            enabled: true,
            out: Some(TextEffect {
                preset: TextEffectPreset::FadeOut,
                duration: 0.3,
                easing: Easing::Named(NamedEasing::Smooth),
                intensity: 50,
                unit: TextUnitMode::Letters,
                stagger: 0.02,
                order: TextUnitOrder::Forward,
                order_seed: 1,
                distance: None,
                smoothing: None,
                smoothing_intensity: 50,
                range: vec![],
            }),
            into: Some(TextEffect {
                preset: TextEffectPreset::SlideUp,
                duration: 0.4,
                easing: Easing::Named(NamedEasing::ExpoOut),
                intensity: 50,
                unit: TextUnitMode::Words,
                stagger: 0.05,
                order: TextUnitOrder::Forward,
                order_seed: 1,
                distance: Some(60.0),
                smoothing: None,
                smoothing_intensity: 50,
                range: vec![],
            }),
        },
        TextChangeOp {
            id: "chg2".into(),
            start: 2.5,
            text: "Omega".into(),
            overlap: true,
            enabled: true,
            out: Some(TextEffect {
                preset: TextEffectPreset::BlurOut,
                duration: 0.2,
                easing: Easing::Named(NamedEasing::Smooth),
                intensity: 50,
                unit: TextUnitMode::Layer,
                stagger: 0.0,
                order: TextUnitOrder::Forward,
                order_seed: 1,
                distance: None,
                smoothing: None,
                smoothing_intensity: 50,
                range: vec![],
            }),
            into: Some(TextEffect {
                preset: TextEffectPreset::GrowIn,
                duration: 0.3,
                easing: Easing::Named(NamedEasing::Overshoot),
                intensity: 50,
                unit: TextUnitMode::Layer,
                stagger: 0.0,
                order: TextUnitOrder::Forward,
                order_seed: 1,
                distance: None,
                smoothing: None,
                smoothing_intensity: 50,
                range: vec![],
            }),
        },
    ];

    let sched: Vec<Value> = text_change_schedule(&base_input, &ops, None)
        .into_iter()
        .map(|e| {
            json!({
                "key": e.key, "index": e.index, "text": e.text,
                "appear": if e.appear.is_finite() { json!(e.appear) } else { Value::Null },
                "disappear": if e.disappear.is_finite() { json!(e.disappear) } else { Value::Null },
                "inStart": e.into.map(|x| x.start),
                "outStart": e.out.map(|x| x.start),
            })
        })
        .collect();

    let spans: Vec<Value> = text_change_spans(&base_input, &ops, None)
        .into_iter()
        .map(|(id, s)| json!({ "id": id, "start": s.start, "end": s.end, "outEnd": s.out_end }))
        .collect();

    let presets = [
        TextEffectPreset::FadeOut,
        TextEffectPreset::ShrinkOut,
        TextEffectPreset::BlurOut,
        TextEffectPreset::FadeIn,
        TextEffectPreset::SlideUp,
        TextEffectPreset::SlideDown,
        TextEffectPreset::SlideLeft,
        TextEffectPreset::SlideRight,
        TextEffectPreset::GrowIn,
        TextEffectPreset::BlurIn,
        TextEffectPreset::RotateIn,
    ];
    let base_state = TextUnitVisualState {
        x: 10.0,
        y: 20.0,
        scale_x: 1.0,
        scale_y: 1.0,
        rotation: 0.0,
        opacity: 0.8,
        blur: 0.0,
    };
    let effects: Vec<Value> = presets
        .iter()
        .map(|&preset| {
            let eff = TextEffect {
                preset,
                duration: 0.6,
                easing: Easing::Named(NamedEasing::Smooth),
                intensity: 50,
                unit: TextUnitMode::Layer,
                stagger: 0.0,
                order: TextUnitOrder::Forward,
                order_seed: 1,
                distance: Some(80.0),
                smoothing: None,
                smoothing_intensity: 50,
                range: vec![],
            };
            let st = apply_text_effect(base_state, &eff, 0.4);
            json!({
                "x": st.x, "y": st.y, "scaleX": st.scale_x, "scaleY": st.scale_y,
                "rotation": st.rotation, "opacity": st.opacity, "blur": st.blur,
            })
        })
        .collect();

    let fitted = fitted_effect(
        &TextEffect {
            preset: TextEffectPreset::FadeIn,
            duration: 0.6,
            easing: Easing::Named(NamedEasing::Smooth),
            intensity: 50,
            unit: TextUnitMode::Letters,
            stagger: 0.05,
            order: TextUnitOrder::Forward,
            order_seed: 1,
            distance: None,
            smoothing: None,
            smoothing_intensity: 50,
            range: vec![],
        },
        0.4,
        6,
    );

    let counter_input = TextLayoutInput {
        text: "$0".into(),
        text_case: TextCase::None,
        ..Default::default()
    };
    let counter_ops = vec![TextTimelineOp::Counter(CounterOp {
        spec: CounterSpec {
            id: "cnt1".into(),
            start: 0.5,
            duration: 1.0,
            easing: Easing::Named(NamedEasing::Linear),
            intensity: 50,
            from: 0.0,
            to: 4.0,
            step: 1.0,
            enabled: true,
        },
        out: Some(TextEffect {
            preset: TextEffectPreset::FadeOut,
            duration: 0.1,
            easing: Easing::Named(NamedEasing::Smooth),
            intensity: 50,
            unit: TextUnitMode::Layer,
            stagger: 0.0,
            order: TextUnitOrder::Forward,
            order_seed: 1,
            distance: None,
            smoothing: None,
            smoothing_intensity: 50,
            range: vec![],
        }),
        into: Some(TextEffect {
            preset: TextEffectPreset::FadeIn,
            duration: 0.1,
            easing: Easing::Named(NamedEasing::Smooth),
            intensity: 50,
            unit: TextUnitMode::Layer,
            stagger: 0.0,
            order: TextUnitOrder::Forward,
            order_seed: 1,
            distance: None,
            smoothing: None,
            smoothing_intensity: 50,
            range: vec![],
        }),
    })];
    let sched_at: Vec<Value> = [0.2, 0.75, 1.0, 2.0]
        .iter()
        .map(|&clock| {
            Value::Array(
                text_schedule_at(&counter_input, &counter_ops, clock, None)
                    .into_iter()
                    .map(|e| json!({
                        "key": e.key, "text": e.text,
                        "appear": if e.appear.is_finite() { json!(e.appear) } else { Value::Null },
                        "disappear": if e.disappear.is_finite() { json!(e.disappear) } else { Value::Null },
                    }))
                    .collect(),
            )
        })
        .collect();

    let rust = json!({
        "slideDistances": [
            slide_distance(1920.0, 1080.0, TextEffectPreset::SlideUp),
            slide_distance(1920.0, 1080.0, TextEffectPreset::SlideLeft),
            slide_distance(300.0, 300.0, TextEffectPreset::SlideDown),
        ],
        "unitCounts": [
            units_without_fonts("Hello World!", TextCase::None, TextUnitMode::Layer),
            units_without_fonts("Hello World!", TextCase::None, TextUnitMode::Letters),
            units_without_fonts("Hello World!", TextCase::None, TextUnitMode::Words),
            units_without_fonts("Line 1\nLine 2\nLine 3", TextCase::None, TextUnitMode::Lines),
        ],
        "effLen": text_effect_length(
            &TextEffect {
                preset: TextEffectPreset::FadeIn, duration: 0.3, easing: Easing::Named(NamedEasing::Smooth),
                intensity: 50, unit: TextUnitMode::Letters, stagger: 0.05, order: TextUnitOrder::Forward,
                order_seed: 1, distance: None, smoothing: None, smoothing_intensity: 50, range: vec![],
            },
            5,
        ),
        "sched": sched,
        "spans": spans,
        "effects": effects,
        "fitted": { "duration": fitted.duration, "stagger": fitted.stagger },
        "schedAt": sched_at,
    });

    assert_json_approx_eq(node, &rust, 1e-6, "textChange").expect("textChange parity failed");
}

#[test]
fn text_real_inter_metrics_and_wrapping_parity() {
    let fixture = read_fixture_json("text_parity.json");
    let node = &fixture["inter_layout"];
    let reg = inter_registry();

    let rust_cases: Vec<(&str, TextLayoutInput)> = vec![
        (
            "inter_unkerned_specimen",
            TextLayoutInput {
                text: "AVATAR office ffi".into(),
                font: FontSpec {
                    family: "Inter".into(),
                    weight: 400.0,
                    style: FontStyle::Normal,
                    ..Default::default()
                },
                font_size: 36.0,
                width: 300.0,
                height: 44.0,
                letter_spacing: 0.0,
                line_height: Some(1.2),
                text_align: TextAlign::Center,
                vertical_align: VerticalAlign::Middle,
                text_resize: TextResize::WidthHeight,
                text_case: TextCase::None,
                kerning: false,
                ligatures: true,
                tabular_numbers: false,
                ..Default::default()
            },
        ),
        (
            "inter_kerned_specimen",
            TextLayoutInput {
                text: "AVATAR office ffi".into(),
                font: FontSpec {
                    family: "Inter".into(),
                    weight: 400.0,
                    style: FontStyle::Normal,
                    ..Default::default()
                },
                font_size: 36.0,
                width: 300.0,
                height: 44.0,
                letter_spacing: 0.0,
                line_height: Some(1.2),
                text_align: TextAlign::Left,
                vertical_align: VerticalAlign::Top,
                text_resize: TextResize::WidthHeight,
                text_case: TextCase::None,
                kerning: true,
                ligatures: true,
                tabular_numbers: false,
                ..Default::default()
            },
        ),
        (
            "inter_wrapped_center_middle",
            TextLayoutInput {
                text: "The quick brown fox jumps over the lazy dog".into(),
                font: FontSpec {
                    family: "Inter".into(),
                    weight: 400.0,
                    style: FontStyle::Normal,
                    ..Default::default()
                },
                font_size: 32.0,
                width: 240.0,
                height: 400.0,
                letter_spacing: 5.0,
                line_height: Some(1.5),
                text_align: TextAlign::Center,
                vertical_align: VerticalAlign::Middle,
                text_resize: TextResize::Fixed,
                text_case: TextCase::None,
                kerning: true,
                ligatures: true,
                tabular_numbers: false,
                ..Default::default()
            },
        ),
        (
            "inter_height_resize_right_upper",
            TextLayoutInput {
                text: "Motion design for agents".into(),
                font: FontSpec {
                    family: "Inter".into(),
                    weight: 700.0,
                    style: FontStyle::Normal,
                    ..Default::default()
                },
                font_size: 28.0,
                width: 220.0,
                height: 100.0,
                letter_spacing: 2.0,
                line_height: Some(1.3),
                text_align: TextAlign::Right,
                vertical_align: VerticalAlign::Bottom,
                text_resize: TextResize::Height,
                text_case: TextCase::Upper,
                kerning: true,
                ligatures: true,
                tabular_numbers: false,
                ..Default::default()
            },
        ),
        (
            "inter_tabular_numbers",
            TextLayoutInput {
                text: "1111 8888".into(),
                font: FontSpec {
                    family: "Inter".into(),
                    weight: 400.0,
                    style: FontStyle::Normal,
                    ..Default::default()
                },
                font_size: 40.0,
                width: 400.0,
                height: 60.0,
                letter_spacing: 0.0,
                line_height: Some(1.2),
                text_align: TextAlign::Left,
                vertical_align: VerticalAlign::Top,
                text_resize: TextResize::WidthHeight,
                text_case: TextCase::None,
                kerning: true,
                ligatures: true,
                tabular_numbers: true,
                ..Default::default()
            },
        ),
    ];

    let rust_layouts: Vec<Value> = rust_cases
        .iter()
        .map(|(name, input)| {
            let lay = layout_text(input, &reg).expect("layout_text");
            let words = text_units(&lay, TextUnitMode::Words);
            json!({
                "name": name,
                "width": lay.width,
                "height": lay.height,
                "naturalWidth": lay.natural_width,
                "naturalHeight": lay.natural_height,
                "lineHeight": lay.line_height,
                "lines": lay.lines.iter().map(|l| json!({
                    "text": l.text,
                    "x": l.x,
                    "y": l.y,
                    "width": l.width,
                    "glyphCount": l.glyphs.len(),
                })).collect::<Vec<_>>(),
                "wordTexts": words.iter().map(|w| w.text.clone()).collect::<Vec<_>>(),
            })
        })
        .collect();

    let jitter_cfg = LetterJitter {
        rotation: 8.0,
        baseline: 6.0,
        seed: 7,
    };
    let jitter_vals: Vec<Value> = [0u32, 1, 2, 5]
        .iter()
        .map(|&off| {
            let j = letter_jitter_at(jitter_cfg, off);
            json!({ "rotation": j.rotation, "shift": j.shift_percent })
        })
        .collect();
    let rust_helpers = json!({
        "lsPx": letter_spacing_pixels(5.0, 48.0),
        "lsPct": letter_spacing_percent(2.4, 48.0),
        "lhPx": line_height_pixels(Some(1.4), 36.0),
        "jitter": jitter_vals,
    });

    let rust = json!({ "layouts": rust_layouts, "helpers": rust_helpers });

    assert_json_approx_eq(node, &rust, 1e-3, "interLayout")
        .expect("Real Inter-400.ttf layout/metrics parity failed");
}
