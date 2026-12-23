//! Drawn places with depth (`fn solid`): the camera looks into them, and layers stand in them.

use std::collections::BTreeMap;

use kino_anim::{RenderTreeOptions, build_render_tree, create_program_animation};
use kino_schema::{
    Animation, CameraSpec, Document, Layer, LayerType, Paint, StandSpec, create_document,
    create_layer_with_id, create_scene_with_id,
};

use crate::compositor::GpuCompositor;
use crate::compositor::shutter::shutter_reach;
use crate::tests_programs::{at, draw};

fn card(id: &str, fill: &str, [x, y, z, width, height]: [f64; 5]) -> Layer {
    let mut layer = create_layer_with_id(LayerType::Rectangle, id);
    (layer.x, layer.y, layer.z) = (x, y, z);
    (layer.width, layer.height) = (width, height);
    layer.fill = Paint::solid(fill);
    layer
}

/// A small layer that draws `code` over the whole frame.
fn place(code: &str) -> Layer {
    let mut layer = card("place", "#ff00ff", [10.0, 10.0, 0.0, 30.0, 30.0]);
    let made = create_program_animation(code, BTreeMap::new(), &layer, 4.0, "fx", &BTreeMap::new());
    layer.animations = vec![Animation::Effect(made.expect("the program's settings"))];
    layer
}

/// A scene seen by a camera that is moved aside and turned.
fn room([x, y, z, pan, tilt]: [f64; 5], layers: Vec<Layer>) -> Document {
    let mut camera = create_layer_with_id(LayerType::Camera, "eye");
    camera.camera = Some(CameraSpec {
        fov_deg: 50.0,
        pan_deg: pan,
        tilt_deg: tilt,
        ..CameraSpec::default()
    });
    (camera.x, camera.y, camera.z) = (x, y, z);
    let mut scene = create_scene_with_id("s");
    (scene.width, scene.height, scene.duration) = (320.0, 180.0, 4.0);
    scene.background = Paint::solid("#000000");
    scene.layers = vec![camera];
    scene.layers.extend(layers);
    let mut doc = create_document();
    doc.scenes = vec![scene];
    doc
}

fn picture(doc: &Document) -> Vec<u8> {
    let mut comp = GpuCompositor::new().expect("a GPU");
    draw(&mut comp, doc, 1.0).expect("draws")
}

const PLAIN: &str = "fn look(s: Spot) -> vec4f { return vec4f(s.color, 1.0); }\n";

#[test]
fn a_camera_sees_a_drawn_place_where_it_sees_a_layer() {
    let eye = [40.0, -25.0, 60.0, 14.0, -9.0];
    let board = card("board", "#00ff00", [120.0, 50.0, 90.0, 120.0, 70.0]);
    let layer = picture(&room(eye, vec![board]));
    let same = format!(
        "{PLAIN}fn skin(p: vec3f, n: vec3f) -> vec4f {{ return vec4f(0.0, 1.0, 0.0, 0.0); }}\n\
         fn solid(p: vec3f) -> f32 {{ return block(p - vec3f(180.0, 85.0, 90.0), vec3f(60.0, 35.0, 0.2), 0.0); }}"
    );
    let drawn = picture(&room(eye, vec![place(&same)]));
    let pairs = || {
        layer
            .as_chunks::<4>()
            .0
            .iter()
            .zip(drawn.as_chunks::<4>().0)
    };
    let shown = pairs().filter(|(a, _)| a[1] > 128).count();
    let off = pairs().filter(|(a, b)| a[1].abs_diff(b[1]) > 100).count();
    assert!(shown > 2_000 && off < 30, "{off} of {shown} pixels differ");
}

