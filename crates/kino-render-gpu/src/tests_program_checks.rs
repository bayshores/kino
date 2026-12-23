//! Checks of GPU programs on the pictures they really draw.

use std::collections::BTreeMap;

use kino_anim::create_program_animation;
use kino_quality::{CheckContext, CheckOptions, Finding, ProbeStore, check_scene};
use kino_schema::{Animation, Document, Layer, LayerType, Paint, TextAlign, create_document};
use kino_schema::{create_layer_with_id, create_scene_with_id};

use crate::quality_bridge::GpuFrameProvider;

const W: f64 = 640.0;
const H: f64 = 360.0;

fn shape(kind: LayerType, id: &str, at: [f64; 4], fill: &str) -> Layer {
    let mut layer = create_layer_with_id(kind, id);
    layer.name = id.to_string();
    [layer.x, layer.y, layer.width, layer.height] = at;
    layer.fill = Paint::solid(fill);
    layer
}

fn backdrop(fill: &str) -> Layer {
    shape(LayerType::Rectangle, "back", [0.0, 0.0, W, H], fill)
}

fn text(id: &str, words: &str, y: f64, size: f64, fill: &str) -> Layer {
    let mut layer = shape(LayerType::Text, id, [40.0, y, W - 80.0, size * 1.4], fill);
    layer.text = words.to_string();
    layer.font_size = size;
    layer.font_family = "Inter".to_string();
    layer.font_weight = 700.0;
    layer.text_align = TextAlign::Center;
    layer
}

fn with_program(mut layer: Layer, seconds: f64, code: &str) -> Layer {
    let id = format!("{}-fx", layer.id);
    let made =
        create_program_animation(code, BTreeMap::new(), &layer, seconds, id, &BTreeMap::new());
    let made = made.expect("the program's settings read");
    layer.animations.push(Animation::Effect(made));
    layer
}

fn film(layers: Vec<Layer>, seconds: f64) -> Document {
    let mut scene = create_scene_with_id("s");
    (scene.width, scene.height, scene.duration) = (W, H, seconds);
    scene.background = Paint::solid("#000000");
    scene.layers = layers;
    let mut doc = create_document();
    doc.scenes = vec![scene];
    doc
}

fn findings(doc: &Document, codes: &[&str]) -> Vec<Finding> {
    findings_at(doc, codes, 30.0)
}

fn findings_at(doc: &Document, codes: &[&str], fps: f64) -> Vec<Finding> {
    let provider = GpuFrameProvider::new(doc.clone()).expect("a GPU");
    let mut ctx = CheckContext::new().with_frame_provider(&provider);
    ctx.output_fps = fps;
    let options = CheckOptions {
        codes: Some(codes.iter().map(ToString::to_string).collect()),
        ..CheckOptions::full()
    };
    let report = check_scene(doc, &doc.scenes[0], &options, &ctx).expect("checks");
    report.findings
}

const RULES: &[&str] = &["program_error", "program_no_effect", "flashing"];

const DRIFT: &str = "fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(step(0.5, fract(uv.x * 4.0 + time * 0.3))), 1.0); }";

#[test]
fn a_broken_a_dead_and_a_strobing_program_are_each_found() {
    let one = |code: &str| {
        let doc = film(vec![with_program(backdrop("#803020"), 2.0, code)], 2.0);
        findings(&doc, RULES)
    };
    let dead = one("fn paint(uv: vec2f) -> vec4f { return layer(uv); }");
    assert_eq!(dead.len(), 1, "{dead:?}");
    assert_eq!(dead[0].rule, "program_no_effect");
    assert_eq!(dead[0].item_id.as_deref(), Some("back"));

    let strobe = one(
        "fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(step(0.5, fract(time * 6.0))), 1.0); }",
    );
    assert_eq!(strobe.len(), 1, "{strobe:?}");
    assert_eq!(strobe[0].rule, "flashing");

    // Stitches of 3 px, dark and light at random, that the camera drifts over: every small patch of
    // the picture changes many times a second and the picture as a whole never flashes.
    let knit = one(
        "fn paint(uv: vec2f) -> vec4f { let p = floor((uv * vec2f(640.0, 360.0) + time * 40.0) / 3.0); return vec4f(vec3f(step(0.5, fract(sin(dot(p, vec2f(12.9898, 78.233))) * 43758.5453))), 1.0); }",
    );
    assert!(knit.is_empty(), "{knit:?}");

    // No depth map is made for a plain shape: the program compiles and then cannot run.
    let broken = one("fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(depth(uv)), 1.0); }");
    assert_eq!(broken.len(), 1, "{broken:?}");
    assert_eq!(broken[0].rule, "program_error");
    assert!(broken[0].message.contains("depth"), "{}", broken[0].message);

    assert!(one(DRIFT).is_empty());
}

