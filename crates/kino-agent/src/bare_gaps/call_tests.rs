//! Tests of `bare_gaps` through whole agent calls.

use kino_schema::create_document;
use serde_json::{Value, json};
use uuid::Uuid;

#[test]
fn check_names_a_bare_background_between_shots_and_a_bare_strip() {
    let codes = kino_store::AgentCodes::default();
    let full = |id: &str, layer_type, fill: &str, animations: Value| {
        let mut layer = kino_schema::create_layer(layer_type);
        layer.id = id.to_string();
        (layer.x, layer.y, layer.width, layer.height) = (0.0, 0.0, 1920.0, 1080.0);
        layer.fill = kino_schema::Paint::solid(fill);
        layer.animations = serde_json::from_value(animations).expect("animations");
        layer
    };
    let mut scene = create_document().scenes.remove(0);
    (scene.width, scene.height, scene.duration) = (1920.0, 1080.0, 3.0);
    scene.background = kino_schema::Paint::solid("#ffffff");
    scene.background_enabled = true;
    // The shot before hides at 1 s, the shot after shows at 1.1 s: three white frames.
    scene.layers = vec![
        full(
            "a",
            kino_schema::LayerType::Rectangle,
            "#000000",
            json!([{ "id": "a.hide", "name": "Hide", "kind": "hide", "start": 1.0 }]),
        ),
        full(
            "b",
            kino_schema::LayerType::Rectangle,
            "#101010",
            json!([{ "id": "b.show", "name": "Show", "kind": "show", "start": 1.1 }]),
        ),
    ];
    let unmeasured = |_: &kino_schema::Layer, _: f64| None;
    assert_eq!(
        crate::bare_gaps::bare_gap_lines(&scene, &codes, &unmeasured),
        [
            "bare background @1s: 3 frames (1–1.1 s) show the scene background #ffffff (brightness 255) between a (brightness 0) and b (brightness 16), cover 0% at the lowest (30 fps, measured on the layers' own animations); close it with {op:\"update_animation\", animation:\"a.hide\", properties:{start:1.1}} keeps a until b is whole"
        ]
    );
    assert!(crate::bare_gaps::bare_strip_lines(&scene, &codes).is_empty());
    // A picture after the gap is named with its brightness, read from one small frame of its
    // file (boxColor): rgb(100, 150, 200) is 143.
    let root = std::env::temp_dir().join(format!(
        "kino-bare-lit-{}",
        &Uuid::new_v4().to_string()[..8]
    ));
    let library = kino_store::MediaLibrary::open(&root).expect("library");
    let file = library.media_path("b1e0.png");
    std::fs::create_dir_all(file.parent().expect("folder")).expect("media folder");
    image::RgbaImage::from_pixel(64, 36, image::Rgba([100, 150, 200, 255]))
        .save(&file)
        .expect("blue.png");
    let media = crate::stage_media::StageMedia::new(&library);
    let measure = |layer: &kino_schema::Layer, time: f64| {
        crate::bare_gaps::shot_brightness(&media, &library, &scene, layer, time)
    };
    let mut lit = scene.clone();
    let mut picture = full(
        "p",
        kino_schema::LayerType::Image,
        "#000000",
        json!([{ "id": "p.show", "name": "Show", "kind": "show", "start": 1.1 }]),
    );
    picture.src = "/api/media/b1e0.png".to_string();
    lit.layers[1] = picture;
    let line = crate::bare_gaps::bare_gap_lines(&lit, &codes, &measure);
    assert!(
        line[0].contains(" between a (brightness 0) and p (brightness 143), "),
        "{line:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
    // A move that ends before the gap keeps its state; Hide still ends the shot at 1 s.
    let before = crate::bare_gaps::bare_gap_lines(&scene, &codes, &unmeasured);
    scene.layers[0].animations = serde_json::from_value(json!([
        { "id": "a.move", "name": "Move", "kind": "custom", "start": 0.0, "duration": 0.5, "easing": "linear", "from": { "x": -400 }, "to": { "x": 0 } },
        { "id": "a.hide", "name": "Hide", "kind": "hide", "start": 1.0 }
    ]))
    .expect("animations");
    assert_eq!(
        crate::bare_gaps::bare_gap_lines(&scene, &codes, &unmeasured),
        before
    );
    // A full-frame clip 40 px to the right leaves the left edge bare for its whole shot.
    let mut clip = full("v", kino_schema::LayerType::Video, "#000000", json!([]));
    clip.x = 40.0;
    scene.layers = vec![clip];
    assert!(crate::bare_gaps::bare_gap_lines(&scene, &codes, &unmeasured).is_empty());
    assert_eq!(
        crate::bare_gaps::bare_strip_lines(&scene, &codes),
        [
            "bare strip: v leaves 40 px at the left of the frame uncovered for its whole shot (0–3 s; nothing else covers it, 5 samples); scale it ×1.04 about its pivot: {op:\"update_layer\", layer:\"v\", properties:{scaleX:1.042, scaleY:1.042}} or move it: {op:\"update_layer\", layer:\"v\", properties:{x:0}}"
        ]
    );
}
