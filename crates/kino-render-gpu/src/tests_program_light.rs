//! Sun, shadows, focus and shutter of programs in 3D, on a 320 x 180 stage.

use kino_schema::{Document, Paint};

use crate::compositor::{GpuCompositor, RenderFrameOptions};
use crate::tests_programs::{apart, at, draw, ink, stage, text_stage};

fn on_white(mut doc: Document) -> Document {
    doc.scenes[0].background = Paint::solid("#ffffff");
    doc
}

fn picture(doc: &Document) -> Vec<u8> {
    let mut comp = GpuCompositor::new().expect("a GPU");
    draw(&mut comp, doc, 1.0).expect("draws")
}

/// How much neighboring pixels differ: less when edges are soft.
fn edges(frame: &[u8]) -> f64 {
    let pixels = frame.as_chunks::<4>().0;
    let steps = pixels.iter().zip(&pixels[1..]);
    steps.map(|(a, b)| f64::from(a[0].abs_diff(b[0]))).sum()
}

#[test]
fn a_letter_casts_the_shape_of_its_ink_on_the_plane() {
    let still = "fn scatter(d0: Dot) -> Dot { var d = d0; return d; }";
    let ink_of_o = ink(&picture(&text_stage(
        "O",
        Some(&format!("//! dots letters\n{still}")),
    )));
    let lifted = "//! dots letters\n//! sun -1 0 1\n//! shadow 0.5\n\
        fn scatter(d0: Dot) -> Dot { var d = d0; d.pos.z = 60.0; return d; }";
    let frame = picture(&on_white(text_stage("O", Some(lifted))));
    // The white letter does not show on white, its shadow lies 60 to the right.
    let dark = f64::from(320 * 180) - ink(&frame);
    let share = dark / (0.5 * ink_of_o);
    assert!((share - 1.0).abs() < 0.06, "{share} of the letter's ink");
}

#[test]
fn shadows_leave_a_flat_or_tilted_layer_alone_and_fall_on_what_is_under_the_dots() {
    let flat =
        "//! dots 4000\n//! sun -0.5 -0.6 1\n//! shadow 1\nfn scatter(d: Dot) -> Dot { return d; }";
    let mut comp = GpuCompositor::new().expect("a GPU");
    for angle in [0.0, -60.0, 60.0] {
        let mut doc = stage(flat, &[]);
        let card = &mut doc.scenes[0].layers[1];
        (card.rotate_y, card.perspective) = (Some(angle), Some(160.0));
        let with = draw(&mut comp, &doc, 0.5).expect("draws");
        doc.scenes[0].layers[1].animations.clear();
        let without = draw(&mut comp, &doc, 0.5).expect("draws");
        let off = apart(&with, &without);
        assert!(off < 0.6, "{angle}: {off}");
    }
    // One gray dot over its own layer, which stays.
    let kept = "//! dots 24\n//! keep layer\n//! sun -1 0 1\n//! shadow 0.5\n\
        fn scatter(d0: Dot) -> Dot { var d = d0; d.fade = select(0.0, 1.0, d.index < 0.5); \
        d.image = 0.0; d.color = vec4f(0.5, 0.5, 0.5, 1.0); \
        d.pos = vec3f(-30.0, 0.0, 30.0); d.size = 24.0; return d; }";
    let frame = picture(&stage(kept, &[]));
    let [red, green, _] = at(&frame, 100, 80);
    assert!(
        (110..=145).contains(&red) && green < 5,
        "half dark: {red} {green}"
    );
    assert_eq!(at(&frame, 140, 80)[0], 255, "lit beside it");
}

#[test]
fn balls_are_round_to_the_light_and_to_each_other() {
    let code = "//! dots 24\n//! ball 0.9\n//! sun -1 0 1\n\
        fn scatter(d0: Dot) -> Dot { var d = d0; d.fade = select(0.0, 1.0, d.index < 1.5); \
        d.image = 0.0; d.round = 1.0; d.size = 60.0; d.pos = vec3f(d.index * 30.0 - 15.0, 0.0, 0.0); \
        d.color = vec4f(1.0 - d.index, d.index, 0.0, 1.0); return d; }";
    let frame = picture(&stage(code, &[]));
    let (left, right) = (at(&frame, 95, 80), at(&frame, 106, 80));
    assert!(
        left[0] > left[1] && right[1] > right[0],
        "they meet halfway: {left:?} {right:?}"
    );
    let far = at(&frame, 138, 80);
    let near = at(&frame, 108, 80);
    assert!(
        near[1] > far[1] + 60,
        "the sun is on the left: {near:?} {far:?}"
    );
}