#[test]
fn one_broken_program_does_not_hide_what_the_others_do() {
    let broken = "fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(depth(uv)), 1.0); }";
    let dead = "fn paint(uv: vec2f) -> vec4f { return layer(uv); }";
    let card = shape(
        LayerType::Rectangle,
        "card",
        [60.0, 60.0, 200.0, 120.0],
        "#ffffff",
    );
    let doc = film(
        vec![
            with_program(backdrop("#803020"), 2.0, broken),
            with_program(card, 2.0, dead),
        ],
        2.0,
    );
    let found: Vec<(String, Option<String>)> = findings(&doc, RULES)
        .into_iter()
        .map(|f| (f.rule, f.item_id))
        .collect();
    assert!(found.contains(&("program_error".into(), Some("back".into()))));
    assert!(found.contains(&("program_no_effect".into(), Some("card".into()))));
}

#[test]
fn an_end_card_a_program_moves_is_not_held_and_a_still_program_is() {
    let one = |code: &str| {
        let words = text("end", "Out now", 140.0, 60.0, "#ffffff");
        let doc = film(
            vec![with_program(backdrop("#102030"), 8.0, code), words],
            8.0,
        );
        findings(&doc, &["held_static"])
    };
    assert!(one(DRIFT).is_empty(), "{:?}", one(DRIFT));
    let still =
        one("fn paint(uv: vec2f) -> vec4f { return vec4f(uv.x * 0.2, uv.y * 0.2, 0.3, 1.0); }");
    assert_eq!(
        still.len(),
        1,
        "a program that never moves holds nothing up"
    );
    // A small ball that rolls, and light that slowly comes and goes, are movement too.
    let room = "let wall = vec3f(0.2 + uv.x * 0.2, 0.25, 0.3);";
    let ball = one(&format!(
        "fn paint(uv: vec2f) -> vec4f {{ {room} let at = vec2f(fract(time * 0.2), 0.7); let off = (uv - at) * vec2f(16.0 / 9.0, 1.0); return vec4f(mix(vec3f(0.9, 0.8, 0.6), wall, step(0.027, length(off))), 1.0); }}"
    ));
    assert!(ball.is_empty(), "{ball:?}");
    let light = one(&format!(
        "fn paint(uv: vec2f) -> vec4f {{ {room} return vec4f(wall * (0.9 + 0.15 * sin(time * 2.5)), 1.0); }}"
    ));
    assert!(light.is_empty(), "{light:?}");
}

/// A room one program draws, whose word shows only at the end, and the same words on a picture.
#[test]
fn type_is_counted_while_a_program_shows_its_words() {
    let made = |host: Layer, code: &str| {
        let mut host = host;
        let mut ink = text("ink", "MARBLE", 130.0, 90.0, "#ffffff");
        ink.visible = false;
        let inputs = BTreeMap::from([("ink".to_string(), "ink".to_string())]);
        let fx = create_program_animation(code, inputs, &host, 8.0, "fx", &BTreeMap::new());
        host.animations
            .push(Animation::Effect(fx.expect("a program")));
        let doc = film(vec![host, ink], 8.0);
        let provider = GpuFrameProvider::new(doc.clone()).expect("a GPU");
        let mut ctx = CheckContext::new().with_frame_provider(&provider);
        ctx.measure_made = true;
        let report = check_scene(&doc, &doc.scenes[0], &CheckOptions::full(), &ctx);
        report.expect("checks").made.expect("a made share")
    };
    let room = made(
        backdrop("#101010"),
        "//! input ink\nfn paint(uv: vec2f) -> vec4f { return mix(vec4f(uv.x, 0.3, uv.y, 1.0), vec4f(1.0), ink(uv).a * step(6.0, time)); }",
    );
    assert!((0.15..0.35).contains(&room.kinds[0]), "{room:?}");
    assert_eq!((room.time, room.kinds[1]), (1.0, 1.0));
    let mut group = shape(LayerType::Group, "shot", [0.0, 0.0, W, H], "#000000");
    group.extra.clear();
    let over = made(
        group,
        "//! input ink\nfn paint(uv: vec2f) -> vec4f { return mix(layer(uv), vec4f(1.0), ink(uv).a * step(4.0, time)); }",
    );
    assert!((0.4..0.6).contains(&over.time), "{over:?}");
    assert_eq!(over.kinds[1], 0.0);
}

#[test]
fn loud_music_over_the_looks_of_one_program_does_not_stall() {
    let one = |code: &str| {
        let mut doc = film(vec![with_program(backdrop("#101010"), 12.0, code)], 12.0);
        let mut song = create_layer_with_id(LayerType::Audio, "song");
        song.src = "/api/media/song.mp3".to_string();
        (song.media_duration, song.media_source_duration) = (12.0, 12.0);
        song.role = Some(kino_schema::LayerRole::Music);
        doc.scenes[0].layers.push(song);
        findings(&doc, &["music_stall"])
    };
    // Four looks of three seconds: two dark ones where only a line of light travels.
    let looks = "fn paint(uv: vec2f) -> vec4f { let look = u32(floor(time / 3.0 + 0.001)); let glow = exp(-900.0 * pow(uv.x - fract(time * 0.4), 2.0)); if (look % 2u == 1u) { return vec4f(vec3f(glow), 1.0); } let p = select(uv.x, uv.y, look == 2u); return vec4f(vec3f(0.5 + 0.5 * sin(p * 40.0 + time)), 1.0); }";
    assert!(one(looks).is_empty(), "{:?}", one(looks));
    // One shot of a plain room a ball rolls through plays as a clip of it would.
    let room = "fn paint(uv: vec2f) -> vec4f { let off = (uv - vec2f(fract(time * 0.2), 0.7)) * vec2f(16.0 / 9.0, 1.0); return vec4f(mix(vec3f(0.9, 0.8, 0.6), vec3f(0.3, 0.2, 0.12), step(0.027, length(off))), 1.0); }";
    assert!(one(room).is_empty(), "{:?}", one(room));
    let still = "fn paint(uv: vec2f) -> vec4f { return vec4f(0.05, 0.06, 0.1, 1.0); }";
    assert_eq!(one(still).len(), 1);
}

