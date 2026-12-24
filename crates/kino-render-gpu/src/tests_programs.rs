//! GPU programs on real layers: what they draw, and that any frame is the same however it is
//! reached.

use std::collections::BTreeMap;

use kino_anim::{create_program_animation, create_transition_animation};
use kino_schema::{Animation, Document, Layer, LayerType, Paint, create_document};
use kino_schema::{create_layer_with_id, create_scene_with_id};

use crate::RenderError;
use crate::compositor::{GpuCompositor, RenderFrameOptions};
use crate::raster_cache::{ExternalLayerSource, ExternalRgbaFrame, MemoryLayerSource, MusicFrame};

const W: u32 = 320;
const H: u32 = 180;

/// A red box with a quarter cut by a white one, and a blue circle far right.
pub(crate) fn stage(code: &str, inputs: &[(&str, &str)]) -> Document {
    let mut scene = create_scene_with_id("s");
    scene.width = f64::from(W);
    scene.height = f64::from(H);
    scene.duration = 4.0;
    scene.background = Paint::solid("#000000");
    let shape = |kind, id: &str, at: [f64; 4], fill: &str| -> Layer {
        let mut layer = create_layer_with_id(kind, id);
        [layer.x, layer.y, layer.width, layer.height] = at;
        layer.fill = Paint::solid(fill);
        layer
    };
    let mut card = shape(
        LayerType::Rectangle,
        "card",
        [40.0, 40.0, 120.0, 80.0],
        "#ff0000",
    );
    let dot = shape(
        LayerType::Ellipse,
        "dot",
        [220.0, 50.0, 60.0, 60.0],
        "#0000ff",
    );
    let inputs = inputs
        .iter()
        .map(|(a, b)| ((*a).to_string(), (*b).to_string()))
        .collect();
    let made = create_program_animation(code, inputs, &card, 4.0, "fx", &BTreeMap::new());
    card.animations = vec![Animation::Effect(
        made.expect("the program's settings read"),
    )];
    scene.layers = vec![dot, card];
    let mut doc = create_document();
    doc.scenes = vec![scene];
    doc
}

pub(crate) fn draw(
    comp: &mut GpuCompositor,
    doc: &Document,
    time: f64,
) -> Result<Vec<u8>, RenderError> {
    draw_sized(comp, doc, time, W, H)
}

fn draw_sized(
    comp: &mut GpuCompositor,
    doc: &Document,
    time: f64,
    w: u32,
    h: u32,
) -> Result<Vec<u8>, RenderError> {
    let opts = RenderFrameOptions {
        width: Some(w),
        height: Some(h),
        ..RenderFrameOptions::default()
    };
    comp.render_frame_rgba(doc, "s", time, &opts, None)
}

pub(crate) fn at(frame: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * W + x) * 4) as usize;
    [frame[i], frame[i + 1], frame[i + 2]]
}

fn near(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 4)
}

#[test]
fn a_program_paints_reads_other_layers_and_the_shape() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let left_half = stage(
        "fn paint(uv: vec2f) -> vec4f { if (uv.x < 0.5) { return vec4f(0.0, 1.0, 0.0, 1.0); } return layer(uv); }",
        &[],
    );
    let frame = draw(&mut comp, &left_half, 1.0).expect("draws");
    assert!(
        near(at(&frame, 60, 80), [0, 255, 0]),
        "uv.x < 0.5 is its left half"
    );
    assert!(
        near(at(&frame, 140, 80), [255, 0, 0]),
        "the rest is the layer"
    );
    assert!(
        near(at(&frame, 20, 80), [0, 0, 0]),
        "nothing outside its box"
    );

    let other = stage(
        "//! input other\nfn paint(uv: vec2f) -> vec4f { return over(other_fit(uv), vec4f(1.0)); }",
        &[("other", "dot")],
    );
    let frame = draw(&mut comp, &other, 1.0).expect("draws");
    assert!(
        near(at(&frame, 100, 80), [0, 0, 255]),
        "the circle fills the card"
    );
    assert!(
        near(at(&frame, 44, 44), [255, 255, 255]),
        "its corner is empty"
    );

    // Far wider than the canvas and moved aside: another layer still shows where it stands, and a
    // point given in scene pixels is found there.
    let mut wide = stage(
        "//! input words\nfn paint(uv: vec2f) -> vec4f { let c = on_canvas(uv); let mark = f32(all(abs(c - vec2f(100.0, 90.0)) < vec2f(4.0))); let cross = f32(length((uv - from_canvas(vec2f(160.0, 30.0))) * size) < 4.0); return over(words(uv), vec4f(mark, cross, 0.0, 1.0)); }",
        &[("words", "dot")],
    );
    let layer = &mut wide.scenes[0].layers[1];
    [layer.x, layer.y, layer.width, layer.height] = [-57.0, -20.0, 434.0, 260.0];
    let frame = draw(&mut comp, &wide, 1.0).expect("draws");
    for (x, y, color) in [
        (250, 80, [0, 0, 255]),
        (223, 80, [0, 0, 255]),
        (216, 80, [0, 0, 0]),
        (277, 80, [0, 0, 255]),
        (284, 80, [0, 0, 0]),
        (100, 90, [255, 0, 0]),
        (107, 90, [0, 0, 0]),
        (160, 30, [0, 255, 0]),
        (160, 37, [0, 0, 0]),
    ] {
        assert!(
            near(at(&frame, x, y), color),
            "{x} {y}: {:?}",
            at(&frame, x, y)
        );
    }

    let ring = stage(
        "//! spill\nfn paint(uv: vec2f) -> vec4f { let d = edge(uv); return vec4f(0.0, 1.0, 0.0, select(0.0, 1.0, d > 10.0 && d < 20.0)); }",
        &[],
    );
    let frame = draw(&mut comp, &ring, 1.0).expect("draws");
    assert!(
        near(at(&frame, 25, 80), [0, 255, 0]),
        "15 units left of the box"
    );
    assert!(
        near(at(&frame, 35, 80), [0, 0, 0]),
        "5 units left of the box"
    );
}

#[test]
fn a_hidden_layer_or_group_is_there_for_the_program_that_reads_it() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let read = "//! input ink\nfn paint(uv: vec2f) -> vec4f { return over(ink(uv), vec4f(1.0)); }";
    let mut doc = stage(read, &[("ink", "dot")]);
    let layers = &mut doc.scenes[0].layers;
    [layers[0].x, layers[0].y] = [60.0, 50.0];
    let seen = draw(&mut comp, &doc, 1.0).expect("draws");
    doc.scenes[0].layers[0].visible = false;
    let hidden = draw(&mut comp, &doc, 1.0).expect("draws");
    assert_eq!(seen, hidden, "the program sees the same circle");
    assert!(near(at(&hidden, 90, 80), [0, 0, 255]));

    // A hidden group with a moving circle in it, beside one that hides itself.
    let mut doc = stage(read, &[("ink", "map")]);
    let scene = &mut doc.scenes[0];
    let mut map = create_layer_with_id(LayerType::Group, "map");
    map.visible = false;
    [map.x, map.y] = [0.0, 0.0];
    let mut off = scene.layers[0].clone();
    (off.id, off.visible) = ("off".into(), false);
    [off.x, off.y] = [50.0, 50.0];
    for layer in [&mut scene.layers[0], &mut off] {
        layer.parent_id = Some("map".into());
    }
    scene.layers[0].animations = vec![
        serde_json::from_value(serde_json::json!({
            "kind": "custom", "id": "go", "name": "go", "start": 0.0, "duration": 1.0,
            "easing": "linear", "from": {"x": 220.0}, "to": {"x": 95.0}
        }))
        .expect("an animation"),
    ];
    scene.layers.push(off);
    scene.layers.push(map);
    let frame = draw(&mut comp, &doc, 2.0).expect("draws");
    assert!(near(at(&frame, 125, 80), [0, 0, 255]), "it moved here");
    assert!(near(at(&frame, 60, 80), [255, 255, 255]), "still hidden");
    assert!(near(at(&frame, 250, 80), [0, 0, 0]), "not on screen itself");
}

#[test]
fn eight_inputs_each_show_their_own_layer() {
    let names: Vec<String> = (0..8).map(|i| format!("p{i}")).collect();
    let mut code: String = names.iter().map(|n| format!("//! input {n}\n")).collect();
    code.push_str("fn paint(uv: vec2f) -> vec4f {\n  let i = i32(uv.x * 8.0);\n");
    for (i, n) in names.iter().enumerate() {
        code.push_str(&format!(
            "  if (i == {i}) {{ return {n}_fit(vec2f(0.5)); }}\n"
        ));
    }
    code.push_str("  return vec4f(p7_spot(0.5), 0.0, 1.0);\n}");
    let inputs: Vec<_> = names.iter().map(|n| (n.as_str(), n.as_str())).collect();
    let mut doc = stage(&code, &inputs);
    let shade = |i: usize| (30 * i + 20) as u8;
    for (i, name) in names.iter().enumerate() {
        let mut layer = create_layer_with_id(LayerType::Rectangle, name);
        [layer.x, layer.y, layer.width, layer.height] = [10.0 + 30.0 * i as f64, 5.0, 20.0, 20.0];
        layer.fill = Paint::solid(format!("#{0:02x}{0:02x}{0:02x}", shade(i)));
        layer.visible = false;
        doc.scenes[0].layers.push(layer);
    }
    let mut comp = GpuCompositor::new().expect("a GPU");
    let frame = draw(&mut comp, &doc, 1.0).expect("draws");
    for i in 0..8 {
        let seen = at(&frame, 47 + 15 * i as u32, 80);
        assert!(near(seen, [shade(i); 3]), "input {i} is {seen:?}");
    }
}