#[test]
fn a_lens_blurs_a_drawn_place_by_distance_as_much_as_it_blurs_a_layer() {
    // A wall that ends in the middle of the frame, and nothing beside it.
    let seen = |wall: Layer, focus: f64| {
        let mut doc = room([0.0; 5], vec![wall]);
        let camera = &mut doc.scenes[0].layers[0].camera;
        let lens = camera.as_mut().expect("the camera");
        (lens.focus_distance, lens.aperture_fstop, lens.dof_strength) = (focus, 1.4, 1.0);
        picture(&doc)
    };
    let layer = |z: f64| card("board", "#ffffff", [-2000.0, -2000.0, z, 2160.0, 4000.0]);
    let drawn = |z: f64| {
        place(&format!(
            "{PLAIN}fn skin(p: vec3f, n: vec3f) -> vec4f {{ return vec4f(1.0, 1.0, 1.0, 0.0); }}\n\
             fn sky(dir: vec3f) -> vec4f {{ return vec4f(0.0, 0.0, 0.0, 1.0); }}\n\
             fn solid(p: vec3f) -> f32 {{ return block(p - vec3f(-840.0, 90.0, {z:.1}), vec3f(1000.0, 2000.0, 0.5), 0.0); }}"
        ))
    };
    let soft = |frame: &[u8]| {
        let gray = |x: &u32| (26..230).contains(&at(frame, *x, 90)[0]);
        (0..320).filter(gray).count()
    };
    for (z, focus) in [(0.0, 300.0), (300.0, 0.0)] {
        let (flat, deep) = (soft(&seen(layer(z), focus)), soft(&seen(drawn(z), focus)));
        assert!(flat > 6, "the layer is blurred: {flat}");
        assert!(
            deep.abs_diff(flat) * 3 <= flat,
            "z {z}: {deep} against {flat}"
        );
    }
    let sharp = soft(&seen(drawn(300.0), 300.0));
    assert!(sharp <= 2, "in focus: {sharp}");
}

#[test]
fn a_blurred_edge_in_a_place_hides_a_sharp_layer_softly() {
    // A dark wall close to the eye covers the left half, a white board far behind it is in focus.
    let wall = format!(
        "{PLAIN}fn skin(p: vec3f, n: vec3f) -> vec4f {{ return vec4f(0.0, 0.0, 0.0, 0.0); }}\n\
         fn sun() -> vec3f {{ return vec3f(1.0, 0.0, -0.1); }}\n\
         fn solid(p: vec3f) -> f32 {{ return block(p - vec3f(-840.0, 90.0, 0.0), vec3f(1000.0, 2000.0, 0.5), 0.0); }}"
    );
    let board = card(
        "board",
        "#ffffff",
        [-2000.0, -2000.0, 300.0, 4500.0, 4000.0],
    );
    let mut doc = room([0.0; 5], vec![place(&wall), board]);
    let row = |doc: &Document| -> Vec<u8> {
        let frame = picture(doc);
        (0..320).map(|x| at(&frame, x, 90)[0]).collect()
    };
    let gray = |row: &[u8]| row.iter().filter(|v| (26..230).contains(*v)).count();
    let sharp = row(&doc);
    assert!(gray(&sharp) <= 2, "no lens: {sharp:?}");
    let lens = doc.scenes[0].layers[0].camera.as_mut().expect("the camera");
    (lens.focus_distance, lens.aperture_fstop, lens.dof_strength) = (300.0, 1.4, 1.0);
    let soft = row(&doc);
    assert!(gray(&soft) > 12, "with it: {soft:?}");
    assert!(soft[100] < 20 && soft[220] > 235, "{soft:?}");
    let jump = soft.windows(2).map(|p| p[0].abs_diff(p[1])).max();
    assert!(jump < Some(60), "no hard cut: {soft:?}");
}

#[test]
fn what_is_nearer_in_a_place_hides_a_layer_and_a_flat_title_stays_on_top() {
    // One ball in front of the board and one behind it.
    let balls = format!(
        "{PLAIN}fn skin(p: vec3f, n: vec3f) -> vec4f {{ return vec4f(0.0, 0.0, 1.0, 0.0); }}\n\
         fn sky(dir: vec3f) -> vec4f {{ return vec4f(1.0, 0.0, 0.0, 1.0); }}\n\
         fn solid(p: vec3f) -> f32 {{ return min(ball(p - vec3f(130.0, 90.0, -60.0), 18.0), ball(p - vec3f(190.0, 90.0, 60.0), 18.0)); }}"
    );
    let board = card("board", "#00ff00", [80.0, 40.0, 0.0, 160.0, 100.0]);
    let mut title = card("title", "#ffffff", [110.0, 85.0, 0.0, 10.0, 10.0]);
    title.flat = true;
    // The board is listed under the place: it stands in it all the same.
    let frame = picture(&room([0.0; 5], vec![board, place(&balls), title]));
    assert_eq!(at(&frame, 20, 20), [255, 0, 0], "sky");
    assert_eq!(at(&frame, 125, 90), [0, 0, 255], "the near ball");
    let [r, g, b] = at(&frame, 190, 90);
    assert!(g > 200 && r == 0 && b == 0, "the far ball is hidden");
    assert_eq!(at(&frame, 114, 90), [255, 255, 255], "the title");
}