#[test]
fn text_a_program_recolors_is_measured_as_drawn() {
    // Its fill is a readable white, or an unreadable near-black; the program says otherwise.
    let one = |fill: &str, code: &str| {
        let words = text("words", "Made by hand", 130.0, 64.0, fill);
        let doc = film(
            vec![backdrop("#101010"), with_program(words, 3.0, code)],
            3.0,
        );
        findings(&doc, &["contrast"])
    };
    let dim = one(
        "#ffffff",
        "fn paint(uv: vec2f) -> vec4f { return vec4f(0.12, 0.12, 0.12, layer(uv).a); }",
    );
    assert_eq!(dim.len(), 1, "{dim:?}");
    assert_eq!(dim[0].item_id.as_deref(), Some("words"));
    let lit = one(
        "#141414",
        "fn paint(uv: vec2f) -> vec4f { return vec4f(1.0, 0.9, 0.6, layer(uv).a); }",
    );
    assert!(lit.is_empty(), "{lit:?}");
}

#[test]
fn a_hidden_layer_a_program_reads_is_not_on_screen_for_a_check() {
    let one = |shown: bool| {
        let mut ink = text("ink", "Made by hand", 130.0, 64.0, "#121212");
        ink.visible = shown;
        let code = "//! input ink\nfn paint(uv: vec2f) -> vec4f { return mix(layer(uv), vec4f(1.0), ink(uv).a); }";
        let inputs = BTreeMap::from([("ink".to_string(), "ink".to_string())]);
        let mut wall = backdrop("#101010");
        let made = create_program_animation(code, inputs, &wall, 3.0, "fx", &BTreeMap::new());
        wall.animations
            .push(Animation::Effect(made.expect("a program")));
        let title = text("title", "Over it", 140.0, 64.0, "#ffffff");
        let codes = [
            "contrast",
            "text_collision",
            "text_ghost",
            RULES[0],
            RULES[1],
        ];
        findings(&film(vec![wall, ink, title], 3.0), &codes)
    };
    assert!(!one(true).is_empty(), "shown, it is judged");
    let ink: Vec<Finding> = (one(false).into_iter())
        .filter(|f| f.item_id.as_deref() != Some("title"))
        .collect();
    assert!(ink.is_empty(), "{ink:?}");
}

#[test]
fn two_texts_overlap_only_where_the_picture_shows_both() {
    let codes = ["overlap", "contrast"];
    let one = |low: Layer, cover: Option<Layer>| {
        let mut layers = vec![backdrop("#101010"), low];
        layers.extend(cover);
        layers.push(text("top", "Second line", 140.0, 64.0, "#ffffff"));
        findings(&film(layers, 3.0), &codes)
    };
    let low = || text("low", "First line", 130.0, 64.0, "#ffffff");
    let tint = "fn paint(uv: vec2f) -> vec4f { return vec4f(1.0, 0.8, 0.5, 1.0) * layer(uv).a; }";
    let eat = "fn paint(uv: vec2f) -> vec4f { return layer(uv) * step(time, -1.0); }";
    let both = one(with_program(low(), 3.0, tint), None);
    assert!(both.iter().any(|f| f.rule == "overlap"), "{both:?}");
    let eaten = one(with_program(low(), 3.0, eat), None);
    assert!(eaten.iter().all(|f| f.rule != "overlap"), "{eaten:?}");
    // Under a page that fills the frame there is nothing to overlap or to read.
    let page = shape(LayerType::Rectangle, "page", [0.0, 0.0, W, H], "#141414");
    let dark = text("low", "First line", 130.0, 64.0, "#1a1a1a");
    let hidden = one(dark, Some(page));
    assert!(hidden.is_empty(), "{hidden:?}");
}

