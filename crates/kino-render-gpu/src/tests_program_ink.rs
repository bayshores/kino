//! Solid letters: they pile up by their ink, come to rest, and land on another layer. The scene is
//! 320 x 180 and the text's middle is 90 above its bottom.

use kino_schema::Document;

use crate::compositor::{GpuCompositor, RenderFrameOptions};
use crate::tests_programs::{draw, text_stage, text_stage_on};

/// Position, speed (x, y, spin) and turn of each letter.
fn letters(comp: &GpuCompositor) -> Vec<[f32; 6]> {
    let kept = comp.dots_now().into_iter().filter(|k| k[3] > 0.0);
    kept.map(|k| [k[0], k[1], k[4], k[5], k[14], k[10]])
        .collect()
}

fn after(doc: &Document, time: f64) -> (Vec<u8>, Vec<[f32; 6]>) {
    let mut comp = GpuCompositor::new().expect("a GPU");
    let frame = draw(&mut comp, doc, time).expect("draws");
    (frame, letters(&comp))
}

/// White in the columns from `x0` to `x1`; the ellipse letters land on is blue.
fn ink(frame: &[u8], x0: usize, x1: usize) -> f64 {
    let white = |(i, p): (usize, &[u8; 4])| {
        let inside = (x0..x1).contains(&(i % 320));
        if inside { f64::from(p[0]) / 255.0 } else { 0.0 }
    };
    let pixels = frame.as_chunks::<4>().0;
    pixels.iter().enumerate().map(white).sum()
}

const DROP: &str = "//! dots letters\n//! steps 4\n//! solid 1\n//! bounce 0.3\n//! walls -95 95\n\
    fn fly(d0: Dot) -> Dot { var d = d0; \
    if (d.age == 0.0) { d.pos = vec3f(d.pos.x * 0.7, d.pos.y - 40.0, 0.0); \
    d.vel = vec3f((d.pick.xy - 0.5) * vec2f(200.0, 80.0), 0.0); d.spin.z = (d.pick.z - 0.5) * 6.0; } \
    d.vel.y += 500.0 * dt; return d; }";

#[test]
fn twelve_letters_in_a_box_come_to_rest_beside_each_other() {
    let text = "PILETH\nJACKSO";
    let mut comp = GpuCompositor::new().expect("a GPU");
    let plain = draw(&mut comp, &text_stage(text, None), 1.0).expect("draws");
    let doc = text_stage(text, Some(DROP));
    let (heap, still) = after(&doc, 3.9);
    assert_eq!(still.len(), 12);
    let all = ink(&plain, 0, 320);
    // Turning keeps an area, so white that is gone lies under another letter or off the scene.
    let gone = 1.0 - ink(&heap, 0, 320) / all;
    assert!(gone < 0.05, "{gone} of the ink is hidden");
    let outside = ink(&heap, 0, 64) + ink(&heap, 256, 320);
    assert!(outside < 1.0, "{outside} pixels are outside the box");
    let turned = still.iter().filter(|l| l[5].abs() > 0.2).count();
    assert!(turned >= 3, "some lean: {still:?}");
    for letter in &still {
        // Asleep, or (chips round differently) creeping less than a pixel in a second.
        let speed = letter[2].hypot(letter[3]);
        assert!(speed < 1.0 && letter[4].abs() < 0.1, "at rest: {still:?}");
    }
}

#[test]
fn a_small_frame_uses_the_same_simulation() {
    let doc = text_stage("PILE UP", Some(DROP));
    let (_, whole) = after(&doc, 1.0);
    let mut comp = GpuCompositor::new().expect("a GPU");
    for width in [80, 320] {
        let opts = RenderFrameOptions {
            width: Some(width),
            height: Some(width * 9 / 16),
            ..RenderFrameOptions::default()
        };
        let scene = doc.scenes[0].id.as_str();
        (comp.render_frame_rgba(&doc, scene, 1.0, &opts, None)).expect("draws");
        // `dots_now` also holds that only one simulation is kept.
        assert_eq!(letters(&comp), whole, "{width} wide");
    }
}

#[test]
fn a_jump_to_either_side_goes_on_from_the_nearest_kept_moment() {
    let doc = text_stage("PILE UP", Some(DROP));
    let mut comp = GpuCompositor::new().expect("a GPU");
    draw(&mut comp, &doc, 2.0).expect("draws");
    let there = letters(&comp);
    for time in [0.55, 2.0] {
        draw(&mut comp, &doc, time).expect("draws");
        // A GPU without a clock counts none.
        let steps: u32 = comp.program_times().iter().map(|t| t.steps).sum();
        assert!(steps <= 6 * 4, "{steps} steps to {time}");
    }
    assert_eq!(letters(&comp), there);
}

