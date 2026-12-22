//! Layers standing in a room with a camera: what they leave on the floor and who hides whom.

use std::collections::BTreeMap;

use kino_anim::create_program_animation;
use kino_schema::{
    Animation, CameraSpec, Layer, LayerType, Paint, Scene, StandSpec, create_document,
    create_layer_with_id, create_scene_with_id,
};

use crate::compositor::{GpuCompositor, RenderFrameOptions};

const W: u32 = 320;
const H: u32 = 180;

fn card(id: &str, fill: &str, [x, y, z, width, height]: [f64; 5]) -> Layer {
    let mut layer = create_layer_with_id(LayerType::Rectangle, id);
    (layer.x, layer.y, layer.z) = (x, y, z);
    (layer.width, layer.height) = (width, height);
    layer.fill = Paint::solid(fill);
    layer
}

/// A white floor 40 px under the middle of the picture that runs from the eye to far away.
fn floor() -> Layer {
    let mut floor = card(
        "floor",
        "#ffffff",
        [-1840.0, 130.0 - 2000.0, 1000.0, 4000.0, 4000.0],
    );
    floor.rotate_x = Some(90.0);
    floor
}

fn draw(layers: Vec<Layer>) -> impl Fn(u32, u32) -> [u8; 3] {
    let mut camera = create_layer_with_id(LayerType::Camera, "eye");
    (camera.x, camera.y) = (0.0, 0.0);
    camera.camera = Some(CameraSpec {
        fov_deg: 50.0,
        ..CameraSpec::default()
    });
    let mut scene: Scene = create_scene_with_id("room");
    (scene.width, scene.height, scene.duration) = (f64::from(W), f64::from(H), 2.0);
    scene.background = Paint::solid("#0000ff");
    scene.layers = vec![camera];
    scene.layers.extend(layers);
    let mut doc = create_document();
    doc.scenes = vec![scene];
    let options = RenderFrameOptions {
        width: Some(W),
        height: Some(H),
        no_grain: true,
        include_finish: false,
        ..RenderFrameOptions::default()
    };
    let mut gpu = GpuCompositor::new().expect("a GPU");
    let frame = gpu
        .render_frame_rgba(&doc, "room", 0.5, &options, None)
        .expect("a frame");
    move |x, y| {
        let at = ((y * W + x) * 4) as usize;
        [frame[at], frame[at + 1], frame[at + 2]]
    }
}

#[test]
fn a_figure_on_a_floor_leaves_its_shadow_and_reflection_there_and_a_title_ignores_the_camera() {
    // It stands on the floor at the depth the picture is seen at its own size.
    let mut figure = card("figure", "#ff0000", [140.0, 90.0, 0.0, 40.0, 40.0]);
    figure.stand = Some(StandSpec {
        shadow: 0.5,
        soft: 0.0,
        fall_x: 1.0,
        fall_y: 1.0,
        mirror: 0.5,
        ..StandSpec::new("floor")
    });
    // Deeper than the floor's middle, and listed before it: still in front of the floor.
    let far = card("far", "#00ff00", [130.0, 30.0, 1500.0, 60.0, 100.0]);
    let mut title = card("title", "#123456", [0.0, 0.0, 0.0, 20.0, 20.0]);
    (title.z, title.flat) = (900.0, true);

    let seen = draw(vec![far, figure.clone(), floor(), title]);
    assert_eq!(
        seen(160, 110),
        [255, 0, 0],
        "the figure is in front of the floor"
    );
    assert_eq!(
        seen(40, 150),
        [255, 255, 255],
        "the floor is bare to the left"
    );
    let [r, g, b] = seen(160, 132);
    assert!(
        r > 185 && g < 70 && b < 70,
        "its feet are mirrored in their own shadow: {r} {g} {b}"
    );
    let [r, g, b] = seen(182, 135);
    assert!(
        r.abs_diff(g) < 4 && g.abs_diff(b) < 4 && (110..150).contains(&r),
        "its shadow falls to the right and to the front: {r} {g} {b}"
    );
    let [r, g, b] = seen(158, 88);
    assert!(
        g > 200 && r < 60 && b < 60,
        "the far figure stands on the floor: {r} {g} {b}"
    );
    assert_eq!(
        seen(5, 5),
        [0x12, 0x34, 0x56],
        "a flat layer is where it was put"
    );

    // A floor with no fill only catches the shadow, over whatever is behind it.
    let mut unseen = floor();
    unseen.fill_enabled = false;
    figure.stand.as_mut().unwrap().mirror = 0.0;
    let seen = draw(vec![unseen, figure]);
    assert_eq!(seen(40, 150), [0, 0, 255]);
    let [r, _, b] = seen(182, 135);
    assert!(r == 0 && (110..150).contains(&b), "half as bright: {b}");

    // A program on a floor stops at the horizon, where the floor goes on behind the eye.
    let mut painted = floor();
    let code = "fn paint(uv: vec2f) -> vec4f { return vec4f(0.0, 1.0, 0.0, 1.0); }";
    let made =
        create_program_animation(code, BTreeMap::new(), &painted, 2.0, "fx", &BTreeMap::new());
    painted.animations = vec![Animation::Effect(made.expect("settings"))];
    let seen = draw(vec![painted]);
    assert_eq!((seen(40, 150), seen(40, 20)), ([0, 255, 0], [0, 0, 255]));

    // Far off, one pixel holds several of its stripes: it shows their middle gray, not whichever
    // stripe lies under the middle of the pixel.
    let mut striped = floor();
    let code =
        "fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(step(0.5, fract(uv.y * 40.0))), 1.0); }";
    let made =
        create_program_animation(code, BTreeMap::new(), &striped, 2.0, "fx", &BTreeMap::new());
    striped.animations = vec![Animation::Effect(made.expect("settings"))];
    let seen = draw(vec![striped]);
    let far: Vec<u8> = (95..100).map(|y| seen(160, y)[0]).collect();
    assert!(far.iter().all(|v| (70..190).contains(v)), "{far:?}");
    let near: Vec<u8> = (150..180).map(|y| seen(160, y)[0]).collect();
    assert!(
        near.iter().any(|v| *v < 10) && near.iter().any(|v| *v > 245),
        "{near:?}"
    );

    // Where a drawn floor meets a drawn wall, nothing of what is behind them shines through.
    let mut ground = floor();
    ground.x = 60.0;
    let mut wall = card("wall", "#ffffff", [-1940.0, -70.0, 1000.0, 4000.0, 200.0]);
    wall.rotate_y = Some(90.0);
    let mut sides = vec![ground, wall];
    let gaps = |sides: &[Layer]| -> Vec<(u32, u32)> {
        let seen = draw(sides.to_vec());
        (100..150)
            .flat_map(|y| (0..130).map(move |x| (x, y)))
            .filter(|(x, y)| seen(*x, *y)[2] > 8)
            .collect()
    };
    for side in &mut sides {
        side.fill = Paint::solid("#00ff00");
    }
    assert_eq!(gaps(&sides), [], "plain sides");
    for side in &mut sides {
        let code = "fn paint(uv: vec2f) -> vec4f { return vec4f(0.0, 1.0, 0.0, 1.0); }";
        let made =
            create_program_animation(code, BTreeMap::new(), side, 2.0, "fx", &BTreeMap::new());
        side.animations = vec![Animation::Effect(made.expect("settings"))];
    }
    assert_eq!(gaps(&sides), [], "drawn sides");
}