#[test]
fn a_film_one_program_draws_has_a_picture() {
    let codes = ["story_stall", "hook_readable", "static_scene"];
    let one = |code: &str| {
        let film = film(vec![with_program(backdrop("#101010"), 12.0, code)], 12.0);
        findings(&film, &codes)
    };
    let drawn = one(DRIFT);
    assert!(drawn.is_empty(), "{drawn:?}");
    let flat = one("fn paint(uv: vec2f) -> vec4f { return vec4f(0.1, 0.1, 0.1, 1.0); }");
    assert!(flat.iter().any(|f| f.rule == "story_stall"), "{flat:?}");

    // Words it paints on a dark wall from a hidden text: a hook at the size the picture shows them.
    let hook = |size: f64, at: f64| {
        let mut ink = text("ink", "Last boat", 130.0, size, "#ffffff");
        ink.visible = false;
        let code = format!(
            "//! input ink\nfn paint(uv: vec2f) -> vec4f {{ return vec4f(vec3f(0.03 + 0.4 * ink(uv).a * step({at:?}, time)), 1.0); }}"
        );
        let mut wall = backdrop("#101010");
        let inputs = BTreeMap::from([("ink".to_string(), "ink".to_string())]);
        let made = create_program_animation(&code, inputs, &wall, 12.0, "fx", &BTreeMap::new());
        wall.animations
            .push(Animation::Effect(made.expect("a program")));
        findings(&film(vec![wall, ink], 12.0), &["hook_readable"]).len()
    };
    let found = [(60.0, 0.4), (60.0, 5.0), (12.0, 0.0)].map(|(size, at)| hook(size, at));
    assert_eq!(found, [0, 1, 1], "large at once, large too late, small");
}

#[test]
fn words_a_program_moves_are_judged_where_it_draws_them_and_while_they_read() {
    let one = |ground: &str, fill: &str, body: &str| {
        let code = format!("fn paint(uv: vec2f) -> vec4f {{ {body} }}");
        let words = text("words", "Made by hand", 130.0, 64.0, fill);
        let doc = film(vec![backdrop(ground), with_program(words, 3.0, &code)], 3.0);
        findings(&doc, &["contrast"])
    };
    let (bone, black, ink) = ("#e8dfcf", "#050505", "#141414");
    for (what, ground, fill, body) in [
        (
            "bent and moved",
            bone,
            ink,
            "return layer(uv + vec2f(0.03 * sin(uv.y * 9.0 + time * 3.0), 0.2 * sin(time * 2.0)));",
        ),
        (
            "squashed",
            bone,
            ink,
            "return layer(vec2f(uv.x, (uv.y - 0.5) * (2.5 + sin(time)) + 0.5));",
        ),
        (
            "made red on black",
            black,
            black,
            "return vec4f(0.9, 0.1, 0.05, 1.0) * layer(uv).a;",
        ),
        (
            "on a field of the program's own",
            black,
            black,
            "return vec4f(mix(vec3f(0.9, 0.3, 0.1), vec3f(0.0), layer(uv).a), 1.0);",
        ),
        (
            "not drawn yet for half of the time",
            bone,
            ink,
            "return layer(uv) * step(1.5, time);",
        ),
        (
            "gone and back, a little too short to read at once",
            bone,
            ink,
            "return layer(uv) * step(fract(time), 0.4);",
        ),
    ] {
        let found = one(ground, fill, body);
        assert!(found.is_empty(), "{what}: {found:?}");
    }
    for (what, body) in [
        ("never drawn", "return layer(uv) * 0.0;"),
        (
            "there for a tenth of a second",
            "return layer(uv) * step(abs(time - 1.5), 0.05);",
        ),
        (
            "blinking for a tenth of a second at a time",
            "return layer(uv) * step(fract(time * 2.0), 0.2);",
        ),
        (
            "bone on bone",
            "return vec4f(0.9, 0.86, 0.8, 1.0) * layer(uv + vec2f(0.02, 0.1)).a;",
        ),
    ] {
        let found = one(bone, ink, body);
        assert_eq!(found.len(), 1, "{what}: {found:?}");
    }
}

#[test]
fn a_program_that_switches_the_picture_in_one_frame_makes_a_cut() {
    // A card pops in at 1 s; what the program behind it does in that frame decides.
    let one = |code: &str| {
        let mut card = shape(
            LayerType::Rectangle,
            "card",
            [40.0, 40.0, 480.0, 280.0],
            "#e0e0e0",
        );
        for (kind, at) in [("hide", 0.0), ("show", 1.0)] {
            let made = serde_json::json!({
                "kind": kind, "id": format!("card-{kind}"), "name": "", "start": at, "enabled": true
            });
            card.animations
                .push(serde_json::from_value(made).expect("reads"));
        }
        let doc = film(
            vec![with_program(backdrop("#803020"), 2.0, code), card],
            2.0,
        );
        findings(&doc, &["luma_jump"])
    };
    let cut = one(
        "fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(0.05 + 0.6 * step(0.99, time)), 1.0); }",
    );
    assert!(cut.is_empty(), "{cut:?}");
    let pop = one("fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(0.05 + 0.02 * time), 1.0); }");
    assert_eq!(pop.len(), 1, "{pop:?}");
}