/// Letters that rain on an ellipse that slides to the right under them.
fn on_a_rock() -> Document {
    let code = "//! dots letters\n//! steps 4\n//! solid on rock\n//! input rock\n//! bounce 0.2\n//! floor 400\n\
        fn fly(d0: Dot) -> Dot { var d = d0; if (d.age == 0.0) { d.pos.y -= 60.0; } d.vel.y += 500.0 * dt; return d; }";
    text_stage_on("RAIN ON", code, [110.0, 100.0, 100.0, 100.0], 30.0)
}

#[test]
fn letters_land_on_another_layer_and_a_jump_shows_the_same_frame() {
    let doc = on_a_rock();
    let mut played = GpuCompositor::new().expect("a GPU");
    let mut last = Vec::new();
    for i in 0..=12 {
        last = draw(&mut played, &doc, f64::from(i) * 0.1).expect("draws");
    }
    let (there, now) = after(&doc, 1.2);
    let bits = |all: &[[f32; 6]]| all.iter().map(|l| l.map(f32::to_bits)).collect::<Vec<_>>();
    assert!(last == there, "a jump draws another picture");
    assert!(bits(&letters(&played)) == bits(&now), "to the last bit");
    // The ellipse's middle started 160, 150 and went 36 to the right; the text's middle is 160, 90.
    let mut held = 0;
    for l in &now {
        let far = (l[0] - 36.0).hypot(l[1] - 60.0);
        assert!(far > 50.0, "a letter is in the ellipse: {now:?}");
        held += usize::from(far < 75.0 && l[1] < 40.0);
    }
    assert!(held >= 1, "it holds letters up: {now:?}");
    assert!(
        now.iter().any(|l| l[1] > 100.0),
        "others fall past: {now:?}"
    );
}

#[test]
fn letters_that_start_inside_each_other_part_and_are_not_thrown_away() {
    let code = "//! dots letters\n//! steps 4\n//! solid 1\n//! floor 400\n//! walls open\n\
        fn fly(d0: Dot) -> Dot { var d = d0; if (d.age == 0.0) { \
        d.pos = vec3f((d.pick.xy - 0.5) * 10.0, 0.0); d.turn.z = (d.pick.z - 0.5) * 3.0; } return d; }";
    for text in ["GO", "COOK"] {
        let (_, now) = after(&text_stage(text, Some(code)), 0.5);
        for (i, a) in now.iter().enumerate() {
            assert!(a[0].hypot(a[1]) < 60.0, "{text}: thrown away: {now:?}");
            for b in &now[..i] {
                let apart = (a[0] - b[0]).hypot(a[1] - b[1]);
                assert!(apart > 20.0, "{text}: still crossed: {now:?}");
            }
        }
    }
}

#[test]
fn a_phrase_is_one_body_and_grows_with_the_size_fly_gives_it() {
    let fall = |units: &str, size: &str| {
        let code = format!(
            "//! dots {units}\n//! steps 4\n//! solid 1\n//! floor 80\n//! walls open\n\
             fn fly(d0: Dot) -> Dot {{ var d = d0; {size} d.vel.y += 500.0 * dt; return d; }}"
        );
        after(&text_stage("TO THE\nMOON", Some(&code)), 1.6)
    };
    // How far the lowest white is under the text's middle, and how high all of it stands.
    let stands = |frame: &[u8]| {
        let white = |y: &usize| (0..320).any(|x| frame[(y * 320 + x) * 4] > 128);
        let rows: Vec<usize> = (0..180).filter(white).collect();
        let (top, low) = (rows[0] as f64, rows[rows.len() - 1] as f64 + 1.0);
        (low - 90.0, low - top)
    };
    let (_, lines) = fall("lines", "");
    assert_eq!(lines.len(), 2, "one body a line");
    let (frame, whole) = fall("text", "");
    assert_eq!(whole.len(), 1, "one body for both lines");
    let (low, tall) = stands(&frame);
    assert!((low - 80.0).abs() < 3.0, "it stands on the floor: {low}");
    // Half as large it still stands there, so its solid shrank with the picture.
    let half = "d.size = d.wide.x * mix(1.0, 0.5, min(d.age, 1.0));";
    let (frame, _) = fall("text", half);
    let (small_low, small_tall) = stands(&frame);
    assert!((small_low - 80.0).abs() < 3.0, "on the floor: {small_low}");
    assert!(
        (small_tall / tall - 0.5).abs() < 0.05,
        "{small_tall} of {tall}"
    );
}