#[test]
fn a_shape_melts_into_the_outline_of_another_layer_flat_and_solid() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    // The circle is 60 wide, the red box 120 x 80.
    let mut of = |body: &str| {
        let mut doc = stage(&format!("//! input coin\n{body}"), &[("coin", "dot")]);
        doc.scenes[0].layers[0].visible = false;
        if body.contains("solid") {
            // A place is seen through its layer: the whole frame.
            let card = &mut doc.scenes[0].layers[1];
            [card.x, card.y, card.width, card.height] = [0.0, 0.0, W.into(), H.into()];
        }
        draw(&mut comp, &doc, 1.0).expect("draws")
    };
    let lit = |frame: &[u8], x: u32, y: u32| at(frame, x, y)[1] > 128;
    let white = "return vec4f(vec3f(step(";
    let flat = of(&format!(
        "fn paint(uv: vec2f) -> vec4f {{ {white}coin_fit_edge(uv), 0.0)), 1.0); }}"
    ));
    assert!(lit(&flat, 100, 80) && lit(&flat, 45, 80) && !lit(&flat, 45, 45));
    let far = "fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(coin_edge(uv) / 255.0), 1.0); }";
    let gray = at(&of(far), 150, 80)[0];
    assert!(
        gray.abs_diff(70) <= 2,
        "70 from the circle's side, not {gray}"
    );
    let solid = |shape: &str| {
        format!(
            "fn solid(p: vec3f) -> f32 {{ return {shape}; }}\nfn skin(p: vec3f, n: vec3f) -> vec4f {{ return vec4f(1.0, 1.0, 1.0, 0.0); }}\nfn look(s: Spot) -> vec4f {{ return vec4f(s.color, 1.0); }}"
        )
    };
    let round = of(&solid("coin_solid(p - vec3f(250.0, 80.0, 0.0), 60.0, 2.0)"));
    assert!(lit(&round, 250, 80) && lit(&round, 224, 80) && !lit(&round, 224, 54));
    // Most of the way to a square of the same size it has grown corners.
    let square = "block(p - vec3f(250.0, 80.0, 0.0), vec3f(30.0, 30.0, 1.0), 0.0)";
    let nearly = of(&solid(&format!(
        "mix(coin_solid(p - vec3f(250.0, 80.0, 0.0), 60.0, 2.0), {square}, 0.8)"
    )));
    assert!(lit(&nearly, 226, 56) && !lit(&round, 226, 56) && !lit(&nearly, 215, 80));
}

#[test]
fn an_input_drawn_finer_is_sharp_close_up_and_the_same_from_afar() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let mut of = |finer: &str, near: f64| {
        let read = format!(
            "//! input ink{finer}\nfn paint(uv: vec2f) -> vec4f {{ return over(ink_fit((uv - 0.5) / {near:?} + 0.5), vec4f(1.0)); }}"
        );
        let mut doc = stage(&read, &[("ink", "dot")]);
        doc.scenes[0].layers[0].visible = false;
        draw(&mut comp, &doc, 1.0).expect("draws")
    };
    // Pixels that are neither the circle's blue nor the white behind it: its soft edge.
    let soft = |frame: &[u8]| {
        (frame.chunks(4))
            .filter(|p| (30..225).contains(&p[0]))
            .count()
    };
    let (plain, finer) = (of("", 0.98), of(" x3", 0.98));
    assert!(apart(&plain, &finer) < 1.0, "{}", apart(&plain, &finer));
    let (plain, finer) = (soft(&of("", 1.3)), soft(&of(" x3", 1.3)));
    assert!(finer * 2 < plain, "{finer} soft pixels, plain {plain}");
}

/// Cuts its picture to the size it is asked for, as the project's own files are.
struct CoveredPicture(ExternalRgbaFrame);

impl ExternalLayerSource for CoveredPicture {
    fn image_frame(
        &self,
        _: &str,
        _: &str,
        _: f64,
        width: u32,
        height: u32,
    ) -> Option<ExternalRgbaFrame> {
        crate::fit::cover(&self.0, width, height)
    }
}

#[test]
fn a_picture_past_the_largest_texture_keeps_its_shape() {
    // 1000x20, blue, with a red strip along its left edge.
    let row: Vec<u8> = (0..1000)
        .flat_map(|x| {
            if x < 20 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            }
        })
        .collect();
    let picture = CoveredPicture(ExternalRgbaFrame {
        width: 1000,
        height: 20,
        rgba: std::sync::Arc::new(row.repeat(20)),
        premultiplied: true,
        content_hash: 1,
    });
    let read = "//! input photo x3\nfn paint(uv: vec2f) -> vec4f { return photo(uv); }";
    let mut doc = stage(read, &[("photo", "dot")]);
    let mut photo = create_layer_with_id(LayerType::Image, "dot");
    photo.src = "/api/media/wide.png".into();
    [photo.x, photo.y, photo.width, photo.height] = [0.0, 0.0, 5000.0, 100.0];
    doc.scenes[0].layers[0] = photo;
    let opts = RenderFrameOptions {
        width: Some(W),
        height: Some(H),
        ..RenderFrameOptions::default()
    };
    let mut comp = GpuCompositor::new().expect("a GPU");
    let frame = comp.render_frame_rgba(&doc, "s", 1.0, &opts, Some(&picture));
    let frame = frame.expect("draws");
    // The strip is 100 wide on the layer, also where the card's program reads it three times finer.
    for (x, y) in [(20, 10), (60, 60)] {
        let (strip, past) = (at(&frame, x, y), at(&frame, x + 90, y));
        assert!(near(strip, [255, 0, 0]), "at {x}: {strip:?}");
        assert!(near(past, [0, 0, 255]), "past {x}: {past:?}");
    }
}

#[test]
fn a_wide_read_of_a_steep_layer_is_even() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    // One pixel down covers ten of the layer, whose stripes are two high.
    let stripes = |read: &str| {
        format!(
            "//! input lines\nfn paint(uv: vec2f) -> vec4f {{ let at = vec2f(uv.x, fract(uv.y * 10.0)); return vec4f({read}.rgb, 1.0); }}"
        )
    };
    let spread = |comp: &mut GpuCompositor, read: &str| {
        let mut doc = stage(&stripes(read), &[("lines", "dot")]);
        let lines = &mut doc.scenes[0].layers[0];
        [lines.x, lines.y, lines.width, lines.height] = [0.0, 0.0, 320.0, 180.0];
        lines.visible = false;
        let made = create_program_animation(
            "fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(step(0.5, fract(uv.y * size.y / 4.0))), 1.0); }",
            BTreeMap::new(),
            lines,
            4.0,
            "stripes",
            &BTreeMap::new(),
        );
        lines.animations = vec![Animation::Effect(
            made.expect("the program's settings read"),
        )];
        let frame = draw(comp, &doc, 1.0).expect("draws");
        let column: Vec<u8> = (50..110).map(|y| at(&frame, 100, y)[0]).collect();
        column.iter().max().unwrap() - column.iter().min().unwrap()
    };
    let plain = spread(&mut comp, "lines_fit(at)");
    let wide = spread(&mut comp, "lines_fit_wide(at, dpdx(uv), dpdy(uv) * 10.0)");
    assert!(plain > 200, "one point a pixel makes stripes: {plain}");
    assert!(wide < 60, "the whole patch does not: {wide}");
}

#[test]
fn dots_and_surfaces_at_rest_are_the_layer() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    for code in [
        "//! dots 600\nfn scatter(d: Dot) -> Dot { return d; }",
        "//! grid 8\nfn bend(uv: vec2f) -> vec3f { return flat_at(uv); }",
    ] {
        let frame = draw(&mut comp, &stage(code, &[]), 1.0).expect("draws");
        for (x, y) in [(44, 44), (100, 80), (155, 115)] {
            assert!(
                near(at(&frame, x, y), [255, 0, 0]),
                "{code} at {x},{y}: {:?}",
                at(&frame, x, y)
            );
        }
        assert!(
            near(at(&frame, 170, 80), [0, 0, 0]),
            "nothing past its edge"
        );
    }
}

#[test]
fn every_dot_of_a_dense_picture_has_a_place_of_its_own() {
    // One small dot on the pixel its number names: five per pixel leave next to none empty.
    let code = "//! dots 300000\nfn scatter(d0: Dot) -> Dot {\n  var d = d0;\n  let n = floor(PLACE * 57600.0);\n  d.pos = vec3f(n % 320.0 - 99.5, floor(n / 320.0) - 79.5, 0.0);\n  d.size = 1.0;\n  d.stretch = vec2f(1.0);\n  d.image = 0.0;\n  d.color = vec4f(1.0);\n  return d;\n}";
    let mut comp = GpuCompositor::new().expect("a GPU");
    for place in ["d.id", "d.pick.y", "spot(d.id).x"] {
        let doc = stage(&code.replace("PLACE", place), &[]);
        let frame = draw(&mut comp, &doc, 1.0).expect("draws");
        let lit = frame.as_chunks::<4>().0.iter().filter(|p| p[0] > 200);
        let share = lit.count() as f64 / f64::from(W * H);
        assert!(share > 0.97, "{place}: {share}");
    }
}

#[test]
fn a_small_copy_of_fine_dots_is_as_bright_as_the_picture() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    for (dots, size) in [(20_000, 1.0), (9_000, 2.2)] {
        let code = format!(
            "//! dots {dots}\n//! blend add\nfn scatter(d0: Dot) -> Dot {{ var d = d0; d.pos = vec3f((d.pick.xy - 0.5) * size, 0.0); d.size = {size:.1}; d.stretch = vec2f(1.0); d.round = 1.0; d.image = 0.0; d.color = vec4f(1.0); return d; }}"
        );
        let doc = stage(&code, &[]);
        let mut light = |w: u32, h: u32| {
            let frame = draw_sized(&mut comp, &doc, 1.0, w, h).expect("draws");
            let sum: f64 = frame
                .as_chunks::<4>()
                .0
                .iter()
                .map(|p| f64::from(p[1]))
                .sum();
            sum / f64::from(w * h) / 255.0
        };
        let (full, small) = (light(1280, 720), light(64, 36));
        assert!((small / full - 1.0).abs() < 0.15, "{size}: {full} {small}");
    }
    // Tiles that begin to turn round still cover their picture: a tenth of the way in (0.02), at most
    // about a tenth of the light is gone, not the two thirds that small round dots lose.
    let mut light = |round: f32| {
        let code = format!(
            "//! dots 60000\nfn scatter(d0: Dot) -> Dot {{ var d = d0; d.round = {round:.2}; d.image = 0.0; d.color = vec4f(1.0); return d; }}"
        );
        let frame = draw(&mut comp, &stage(&code, &[]), 1.0).expect("draws");
        (frame.as_chunks::<4>().0.iter())
            .map(|p| f64::from(p[1]))
            .sum::<f64>()
    };
    let (square, begun, round) = (light(0.0), light(0.02), light(1.0));
    assert!(
        begun > square * 0.85 && round < square * 0.5,
        "{square} {begun} {round}"
    );
}