#[test]
fn a_layer_standing_in_a_place_shades_it_and_shows_in_its_mirrors() {
    let floor = |shine: &str| {
        format!(
            "//! sun -1 -1 0\nfn solid(p: vec3f) -> f32 {{ return 140.0 - p.y; }}\n\
             fn skin(p: vec3f, n: vec3f) -> vec4f {{ return vec4f(0.8, 0.8, 0.8, {shine}); }}"
        )
    };
    let mut figure = card("figure", "#ff0000", [120.0, 80.0, 20.0, 40.0, 60.0]);
    // It faces the sun, which stands to the left.
    figure.rotate_y = Some(60.0);
    let eye = [0.0, -40.0, 0.0, 0.0, -14.0];
    let seen = |shine: &str, stands: bool| {
        let mut figure = figure.clone();
        figure.stand = stands.then(|| StandSpec::new("place"));
        picture(&room(eye, vec![place(&floor(shine)), figure]))
    };
    let (bare, shaded) = (seen("0.0", false), seen("0.0", true));
    let darker = |x, y| i32::from(at(&bare, x, y)[1]) - i32::from(at(&shaded, x, y)[1]);
    let spots: Vec<_> = (0..180)
        .flat_map(|y| (0..320).map(move |x| (x, y)))
        .collect();
    let dark: Vec<_> = spots.iter().filter(|(x, y)| darker(*x, *y) > 40).collect();
    assert!(dark.len() > 300, "a shadow of {} pixels", dark.len());
    let middle = dark.iter().map(|(x, _)| x).sum::<u32>() / dark.len() as u32;
    assert!(middle > 150, "it falls away from the sun: {middle}");
    let red = |frame: &[u8]| {
        spots
            .iter()
            .filter(|(x, y)| {
                let [r, g, _] = at(frame, *x, *y);
                r > 90 && g < r / 2
            })
            .count()
    };
    let (plain, mirrored) = (red(&seen("1.0", false)), red(&seen("1.0", true)));
    assert!(
        mirrored > plain + 500,
        "{plain} red pixels, then {mirrored}"
    );
}

#[test]
fn a_layer_takes_the_shade_and_the_haze_of_its_place() {
    // A roof keeps the sun off the right half of the board; the sky, and so the haze, is blue.
    let shed = format!(
        "//! sun 0 -1 0\n//! haze 900\n{PLAIN}fn sky(dir: vec3f) -> vec4f {{ return vec4f(0.0, 0.0, 1.0, 1.0); }}\n\
         fn solid(p: vec3f) -> f32 {{ return block(p - vec3f(240.0, -60.0, 0.0), vec3f(80.0, 4.0, 400.0), 0.0); }}"
    );
    let look = |z: f64| {
        let board = card("board", "#ff0000", [80.0, 40.0, z, 160.0, 100.0]);
        picture(&room([0.0; 5], vec![place(&shed), board]))
    };
    let near = look(0.0);
    let (sunny, shaded) = (at(&near, 100, 90), at(&near, 220, 90));
    assert!(
        sunny[0] > shaded[0] + 80,
        "{sunny:?} in the sun, {shaded:?} not"
    );
    let far = at(&look(400.0), 130, 90);
    assert!(far[2] > sunny[2] + 60, "{far:?} far away, {sunny:?} near");
}

#[test]
fn a_camera_that_flies_smears_a_layer_and_a_place_while_the_shutter_is_open() {
    let post = format!(
        "{PLAIN}fn solid(p: vec3f) -> f32 {{ return block(p - vec3f(180.0, 90.0, 0.0), vec3f(20.0, 60.0, 1.0), 0.0); }}"
    );
    let board = card("board", "#c7c7c7", [160.0, 30.0, 0.0, 40.0, 120.0]);
    for subject in [board, place(&post)] {
        let mut doc = room([0.0; 5], vec![subject]);
        // Half a turn of the shutter covers about 24 px of this pan.
        let pan = serde_json::json!({
            "id": "pan", "name": "Pan", "kind": "custom", "start": 0.0, "duration": 1.0,
            "easing": "linear", "from": { "panDeg": -14.0 }, "to": { "panDeg": 28.0 },
        });
        doc.scenes[0].layers[0].animations = vec![serde_json::from_value(pan).expect("a move")];
        let soft = |doc: &Document| {
            let mut comp = GpuCompositor::new().expect("a GPU");
            let options = crate::compositor::RenderFrameOptions {
                shutter_samples: 0,
                shutter_angle: Some(180.0),
                fps: 2.0,
                ..Default::default()
            };
            let frame = comp
                .render_frame_rgba(doc, "s", 0.5, &options, None)
                .expect("draws");
            (0..320)
                .filter(|x| (20..180).contains(&at(&frame, *x, 90)[0]))
                .count()
        };
        let smeared = soft(&doc);
        assert!(smeared > 10, "{smeared} half-lit pixels on the row");
    }
}

