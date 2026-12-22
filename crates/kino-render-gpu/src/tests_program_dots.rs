//! Dots that remember (`fn fly`): where they go, that they meet and pile up, and that a frame is the
//! same however it is reached. The stage is 320 x 180 with a 120 x 80 card whose middle is at
//! 100, 80, so the bottom of the scene is 100 below the card's middle.

use kino_schema::Document;

use crate::compositor::GpuCompositor;
use crate::program_gpu::check_count;
use crate::tests_programs::{draw, stage, text_stage};

/// One dot as the GPU keeps it.
#[derive(Debug, Clone, Copy)]
struct Kept {
    pos: [f32; 2],
    vel: [f32; 2],
    turn: f32,
    age: f32,
    half: [f32; 2],
}

/// The dots at `time`, straight from an empty start.
fn dots_at(doc: &Document, time: f64) -> Vec<Kept> {
    let mut comp = GpuCompositor::new().expect("a GPU");
    draw(&mut comp, doc, time).expect("draws");
    let dots = comp.dots_now().into_iter().map(|k| Kept {
        pos: [k[0], k[1]],
        age: k[3],
        vel: [k[4], k[5]],
        turn: k[10],
        half: [k[7] * k[24] * 0.5, k[7] * k[25] * 0.5],
    });
    dots.filter(|d| d.age > 0.0).collect()
}

/// How far two boxes reach into each other, as a share of the thinner one.
fn overlap(a: &Kept, b: &Kept) -> f32 {
    let mut least = f32::MAX;
    for turn in [a.turn, b.turn] {
        for axis in [[turn.cos(), turn.sin()], [-turn.sin(), turn.cos()]] {
            let reach = |d: &Kept| {
                let (s, c) = d.turn.sin_cos();
                d.half[0] * (c * axis[0] + s * axis[1]).abs()
                    + d.half[1] * (c * axis[1] - s * axis[0]).abs()
            };
            let gap = (a.pos[0] - b.pos[0]) * axis[0] + (a.pos[1] - b.pos[1]) * axis[1];
            least = least.min(reach(a) + reach(b) - gap.abs());
        }
    }
    let thin = |d: &Kept| 2.0 * d.half[0].min(d.half[1]);
    least / thin(a).min(thin(b))
}

/// The worst and the mean overlap of the dots that touch.
fn overlaps(dots: &[Kept], of: impl Fn(&Kept, &Kept) -> f32) -> (f32, f32) {
    let mut all = Vec::new();
    for (i, a) in dots.iter().enumerate() {
        all.extend(dots[..i].iter().map(|b| of(a, b)).filter(|o| *o > 0.0));
    }
    let worst = all.iter().copied().fold(0.0, f32::max);
    (worst, all.iter().sum::<f32>() / all.len().max(1) as f32)
}

#[test]
fn a_thrown_dot_lands_where_the_formula_says() {
    let code = "//! dots 4\n//! steps 4\nfn fly(d0: Dot) -> Dot { var d = d0; \
        if (d.age == 0.0) { d.pos = vec3f(0.0); d.vel = vec3f(60.0, -90.0, 0.0); d.spin.z = 2.0; } \
        d.vel.y += 200.0 * dt; return d; }";
    // The first tick is at 0 s, so one second is 61 ticks of 4 steps.
    let (steps, dt) = (244.0_f32, 1.0 / 240.0_f32);
    let t = steps * dt;
    let dot = dots_at(&stage(code, &[]), 1.0)[0];
    assert!((dot.age - t).abs() < 1e-3, "age {}", dot.age);
    assert!((dot.pos[0] - 60.0 * t).abs() < 0.01, "x {}", dot.pos[0]);
    let y = -90.0 * t + 100.0 * t * (t + dt);
    assert!((dot.pos[1] - y).abs() < 0.01, "y {} not {y}", dot.pos[1]);
    assert!((dot.turn - 2.0 * t).abs() < 1e-3, "turned {}", dot.turn);

    // A floor under it gives back the share of its speed that `bounce` says.
    let bouncing = format!("//! floor 50\n//! bounce 0.5\n{code}").replace("dots 4", "dots 1000");
    let before = dots_at(&stage(&bouncing, &[]), 1.0);
    assert!(before.iter().all(|d| d.pos[1] < 50.0), "nothing sinks");
    let fast = before.iter().map(|d| d.vel[1]).fold(f32::MAX, f32::min);
    // It meets the floor at about 1.28 s, going 166 down, and leaves it at half of that.
    let after = dots_at(&stage(&bouncing, &[]), 1.4);
    let up = after.iter().map(|d| d.vel[1]).fold(f32::MAX, f32::min);
    assert!(fast > 0.0, "still falling at 1 s: {fast}");
    assert!((-66.0..-50.0).contains(&up), "83 up, slowed since: {up}");
}