#[test]
fn dots_sent_to_a_shape_cover_it_evenly_in_the_color_they_are_given() {
    // Ten thousand one-pixel dots for the circle's 2,827 pixels; the card they come from is red.
    let code = "//! input shape\n//! dots 10000\nfn scatter(d0: Dot) -> Dot {\n  var d = d0;\n  d.pos = vec3f((shape_spot(d.id) - 0.5) * size, 0.0);\n  d.size = 1.0;\n  d.stretch = vec2f(1.0);\n  d.color = vec4f(0.0, 1.0, 0.0, 1.0);\n  return d;\n}";
    let mut comp = GpuCompositor::new().expect("a GPU");
    let mut doc = stage(code, &[("shape", "dot")]);
    let lit = draw(&mut comp, &doc, 1.0).expect("draws");
    doc.scenes[0].layers.truncate(1);
    let circle = draw(&mut comp, &doc, 1.0).expect("draws");
    let (mut inside, mut covered, mut stray) = (0, 0, 0);
    for (x, y) in (1..H - 1).flat_map(|y| (1..W - 1).map(move |x| (x, y))) {
        let dot = at(&lit, x, y)[1] > 120;
        let solid = at(&circle, x, y)[2] > 250;
        // A dot on the very edge also touches the next pixel.
        let beside = (0..9).any(|i| at(&circle, x + i % 3 - 1, y + i / 3 - 1)[2] > 10);
        inside += u32::from(solid);
        covered += u32::from(solid && dot && at(&lit, x, y)[0] < 40);
        stray += u32::from(dot && !beside);
    }
    assert!(inside > 2_500, "{inside}");
    assert!(covered * 100 > inside * 95, "{covered} of {inside}");
    assert!(stray == 0, "{stray} outside");
}

#[test]
fn a_state_is_the_same_however_a_frame_is_reached() {
    let doc = stage(
        "//! spill\n//! scale 1\nfn step(uv: vec2f) -> vec4f {\n  let old = was(uv - vec2f(0.004, 0.0)) * 0.98;\n  return max(old, layer(uv) * vec4f(fract(frame * 0.05)));\n}\nfn paint(uv: vec2f) -> vec4f { return vec4f(state(uv).rgb, 1.0); }",
        &[],
    );
    let mut comp = GpuCompositor::new().expect("a GPU");
    let mut played = Vec::new();
    for i in 0..=60 {
        played = draw(&mut comp, &doc, f64::from(i) / 30.0).expect("draws");
    }
    let back = draw(&mut comp, &doc, 0.5).expect("draws");
    let again = draw(&mut comp, &doc, 2.0).expect("draws");
    let mut fresh = GpuCompositor::new().expect("a GPU");
    let jumped = draw(&mut fresh, &doc, 2.0).expect("draws");
    assert!(played == jumped, "playing to 2 s equals jumping there");
    assert!(again == jumped, "so does going back first");
    assert!(back != jumped);
    assert!(
        at(&jumped, 190, 80)[0] > 20,
        "the state drifted right of the box"
    );
}

#[test]
fn leaving_out_an_effect_restarts_only_the_states_it_reaches() {
    // The card's state gathers the dot, which has a program of its own; a third layer is alone.
    let mut doc = stage(
        "//! input ball\n//! spill\n//! scale 1\nfn step(uv: vec2f) -> vec4f { return max(was(uv - vec2f(0.004, 0.0)) * 0.98, ball(uv)); }\nfn paint(uv: vec2f) -> vec4f { return vec4f(state(uv).rgb, 1.0); }",
        &[("ball", "dot")],
    );
    let green = "fn paint(uv: vec2f) -> vec4f { return layer(uv) + vec4f(0.0, 0.5, 0.0, 0.0); }";
    let mut other = doc.scenes[0].layers[0].clone();
    (other.id, other.y) = ("alone".to_string(), 120.0);
    for (layer, id) in [
        (&mut doc.scenes[0].layers[0], "on-dot"),
        (&mut other, "on-other"),
    ] {
        let made =
            create_program_animation(green, BTreeMap::new(), layer, 4.0, id, &BTreeMap::new());
        layer.animations = vec![Animation::Effect(made.expect("reads"))];
    }
    doc.scenes[0].layers.push(other);
    // An id counts wherever it stands in a layer's text, so it has to be longer than a letter.
    doc.scenes[0].id = "stage-one".to_string();
    let ids = ["on-dot", "on-other"].map(str::to_string);
    let reach = |layer: &str| -> Vec<String> {
        let found = crate::compositor::effects_reaching(Some(&doc), layer, &ids);
        found.into_iter().cloned().collect()
    };
    assert_eq!(reach("card"), ["on-dot"]);
    assert_eq!(reach("alone"), ["on-other"]);
    assert_eq!(reach("gone"), ids, "an unknown layer counts everything");
    let blank = ["dot", "alone"].map(str::to_string);
    let read = crate::compositor::texts_reaching(Some(&doc), "card", &blank);
    assert_eq!(read, ["dot"], "blank text it never reads keeps its state");

    let without = |comp: &mut GpuCompositor, skip: &[String]| {
        let opts = RenderFrameOptions {
            width: Some(W),
            height: Some(H),
            skip_effects: skip.to_vec(),
            ..RenderFrameOptions::default()
        };
        comp.render_frame_rgba(&doc, "stage-one", 1.0, &opts, None)
            .expect("draws")
    };
    let mut comp = GpuCompositor::new().expect("a GPU");
    let all = without(&mut comp, &[]);
    for skip in &ids {
        let kept = without(&mut comp, std::slice::from_ref(skip));
        let mut fresh = GpuCompositor::new().expect("a GPU");
        assert!(
            kept == without(&mut fresh, std::slice::from_ref(skip)),
            "{skip}"
        );
        assert!(kept != all, "{skip} shows");
    }
}

#[test]
fn a_liquid_carries_the_layer_and_goes_around_walls() {
    // The red card drifts right; the blue circle in its way is solid.
    let doc = stage(
        "//! spill\n//! scale 1\n//! input rock\nfn wall(uv: vec2f) -> f32 { return rock(uv).a; }\nfn force(uv: vec2f) -> vec2f { return (vec2f(120.0, 0.0) - stream(uv)) * 20.0; }",
        &[("rock", "dot")],
    );
    let mut comp = GpuCompositor::new().expect("a GPU");
    let mut played = Vec::new();
    for time in [0.25, 0.5, 1.0] {
        played = draw(&mut comp, &doc, time).expect("draws");
    }
    let mut fresh = GpuCompositor::new().expect("a GPU");
    let jumped = draw(&mut fresh, &doc, 1.0).expect("draws");
    assert!(played == jumped, "the same frame, played to or jumped to");
    assert!(near(at(&played, 60, 80), [0, 0, 0]), "the card has left");
    assert!(near(at(&played, 200, 80), [255, 0, 0]), "and is here now");
    assert!(near(at(&played, 250, 80), [0, 0, 255]), "not in the rock");
}

#[test]
fn before_shows_the_layer_as_it_was() {
    let mut doc = stage(
        "//! spill\n//! history 20 every 0.05\nfn paint(uv: vec2f) -> vec4f { return before(0.5, uv); }",
        &[],
    );
    // The card's program turns green after 1 s, so half a second later it still shows red.
    let first = create_program_animation(
        "fn paint(uv: vec2f) -> vec4f { return vec4f(select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 1.0, 0.0), time > 1.0), 1.0); }",
        BTreeMap::new(),
        &doc.scenes[0].layers[1],
        4.0,
        "first",
        &BTreeMap::new(),
    );
    let card = &mut doc.scenes[0].layers[1];
    card.animations
        .insert(0, Animation::Effect(first.expect("reads")));
    let mut comp = GpuCompositor::new().expect("a GPU");
    let frame = draw(&mut comp, &doc, 1.3).expect("draws");
    assert!(
        near(at(&frame, 100, 80), [255, 0, 0]),
        "{:?}",
        at(&frame, 100, 80)
    );
    let frame = draw(&mut comp, &doc, 1.7).expect("draws");
    assert!(
        near(at(&frame, 100, 80), [0, 255, 0]),
        "{:?}",
        at(&frame, 100, 80)
    );
}

#[test]
fn a_broken_program_names_its_layer_and_line() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let doc = stage("fn paint(uv: vec2f) -> vec4f {\n  return nothing;\n}", &[]);
    let error = draw(&mut comp, &doc, 1.0).expect_err("refused").to_string();
    assert!(
        error.contains("line 2") && error.contains("the program on"),
        "{error}"
    );
}