#[test]
fn a_hard_cut_that_eases_its_framing_after_is_no_luma_jump() {
    // A dark plate gives way to a light one that starts 1.35x and settles, under a title.
    let full = [0.0, 0.0, 640.0, 360.0];
    let mut dark = shape(LayerType::Rectangle, "dark", full, "#202020");
    let mut light = shape(LayerType::Rectangle, "light", full, "#c0c0c0");
    let step = |kind: &str, at: f64| {
        let made = serde_json::json!({
            "kind": kind, "id": format!("{kind}-{at}"), "name": "", "start": at, "enabled": true
        });
        serde_json::from_value::<kino_schema::Animation>(made).expect("reads")
    };
    dark.animations.push(step("hide", 1.0));
    light.animations.push(step("hide", 0.0));
    light.animations.push(step("show", 1.0));
    let ease = serde_json::json!({
        "kind": "in", "id": "ease", "name": "Match cut", "start": 1.0, "duration": 0.8,
        "easing": [0.5, 0.0, 0.2, 1.0], "unit": "layer", "stagger": 0,
        "from": { "scaleX": 1.35, "scaleY": 1.35 }, "to": { "scaleX": 1.0, "scaleY": 1.0 }
    });
    light
        .animations
        .push(serde_json::from_value(ease).expect("reads"));
    let title = shape(
        LayerType::Rectangle,
        "mark",
        [40.0, 40.0, 60.0, 20.0],
        "#ff0000",
    );
    let doc = film(vec![dark, light, title], 2.0);
    let found = findings(&doc, &["luma_jump"]);
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn every_flashing_span_is_in_one_finding() {
    let strobe = |from: f64| {
        format!(
            "fn paint(uv: vec2f) -> vec4f {{ let on = step({from:?}, time) * step(time, {:?}); return vec4f(vec3f(on * step(0.5, fract(time * 6.0))), 1.0); }}",
            from + 1.2
        )
    };
    let card = shape(
        LayerType::Rectangle,
        "card",
        [0.0, 0.0, 400.0, H],
        "#ffffff",
    );
    let doc = film(
        vec![
            with_program(backdrop("#803020"), 6.0, &strobe(0.5)),
            with_program(card, 6.0, &strobe(4.0)),
        ],
        6.0,
    );
    // The card covers most of the back, whose rest is still a third of the frame.
    let found = findings(&doc, &["flashing"]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].message.contains("2 spans"), "{found:?}");
    for name in ["\"back\"", "\"card\""] {
        assert!(found[0].message.contains(name), "{found:?}");
    }
    assert_eq!(found[0].item_ids, ["back", "card"]);

    // A small light blinks along and tips the area over the limit: the big one is what to fix.
    let cell = W / 48.0;
    let mut layers = vec![backdrop("#000000")];
    for (name, top, rows) in [("ember", 11.0, 1.0), ("lamp", 6.0, 5.0)] {
        let place = [6.0, top, 8.0, rows].map(|cells: f64| cells * cell);
        let light = shape(LayerType::Rectangle, name, place, "#ffffff");
        layers.push(with_program(light, 3.0, &strobe(0.5)));
    }
    let found = findings(&film(layers, 3.0), &["flashing"]);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].message.contains("made by \"lamp\""), "{found:?}");
}

#[test]
fn text_over_a_picture_a_program_draws_is_no_void() {
    let one = |code: &str| {
        let mut layers = vec![with_program(backdrop("#000000"), 12.0, code)];
        for (i, words) in ["It starts small", "Then it grows", "Now it is yours"]
            .into_iter()
            .enumerate()
        {
            let mut line = text(&format!("t{i}"), words, 160.0, 28.0, "#ffffff");
            let from = i as f64 * 3.4;
            for (at, kind) in [(0.0, "hide"), (from, "show"), (from + 3.2, "hide")] {
                let made = serde_json::json!({
                    "kind": kind, "id": format!("t{i}-{at}-{kind}"), "name": "", "start": at,
                    "enabled": true
                });
                if at > 0.0 || kind == "show" || from > 0.0 {
                    line.animations
                        .push(serde_json::from_value(made).expect("reads"));
                }
            }
            layers.push(line);
        }
        // Few frames: this rule reads the compared moments, not the fast ones.
        findings_at(&film(layers, 12.0), &["void_text_monologue"], 6.0)
    };
    assert_eq!(
        one("fn paint(uv: vec2f) -> vec4f { return vec4f(0.05, 0.06, 0.1, 1.0); }").len(),
        1,
        "one flat color is still a void"
    );
    assert!(one(DRIFT).is_empty());
}

/// Hand-run: the time a full check of a small film takes with and without a program.
#[test]
#[ignore = "prints timings"]
fn time_of_a_check() {
    let film_of = |program: bool| {
        let back = backdrop("#203040");
        let back = if program {
            with_program(back, 12.0, DRIFT)
        } else {
            back
        };
        let mut layers = vec![back];
        for i in 0..8 {
            let y = 30.0 + 38.0 * f64::from(i);
            layers.push(text(&format!("t{i}"), "A few words", y, 24.0, "#ffffff"));
        }
        film(layers, 12.0)
    };
    for program in [false, true] {
        let doc = film_of(program);
        let provider = GpuFrameProvider::new(doc.clone()).expect("a GPU");
        let store = ProbeStore::new();
        let mut ctx = CheckContext::new().with_frame_provider(&provider);
        ctx.program_store = Some(&store);
        for turn in ["first", "again"] {
            let began = std::time::Instant::now();
            check_scene(&doc, &doc.scenes[0], &CheckOptions::full(), &ctx).expect("checks");
            println!("program {program}, {turn}: {:?}", began.elapsed());
        }
    }
}

