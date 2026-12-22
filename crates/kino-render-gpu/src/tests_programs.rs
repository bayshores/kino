//! GPU programs on real layers: what they draw, and that any frame is the same however it is
//! reached.

use std::collections::BTreeMap;

use kino_anim::create_program_animation;
use kino_schema::{Animation, Document, Layer, LayerType, Paint, create_document};
use kino_schema::{create_layer_with_id, create_scene_with_id};

use crate::RenderError;
use crate::compositor::{GpuCompositor, RenderFrameOptions};
use crate::raster_cache::{ExternalLayerSource, MemoryLayerSource, MusicFrame};

const W: u32 = 320;
const H: u32 = 180;

/// A red box with a quarter cut by a white one, and a blue circle far right.
fn stage(code: &str, inputs: &[(&str, &str)]) -> Document {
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

fn draw(comp: &mut GpuCompositor, doc: &Document, time: f64) -> Result<Vec<u8>, RenderError> {
    let opts = RenderFrameOptions {
        width: Some(W),
        height: Some(H),
        ..RenderFrameOptions::default()
    };
    comp.render_frame_rgba(doc, "s", time, &opts, None)
}

fn at(frame: &[u8], x: u32, y: u32) -> [u8; 3] {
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