/// A 320 by 180 clip of soft random spots that moves by `step` pixels each frame.
fn sliding_clip(step: [f32; 2], frames: u32) -> MemoryLayerSource {
    let spot = |x: i32, y: i32| {
        let n = (x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663)) as u32;
        (n.wrapping_mul(2_654_435_761) >> 24) as f32
    };
    let value = |x: f32, y: f32| {
        let (i, j) = (x.floor(), y.floor());
        let (u, v) = (x - i, y - j);
        let row = |dy: i32| {
            let (a, b) = (
                spot(i as i32, j as i32 + dy),
                spot(i as i32 + 1, j as i32 + dy),
            );
            a + (b - a) * u
        };
        row(0) + (row(1) - row(0)) * v
    };
    let frame = |n: u32| {
        let mut rgba = Vec::with_capacity((W * H * 4) as usize);
        for y in 0..H {
            for x in 0..W {
                let at = [x as f32 - step[0] * n as f32, y as f32 - step[1] * n as f32];
                let c = (value(at[0] / 12.0, at[1] / 12.0) * 0.7
                    + value(at[0] / 5.0, at[1] / 5.0) * 0.3) as u8;
                rgba.extend([c, c, c, 255]);
            }
        }
        ExternalRgbaFrame {
            width: W,
            height: H,
            rgba: rgba.into(),
            premultiplied: true,
            content_hash: u64::from(n) + 1,
        }
    };
    let mut source = MemoryLayerSource::new();
    source.insert_video_sequence("clip.mp4", (0..frames).map(frame).collect());
    source
}

/// The stage with a clip filling its canvas under the card.
fn stage_with_clip(code: &str) -> Document {
    let mut doc = stage(code, &[("clip", "clip")]);
    let mut clip = create_layer_with_id(LayerType::Video, "clip");
    clip.src = "clip.mp4".to_string();
    (clip.x, clip.y) = (0.0, 0.0);
    (clip.width, clip.height) = (f64::from(W), f64::from(H));
    doc.scenes[0].layers.insert(0, clip);
    doc
}

#[test]
fn flow_measures_which_way_and_how_far_a_picture_moved() {
    // The program shows the clip's motion in its pixels as gray + 10 levels for each. The left half
    // reads it in place under the 120 by 80 card, the right half with the clip fitted to the card.
    let code = "//! input clip\nfn paint(uv: vec2f) -> vec4f { let d = select(clip_flow(uv) * size, clip_fit_flow(uv) * vec2f(320.0, 180.0), uv.x > 0.5); return vec4f(0.5 + d * 10.0 / 255.0, 0.0, 1.0); }";
    let opts = RenderFrameOptions {
        width: Some(W),
        height: Some(H),
        ..RenderFrameOptions::default()
    };
    for step in [[3.0, -2.0], [-9.0, 5.0], [0.4, 0.0], [0.0, 0.0]] {
        let mut comp = GpuCompositor::new().expect("a GPU");
        let source = sliding_clip(step, 12);
        let frame = comp
            .render_frame_rgba(&stage_with_clip(code), "s", 0.3, &opts, Some(&source))
            .expect("draws");
        for (x, y) in [(60, 60), (90, 80), (140, 100)] {
            let seen = at(&frame, x, y);
            let moved = [0, 1].map(|i| (f32::from(seen[i]) - 127.5) / 10.0);
            assert!(
                (0..2).all(|i| (moved[i] - step[i]).abs() < 0.35),
                "{step:?} measured as {moved:?} at {x},{y}"
            );
        }
    }
}

#[test]
fn a_state_driven_by_flow_is_the_same_however_a_frame_is_reached() {
    // The state adds up the layer's motion. An effect before it slides spots across the card at
    // 60 pixels a second to the right.
    let mut doc = stage(
        "fn step(uv: vec2f) -> vec4f { return vec4f(was(uv).xy + flow(uv) * 30.0 / 60.0, 0.0, 1.0); }\n\
         fn paint(uv: vec2f) -> vec4f { return vec4f(state(uv).xy, 0.0, 1.0); }",
        &[],
    );
    let card = &mut doc.scenes[0].layers[1];
    let slide = create_program_animation(
        "fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(noise((uv * size - vec2f(60.0 * time, 0.0)) / 9.0)), 1.0); }",
        BTreeMap::new(),
        card,
        4.0,
        "slide",
        &BTreeMap::new(),
    );
    card.animations
        .insert(0, Animation::Effect(slide.expect("reads")));
    let mut comp = GpuCompositor::new().expect("a GPU");
    let mut played = Vec::new();
    for i in 0..=30 {
        played = draw(&mut comp, &doc, f64::from(i) / 30.0).expect("draws");
    }
    draw(&mut comp, &doc, 0.4).expect("draws");
    let again = draw(&mut comp, &doc, 1.0).expect("draws");
    let mut fresh = GpuCompositor::new().expect("a GPU");
    let jumped = draw(&mut fresh, &doc, 1.0).expect("draws");
    assert!(played == jumped, "playing to 1 s equals jumping there");
    assert!(again == jumped, "so does going back first");
    // 60 of the card's 120 pixels in one second.
    let [across, down, _] = at(&jumped, 110, 80);
    assert!(across.abs_diff(127) <= 6 && down <= 3, "{across} {down}");
}

/// White text with tight kerning on black, with a program on it or without one.
pub(crate) fn text_stage(text: &str, code: Option<&str>) -> Document {
    let mut doc = stage("fn paint(uv: vec2f) -> vec4f { return layer(uv); }", &[]);
    let mut layer = create_layer_with_id(LayerType::Text, "word");
    [layer.x, layer.y, layer.width, layer.height] = [20.0, 30.0, 280.0, 120.0];
    layer.text = text.to_string();
    layer.font_size = 48.0;
    layer.font_weight = 900.0;
    layer.letter_spacing = -3.0;
    layer.fill = Paint::solid("#ffffff");
    layer.animations = code
        .map(|code| {
            create_program_animation(code, BTreeMap::new(), &layer, 4.0, "fx", &BTreeMap::new())
                .expect("the program's settings read")
        })
        .map(Animation::Effect)
        .into_iter()
        .collect();
    doc.scenes[0].layers = vec![layer];
    doc
}

/// The same with a blue ellipse named `rock` that slides to the right, `speed` a second.
pub(crate) fn text_stage_on(text: &str, code: &str, rock: [f64; 4], speed: f64) -> Document {
    let mut doc = text_stage(text, None);
    let mut under = create_layer_with_id(LayerType::Ellipse, "under");
    [under.x, under.y, under.width, under.height] = rock;
    under.fill = Paint::solid("#0000ff");
    let slide = serde_json::json!({
        "id": "slide", "name": "Slide", "kind": "custom", "start": 0.0, "duration": 4.0,
        "easing": "linear", "from": { "x": rock[0] }, "to": { "x": rock[0] + speed * 4.0 },
    });
    let slide = serde_json::from_value(slide).expect("a slide");
    under.animations = vec![slide];
    let layers = &mut doc.scenes[0].layers;
    let inputs = BTreeMap::from([("rock".to_string(), "under".to_string())]);
    let made = create_program_animation(code, inputs, &layers[0], 4.0, "fx", &BTreeMap::new());
    layers[0].animations = vec![Animation::Effect(
        made.expect("the program's settings read"),
    )];
    layers.push(under);
    doc
}

pub(crate) fn ink(frame: &[u8]) -> f64 {
    frame
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| f64::from(p[0]))
        .sum::<f64>()
        / 255.0
}

#[test]
fn tightly_set_lines_keep_the_tops_of_their_letters() {
    let mut doc = text_stage("ONE\nONE", None);
    let layer = &mut doc.scenes[0].layers[0];
    (layer.font_size, layer.line_height) = (80.0, 0.6);
    // A shadow nobody sees makes room all around, whatever the letters need.
    let mut roomy = doc.clone();
    let shadow = serde_json::json!({ "x": 0, "y": 0, "blur": 50, "color": "#00000000" });
    roomy.scenes[0].layers[0].shadow = serde_json::from_value(shadow).expect("a shadow");
    let mut comp = GpuCompositor::new().expect("a GPU");
    let [tight, whole] = [&doc, &roomy].map(|d| ink(&draw(&mut comp, d, 0.0).expect("draws")));
    assert!(
        tight > 1_000.0 && (whole - tight).abs() < whole * 0.01,
        "{tight} of {whole}"
    );
}

#[test]
fn text_dots_at_rest_are_the_text_and_carry_only_their_own_ink() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let text = "AVATAR\nWAVY fj";
    let plain = draw(&mut comp, &text_stage(text, None), 1.0).expect("draws");
    assert!(ink(&plain) > 1_000.0, "the text shows");
    for units in ["letters", "words", "lines"] {
        let code = format!("//! dots {units}\nfn scatter(d: Dot) -> Dot {{ return d; }}");
        let dots = draw(&mut comp, &text_stage(text, Some(&code)), 1.0).expect("draws");
        let worst = plain.iter().zip(&dots).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(worst <= Some(3), "{units}: off by {worst:?}");
    }
    // Alone, each letter shows its own ink and nothing of the ones its box reaches into.
    let mut alone = 0.0;
    for i in 0..12 {
        let code = format!(
            "//! dots letters\nfn scatter(d0: Dot) -> Dot {{ var d = d0; d.fade = select(0.0, 1.0, d.index == {i}.0 && d.total == 12.0); return d; }}"
        );
        let frame = draw(&mut comp, &text_stage(text, Some(&code)), 1.0).expect("draws");
        assert!(ink(&frame) > 20.0, "letter {i}");
        alone += ink(&frame);
    }
    let off = (alone / ink(&plain) - 1.0).abs();
    assert!(off < 0.04, "the letters add up to the text: {off}");
}