#[test]
fn a_program_that_takes_too_long_a_frame_is_named_with_its_time() {
    let slow = |code: &str| {
        let mut doc = film(vec![with_program(backdrop("#803020"), 1.0, code)], 1.0);
        let scene = &mut doc.scenes[0];
        (scene.width, scene.height) = (1920.0, 1080.0);
        (scene.layers[0].width, scene.layers[0].height) = (1920.0, 1080.0);
        findings(&doc, &["program_slow"])
    };
    assert!(slow(DRIFT).is_empty(), "{:?}", slow(DRIFT));
    let mut comp = crate::GpuCompositor::new().expect("a GPU");
    let small = film(vec![with_program(backdrop("#803020"), 1.0, DRIFT)], 1.0);
    crate::tests_programs::draw(&mut comp, &small, 0.5).expect("draws");
    if comp.program_times().is_empty() {
        return; // a virtual machine's GPU: it cannot tell the time
    }
    let more = "fn more(p: vec2f) -> f32 { return noise(p + noise(p + noise(p + noise(p + noise(p + noise(p + noise(p + noise(p)))))))); }";
    let heavy = format!(
        "{more}\nfn paint(uv: vec2f) -> vec4f {{ var n = time; for (var i = 0; i < 5900; i++) {{ n = more(uv * 9.0 + n); }} return vec4f(vec3f(n), 1.0); }}"
    );
    // Its time, and that its loops ran out of turns.
    let found = slow(&heavy);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0].item_id.as_deref(), Some("back"));
    assert!(
        found[0].message.contains("drawing it"),
        "{}",
        found[0].message
    );
}

#[test]
fn a_program_whose_loops_run_out_of_turns_is_named() {
    let found = |turns: u32| {
        let code = format!(
            "fn paint(uv: vec2f) -> vec4f {{ var n = time; for (var i = 0; i < {turns}; i++) {{ if (uv.x < 0.5) {{ break; }} n = fbm(uv * 9.0 + n); }} return vec4f(vec3f(n), 1.0); }}"
        );
        let layer = with_program(backdrop("#803020"), 1.0, &code);
        findings(&film(vec![layer], 1.0), &["program_slow"])
            .into_iter()
            .filter(|one| one.message.contains("runs out of loop turns"))
            .collect::<Vec<_>>()
    };
    assert!(found(8).is_empty(), "{:?}", found(8));
    let cut = found(60_000);
    assert_eq!(cut.len(), 1, "{cut:?}");
    assert!(
        cut[0].message.contains("on 50.0% of the picture"),
        "{}",
        cut[0].message
    );

    let short = |stride: f64| {
        let ground = with_program(
            backdrop("#803020"),
            1.0,
            &crate::tests_worlds::posts(stride),
        );
        findings(&film(vec![ground], 1.0), &["program_slow"])
            .into_iter()
            .filter(|one| one.message.contains("runs out of steps"))
            .count()
    };
    assert_eq!((short(1.0), short(0.1)), (0, 1), "a drawn place's rays");
}

/// A film one program draws: two pictures of the same lightness, cut at 1 s, printing a hidden
/// title.
fn two_pictures() -> Document {
    let code = "//! input ink\nfn paint(uv: vec2f) -> vec4f { let p = select(uv.x, uv.y, time > 0.99); return max(vec4f(vec3f(step(0.5, fract(p * 4.0 + time * 0.02))), 1.0), ink(uv)); }";
    let mut ink = text("ink", "Made by hand", 130.0, 64.0, "#ffffff");
    ink.visible = false;
    let mut wall = backdrop("#101010");
    let inputs = BTreeMap::from([("ink".to_string(), "ink".to_string())]);
    let made = create_program_animation(code, inputs, &wall, 3.0, "fx", &BTreeMap::new());
    wall.animations
        .push(Animation::Effect(made.expect("a program")));
    film(vec![wall, ink], 3.0)
}

#[test]
fn a_cut_inside_a_program_counts_as_a_cut_and_its_picture_as_made() {
    let doc = two_pictures();
    let provider = GpuFrameProvider::new(doc.clone()).expect("a GPU");
    let store = ProbeStore::new();
    let pace = kino_quality::drawn_pace(&doc, &doc.scenes[0], &provider, 30.0, &store, None);
    assert_eq!(pace.cuts, [1.0]);
    // How much it changes is measured with the cuts: a lot over the cut, next to nothing before.
    let moves = |from, to| {
        pace.most_changed(from, to)
            .map(kino_quality::DrawnPace::moves)
    };
    assert_eq!(
        (moves(0.0, 0.4), moves(0.95, 1.05), moves(5.0, 6.0)),
        (Some(false), Some(true), None)
    );

    let mut ctx = CheckContext::new().with_frame_provider(&provider);
    ctx.measure_made = true;
    let report = check_scene(&doc, &doc.scenes[0], &CheckOptions::full(), &ctx).expect("checks");
    let made = report.made.expect("a made share");
    assert_eq!((made.time, made.kinds[0], made.guessed), (1.0, 1.0, false));
    assert!(made.area > 0.9, "{made:?}");
}