const BOX_OF_SAND: &str = "//! dots 260\n//! steps 4\n//! solid 1\n//! floor 60\n//! walls -50 50\n\
    fn fly(d0: Dot) -> Dot { var d = d0; if (d.age == 0.0) { d.pos.x *= 0.75; d.size = 7.0; d.stretch = vec2f(1.0); d.round = 1.0; } \
    d.vel.y += 500.0 * dt; return d; }";

#[test]
fn dots_in_a_box_pile_up_without_sinking_into_each_other() {
    let dots = dots_at(&stage(BOX_OF_SAND, &[]), 3.0);
    assert!(dots.len() >= 200, "{} dots", dots.len());
    for d in &dots {
        assert!(d.pos[1] <= 60.0 - 3.5 + 0.01, "{d:?} is under the floor");
        assert!(d.pos[0].abs() <= 50.0 - 3.5 + 0.01, "{d:?} is in a wall");
    }
    let (worst, mean) = overlaps(&dots, |a, b| {
        let far = (a.pos[0] - b.pos[0]).hypot(a.pos[1] - b.pos[1]);
        1.0 - far / 7.0
    });
    assert!(worst < 0.3 && mean < 0.08, "overlap {worst}, mean {mean}");
    // 260 dots of 38 square units need 100 high at best packing, so they stand in a heap.
    let top = dots.iter().map(|d| d.pos[1]).fold(f32::MAX, f32::min);
    assert!(
        (-90.0..-20.0).contains(&top),
        "the heap is {} high",
        60.0 - top
    );
    let calm = dots.iter().filter(|d| d.vel[0].hypot(d.vel[1]) < 15.0);
    assert!(calm.count() * 10 >= dots.len() * 9, "most lie still");
}

#[test]
fn dots_that_meet_are_the_same_however_a_frame_is_reached() {
    let crowd = "//! dots 900\n//! rate 30\n//! solid 0.9\n//! bounce 0.4\nfn fly(d0: Dot) -> Dot { var d = d0; \
        if (d.age == 0.0) { d.size = 3.0; d.vel = vec3f(curl(d.home * 4.0) * 90.0, 0.0); } \
        let c = crowd(d, 12.0); d.vel += (c.vel - d.vel) * 2.0 * dt + (c.pos - d.pos) * dt + c.push * 60.0 * dt; \
        d.vel.y += 120.0 * dt; if (d.age > 1.5 && d.pick.x < 0.2) { d.age = 0.0; } return d; }";
    let doc = stage(crowd, &[]);
    let mut played = GpuCompositor::new().expect("a GPU");
    let mut last = Vec::new();
    for i in 0..=20 {
        last = draw(&mut played, &doc, f64::from(i) * 0.1).expect("draws");
    }
    let mut jumped = GpuCompositor::new().expect("a GPU");
    let there = draw(&mut jumped, &doc, 2.0).expect("draws");
    assert!(last == there, "a jump draws another picture");
    draw(&mut played, &doc, 0.4).expect("draws");
    let back = draw(&mut played, &doc, 2.0).expect("draws");
    assert!(back == there, "going back and forth draws another picture");
    let bits = |comp: &GpuCompositor| -> Vec<_> {
        comp.dots_now()
            .iter()
            .map(|d| d.map(f32::to_bits))
            .collect()
    };
    assert!(bits(&played) == bits(&jumped), "to the last bit");
}