#[test]
fn a_program_knows_the_box_around_each_word_of_another_text() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    // Red: the text's ink. Green: inside a word's box. Blue: inside the second word's box.
    let code = "//! input note\n//! spill\nfn paint(uv: vec2f) -> vec4f {
        var on = vec4f(note(uv).a, 0.0, 0.0, 1.0);
        for (var i = 0; i < note_words(); i++) {
            let b = note_word(i);
            if (all(abs(uv - b.mid) < b.half)) { on.y = 1.0; on.z = f32(i) * f32(note_letters() == 6); }
        }
        return on;
    }";
    let mut doc = stage(code, &[("note", "title")]);
    let mut title = text_stage("Ii WAVY", None).scenes[0].layers.remove(0);
    title.id = "title".into();
    (title.visible, title.font_size) = (false, 28.0);
    [title.x, title.y, title.width, title.height] = [80.0, 60.0, 160.0, 60.0];
    let scene = &mut doc.scenes[0];
    [scene.layers[1].x, scene.layers[1].y] = [0.0, 0.0];
    [scene.layers[1].width, scene.layers[1].height] = [f64::from(W), f64::from(H)];
    scene.layers.push(title);
    for turn in [0.0, 90.0] {
        doc.scenes[0].layers[2].rotation = turn;
        let frame = draw(&mut comp, &doc, 1.0).expect("draws");
        let spots = (0..H).flat_map(|y| (0..W).map(move |x| (x, y)));
        let mut hulls = [[[u32::MAX, u32::MAX, 0, 0]; 2]; 2];
        for (x, y) in spots {
            let [ink, boxed, word] = at(&frame, x, y);
            assert!(ink < 128 || boxed > 128, "ink outside every box at {x} {y}");
            let word = usize::from(word > 128);
            for (kind, on) in [ink.min(boxed) > 60, boxed > 128].into_iter().enumerate() {
                if on {
                    let h = &mut hulls[word][kind];
                    *h = [h[0].min(x), h[1].min(y), h[2].max(x), h[3].max(y)];
                }
            }
        }
        for [ink, boxed] in hulls {
            assert!(ink[2] > ink[0], "each word shows: {hulls:?}, turned {turn}");
            let off = ink.iter().zip(boxed).map(|(a, b)| a.abs_diff(b)).max();
            assert!(off <= Some(1), "turned {turn}: {ink:?} in {boxed:?}");
        }
    }
}

#[test]
fn a_program_keeps_the_letters_that_stick_out_of_their_box() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let tight = |code: Option<&str>| {
        let mut doc = text_stage("OF\nFIRE", code);
        let layer = &mut doc.scenes[0].layers[0];
        (layer.y, layer.height, layer.line_height) = (60.0, 70.0, 0.55);
        doc
    };
    let plain = draw(&mut comp, &tight(None), 1.0).expect("draws");
    let above = 320 * 4 * 60;
    assert!(ink(&plain[..above]) > 50.0, "the first line starts above");
    for code in [
        "fn paint(uv: vec2f) -> vec4f { return layer(uv); }",
        "//! dots 9000\nfn scatter(d: Dot) -> Dot { return d; }",
    ] {
        let drawn = draw(&mut comp, &tight(Some(code)), 1.0).expect("draws");
        let kept = ink(&drawn[..above]) / ink(&plain[..above]);
        assert!((kept - 1.0).abs() < 0.03, "{code}: {kept}");
    }
}

#[test]
fn a_letter_near_the_camera_is_sharp_and_the_nearest_copy_is_on_top() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let gray = |frame: &[u8]| {
        let soft = |p: &&[u8; 4]| (25..230).contains(&p[0]);
        frame.as_chunks::<4>().0.iter().filter(soft).count()
    };
    // Both show the text four times as large: its own letters, and its picture in one tile.
    let close = |dots: &str| {
        let code = format!(
            "//! dots {dots}\n//! lens 400\nfn scatter(d0: Dot) -> Dot {{ var d = d0; d.pos.z = 300.0; return d; }}"
        );
        let mut doc = text_stage("H", Some(&code));
        let layer = &mut doc.scenes[0].layers[0];
        [layer.x, layer.y, layer.width, layer.height] = [140.0, 60.0, 40.0, 58.0];
        doc
    };
    let letters = draw(&mut comp, &close("letters"), 1.0).expect("draws");
    let tile = draw(&mut comp, &close("1"), 1.0).expect("draws");
    assert!((ink(&letters) / ink(&tile) - 1.0).abs() < 0.05);
    assert!(
        gray(&letters) * 2 < gray(&tile),
        "{} soft pixels against {}",
        gray(&letters),
        gray(&tile)
    );

    let copies = "//! dots letters\n//! copies 3\nfn scatter(d0: Dot) -> Dot {\n  var d = d0;\n  d.pos.z = -20.0 * abs(copy - 1.0);\n  d.image = 0.0;\n  d.color = vec4f(select(1.0, 0.0, copy == 1.0), select(0.0, 1.0, copy == 1.0), copies - 3.0, 1.0);\n  return d;\n}";
    let frame = draw(&mut comp, &text_stage("H", Some(copies)), 1.0).expect("draws");
    // Red copies lie behind: they show beside the green one and never through it.
    let plain = draw(&mut comp, &text_stage("H", None), 1.0).expect("draws");
    let (mut front, mut behind) = (0, 0);
    for (now, was) in frame
        .as_chunks::<4>()
        .0
        .iter()
        .zip(plain.as_chunks::<4>().0)
    {
        let color = [now[0], now[1], now[2]];
        if was[0] == 255 {
            assert!(near(color, [0, 255, 0]), "{color:?} on top");
            front += 1;
        } else if near(color, [255, 0, 0]) {
            behind += 1;
        }
    }
    assert!(front > 200 && behind > 20, "{front} and {behind}");
}

#[test]
fn text_dots_are_the_same_however_a_frame_is_reached() {
    let doc = text_stage(
        "TUMBLE on",
        Some(
            "//! dots letters\n//! copies 4\nfn scatter(d0: Dot) -> Dot { var d = d0; d.turn = d.pick * time * 3.0; d.pos += vec3f(0.0, d.word * 9.0, time * 90.0 * d.id - copy * 7.0); d.fade = 1.0 - copy * 0.2; return d; }",
        ),
    );
    let mut comp = GpuCompositor::new().expect("a GPU");
    let mut played = Vec::new();
    for i in 0..=30 {
        played = draw(&mut comp, &doc, f64::from(i) / 15.0).expect("draws");
    }
    let mut fresh = GpuCompositor::new().expect("a GPU");
    let jumped = draw(&mut fresh, &doc, 2.0).expect("draws");
    assert!(ink(&jumped) > 500.0);
    assert!(played == jumped);
}

#[test]
fn dressed_and_moving_text_keeps_its_stroke_shadow_and_letter_animation() {
    let rise: Animation = serde_json::from_value(serde_json::json!({
        "id": "rise", "name": "rise", "kind": "in", "start": 0.0, "duration": 1.0,
        "easing": "linear", "unit": "letters", "stagger": 0.1, "order": "forward",
        "from": {"y": 70.0, "opacity": 0.0}, "to": {"y": 30.0, "opacity": 1.0}
    }))
    .expect("an animation");
    let mut comp = GpuCompositor::new().expect("a GPU");
    let code = "//! dots letters\nfn scatter(d: Dot) -> Dot { return d; }";
    let mut frames = Vec::new();
    for (moving, code) in [
        (false, None),
        (false, Some(code)),
        (true, None),
        (true, Some(code)),
    ] {
        let mut doc = text_stage("WAVE two", code);
        doc.scenes[0].background = Paint::solid("#3050a0");
        let layer = &mut doc.scenes[0].layers[0];
        layer.letter_spacing = 4.0;
        (layer.stroke, layer.stroke_width) = (Paint::solid("#ff2000"), 2.0);
        layer.shadow = Some(kino_schema::Shadow {
            x: 5.0,
            y: 6.0,
            blur: 4.0,
            ..kino_schema::Shadow::default()
        });
        if moving {
            layer.animations.insert(0, rise.clone());
        }
        frames.push(draw(&mut comp, &doc, 0.6).expect("draws"));
    }
    for pair in frames.chunks(2) {
        let worst = pair[0]
            .iter()
            .zip(&pair[1])
            .map(|(a, b)| a.abs_diff(*b))
            .max();
        assert!(worst <= Some(4), "off by {worst:?}");
    }
    assert!(frames[1] != frames[3], "the letters still rise one by one");
}

/// A red box that moves right leaves while a blue one that moves left arrives, from 1 to 2 s, on
/// green. Both cover half of the frame's width.
fn cut(code: &str) -> Document {
    let mut doc = stage("fn paint(uv: vec2f) -> vec4f { return layer(uv); }", &[]);
    let scene = &mut doc.scenes[0];
    scene.background = Paint::solid("#00ff00");
    let slide = |id: &str, from: f64, to: f64| -> Animation {
        let slide = serde_json::json!({
            "id": id, "name": "Slide", "kind": "custom", "start": 0.0, "duration": 4.0,
            "easing": "linear", "from": { "x": from }, "to": { "x": to },
        });
        serde_json::from_value(slide).expect("a slide")
    };
    let seen = |kind: &str, start: f64| -> Animation {
        let seen = serde_json::json!({ "id": kind, "name": kind, "kind": kind, "start": start });
        serde_json::from_value(seen).expect("a show or hide")
    };
    let [arrives, leaves] = &mut scene.layers[..] else {
        panic!("two layers");
    };
    for (layer, fill) in [(&mut *arrives, "#0000ff"), (&mut *leaves, "#ff0000")] {
        layer.layer_type = LayerType::Rectangle;
        layer.fill = Paint::solid(fill);
        [layer.x, layer.y, layer.width, layer.height] = [0.0, 0.0, 160.0, 180.0];
    }
    leaves.animations = vec![slide("a", 0.0, 160.0), seen("hide", 2.0)];
    let shots = BTreeMap::from([("from_shot".to_string(), leaves.id.clone())]);
    let made =
        create_transition_animation(code, shots, arrives, (1.0, 1.0), "change", &BTreeMap::new());
    arrives.animations = vec![
        slide("b", 160.0, 0.0),
        seen("show", 1.0),
        Animation::Effect(made.expect("a transition")),
    ];
    doc
}

/// The same scene with one of the two alone and no transition.
fn alone(doc: &Document, layer: usize) -> Document {
    let mut doc = doc.clone();
    let scene = &mut doc.scenes[0];
    scene.layers = vec![scene.layers[layer].clone()];
    let moves = |a: &Animation| matches!(a, Animation::Custom(_));
    scene.layers[0].animations.retain(moves);
    doc
}

fn close(a: &[u8], b: &[u8]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(*y) <= 2)
}