/// The sheet, review and versus count the shots of a long fast montage, and a check between review
/// and the final render does not move the moments review named by them.
#[test]
fn a_long_fast_montage_has_its_cuts_and_a_check_keeps_them() {
    let montage = "fn paint(uv: vec2f) -> vec4f { let k = floor(time / 0.2 + 0.01); let at = floor(uv * vec2f(8.0, 5.0)); return vec4f(vec3f(step(0.5, fract(sin(dot(at, vec2f(12.9898, 78.233)) + k * 7.7) * 43758.5453))), 1.0); }";
    let doc = film(vec![with_program(backdrop("#101010"), 30.0, montage)], 30.0);
    let provider = GpuFrameProvider::new(doc.clone()).expect("a GPU");
    let store = ProbeStore::new();
    let cuts = || kino_quality::drawn_cuts(&doc, &doc.scenes[0], &provider, 30.0, &store, None);
    let first = cuts();
    assert!(first.len() > 120, "{first:?}");
    let mut ctx = CheckContext::new().with_frame_provider(&provider);
    ctx.program_store = Some(&store);
    check_scene(&doc, &doc.scenes[0], &CheckOptions::full(), &ctx).expect("checks");
    assert_eq!(first, cuts());
}

#[test]
fn a_program_over_another_picture_does_not_hide_it() {
    let one = |code: &str| {
        let photo = shape(
            LayerType::Rectangle,
            "photo",
            [40.0, 40.0, 400.0, 240.0],
            "#c08040",
        );
        let lens = with_program(backdrop("#101010"), 3.0, code);
        let found = findings(&film(vec![photo, lens], 3.0), &["covered_layer"]);
        found.len()
    };
    assert_eq!(
        one("fn paint(uv: vec2f) -> vec4f { return behind(uv + 0.01 * sin(uv.yx * 9.0)); }"),
        0
    );
    assert_eq!(one(DRIFT), 1);
}

#[test]
fn a_strobe_under_a_solid_picture_does_not_flash() {
    let strobe =
        "fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(step(0.5, fract(time * 6.0))), 1.0); }";
    let doc = film(
        vec![
            with_program(backdrop("#803020"), 2.0, strobe),
            with_program(
                shape(LayerType::Rectangle, "lid", [0.0, 0.0, W, H], "#ffffff"),
                2.0,
                DRIFT,
            ),
        ],
        2.0,
    );
    let found = findings(&doc, &["flashing"]);
    assert!(found.is_empty(), "{found:?}");
}

/// Counts what a check draws, and keeps its pictures as the agent's folder does.
struct Counted {
    gpu: GpuFrameProvider,
    drawn: std::sync::atomic::AtomicUsize,
}

impl kino_quality::FrameProvider for Counted {
    fn render_rgba(
        &self,
        scene: &str,
        time: f64,
        width: u32,
        height: u32,
    ) -> Result<kino_quality::RgbaFrame, kino_quality::QualityError> {
        self.gpu.render_rgba(scene, time, width, height)
    }

    fn render_rgba_with_options(
        &self,
        scene: &str,
        time: f64,
        request: &kino_quality::RenderFrameRequest,
    ) -> Result<kino_quality::RgbaFrame, kino_quality::QualityError> {
        self.drawn
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.gpu.render_rgba_with_options(scene, time, request)
    }

    fn program_times(&self) -> Vec<kino_quality::ProgramTime> {
        self.gpu.program_times()
    }
}

#[derive(Default)]
struct Shelf(std::sync::Mutex<Option<Vec<u8>>>);

impl kino_quality::PictureShelf for Shelf {
    fn load(&self, _: &str) -> Option<Vec<u8>> {
        self.0.lock().unwrap().clone()
    }

    fn keep(&self, _: &str, pictures: &[u8]) {
        *self.0.lock().unwrap() = Some(pictures.to_vec());
    }

    fn stamp(&self, _: &str) -> u64 {
        0
    }
}