#[test]
fn letters_fall_and_pile_up() {
    let code = "//! dots letters\n//! steps 4\n//! solid 1\n//! walls -55 55\nfn fly(d0: Dot) -> Dot { var d = d0; \
        if (d.age == 0.0) { d.pos.x = (d.pick.y - 0.5) * 60.0; d.vel = vec3f((d.pick.xy - 0.5) * vec2f(160.0, 60.0), 0.0); d.spin.z = (d.pick.z - 0.5) * 5.0; } \
        d.vel.y += 500.0 * dt; return d; }";
    let letters = dots_at(&text_stage("PILE\nTHEM", Some(code)), 3.5);
    assert_eq!(letters.len(), 8);
    // The scene ends 90 below the middle of the text.
    let bottom =
        |d: &Kept| d.pos[1] + (d.half[0] * d.turn.sin()).abs() + (d.half[1] * d.turn.cos()).abs();
    let low = letters.iter().map(bottom).fold(f32::MIN, f32::max);
    assert!(
        (88.0..90.1).contains(&low),
        "the lowest one stands at {low}"
    );
    let above = letters.iter().filter(|d| bottom(d) < 80.0).count();
    assert!(above >= 2, "some lie on others: {letters:#?}");
    let (worst, _) = overlaps(&letters, overlap);
    assert!(worst < 0.15, "overlap {worst}: {letters:#?}");
}

#[test]
fn a_liquid_carries_dots_and_copies_share_their_memory() {
    let code = "//! dots 100\n//! spill\n//! copies 2\nfn force(uv: vec2f) -> vec2f { return vec2f(400.0, 0.0); }\n\
        fn fly(d0: Dot) -> Dot { var d = d0; d.vel = vec3f(stream(uv_of(d.pos)), 0.0); d.mem.x += dt; return d; }\n\
        fn scatter(d0: Dot) -> Dot { var d = d0; d.image = 0.0; d.pos.y += copy * 90.0; \
        d.color = vec4f(0.0, step(0.3, d.mem.x), copy, 1.0); return d; }";
    let doc = stage(code, &[]);
    let mut comp = GpuCompositor::new().expect("a GPU");
    let frame = draw(&mut comp, &doc, 0.5).expect("draws");
    let dots = comp.dots_now();
    let moved: Vec<_> = dots
        .iter()
        .filter(|d| d[3] > 0.0)
        .map(|d| d[0] - (d[28] - 0.5) * 120.0)
        .collect();
    let mean = moved.iter().sum::<f32>() / moved.len() as f32;
    assert!(mean > 15.0, "the liquid took them {mean} to the right");
    let count = |blue: u8| {
        let shown = |p: &&[u8; 4]| p[1] > 200 && p[2].abs_diff(blue) < 40;
        frame.as_chunks::<4>().0.iter().filter(shown).count()
    };
    let (first, second) = (count(0), count(255));
    assert!(
        first > 2_000 && second > 2_000,
        "both copies show: {first}, {second}"
    );
}

#[test]
fn too_many_dots_that_look_at_each_other_are_refused() {
    let program = |head| {
        let code = format!("//! dots letters\n{head}\nfn fly(d: Dot) -> Dot {{ return d; }}");
        kino_program::compile(&code).expect("compiles")
    };
    assert!(check_count(&program(""), 200_000).is_ok());
    assert!(check_count(&program("//! solid 1"), 60_000).is_ok());
    let error = check_count(&program("//! solid 1"), 60_001).expect_err("too many");
    assert!(error.to_string().contains("at most 60000"), "{error}");
}