#[test]
fn a_program_reads_what_lies_past_the_canvas() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    // Whole inside the canvas, half off it and wholly off it, the circle fills the card the same.
    let mut fitted = |x: f64, code: &str, tilted: bool| {
        let code = format!("//! input other\nfn paint(uv: vec2f) -> vec4f {{ {code} }}");
        let mut doc = stage(&code, &[("other", "dot")]);
        let layers = &mut doc.scenes[0].layers;
        layers[0].x = x;
        if tilted {
            let mut eye = create_layer_with_id(LayerType::Camera, "eye");
            eye.x = 20.0;
            eye.rotation = 6.0;
            eye.camera = Some(kino_schema::CameraSpec {
                fov_deg: 50.0,
                ..Default::default()
            });
            layers.push(eye);
        }
        draw(&mut comp, &doc, 1.0).expect("draws")
    };
    let fit = "return over(other_fit(uv), vec4f(1.0));";
    for tilted in [false, true] {
        // Here the circle is under the card; elsewhere it shows beside it, so only the card counts.
        let whole = fitted(70.0, fit, tilted);
        for x in [-30.0, 290.0, 400.0, -250.0] {
            let off = fitted(x, fit, tilted);
            let inside = (60..110).flat_map(|y| (55..135).map(move |x| (x, y)));
            let red = |frame: &[u8], (x, y)| at(frame, x, y)[0];
            let differ = |p: &(u32, u32)| red(&whole, *p).abs_diff(red(&off, *p)) > 60;
            let far = inside.filter(differ).count();
            assert!(far <= 20, "{x} {tilted}: {far} of 4000 differ");
        }
    }
    // Past its own edge the circle goes on mirrored: at -0.5 it is as at 0.5.
    let mirrored = "return over(other_fit_mirror(uv * 2.0 - 1.0), vec4f(1.0));";
    let frame = fitted(-30.0, mirrored, false);
    for (x, y) in [(70, 60), (70, 100), (130, 60), (130, 100)] {
        assert!(near(at(&frame, x, y), [0, 0, 255]), "{x} {y}");
    }
    assert!(near(at(&frame, 100, 80), [255, 255, 255]), "its corners");
    let there = "return over(other_mirror(uv), vec4f(1.0));";
    let frame = fitted(290.0, there, false);
    assert!(near(at(&frame, 141, 80), [0, 0, 255]), "two circles on");

    // The layer itself, larger than the canvas: red on both sides of it, and mirrored past its box.
    for code in [
        "layer(uv + vec2f(0.24, 0.0))",
        "layer(uv - vec2f(0.24, 0.0))",
        "layer_mirror(uv * 3.0 - 1.0)",
        "layer_wide(uv * 0.9, vec2f(0.01, 0.0), vec2f(0.0, 0.01))",
    ] {
        let mut wide = stage(
            &format!("fn paint(uv: vec2f) -> vec4f {{ return {code}; }}"),
            &[],
        );
        let card = &mut wide.scenes[0].layers[1];
        [card.x, card.y, card.width, card.height] = [-160.0, -90.0, 640.0, 360.0];
        let frame = draw(&mut comp, &wide, 1.0).expect("draws");
        for (x, y) in [(1, 1), (318, 1), (160, 90), (1, 178), (318, 178)] {
            assert!(near(at(&frame, x, y), [255, 0, 0]), "{code} at {x} {y}");
        }
    }

    // A shot of a transition has its own picture there, and goes on mirrored past the frame.
    let mut push = cut("fn paint(uv: vec2f) -> vec4f { return from_shot(uv * 1.5 - 0.25); }");
    let leaves = &mut push.scenes[0].layers[1];
    [leaves.y, leaves.width, leaves.height] = [-90.0, 640.0, 360.0];
    let frame = draw(&mut comp, &push, 1.5).expect("draws");
    assert!(near(at(&frame, 318, 2), [255, 0, 0]), "past its right side");
    let mirror =
        cut("fn paint(uv: vec2f) -> vec4f { return from_shot_mirror(uv - vec2f(0.5, 0.0)); }");
    let frame = draw(&mut comp, &mirror, 1.5).expect("draws");
    assert!(near(at(&frame, 60, 90), [255, 0, 0]), "from the other side");
    assert!(near(at(&frame, 159, 90), [0, 255, 0]), "its own edge");
}

#[test]
fn a_transition_goes_from_one_moving_shot_to_the_other() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let fade =
        cut("fn paint(uv: vec2f) -> vec4f { return mix(from_shot(uv), to_shot(uv), progress); }");
    for (time, layer, when) in [
        (0.5, 1, "before it"),
        (1.0, 1, "at progress 0"),
        (1.9999, 0, "at progress 1"),
        (2.0, 0, "after it"),
    ] {
        let frame = draw(&mut comp, &fade, time).expect("draws");
        let shot = draw(&mut comp, &alone(&fade, layer), time).expect("draws");
        assert!(close(&frame, &shot), "{when} the frame is that shot");
    }

    // Halfway, both boxes are 60..220 or 100..260 wide in, each on its own half of the height.
    let split = cut(
        "fn paint(uv: vec2f) -> vec4f { if (uv.y < 0.5) { return from_shot(uv); } return to_shot(uv); }",
    );
    let frame = draw(&mut comp, &split, 1.5).expect("draws");
    assert!(near(at(&frame, 140, 40), [255, 0, 0]));
    assert!(near(at(&frame, 140, 140), [0, 0, 255]));
    assert!(near(at(&frame, 30, 40), [0, 255, 0]), "red moved right");
    assert!(near(at(&frame, 290, 140), [0, 255, 0]), "blue moved left");

    let dots = cut(
        "//! dots 3600\nfn scatter(d0: Dot) -> Dot { var d = d0; d.image = 1.0; d.shot = step(0.5, d.home.x); return d; }",
    );
    let frame = draw(&mut comp, &dots, 1.5).expect("draws");
    assert!(
        near(at(&frame, 120, 90), [255, 0, 0]),
        "{:?}",
        at(&frame, 120, 90)
    );
    assert!(
        near(at(&frame, 200, 90), [0, 0, 255]),
        "{:?}",
        at(&frame, 200, 90)
    );

    let halves = cut(
        "//! transition\n//! copies 2\n//! grid 8\nfn bend(uv: vec2f) -> vec3f { return flat_at(vec2f(uv.x, (uv.y + copy) * 0.5)); }",
    );
    let frame = draw(&mut comp, &halves, 1.5).expect("draws");
    assert!(near(at(&frame, 140, 40), [255, 0, 0]), "copy 0 is leaving");
    assert!(near(at(&frame, 140, 140), [0, 0, 255]), "copy 1 arrives");

    // Eight strips that each paint their own part are as sharp as the shot itself.
    let strips = cut(
        "//! copies 8\n//! grid 2\nfn part(uv: vec2f) -> vec2f { return vec2f((copy + uv.x) / 8.0, uv.y); }\nfn bend(uv: vec2f) -> vec3f { return flat_at(part(uv)); }\nfn paint(uv: vec2f) -> vec4f { return from_shot(part(uv)); }",
    );
    let frame = draw(&mut comp, &strips, 1.5).expect("draws");
    for (x, color) in [(57, [0, 255, 0]), (63, [255, 0, 0]), (217, [255, 0, 0])] {
        assert!(
            near(at(&frame, x, 90), color),
            "{x}: {:?}",
            at(&frame, x, 90)
        );
    }
}

#[test]
fn a_transition_with_a_state_is_the_same_however_a_frame_is_reached() {
    let doc = cut(
        "//! scale 1\n//! history 6 every 0.05\nfn step(uv: vec2f) -> vec4f {\n  return max(was(uv - vec2f(0.003, 0.0)) * 0.98, mix(from_shot(uv), to_shot(uv), progress));\n}\nfn paint(uv: vec2f) -> vec4f { return mix(state(uv), before(0.2, uv), 0.3); }",
    );
    let mut comp = GpuCompositor::new().expect("a GPU");
    let mut played = Vec::new();
    for i in 0..=54 {
        played = draw(&mut comp, &doc, f64::from(i) / 30.0).expect("draws");
    }
    let back = draw(&mut comp, &doc, 1.2).expect("draws");
    let again = draw(&mut comp, &doc, 1.8).expect("draws");
    let mut fresh = GpuCompositor::new().expect("a GPU");
    let jumped = draw(&mut fresh, &doc, 1.8).expect("draws");
    assert!(played == jumped, "playing to 1.8 s equals jumping there");
    assert!(again == jumped, "so does going back first");
    assert!(back != jumped);
}

/// How far two pictures are apart, as the average step of a color channel.
pub(crate) fn apart(a: &[u8], b: &[u8]) -> f64 {
    let sum: u64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| u64::from(x.abs_diff(*y)))
        .sum();
    sum as f64 / a.len() as f64
}

#[test]
fn a_tilted_layer_keeps_its_whole_shape_under_a_program() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    for angle in [-60.0, 60.0] {
        for code in [
            "fn paint(uv: vec2f) -> vec4f { return layer(uv); }",
            "fn step(uv: vec2f) -> vec4f { return layer(uv); } fn paint(uv: vec2f) -> vec4f { return state(uv); }",
            "//! dots 4000\nfn scatter(d: Dot) -> Dot { return d; }",
            "fn bend(uv: vec2f) -> vec3f { return vec3f((uv - 0.5) * size, 0.0); }",
        ] {
            let mut doc = stage(code, &[]);
            let card = &mut doc.scenes[0].layers[1];
            (card.rotate_y, card.perspective) = (Some(angle), Some(160.0));
            let with = draw(&mut comp, &doc, 0.5).expect("draws");
            doc.scenes[0].layers[1].animations.clear();
            let without = draw(&mut comp, &doc, 0.5).expect("draws");
            let off = apart(&with, &without);
            assert!(off < 0.6, "{angle} {code}: {off}");
        }
    }
}