/// Four shots of a second: one that remembers, one that reads a hidden text, a strobe and a still.
/// After an edit only the moments it can touch are drawn, and the check says what a fresh one says.
#[test]
fn after_an_edit_a_check_draws_only_what_it_touched() {
    let shot = |id: &str, from: f64, code: &str, reads: &[(&str, &str)]| {
        let mut layer = backdrop("#406080");
        layer.id = id.to_string();
        let inputs = reads.iter().map(|(a, b)| (a.to_string(), b.to_string()));
        let made =
            create_program_animation(code, inputs.collect(), &layer, 1.0, "fx", &BTreeMap::new());
        let mut made = made.expect("a program");
        (made.id, made.start) = (format!("{id}-fx"), from);
        layer.animations.push(Animation::Effect(made));
        for (kind, at) in [("show", from), ("hide", from + 1.0)] {
            let value = serde_json::json!({
                "id": format!("{id}-{kind}"), "name": kind, "kind": kind, "start": at,
            });
            layer
                .animations
                .push(serde_json::from_value(value).expect("a step"));
        }
        layer
    };
    let mut words = text("words", "Kept", 130.0, 64.0, "#ffffff");
    words.visible = false;
    let doc = film(
        vec![
            shot(
                "sand",
                0.0,
                "fn step(uv: vec2f) -> vec4f { return state(uv) + vec4f(0.01 * uv.x, 0.0, 0.0, 1.0); }\nfn paint(uv: vec2f) -> vec4f { return vec4f(state(uv).xyz, 1.0); }",
                &[],
            ),
            shot(
                "sign",
                1.0,
                "//! input ink\nfn paint(uv: vec2f) -> vec4f { return vec4f(ink(uv).xyz * time, 1.0); }",
                &[("ink", "words")],
            ),
            shot(
                "strobe",
                2.0,
                "fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(step(0.5, fract(time * 6.0))), 1.0); }",
                &[],
            ),
            shot("wall", 3.0, DRIFT, &[]),
            words,
        ],
        4.0,
    );
    let shelf = Shelf::default();
    let check = |doc: &Document, shelf: Option<&Shelf>| {
        let provider = Counted {
            gpu: GpuFrameProvider::new(doc.clone()).expect("a GPU"),
            drawn: Default::default(),
        };
        let mut ctx = CheckContext::new().with_frame_provider(&provider);
        ctx.picture_shelf = shelf.map(|shelf| shelf as _);
        let codes = [
            "flashing",
            "program_no_effect",
            "program_error",
            "held_static",
        ];
        let options = CheckOptions {
            codes: Some(codes.map(String::from).to_vec()),
            ..CheckOptions::full()
        };
        let report = check_scene(doc, &doc.scenes[0], &options, &ctx).expect("checks");
        let found: Vec<String> = report.findings.iter().map(|f| format!("{f:?}")).collect();
        (found, provider.drawn.into_inner())
    };
    let (first, all) = check(&doc, Some(&shelf));
    assert!(
        first.iter().any(|one| one.contains("flashing")),
        "{first:?}"
    );
    assert_eq!(check(&doc, Some(&shelf)), (first, 0));

    type Edit = fn(&mut Document);
    let edits: [(&str, Edit); 3] = [
        ("a hidden text a program reads", |doc| {
            doc.scenes[0].layers[4].text = "Changed".to_string();
        }),
        ("a shot that remembers", |doc| {
            doc.scenes[0].layers[0].fill = Paint::solid("#a02020");
        }),
        ("the strobe stops", |doc| {
            let Some(Animation::Effect(fx)) = doc.scenes[0].layers[2].animations.first_mut() else {
                panic!("a program");
            };
            fx.code = Some(DRIFT.to_string());
        }),
    ];
    for (what, edit) in edits {
        let mut doc = doc.clone();
        edit(&mut doc);
        let (kept, drawn) = check(&doc, Some(&shelf));
        assert_eq!(kept, check(&doc, None).0, "{what}");
        assert!(drawn > 0 && drawn < all / 2, "{what}: {drawn} of {all}");
    }
}

#[test]
fn a_shot_laid_over_a_whole_one_is_no_luma_jump() {
    let full = [0.0, 0.0, 640.0, 360.0];
    let anim = |value: serde_json::Value| {
        serde_json::from_value::<kino_schema::Animation>(value).expect("reads")
    };
    let step = |kind: &str, at: f64| {
        anim(serde_json::json!({
            "kind": kind, "id": format!("{kind}-{at}"), "name": "", "start": at, "enabled": true
        }))
    };
    let fade = |kind: &str, from: f64, to: f64| {
        anim(serde_json::json!({
            "kind": kind, "id": kind, "name": "Dissolve", "start": 1.0, "duration": 0.36,
            "easing": [0.4, 0.0, 0.2, 1.0], "unit": "layer", "stagger": 0,
            "from": { "opacity": from }, "to": { "opacity": to }
        }))
    };
    let found = |old_fades: bool| {
        let mut dark = shape(LayerType::Rectangle, "dark", full, "#404040");
        let mut light = shape(LayerType::Rectangle, "light", full, "#d0d0d0");
        dark.animations.push(step("hide", 1.4));
        light.animations.push(step("show", 1.0));
        light.animations.push(fade("in", 0.0, 1.0));
        if old_fades {
            dark.animations.push(fade("out", 1.0, 0.0));
        }
        findings(&film(vec![dark, light], 2.5), &["luma_jump"])
    };
    let over = found(false);
    assert!(over.is_empty(), "{over:?}");
    // Both fading at once lets the background through.
    assert_eq!(found(true).len(), 1);
}
