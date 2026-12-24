//! Programs that read other moments: `before`, `after`, and the same of inputs and shots.
//!
//! The clip tells its own time: frame n is white from the left edge to 4n pixels and blue after.

use std::collections::BTreeMap;

use kino_anim::{create_program_animation, create_transition_animation};
use kino_schema::{Animation, Document, Layer, LayerType, Paint, create_document};
use kino_schema::{create_layer_with_id, create_scene_with_id};

use crate::compositor::{GpuCompositor, RenderFrameOptions};
use crate::raster_cache::{ExternalRgbaFrame, MemoryLayerSource};

const W: u32 = 320;
const H: u32 = 180;
/// The clip is this long, and its last frame is a frame earlier.
const LONG: f64 = 2.5;

fn telling_clip() -> MemoryLayerSource {
    let frame = |n: u32| {
        let color = |x: u32| {
            if x < 4 * n {
                [255; 4]
            } else {
                [0, 0, 255, 255]
            }
        };
        let row: Vec<u8> = (0..W).flat_map(color).collect();
        ExternalRgbaFrame {
            width: W,
            height: H,
            rgba: row.repeat(H as usize).into(),
            premultiplied: true,
            content_hash: u64::from(n) + 1,
        }
    };
    let mut source = MemoryLayerSource::new();
    source.insert_video_sequence("clip.mp4", (0..75).map(frame).collect());
    source
}

fn clip(id: &str, start: f64) -> Layer {
    let mut clip = create_layer_with_id(LayerType::Video, id);
    clip.src = "clip.mp4".to_string();
    (clip.x, clip.y) = (0.0, 0.0);
    (clip.width, clip.height) = (f64::from(W), f64::from(H));
    clip.media_start = start;
    (clip.media_duration, clip.media_source_duration) = (LONG, LONG);
    clip
}

fn document(layers: Vec<Layer>) -> Document {
    let mut scene = create_scene_with_id("s");
    (scene.width, scene.height) = (f64::from(W), f64::from(H));
    scene.duration = 4.0;
    scene.background = Paint::solid("#000000");
    scene.layers = layers;
    let mut doc = create_document();
    doc.scenes = vec![scene];
    doc
}

/// The clip with a program on it, starting at `start`.
fn on_clip(code: &str, start: f64) -> Document {
    let mut clip = clip("clip", start);
    let none = BTreeMap::new();
    let made = create_program_animation(code, BTreeMap::new(), &clip, 4.0, "fx", &none);
    clip.animations = vec![Animation::Effect(made.expect("the program reads"))];
    document(vec![clip])
}

fn draw(comp: &mut GpuCompositor, doc: &Document, time: f64) -> Vec<u8> {
    let opts = RenderFrameOptions {
        width: Some(W),
        height: Some(H),
        ..RenderFrameOptions::default()
    };
    comp.render_frame_rgba(doc, "s", time, &opts, Some(&telling_clip()))
        .expect("draws")
}

/// The clip's own second that one row of a frame shows; nothing when no picture is there.
fn told(frame: &[u8], y: u32) -> Option<f64> {
    let row = &frame[(y * W * 4) as usize..][..(W * 4) as usize];
    if row.chunks(4).any(|pixel| pixel[2] < 250) {
        return None;
    }
    let white: f64 = row.chunks(4).map(|pixel| f64::from(pixel[0]) / 255.0).sum();
    Some(white / 4.0 / 30.0)
}

fn tells(frame: &[u8], y: u32, seconds: f64) {
    let told = told(frame, y);
    let right = told.is_some_and(|told| (told - seconds).abs() < 0.02);
    assert!(right, "row {y} tells {told:?}, not {seconds}");
}

#[test]
fn a_layer_and_its_inputs_show_other_moments() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let own = "//! history 24\nfn paint(uv: vec2f) -> vec4f { if (uv.y < 0.5) { return before(0.5, uv); } return after(0.5, uv); }";
    let doc = on_clip(own, 0.0);
    // Between two kept frames as well as on one, and past both ends of the clip.
    for (time, back, ahead) in [(1.0, 0.5, 1.5), (0.2, 0.0, 0.7), (2.4, 1.9, 2.467)] {
        let frame = draw(&mut comp, &doc, time);
        tells(&frame, 40, back);
        tells(&frame, 140, ahead);
    }
    // Before the clip starts it holds its first frame.
    let frame = draw(&mut comp, &on_clip(own, 1.0), 1.2);
    tells(&frame, 40, 0.0);
    tells(&frame, 140, 0.7);

    // The card covers the lower half, so the fitted form shows the whole clip there.
    let mut card = create_layer_with_id(LayerType::Rectangle, "card");
    [card.x, card.y, card.width, card.height] = [0.0, 90.0, 320.0, 90.0];
    let inputs = BTreeMap::from([("other".to_string(), "clip".to_string())]);
    let code = "//! input other\n//! history 16 every 0.05\nfn paint(uv: vec2f) -> vec4f {\n  if (uv.y < 0.25) { return other_before(0.4, uv); }\n  if (uv.y < 0.5) { return other_after(0.4, uv); }\n  if (uv.y < 0.75) { return other_fit_before(0.4, uv); }\n  return other_fit_after(0.4, uv);\n}";
    let made = create_program_animation(code, inputs, &card, 4.0, "fx", &BTreeMap::new());
    card.animations = vec![Animation::Effect(made.expect("the program reads"))];
    let frame = draw(&mut comp, &document(vec![clip("clip", 0.0), card]), 1.5);
    for (y, seconds) in [(100, 1.1), (125, 1.9), (145, 1.1), (170, 1.9)] {
        tells(&frame, y, seconds);
    }
}