#[test]
fn a_floor_counts_for_the_shutter_by_what_the_camera_sees_of_it() {
    // The camera runs low over a floor whose corners are behind it or far beside the frame.
    let mut floor = card("floor", "#c7c7c7", [-3840.0, -3880.0, 0.0, 8000.0, 8000.0]);
    floor.rotate_x = Some(90.0);
    let far = |z: f64| {
        let doc = room([0.0, 0.0, z, 0.0, 0.0], vec![floor.clone()]);
        build_render_tree(&doc, "s", 0.5, &RenderTreeOptions::default()).expect("a tree")
    };
    let reach = shutter_reach(&far(0.0), &far(60.0));
    assert!(reach > 40.0, "only {reach} px");
    assert!(shutter_reach(&far(0.0), &far(0.0)) < 0.001);
}

#[test]
fn the_ground_of_a_drawn_place_is_found_under_the_camera_and_not_on_the_roof() {
    let hall = format!(
        "{PLAIN}fn solid(p: vec3f) -> f32 {{ let hill = 150.0 - 0.2 * p.x - p.y; return min(hill * 0.9, block(p - vec3f(100.0, -200.0, 0.0), vec3f(400.0, 10.0, 400.0), 0.0)); }}"
    );
    let doc = room([0.0; 5], vec![place(&hall)]);
    let mut comp = GpuCompositor::new().expect("a GPU");
    let id = doc.scenes[0].layers[1].id.clone();
    let mut under = |x: f64| {
        let y = comp.ground_under(&doc, "s", &id, 0.5, [x, 40.0], None);
        y.expect("measures").expect("ground")
    };
    for x in [0.0, 100.0] {
        let (is, y) = (150.0 - 0.2 * x, under(x));
        assert!((y - is).abs() < 0.5, "{y} at {x}, not {is}");
    }
    // A camera that sits in the hill still finds its top, and one in a wall sees what is behind it.
    let hill = room(
        [0.0; 5],
        vec![place(&format!(
            "{PLAIN}fn solid(p: vec3f) -> f32 {{ return 40.0 - p.y; }}"
        ))],
    );
    let y = comp.ground_under(&hill, "s", &id, 0.5, [160.0, 40.0], None);
    assert!((y.expect("measures").expect("ground") - 40.0).abs() < 0.5);
}

/// Posts on a wide floor, with steps this long. Far from everything `solid` is the same all around,
/// as where a cell of `every` says no more than that nothing is near.
pub(crate) fn posts(stride: f64) -> String {
    format!(
        "//! far 9000\n//! stride {stride}\n{PLAIN}\
         fn sky(d: vec3f) -> vec4f {{ return vec4f(0.0, 0.0, 1.0, 1.0); }}\n\
         fn skin(p: vec3f, n: vec3f) -> vec4f {{ return vec4f(1.0, 0.0, 0.0, 0.0); }}\n\
         fn solid(p: vec3f) -> f32 {{ let q = every(p, vec3f(300.0, 0.0, 300.0)); return min(min(170.0 - p.y, 45.0), post(q - vec3f(0.0, 120.0, 0.0), 12.0, 60.0)); }}"
    )
}

#[test]
fn a_ray_that_runs_out_of_steps_still_ends_on_the_ground_or_in_the_sky() {
    let seen = |stride| {
        picture(&room(
            [0.0, -30.0, 0.0, 0.0, 0.0],
            vec![place(&posts(stride))],
        ))
    };
    let (long, short) = (seen(1.0), seen(0.2));
    let ground = |frame: &[u8]| {
        frame
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > 128)
            .count()
    };
    let pairs = long.as_chunks::<4>().0.iter().zip(short.as_chunks::<4>().0);
    let off = pairs.filter(|(a, b)| a[0].abs_diff(b[0]) > 100).count();
    assert!(ground(&long) > 10_000, "{}", ground(&long));
    let black = short
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[0].max(p[2]) < 60)
        .count();
    assert_eq!(black, 0, "neither ground nor sky");
    assert!(off < 600, "{off} of {} pixels differ", ground(&long));
}