#[test]
fn every_copy_of_a_repeated_group_keeps_its_own_past() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    for code in [
        "fn step(uv: vec2f) -> vec4f { return layer(uv); } fn paint(uv: vec2f) -> vec4f { return state(uv); }",
        "fn paint(uv: vec2f) -> vec4f { return before(0.2, uv); }",
    ] {
        let mut doc = stage(code, &[]);
        let mut group = create_layer_with_id(LayerType::Group, "row");
        [group.x, group.y, group.width, group.height] = [0.0, 0.0, 320.0, 180.0];
        group.extra.extend(
            [("repeatCopies", 2.0), ("repeatX", 0.0), ("repeatY", 45.0)]
                .map(|(name, value)| (name.to_string(), serde_json::json!(value))),
        );
        let scene = &mut doc.scenes[0];
        [scene.layers[1].y, scene.layers[1].height] = [30.0, 30.0];
        scene.layers[1].parent_id = Some("row".to_string());
        scene.layers.insert(1, group);
        let frame = draw(&mut comp, &doc, 0.5).expect("draws");
        for y in [45, 90] {
            assert!(near(at(&frame, 100, y), [255, 0, 0]), "{code} at {y}");
        }
    }
}

#[test]
fn a_layer_scaled_to_nothing_shows_nothing() {
    let mut doc = stage(
        "//! spill\nfn paint(uv: vec2f) -> vec4f { return vec4f(1.0); }",
        &[],
    );
    let card = &mut doc.scenes[0].layers[1];
    (card.scale_x, card.scale_y) = (0.0, 0.0);
    let mut comp = GpuCompositor::new().expect("a GPU");
    let frame = draw(&mut comp, &doc, 0.5).expect("draws");
    assert!(near(at(&frame, 10, 10), [0, 0, 0]));
}

#[test]
fn a_program_hears_the_music_of_the_moment_it_draws_or_steps() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let mut song = MemoryLayerSource::new();
    // The bass is there in the first second only; beats come twice a second.
    song.set_music(|t| MusicFrame {
        bass: if t < 1.0 { 1.0 } else { 0.0 },
        beat: (t * 2.0).fract() as f32,
        bands: [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        ..MusicFrame::REST
    });
    let opts = RenderFrameOptions {
        width: Some(W),
        height: Some(H),
        ..RenderFrameOptions::default()
    };
    let paint = stage(
        "fn paint(uv: vec2f) -> vec4f { return vec4f(bass, beat, band(5), 1.0); }",
        &[],
    );
    let mut show = |doc: &Document, t: f64, song: Option<&dyn ExternalLayerSource>| {
        comp.render_frame_rgba(doc, "s", t, &opts, song)
            .expect("draws")
    };
    let now = show(&paint, 0.75, Some(&song));
    assert!(
        near(at(&now, 100, 80), [255, 128, 255]),
        "{:?}",
        at(&now, 100, 80)
    );
    let silent = show(&paint, 0.75, None);
    assert!(
        near(at(&silent, 100, 80), [0, 255, 0]),
        "at rest without music"
    );

    // It fills a tenth a tick while the bass plays: only each tick's own music gives this.
    let step = stage(
        "//! rate 10\nfn step(uv: vec2f) -> vec4f { return vec4f(was(uv).r + bass * 0.05, 0.0, 0.0, 1.0); }\nfn paint(uv: vec2f) -> vec4f { return vec4f(state(uv).r, 0.0, 0.0, 1.0); }",
        &[],
    );
    let jumped = show(&step, 2.0, Some(&song));
    assert!(
        near(at(&jumped, 100, 80), [128, 0, 0]),
        "{:?}",
        at(&jumped, 100, 80)
    );
    show(&step, 0.5, Some(&song));
    show(&step, 1.2, Some(&song));
    assert!(
        show(&step, 2.0, Some(&song)) == jumped,
        "played is the same as jumped to"
    );
}

/// Holds the GPU until the driver stops it, about 11 s, so it is run by hand:
/// `cargo test -p kino-render-gpu --lib too_heavy -- --ignored`.
#[test]
#[ignore = "holds the GPU for 11 s"]
fn a_program_too_heavy_for_the_gpu_is_an_error_with_its_name_and_the_next_frame_draws() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let calm = stage("fn paint(uv: vec2f) -> vec4f { return layer(uv); }", &[]);
    let before = draw(&mut comp, &calm, 1.0).expect("draws");
    let endless = "//! copies 2000
//! grid 1
fn more(p: vec2f) -> f32 { return noise(p + noise(p + noise(p + noise(p + noise(p + noise(p + noise(p + noise(p)))))))); }
fn most(p: vec2f) -> f32 { return more(p + more(p + more(p + more(p + more(p + more(p + more(p + more(p)))))))); }
fn bend(uv: vec2f) -> vec3f { return flat_at(uv) * 9.0; }
fn paint(uv: vec2f) -> vec4f { var n = copy; for (var i = 0; i < 5900; i++) { n = most(uv * 9.0 + n); } return vec4f(n * 0.1); }";
    let got = draw(&mut comp, &stage(endless, &[]), 1.0);
    let Err(RenderError::Program {
        layer,
        effect,
        message,
        ..
    }) = got
    else {
        panic!("a blank frame is not an answer");
    };
    assert_eq!((layer.as_str(), effect.as_str()), ("card", "fx"));
    assert!(message.contains("too heavy"), "{message}");
    assert_eq!(draw(&mut comp, &calm, 1.0).expect("draws"), before);
}

#[test]
fn reduced_motion_holds_a_program_draws_its_still_or_leaves_the_layer_alone() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let reduced = |doc: &Document| {
        let mut doc = doc.clone();
        doc.scenes[0].composition = Some(serde_json::json!({ "reduced": true }));
        doc
    };
    let moving = "fn paint(uv: vec2f) -> vec4f { return vec4f(progress, 0.0, bass, 1.0); }";
    let doc = stage(moving, &[]);
    let mut plain = doc.clone();
    plain.scenes[0].layers[1].animations.clear();
    let bare = draw(&mut comp, &plain, 0.7).expect("draws");
    assert!(draw(&mut comp, &doc, 0.7).expect("draws") != bare);
    assert!(draw(&mut comp, &reduced(&doc), 0.7).expect("draws") == bare);

    let own =
        format!("{moving}\nfn still(uv: vec2f) -> vec4f {{ return vec4f(0.0, 1.0, 0.0, 1.0); }}");
    for (code, color) in [
        (format!("//! still 0.2\n{moving}"), [51, 0, 0]),
        (own, [0, 255, 0]),
    ] {
        let held = reduced(&stage(&code, &[]));
        let first = draw(&mut comp, &held, 0.1).expect("draws");
        assert!(near(at(&first, 80, 60), color), "{:?}", at(&first, 80, 60));
        assert!(
            first == draw(&mut comp, &held, 0.9).expect("draws"),
            "it stands still"
        );
    }

    // The two shots still slide; the change itself is a fade over the middle half second.
    let wild = reduced(&cut(
        "fn paint(uv: vec2f) -> vec4f { return mix(from_shot(uv), vec4f(1.0), progress) + to_shot(uv); }",
    ));
    for (time, layer) in [(1.2, 1), (1.8, 0)] {
        let frame = draw(&mut comp, &wild, time).expect("draws");
        let shot = draw(&mut comp, &alone(&wild, layer), time).expect("draws");
        assert!(close(&frame, &shot), "at {time} only one shot shows");
    }
    let half = at(&draw(&mut comp, &wild, 1.5).expect("draws"), 160, 90);
    assert!(half[0] > 40 && half[2] > 40 && half[1] < 40, "{half:?}");
}

#[test]
fn a_program_reads_a_list_by_row_and_as_a_path_and_a_new_list_is_a_new_picture() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    // A bar for each row (how high, how green), and a white line where the light is by now.
    let code = "//! data bars\n//! data light\nfn paint(uv: vec2f) -> vec4f {
        if (abs(uv.x - light_at(AT + time).y) < 0.02) { return vec4f(1.0); }
        let i = i32(uv.x * f32(bars_len()));
        return vec4f(0.0, bars(i).y, 0.0, 1.0) * step(1.0 - bars(i).x, uv.y);
    }";
    let mut doc = stage(code, &[]);
    // The program calls it `bars`; the project calls it `heights`.
    let Animation::Effect(fx) = &mut doc.scenes[0].layers[1].animations[0] else {
        panic!("an effect");
    };
    fx.data.insert("bars".into(), "heights".into());
    let none = draw(&mut comp, &doc, 1.0).expect_err("no such list");
    assert!(none.to_string().contains("\"heights\""), "{none}");
    // The path is out of order on purpose.
    let light = vec![vec![2.0, 0.6], vec![0.0, 0.2], vec![3.0, 0.9]];
    let heights = vec![vec![0.25, 1.0], vec![0.75, 1.0]];
    doc.data_lists = Some(BTreeMap::from([
        ("heights".to_string(), heights),
        ("light".to_string(), light),
    ]));
    let frame = draw(&mut comp, &doc, 1.0).expect("draws");
    let bar =
        |frame: &[u8], u: f32, v: f32| at(frame, 40 + (120.0 * u) as u32, 40 + (80.0 * v) as u32);
    assert!(near(bar(&frame, 0.1, 0.5), [0, 0, 0]), "a low first bar");
    assert!(near(bar(&frame, 0.1, 0.9), [0, 255, 0]));
    assert!(near(bar(&frame, 0.8, 0.5), [0, 255, 0]), "a high second");
    assert!(
        near(bar(&frame, 0.4, 0.1), [255, 255, 255]),
        "halfway from 0.2 to 0.6 at 1 s"
    );
    if let Some(lists) = &mut doc.data_lists {
        lists.insert("heights".into(), vec![vec![1.0, 0.0], vec![0.0]]);
    }
    let frame = draw(&mut comp, &doc, 1.0).expect("draws");
    assert!(near(bar(&frame, 0.8, 0.9), [0, 0, 0]), "the bar is gone");

    // A simulation sums the list up tick by tick, and starts over when the list changes.
    let mut sum = stage(
        "//! rate 10\n//! data push\nfn step(uv: vec2f) -> vec4f { return state(uv) + vec4f(push_at(AT + time).y, 0.0, 0.0, 0.0); }
         fn paint(uv: vec2f) -> vec4f { return vec4f(state(uv).x, 0.0, 0.0, 1.0); }",
        &[],
    );
    for (each, red) in [(0.05, 128), (0.02, 51)] {
        sum.data_lists = Some(BTreeMap::from([(
            "push".to_string(),
            vec![vec![0.0, each]],
        )]));
        let frame = draw(&mut comp, &sum, 0.95).expect("draws");
        let is = bar(&frame, 0.5, 0.5)[0];
        assert!(is.abs_diff(red) <= 4, "{each} ten times: {is}, not {red}");
    }
}