#[test]
fn a_moment_stays_frozen_while_the_ring_reaches_it() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let code = "//! history 48 every 0.05\nfn paint(uv: vec2f) -> vec4f { return before(time - 1.0, uv); }";
    let doc = on_clip(code, 0.0);
    for (time, seconds) in [(0.5, 0.5), (1.0, 1.0), (1.03, 1.0), (1.7, 1.0), (2.45, 1.0)] {
        tells(&draw(&mut comp, &doc, time), 90, seconds);
    }
}

#[test]
fn sharp_shows_the_nearest_kept_frame_and_not_a_mix() {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let paint = "fn paint(uv: vec2f) -> vec4f { if (uv.y < 0.5) { return before(0.2, uv); } return after(0.2, uv); }";
    let mixed = draw(
        &mut comp,
        &on_clip(&format!("//! history 4 every 0.5\n{paint}"), 0.0),
        1.0,
    );
    tells(&mixed, 40, 0.8);
    let grays = |frame: &[u8]| {
        frame
            .chunks(4)
            .filter(|p| (20..235).contains(&p[0]))
            .count()
    };
    assert!(
        grays(&mixed) > 1_000,
        "half a second apart shows as a ghost"
    );
    let sharp = on_clip(&format!("//! history 4 every 0.5 sharp\n{paint}"), 0.0);
    let frame = draw(&mut comp, &sharp, 1.1);
    assert_eq!(grays(&frame), 0);
    tells(&frame, 40, 1.0);
    tells(&frame, 140, 1.5);
}

#[test]
fn other_moments_are_the_same_however_a_frame_is_reached() {
    let doc = on_clip(
        "//! history 12 every 0.04\nfn paint(uv: vec2f) -> vec4f { return mix(before(uv.x * 0.6, uv), after(uv.y * 0.6, uv), 0.5); }",
        0.0,
    );
    let mut comp = GpuCompositor::new().expect("a GPU");
    let mut played = Vec::new();
    for i in 24..=54 {
        played = draw(&mut comp, &doc, f64::from(i) / 30.0);
    }
    let back = draw(&mut comp, &doc, 0.4);
    let again = draw(&mut comp, &doc, 1.8);
    let mut fresh = GpuCompositor::new().expect("a GPU");
    let jumped = draw(&mut fresh, &doc, 1.8);
    assert!(played == jumped, "playing to 1.8 s equals jumping there");
    assert!(again == jumped, "so does going back first");
    assert!(back != jumped);
}

#[test]
fn both_shots_of_a_transition_show_other_moments() {
    // One clip leaves and another arrives from 1 to 2 s; neither is on screen on the other side.
    let seen = |kind: &str, start: f64| -> Animation {
        let seen = serde_json::json!({ "id": kind, "name": kind, "kind": kind, "start": start });
        serde_json::from_value(seen).expect("a show or hide")
    };
    let (mut one, mut two) = (clip("one", 0.0), clip("two", 0.79));
    one.animations = vec![seen("hide", 2.0)];
    let code = "//! history 24\nfn paint(uv: vec2f) -> vec4f {\n  if (uv.y < 0.25) { return from_shot_before(0.6, uv); }\n  if (uv.y < 0.5) { return from_shot_after(0.6, uv); }\n  if (uv.y < 0.75) { return to_shot_before(0.6, uv); }\n  return to_shot_after(0.6, uv);\n}";
    let shots = BTreeMap::from([("from_shot".to_string(), "one".to_string())]);
    let made = create_transition_animation(code, shots, &two, (1.0, 1.0), "fx", &BTreeMap::new());
    two.animations = vec![
        seen("show", 1.0),
        Animation::Effect(made.expect("a transition")),
    ];
    let doc = document(vec![one, two]);
    let mut comp = GpuCompositor::new().expect("a GPU");
    // The one that leaves holds its last frame at 2 s, the other its first at 1 s.
    for (time, seconds) in [(1.2, [0.6, 1.8, 0.2, 1.0]), (1.8, [1.2, 1.97, 0.4, 1.6])] {
        let frame = draw(&mut comp, &doc, time);
        for (y, seconds) in [20, 65, 110, 155].into_iter().zip(seconds) {
            tells(&frame, y, seconds);
        }
    }
}

#[test]
fn a_clip_stands_still_and_runs_back_with_bent_time() {
    let plain = document(vec![clip("clip", 0.0)]);
    let mut bent = plain.clone();
    bent.scenes[0].time_bend = Some(kino_schema::SceneBend {
        knots: vec![
            [1.0, 1.0, 1.0],
            [1.0, 1.0, 0.0],
            [2.0, 1.0, 0.0],
            [2.0, 1.0, -1.0],
        ],
        only: None,
        keep: Vec::new(),
        fitted: None,
    });
    let mut comp = GpuCompositor::new().expect("a GPU");
    for (time, content) in [(0.5, 0.5), (1.6, 1.0), (2.5, 0.5)] {
        let wanted = draw(&mut comp, &plain, content);
        assert!(draw(&mut comp, &bent, time) == wanted, "at {time} s");
    }
}