#[test]
fn what_is_in_focus_and_still_is_drawn_as_without_the_lines() {
    for (blend, alpha) in [("", 1.0), ("", 0.4), ("//! blend add\n", 0.4)] {
        let code = |lines: &str| {
            format!(
                "//! dots 24\n{blend}{lines}fn scatter(d0: Dot) -> Dot {{ var d = d0; d.image = 0.0; \
                 d.color = vec4f(0.2, 0.5, 0.7, {alpha}); d.size *= 1.4; d.turn.z = d.index; return d; }}"
            )
        };
        let plain = picture(&stage(&code(""), &[]));
        let lines = picture(&stage(&code("//! focus 0 1\n//! shutter 180\n"), &[]));
        let off = apart(&plain, &lines);
        assert!(off < 0.05, "{blend}{alpha}: {off}");
    }
}

#[test]
fn focus_softens_what_is_away_from_it_and_a_param_moves_it() {
    let code = |z: f32, place: f32| {
        format!(
            "//! dots letters\n//! focus 0 1\n//! param focus -900..900 = {z}\n\
             fn scatter(d0: Dot) -> Dot {{ var d = d0; d.pos.z = {place:?}; return d; }}"
        )
    };
    for place in [-300.0, 60.0] {
        let sharp = picture(&text_stage("KINO", Some(&code(place, place))));
        let soft = picture(&text_stage("KINO", Some(&code(-place, place))));
        let light = ink(&soft) / ink(&sharp);
        assert!(
            (light - 1.0).abs() < 0.04,
            "{place}: blur keeps the light, {light}"
        );
        let left = edges(&soft) / edges(&sharp);
        assert!(left < 0.85, "{place}: {left} of the edges left");
    }
}

#[test]
fn a_shutter_smears_what_moves_and_never_twice() {
    let code = |line: &str| {
        format!(
            "//! dots letters\n{line}fn scatter(d0: Dot) -> Dot {{ var d = d0; \
             d.pos.x += (time - 1.0) * 600.0 + 100.0; return d; }}"
        )
    };
    let sharp = picture(&text_stage("I", Some(&code(""))));
    let doc = text_stage("I", Some(&code("//! shutter 180\n")));
    let smeared = picture(&doc);
    let light = ink(&smeared) / ink(&sharp);
    assert!((light - 1.0).abs() < 0.03, "{light}");
    assert!(edges(&smeared) < 0.8 * edges(&sharp), "it smears");
    // The scene's own shutter blurs time already: the line then only fills in between its draws.
    let opts = RenderFrameOptions {
        width: Some(320),
        height: Some(180),
        shutter_samples: 16,
        shutter_angle: Some(180.0),
        ..RenderFrameOptions::default()
    };
    let mut comp = GpuCompositor::new().expect("a GPU");
    let mut sampled = |doc: &Document| {
        comp.render_frame_rgba(doc, "s", 1.0, &opts, None)
            .expect("draws")
    };
    let both = sampled(&doc);
    let off = apart(&both, &sampled(&text_stage("I", Some(&code("")))));
    assert!(off < 0.1 * apart(&both, &sharp), "{off}");
}

#[test]
fn a_lit_frame_is_the_same_however_it_is_reached() {
    let code = "//! dots 400\n//! ball\n//! sun -0.6 -0.5 1\n//! shadow 0.7\n//! focus 20 0.8\n//! shutter 180\n\
        fn fly(d0: Dot) -> Dot { var d = d0; d.round = 1.0; \
        if (d.age == 0.0) { d.vel = vec3f((d.pick.xy - 0.5) * 200.0, d.pick.z * 80.0); } \
        d.vel.y += 90.0 * dt; return d; }";
    let doc = stage(code, &[]);
    let mut played = GpuCompositor::new().expect("a GPU");
    let mut last = Vec::new();
    for i in 0..=10 {
        last = draw(&mut played, &doc, f64::from(i) / 10.0).expect("draws");
    }
    assert!(ink(&last) > 100.0);
    assert!(
        last == picture(&doc),
        "played and jumped to are one picture"
    );
}