#[test]
fn a_body_follows_a_smooth_path_and_knows_its_length_and_sides() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    // Straight across the card and then up: 10 wide, its right side green, blue grows to the head.
    let code = "//! data road\nfn paint(uv: vec2f) -> vec4f {
        let b = road_body(uv * size, 0.0, AT + time);
        return vec4f(0.0, step(0.0, b.side), b.part, 1.0) * step(abs(b.side), b.width);
    }";
    let mut doc = stage(code, &[]);
    let row = |t: f64, x: f64| vec![t, x, 40.0, 10.0];
    let road = vec![row(0.0, 10.0), row(1.0, 60.0), row(2.0, 110.0)];
    doc.data_lists = Some(BTreeMap::from([("road".to_string(), road)]));
    let frame = draw(&mut comp, &doc, 1.0).expect("draws");
    let spot = |x: u32, y: u32| at(&frame, 40 + x, 40 + y);
    assert!(near(spot(35, 45), [0, 255, 128]), "{:?}", spot(35, 45));
    assert!(near(spot(35, 35), [0, 0, 128]), "{:?}", spot(35, 35));
    assert_eq!(spot(35, 55), [0, 0, 0], "outside its width");
    assert_eq!(spot(80, 45), [0, 0, 0], "it has not come this far");
    // Through a bend the curve rounds the corner that `_at` cuts straight.
    let bend = "//! data road\nfn paint(uv: vec2f) -> vec4f {
        let c = distance(uv * size, road_curve(1.5).yz); let s = distance(uv * size, road_at(1.5).yz);
        return vec4f(step(c, 1.5), step(s, 1.5), 0.0, 1.0);
    }";
    let mut doc = stage(bend, &[]);
    let turn = [[0.0, 20.0, 60.0], [1.0, 60.0, 60.0], [2.0, 60.0, 20.0]];
    let turn = turn.iter().map(|row| row.to_vec()).collect();
    doc.data_lists = Some(BTreeMap::from([("road".to_string(), turn)]));
    let frame = draw(&mut comp, &doc, 1.0).expect("draws");
    assert!(near(at(&frame, 100, 80), [0, 255, 0]), "halfway, straight");
    assert!(near(at(&frame, 102, 82), [255, 0, 0]), "rounded");
}

#[test]
fn an_open_shutter_averages_the_painted_picture_over_the_frame() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    // An edge that crosses 40% of the card in one frame. `seen` would add up from look to look if
    // each did not start fresh.
    let edge = "var<private> seen: f32 = 0.0;
        fn paint(uv: vec2f) -> vec4f { seen += 1.0; return vec4f(vec3f(step(uv.x, 0.5 + (time - 1.0) * 12.0) * seen), 1.0); }";
    let mut look = |line: &str| {
        let doc = stage(&format!("{line}\n{edge}"), &[]);
        let frame = draw(&mut comp, &doc, 1.0).expect("draws");
        [0.2, 0.4, 0.6, 0.8].map(|u| at(&frame, 40 + (120.0 * u) as u32, 80)[0])
    };
    assert_eq!(look(""), [255, 255, 0, 0]);
    let open = look("//! shutter 1");
    assert_eq!((open[0], open[3]), (255, 0));
    assert!(open[1].abs_diff(191) <= 22, "open 3/4 of it: {open:?}");
    assert!(open[2].abs_diff(64) <= 22, "open 1/4 of it: {open:?}");
    // Half as long: the edge does not reach as far. More looks are finer steps of the same blur.
    assert_eq!(look("//! shutter 0.4"), [255, 255, 0, 0]);
    let fine = look("//! shutter 1 32");
    assert!(fine[1].abs_diff(191) <= 10, "{fine:?}");
}

/// A post (red, near) in front of a wall (green, far), as a layer that fills the picture.
#[test]
fn a_program_lights_a_shot_from_inside_and_moves_through_it() {
    let post = |x: u32| (140..180).contains(&x);
    let mut source = MemoryLayerSource::new();
    let mut rgba = Vec::new();
    for at in 0..W * H {
        let near = post(at % W);
        rgba.extend(if near {
            [200, 0, 0, 255]
        } else {
            [0, 200, 0, 255]
        });
    }
    source.insert_video_sequence(
        "shot.mp4",
        vec![ExternalRgbaFrame {
            width: W,
            height: H,
            rgba: rgba.into(),
            premultiplied: true,
            content_hash: 1,
        }],
    );
    source.insert_depth_frame(
        Some("card".into()),
        crate::ExternalDepthFrame {
            width: W,
            height: H,
            values: (0..W * H)
                .map(|at| if post(at % W) { 0.3 } else { 0.6 })
                .collect(),
        },
    );
    let mut comp = GpuCompositor::new().expect("gpu");
    let mut shot = |code: &str| {
        let mut doc = stage(code, &[]);
        doc.scenes[0].layers.remove(0);
        let card = &mut doc.scenes[0].layers[0];
        card.layer_type = LayerType::Video;
        card.src = "shot.mp4".to_string();
        [card.x, card.y, card.width, card.height] = [0.0, 0.0, f64::from(W), f64::from(H)];
        let opts = RenderFrameOptions {
            width: Some(W),
            height: Some(H),
            ..RenderFrameOptions::default()
        };
        comp.render_frame_rgba(&doc, "s", 0.0, &opts, Some(&source))
            .expect("drawn")
    };
    let at = |frame: &[u8], x: u32| -> [u8; 3] {
        let i = ((90 * W + x) * 4) as usize;
        [frame[i], frame[i + 1], frame[i + 2]]
    };

    // A lamp to the left, between the post and the wall: the post keeps its light off the right.
    let lit = shot(
        "fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(lamp(uv, vec3f(0.3, 0.5, 0.45), 2.0)), 1.0); }",
    );
    let (left, right) = (at(&lit, 60)[0], at(&lit, 200)[0]);
    assert!(left > 60 && right < left / 3, "{left} {right}");

    let through = |push: f32, turned: f32| {
        format!(
            "//! grid 200\n//! copies 2\nfn bend(uv: vec2f) -> vec3f {{ return turn(space_at(uv, 2.0) + vec3f(0.0, 0.0, {push:?}), vec3f(0.0, {turned:?}, 0.0)); }}\nfn paint(uv: vec2f) -> vec4f {{ return space_color(uv); }}"
        )
    };
    // At rest it is the shot; turned, the post moves off the wall and wall shows where it stood.
    let rest = shot(&through(0.0, 0.0));
    let plain = shot("fn paint(uv: vec2f) -> vec4f { return layer(uv); }");
    for x in [8, 60, 132, 160, 188, 260, 312] {
        assert!(near(at(&rest, x), at(&plain, x)), "{x}: {:?}", at(&rest, x));
    }
    let turned = shot(&through(40.0, 0.2));
    let red = (0..W).filter(|x| at(&turned, *x)[0] > 150).count();
    let green = (0..W).filter(|x| at(&turned, *x)[1] > 150).count();
    assert!((30..90).contains(&red), "{red}");
    assert!(green + red > W as usize - 8, "{green} {red}");
}

#[test]
fn bent_time_shows_the_motion_with_everything_it_remembers() {
    use kino_schema::SceneBend;
    // Frozen at 1 s until 2 s, back at half speed until 3 s, then on from 2 s.
    let knots = vec![
        [1.0, 1.0, 1.0],
        [1.0, 1.0, 0.0],
        [2.0, 1.0, 0.0],
        [2.0, 1.0, -0.5],
        [3.0, 0.5, -0.5],
        [3.0, 2.0, 1.0],
    ];
    let paint = "\nfn paint(uv: vec2f) -> vec4f {";
    let codes = [
        format!(
            "//! spill\n//! scale 1\nfn step(uv: vec2f) -> vec4f {{ return max(was(uv - vec2f(0.004, 0.0)) * 0.98, layer(uv) * fract(frame * 0.05)); }}{paint} return vec4f(state(uv).rgb, 1.0); }}"
        ),
        format!(
            "//! spill\n//! history 20 every 0.05{paint} return before(0.4, uv) + layer(uv) * 0.3; }}"
        ),
        format!("//! spill{paint} return vec4f(abs(flow(uv)) * 40.0, time * 0.3, 1.0); }}"),
    ];
    let mut comp = GpuCompositor::new().expect("a GPU");
    for code in codes {
        let mut plain = stage(&code, &[]);
        let slide = serde_json::json!({ "id": "go", "name": "go", "kind": "custom", "start": 0,
            "duration": 4, "easing": "linear", "from": { "x": 0 }, "to": { "x": 200 } });
        let slide: Animation = serde_json::from_value(slide).expect("an animation");
        plain.scenes[0].layers[1].animations.push(slide);
        let mut bent = plain.clone();
        bent.scenes[0].time_bend = Some(SceneBend {
            knots: knots.clone(),
            only: None,
            keep: Vec::new(),
            fitted: None,
        });
        for (time, content) in [(0.5, 0.5), (1.5, 1.0), (2.4, 0.8), (3.5, 2.5), (1.8, 1.0)] {
            let seen = draw(&mut comp, &bent, time).expect("draws");
            let wanted = draw(&mut comp, &plain, content).expect("draws");
            let off = seen
                .iter()
                .zip(&wanted)
                .filter(|(a, b)| a.abs_diff(**b) > 2);
            let off = off.count();
            assert!(off == 0, "{off} bytes differ at {time} s of {code}");
        }
    }
}
