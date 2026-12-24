//! Tests of `reach_ops` through whole agent calls.

use kino_schema::create_document;
use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project};
use crate::{AgentService, CallerContext, ToolVerb};

/// lift_dark fits once more only when its render lands over a level off the target, and renderers
/// round pixels differently: 79 to 81 is a lift to 80.
fn lifted_to_about_80(text: &str) -> bool {
    (79..=81).any(|mean| text.contains(&format!(" to {mean} measured on the edit's render")))
}

#[test]
fn reach_ops_copy_apply_and_use_saved_pieces() {
    // The body runs deep calls (rendering, shader checks): it gets its own
    // thread with a larger stack than the 2 MiB test default.
    std::thread::Builder::new()
        .name("reach-ops".into())
        .stack_size(32 << 20)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(Box::pin(reach_ops_copy_body()));
        })
        .expect("start the test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

async fn reach_ops_copy_body() {
    let ws = TempWorkspace::new("reach");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let source = create_sample_project(&svc, "Source").await;
    let target = create_sample_project(&svc, "Target").await;
    let call = |verb: ToolVerb, input: Value| {
        let svc = &svc;
        let caller = caller.clone();
        async move { svc.call(verb, input, caller).await.expect("call") }
    };
    let edit =
        |project: &str, ops: Value| call(ToolVerb::Edit, json!({ "project": project, "ops": ops }));
    let manage = |project: &str, options: Value| {
        call(
            ToolVerb::Project,
            json!({ "action": "manage", "id": project, "options": options }),
        )
    };
    let layers = |doc: &kino_schema::Document| -> Vec<(String, f64, usize)> {
        doc.scenes[0]
            .layers
            .iter()
            .map(|l| (l.name.clone(), l.x, l.animations.len()))
            .collect()
    };
    let doc_of = |id: String| {
        let svc = &svc;
        async move {
            svc.store()
                .get_project(&id)
                .await
                .expect("read")
                .expect("project")
                .document
        }
    };

    let made = edit(&source, json!([
        { "op": "add_layer", "layerType": "text", "name": "Title", "properties": { "text": "Hi", "x": 100, "y": 80 } },
        { "op": "add_animation", "layer": "Title", "preset": "preset-fade", "start": 0.5, "duration": 0.6 },
    ])).await;
    assert!(made.ok, "{}", made.text);

    // copy_layers brings Title across projects; copy_animations puts its fade on another layer.
    let copied = edit(&target, json!([
        { "op": "add_layer", "layerType": "text", "name": "Label", "properties": { "text": "Yo" } },
        { "op": "copy_layers", "fromProject": "Source", "layers": ["Title"] },
        { "op": "copy_animations", "fromProject": "Source", "sourceAnimations": ["Title.in"], "layers": ["Label"] },
    ])).await;
    assert!(copied.ok, "{}", copied.text);
    let names = layers(&doc_of(target.clone()).await);
    assert!(
        names.iter().any(|(n, _, a)| n == "Title" && *a == 1),
        "{names:?}"
    );
    assert!(
        names.iter().any(|(n, _, a)| n == "Label" && *a == 1),
        "{names:?}"
    );

    // A saved easing and a saved text effect apply by name.
    let saved = manage(
        &target,
        json!({ "resource": "easings", "action": "save", "name": "Snap", "easing": "back-out" }),
    )
    .await;
    assert!(saved.ok, "{}", saved.text);
    let effect = manage(&source, json!({ "resource": "effects", "action": "save", "name": "Rise", "sourceAnimation": "Title.in" })).await;
    assert!(effect.ok, "{}", effect.text);
    let applied = edit(&target, json!([
        { "op": "apply_easing", "name": "Snap", "animations": ["Label.in"] },
        { "op": "add_layer", "layerType": "text", "name": "Plain", "properties": { "text": "Ok" } },
        { "op": "apply_text_effect", "name": "Rise", "layers": ["Plain"], "time": 1 },
    ])).await;
    assert!(applied.ok, "{}", applied.text);
    let doc = doc_of(target.clone()).await;
    let label = doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Label")
        .expect("label");
    let eased = serde_json::to_value(&label.animations[0]).expect("json");
    assert_eq!(eased["easing"], json!("back-out"), "{eased}");
    let plain = doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Plain")
        .expect("plain");
    assert_eq!(plain.animations.len(), 1);
    assert!((plain.animations[0].start() - 1.0).abs() < 1e-9);

    // A piece saved from the source goes into the target at a time and a place, renamed.
    let piece = manage(
        &source,
        json!({ "resource": "pieces", "action": "save", "name": "Badge", "layers": ["Title"] }),
    )
    .await;
    assert!(piece.ok, "{}", piece.text);
    assert_eq!(piece.data["layers"], json!(1), "{}", piece.data);
    let listed = manage(&target, json!({ "resource": "pieces", "action": "list" })).await;
    assert!(
        listed.text.contains("Badge (layers Title)"),
        "{}",
        listed.text
    );
    let used = edit(
        &target,
        json!([{ "op": "use_piece", "piece": "Badge", "at": 2, "x": 400, "name": "Badge" }]),
    )
    .await;
    assert!(used.ok, "{}", used.text);
    let doc = doc_of(target.clone()).await;
    let badge = doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Badge")
        .expect("badge");
    assert!((badge.x - 400.0).abs() < 1e-6, "x {}", badge.x);
    assert!(
        (badge.animations[0].start() - 2.0).abs() < 1e-6,
        "{:?}",
        badge.animations
    );

    // copy_scene adds the source's scene; an unknown piece is refused by name.
    let scened = edit(
        &target,
        json!([{ "op": "copy_scene", "fromProject": source }]),
    )
    .await;
    assert!(scened.ok, "{}", scened.text);
    assert_eq!(doc_of(target.clone()).await.scenes.len(), 2);
    let missing = edit(&target, json!([{ "op": "use_piece", "piece": "Nope" }])).await;
    assert!(
        !missing.ok && missing.text.contains("Nope"),
        "{}",
        missing.text
    );

    // Export and import round-trip the piece file.
    let out = ws.dir.join("badge.kinopiece");
    let exported = manage(
        &target,
        json!({ "resource": "pieces", "action": "export", "piece": "Badge", "out": out }),
    )
    .await;
    assert!(exported.ok && out.is_file(), "{}", exported.text);
    let deleted = manage(
        &target,
        json!({ "resource": "pieces", "action": "delete", "piece": "Badge" }),
    )
    .await;
    assert!(deleted.ok, "{}", deleted.text);
    let imported = manage(
        &target,
        json!({ "resource": "pieces", "action": "import", "file": out }),
    )
    .await;
    assert!(imported.ok, "{}", imported.text);

    // One copy can be named in the same edit; count makes numbered copies, also named in
    // the same edit; a move carries.
    let geometry = edit(&source, json!([
        { "op": "duplicate_layers", "layers": ["Title"] },
        { "op": "update_layer", "layer": "Title copy", "properties": { "y": 300 } },
        { "op": "duplicate_layers", "layers": ["Title"], "count": 2, "layout": "line", "spacing": { "x": 50, "y": 0 } },
        { "op": "update_layer", "layer": "Title 3", "properties": { "y": 333 } },
        { "op": "multi_transform", "layers": ["Title"], "action": { "kind": "move", "dx": 10, "dy": 0 } },
        { "op": "import_svg", "svg": "<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'><rect width='20' height='20' fill='#f00'/></svg>", "name": "Mark", "x": 5 },
    ])).await;
    assert!(geometry.ok, "{}", geometry.text);
    let names = layers(&doc_of(source.clone()).await);
    for wanted in ["Title copy", "Title 2", "Title 3", "Mark"] {
        assert!(
            names.iter().any(|(n, _, _)| n == wanted),
            "{wanted}: {names:?}"
        );
    }
    assert!(
        names
            .iter()
            .any(|(n, x, _)| n == "Title" && (*x - 110.0).abs() < 1e-6),
        "{names:?}"
    );
    let placed = doc_of(source.clone()).await;
    assert!(
        placed.scenes[0]
            .layers
            .iter()
            .any(|l| l.name == "Title 3" && (l.y - 333.0).abs() < 1e-6),
        "{names:?}"
    );
    // at puts copy n at the n-th time, its animations moved by the difference; vary steps a
    // field over the places in time order; vary without at is refused.
    let dotted = edit(&source, json!([
        { "op": "add_layer", "layerType": "rectangle", "name": "Dot", "properties": { "width": 40, "height": 40 } },
        { "op": "add_animation", "layer": "Dot", "preset": "preset-fade", "start": 0.5, "duration": 0.4 },
    ])).await;
    assert!(dotted.ok, "{}", dotted.text);
    let timed = edit(&source, json!([
        { "op": "duplicate_layers", "layers": ["Dot"], "at": [1, "with:Dot+1.5"], "vary": { "opacity": [1, 0.5] } },
    ])).await;
    assert!(
        timed.ok && timed.text.contains("copies at 1 2 s (with:Dot+1.5 at 2)"),
        "{}",
        timed.text
    );
    let dots = doc_of(source.clone()).await;
    for (name, start, opacity) in [("Dot", 0.5, 1.0), ("Dot 2", 1.0, 0.75), ("Dot 3", 2.0, 0.5)] {
        let layer = dots.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == name)
            .unwrap_or_else(|| panic!("{name}: {:?}", layers(&dots)));
        assert!(
            (layer.animations[0].start() - start).abs() < 1e-9
                && (layer.opacity - opacity).abs() < 1e-9,
            "{name}: {:?} opacity {}",
            layer.animations,
            layer.opacity
        );
    }
    let refused = edit(
        &source,
        json!([{ "op": "duplicate_layers", "layers": ["Title"], "vary": { "x": [0, 1] } }]),
    )
    .await;
    assert!(
        !refused.ok && refused.text.contains("vary works with at"),
        "{}",
        refused.text
    );

    // A clip splits in two and the piece is named "<name> 2".
    let mut clip_doc = create_document();
    let mut clip = kino_schema::create_layer(kino_schema::LayerType::Video);
    clip.name = "Clip".into();
    clip.src = "/api/media/aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa.mp4".into();
    clip.media_duration = 4.0;
    clip.media_source_duration = 10.0;
    clip_doc.scenes[0].layers.push(clip);
    let clips = svc
        .store()
        .create_project(clip_doc, None)
        .await
        .expect("clip project")
        .document
        .id;
    let cut = edit(
        &clips,
        json!([
            { "op": "split_layer", "layer": "Clip", "at": 1.5 },
            { "op": "update_layer", "layer": "Clip 2", "properties": { "opacity": 0.5 } },
        ]),
    )
    .await;
    assert!(cut.ok, "{}", cut.text);

    // A picture traces into flat-color paths named "<name> 1", largest first.
    let mut art = image::RgbaImage::from_pixel(40, 30, image::Rgba([255, 255, 255, 255]));
    for (x, y, pixel) in art.enumerate_pixels_mut() {
        if (8..28).contains(&x) && (6..22).contains(&y) {
            *pixel = image::Rgba([220, 30, 30, 255]);
        }
    }
    std::fs::create_dir_all(svc.media().media_path("")).expect("media folder");
    art.save(svc.media().media_path("art-1.png")).expect("art");
    let mut pic = kino_schema::create_layer(kino_schema::LayerType::Image);
    pic.name = "Pic".into();
    pic.src = "/api/media/art-1.png".into();
    (pic.x, pic.y, pic.width, pic.height) = (100.0, 50.0, 400.0, 300.0);
    let mut pic_doc = create_document();
    pic_doc.scenes[0].layers.push(pic);
    let pics = svc
        .store()
        .create_project(pic_doc, None)
        .await
        .expect("picture project")
        .document
        .id;
    let traced = edit(
        &pics,
        json!([
            { "op": "trace_image", "layer": "Pic", "colors": 2, "name": "Mark" },
            { "op": "update_layer", "layer": "Mark", "properties": { "rotation": 0 } },
        ]),
    )
    .await;
    assert!(traced.ok, "{}", traced.text);
    let faded = edit(
        &pics,
        json!([{ "op": "update_layer", "layer": "Mark 1", "properties": { "opacity": 0.5 } }]),
    )
    .await;
    assert!(faded.ok, "{}", faded.text);
    let traced_doc = doc_of(pics.clone()).await;
    let group = traced_doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Mark")
        .expect("group");
    // The red square is 8 to 28 of 40 picture pixels across the 400 px layer at x 100.
    assert!(group.x > 150.0 && group.x < 200.0, "group at {}", group.x);
    let red = traced_doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Mark 1")
        .expect("path");
    assert_eq!(red.parent_id.as_deref(), Some(group.id.as_str()));
    assert!((red.opacity - 0.5).abs() < 1e-9);

    // Brand kits, saved source material, and a picture cut into pieces of real pixels.
    let kit = edit(
        &pics,
        json!([
            { "op": "set_brand", "name": "Acme", "colors": { "accent": "#f80" }, "fonts": ["Inter"] },
            { "op": "source", "name": "README", "text": "Acme makes rockets." },
            { "op": "split_image", "layer": "Pic", "boxes": [
                { "name": "top", "rect": [0, 0, 100, 50] },
                { "name": "bottom", "rect": [0, 50, 100, 50] },
            ] },
            { "op": "update_layer", "layer": "Pic-top", "properties": { "opacity": 0.5 } },
        ]),
    )
    .await;
    assert!(kit.ok, "{}", kit.text);
    let kit_doc = doc_of(pics.clone()).await;
    let brand = &kit_doc.brands.as_ref().expect("brands")[0];
    assert_eq!(
        brand.colors.as_ref().and_then(|c| c.accent.as_deref()),
        Some("#ff8800")
    );
    assert_eq!(kit_doc.sources.as_ref().map(Vec::len), Some(1));
    let names: Vec<&str> = kit_doc.scenes[0]
        .layers
        .iter()
        .map(|l| l.name.as_str())
        .collect();
    assert!(
        !names.contains(&"Pic") && names.contains(&"Pic-bottom-px"),
        "{names:?}"
    );
    let top = kit_doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Pic-top")
        .expect("top");
    assert!(
        top.clip_content && (top.opacity - 0.5).abs() < 1e-9 && (top.height - 150.0).abs() < 0.01
    );
    // frame makes a camera group around a layer and moves it so a region fills the frame.
    let framed = edit(
        &pics,
        json!([
            { "op": "frame", "layer": "Pic-bottom", "rect": [0, 0, 50, 50], "at": 1 },
            { "op": "update_layer", "layer": "Pic-bottom camera", "properties": { "opacity": 0.9 } },
        ]),
    )
    .await;
    assert!(framed.ok, "{}", framed.text);
    let framed_doc = doc_of(pics.clone()).await;
    let camera = framed_doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Pic-bottom camera")
        .expect("camera");
    let moved = serde_json::to_value(&camera.animations[0]).expect("animation");
    assert_eq!(moved["name"], "Camera move");
    assert!(
        moved["to"]["scaleX"].as_f64().unwrap_or(0.0) > 1.0,
        "{moved}"
    );
    // mark_subject keeps the agent's subject box on a video layer; box:null removes it.
    let marked = edit(
        &pics,
        json!([
            { "op": "add_layer", "layerType": "video", "name": "Clip", "properties": { "src": "clip.mp4", "width": 640, "height": 360 } },
            { "op": "mark_subject", "layer": "Clip", "t": 1, "box": [40, 10, 25, 80], "part": "face" },
        ]),
    )
    .await;
    assert!(marked.ok, "{}", marked.text);
    let clip_doc = doc_of(pics.clone()).await;
    let clip = clip_doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Clip")
        .expect("clip");
    assert_eq!(clip.extra["subjectBoxes"]["boxes"][0]["part"], "face");
    let wrong = edit(
        &pics,
        json!([{ "op": "mark_subject", "layer": "Clip", "t": 1, "box": [0.4, 0.1, 0.2, 0.8] }]),
    )
    .await;
    assert!(
        !wrong.ok && wrong.text.contains("not 0-1"),
        "{}",
        wrong.text
    );
    let unmarked = edit(
        &pics,
        json!([{ "op": "mark_subject", "layer": "Clip", "t": 1, "box": null }]),
    )
    .await;
    assert!(unmarked.ok, "{}", unmarked.text);
    let clip_doc = doc_of(pics.clone()).await;
    let clip = clip_doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Clip")
        .expect("clip");
    assert!(!clip.extra.contains_key("subjectBoxes"));
    let gone = edit(
        &pics,
        json!([{ "op": "remove_brand", "name": "Acme" }, { "op": "source", "name": "readme", "text": null }]),
    )
    .await;
    assert!(gone.ok, "{}", gone.text);
    let missing = edit(&pics, json!([{ "op": "remove_brand", "name": "Acme" }])).await;
    assert!(
        !missing.ok && missing.text.contains("No brand kit"),
        "{}",
        missing.text
    );
    // board saves the storyboard; compose {from:"board"} builds one layer per shot.
    let record: kino_store::MediaRecord = serde_json::from_value(json!({
        "id": "a1-0001.png", "src": "/api/media/a1-0001.png", "name": "art.png",
        "mime": "image/png", "width": 40, "height": 30,
    }))
    .expect("record");
    svc.media()
        .write_record("a1-0001.png", &record)
        .await
        .expect("media record");
    let length = doc_of(pics.clone()).await.scenes[0].duration;
    let none = |cue: f64, dur: f64| {
        json!({ "cue": cue, "dur": dur, "pacing": "free", "media": "none", "in": "none",
            "crop": "none", "subject": "none", "follow": "none", "sound": "none" })
    };
    let mut picture = none(0.0, 1.0);
    picture["media"] = json!("art.png");
    picture["crop"] = json!("whole");
    picture["follow"] = json!("steady");
    picture["text"] = json!("none");
    picture["why"] = json!("open on the art");
    let mut card = none(1.0, length - 1.0);
    card["text"] = json!({ "text": "Hello" });
    card["why"] = json!("say hello");
    let boarded = edit(
        &pics,
        json!([{ "op": "board", "music": "none", "shots": [picture, card] }]),
    )
    .await;
    assert!(boarded.ok, "{}", boarded.text);
    let board = doc_of(pics.clone()).await.board.expect("board");
    assert_eq!((board.rev, board.shots.len()), (1, 2));
    let built = edit(&pics, json!([{ "op": "compose", "from": "board" }])).await;
    assert!(built.ok, "{}", built.text);
    let built_doc = doc_of(pics.clone()).await;
    let kind_of = |name: &str| {
        built_doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == name)
            .map(|l| l.layer_type)
    };
    assert_eq!(
        (kind_of("board-S1"), kind_of("board-S2")),
        (
            Some(kino_schema::LayerType::Image),
            Some(kino_schema::LayerType::Text)
        )
    );

    // outlineGlow on add_layer becomes plain fill, strokes and shadows at the text's 48 px.
    let glowed = edit(
        &pics,
        json!([{ "op": "add_layer", "layerType": "text", "name": "Glow", "properties": { "text": "Hi", "outlineGlow": true } }]),
    )
    .await;
    assert!(glowed.ok, "{}", glowed.text);
    let glow_doc = doc_of(pics.clone()).await;
    let glow = glow_doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Glow")
        .expect("glow");
    assert_eq!(
        (
            glow.strokes.as_ref().map(Vec::len),
            glow.shadows.as_ref().map(Vec::len)
        ),
        (Some(1), Some(2))
    );
    // generate:"splatter" turns a new layer into a path drawn as a splat; a text layer refuses it.
    let splat = edit(
        &pics,
        json!([{ "op": "add_layer", "name": "Splat", "properties": { "generate": "splatter", "splatter": "splash" } }]),
    )
    .await;
    assert!(
        splat.ok && splat.text.contains("path (splatter)"),
        "{}",
        splat.text
    );
    let splat_doc = doc_of(pics.clone()).await;
    let splat_layer = splat_doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Splat")
        .expect("splat");
    assert_eq!(
        (splat_layer.layer_type.as_str(), splat_layer.width),
        ("path", 360.0)
    );
    let wrong = edit(
        &pics,
        json!([{ "op": "update_layer", "layer": "Glow", "properties": { "splatter": true } }]),
    )
    .await;
    assert!(
        !wrong.ok && wrong.text.contains("splatter draws a path layer"),
        "{}",
        wrong.text
    );

    // A cue marks a moment; shift inserts a second there; a cue can follow a layer by name.
    let timeline = create_sample_project(&svc, "Timeline").await;
    let timed = edit(&timeline, json!([
        { "op": "add_layer", "layerType": "text", "name": "Head", "properties": { "text": "Go" } },
        { "op": "add_animation", "layer": "Head", "preset": "preset-fade", "start": 2, "duration": 0.5 },
        { "op": "set_cue", "name": "drop", "at": 1 },
        { "op": "shift", "at": "cue:drop", "by": 1 },
        { "op": "set_cue", "name": "end", "at": "after:Head" },
    ])).await;
    assert!(timed.ok, "{}", timed.text);
    let doc = doc_of(timeline.clone()).await;
    let head = &doc.scenes[0].layers[0];
    assert_eq!(
        (doc.scenes[0].duration, head.animations[0].start()),
        (6.0, 3.0)
    );
    let cues = doc.cues.clone().unwrap_or_default();
    assert!(
        cues.iter()
            .any(|c| c.name == "end" && (c.time - 3.5).abs() < 1e-9),
        "{cues:?}"
    );
    // A template keeps its first and last 15% and stretches the middle; use_template copies
    // it into a new scene with a field set, retimed, and a later op can name that scene.
    let scene = doc.scenes[0].id.clone();
    let templated = edit(&timeline, json!([
        { "op": "make_template", "scene": scene },
        { "op": "retime", "scene": scene, "duration": 8 },
        { "op": "use_template", "template": scene, "id": "copy", "values": { "head": "Hi" }, "duration": 4 },
        { "op": "retime", "scene": "copy", "duration": 5 },
        { "op": "remove_cue", "name": "drop" },
    ])).await;
    assert!(templated.ok, "{}", templated.text);
    let doc = doc_of(timeline.clone()).await;
    assert_eq!(doc.scenes[0].duration, 8.0);
    assert!((doc.scenes[0].layers[0].animations[0].start() - 4.0).abs() < 1e-9);
    assert_eq!(
        (doc.scenes[1].id.as_str(), doc.scenes[1].duration),
        ("copy", 5.0)
    );
    assert_eq!(doc.scenes[1].layers[0].text, "Hi");
    assert!(
        !doc.cues
            .unwrap_or_default()
            .iter()
            .any(|c| c.name == "drop")
    );
    Box::pin(retime_snaps_cuts_to_the_song(&svc, &caller)).await;

    // Footage fixes: lift_dark lifts a dark clip with a curve read from its rendered frames,
    // deblock_upscaled measures a blown-up clip's block grid, match_references needs 2
    // measured references.
    let unmatched = edit(&pics, json!([{ "op": "match_references" }])).await;
    assert!(
        unmatched
            .text
            .contains("needs 2 saved references with a measured brightness (0 now)"),
        "{}",
        unmatched.text
    );
    let dark = ws.dir.join("dark.mp4");
    let made_clip = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=0x202020:s=160x90:d=10",
        ])
        .args(["-pix_fmt", "yuv420p"])
        .arg(&dark)
        .status()
        .is_ok_and(|s| s.success());
    if made_clip {
        let clips = svc
            .store()
            .create_project(create_document(), None)
            .await
            .expect("clip project")
            .document
            .id;
        let imported = call(
            ToolVerb::Project,
            json!({ "action": "import", "file": dark, "project": clips }),
        )
        .await;
        let src = imported.data["media"]["src"].as_str().expect("src");
        let added = edit(
            &clips,
            json!([{ "op": "add_layer", "layerType": "video", "name": "Clip",
            "properties": { "src": src, "x": 0, "y": 0, "width": 1920, "height": 1080 } }]),
        )
        .await;
        assert!(added.ok, "{}", added.text);
        let lifted = edit(
            &clips,
            json!([{ "op": "lift_dark", "layer": "Clip", "target": 80 }]),
        )
        .await;
        if lifted.text.contains("could not start") {
            eprintln!("skipping the footage fixes: no renderer here");
        } else {
            assert!(
                lifted.ok && lifted_to_about_80(&lifted.text),
                "{}",
                lifted.text
            );
            let clip_doc = doc_of(clips.clone()).await;
            let clip = &clip_doc.scenes[0].layers[0];
            let lift = serde_json::to_value(&clip.animations).expect("json");
            assert_eq!(lift[0]["id"], format!("{}.lift", clip.id), "{lift}");
            assert_eq!(lift[0]["effect"], "curves", "{lift}");
            let upscaled = edit(
                &clips,
                json!([{ "op": "deblock_upscaled", "layer": "Clip" }]),
            )
            .await;
            assert!(
                upscaled.ok && upscaled.text.contains("Clip drawn 12x"),
                "{}",
                upscaled.text
            );
            // A board shot with lift: compose {from:"board"} runs lift_dark on its layer.
            let length = clip_doc.scenes[0].duration;
            let name = imported.data["media"]["name"].as_str().expect("name");
            let shot = json!({ "cue": 0, "dur": length, "pacing": "free", "media": name,
                "in": 0, "crop": "whole", "subject": "none", "follow": "steady",
                "sound": "none", "text": "none", "why": "the dark clip", "lift": 80 });
            let boarded = edit(
                &clips,
                json!([{ "op": "board", "music": "none", "shots": [shot] }]),
            )
            .await;
            assert!(boarded.ok, "{}", boarded.text);
            let built = edit(&clips, json!([{ "op": "compose", "from": "board" }])).await;
            assert!(
                built.ok && lifted_to_about_80(&built.text),
                "{}",
                built.text
            );
        }
        // match_color grades the grey clip toward a warm one with sound; isolate_voice then
        // splits the warm clip's sound (RNNoise, no audio played) and keeps both parts.
        let warm = ws.dir.join("warm.mp4");
        let made_warm = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg("color=c=0xa05020:s=160x90:d=1")
            .args(["-f", "lavfi", "-i"])
            .arg("sine=frequency=300:duration=1:sample_rate=48000")
            .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
            .arg(&warm)
            .status()
            .is_ok_and(|s| s.success());
        // Boxed so this block's state lives on the heap, not the test thread's small stack.
        Box::pin(async {
        if made_warm {
            let imported = call(
                ToolVerb::Project,
                json!({ "action": "import", "file": warm, "project": clips }),
            )
            .await;
            let warm_src = imported.data["media"]["src"].as_str().expect("src");
            let added = edit(
                &clips,
                json!([{ "op": "add_layer", "layerType": "video", "name": "Warm",
                "properties": { "src": warm_src, "x": 0, "y": 0, "width": 1920, "height": 1080 } }]),
            )
            .await;
            assert!(added.ok, "{}", added.text);
            // The grey clip: "Clip", or the board's shot once compose {from:"board"} replaced it.
            let grey = if doc_of(clips.clone()).await.scenes[0]
                .layers
                .iter()
                .any(|l| l.name == "Clip")
            {
                "Clip"
            } else {
                "board-S1"
            };
            let matched = edit(
                &clips,
                json!([{ "op": "match_color", "layer": grey, "to": "Warm" }]),
            )
            .await;
            assert!(
                matched.ok
                    && matched
                        .text
                        .contains(&format!("{grey} matched to Warm: color distance")),
                "{}",
                matched.text
            );
            let clip_doc = doc_of(clips.clone()).await;
            let graded =
                serde_json::to_value(&clip_doc.scenes[0].layers[0].animations).expect("json");
            let wheels = graded
                .as_array()
                .and_then(|list| list.iter().find(|a| a["name"] == "Color match"))
                .expect("Color match effect");
            assert_eq!(wheels["effect"], "color-wheels", "{graded}");
            let split = edit(
                &clips,
                json!([{ "op": "isolate_voice", "layer": "Warm", "engine": "rnnoise", "keep": "both" }]),
            )
            .await;
            assert!(
                split.ok
                    && split.text.contains("\"engine\":\"rnnoise\"")
                    && split.text.contains("\"measured\":\"file 0-"),
                "{}",
                split.text
            );
            let split_doc = doc_of(clips.clone()).await;
            let layers = &split_doc.scenes[0].layers;
            let warm_layer = layers.iter().find(|l| l.name == "Warm").expect("Warm");
            assert_ne!(warm_layer.src, warm_src);
            let background = layers
                .iter()
                .find(|l| l.name == "Warm-background")
                .expect("background layer");
            assert_eq!(background.layer_type, kino_schema::LayerType::Audio);
            // The same file again: the kept stems and the library file made from them are
            // used, so the second layer plays the first one's voice file.
            let again = edit(
                &clips,
                json!([{ "op": "add_layer", "layerType": "video", "name": "Warm2",
                "properties": { "src": warm_src, "x": 0, "y": 0, "width": 1920, "height": 1080 } },
                { "op": "isolate_voice", "layer": "Warm2", "engine": "rnnoise" }]),
            )
            .await;
            assert!(again.ok && again.text.contains("\"cached\":true"), "{}", again.text);
            let again_doc = doc_of(clips.clone()).await;
            let warm2 = again_doc.scenes[0].layers.iter().find(|l| l.name == "Warm2");
            assert_eq!(warm2.map(|l| l.src.as_str()), Some(warm_layer.src.as_str()));
        }
        })
        .await;
    }

    // Templates, a project as a JSON document, and a scene as a Bulk Create CSV.
    let listed = manage(&target, json!({ "resource": "templates" })).await;
    assert!(listed.text.contains("lower-third"), "{}", listed.text);
    let made = manage(
        &target,
        json!({ "resource": "templates", "action": "create", "id": "lower-third" }),
    )
    .await;
    assert!(made.ok, "{}", made.text);
    let made_doc = doc_of(made.data["project"].as_str().expect("id").to_string()).await;
    assert!(!made_doc.scenes[0].layers.is_empty());
    let exported = manage(
        &source,
        json!({ "resource": "document", "action": "export" }),
    )
    .await;
    assert!(
        exported.ok && std::path::Path::new(exported.data["path"].as_str().unwrap_or("")).is_file(),
        "{}",
        exported.text
    );
    let copy = manage(&source, json!({ "resource": "document", "action": "import", "document": exported.data["document"] })).await;
    assert!(copy.ok, "{}", copy.text);
    let sheet = manage(&source, json!({ "resource": "csv", "action": "template" })).await;
    assert!(sheet.ok && sheet.text.starts_with("id,"), "{}", sheet.text);
    let review = manage(
        &source,
        json!({ "resource": "csv", "action": "review", "csv": "id,Title\nbig,Hello" }),
    )
    .await;
    assert!(
        review.ok && review.text.contains("Preview: Created"),
        "{}",
        review.text
    );
    let peaks = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "manage", "id": source, "options": { "resource": "media", "action": "peaks", "id": "nope.wav" } }),
            caller.clone(),
        )
        .await;
    assert!(format!("{peaks:?}").contains("No media"), "{peaks:?}");
    assert_eq!(layers(&doc_of(clips).await).len(), 2);
}

/// retime snap:"song" moves a picture cut onto the song's strong onset, read from the song
/// file's saved .beats through the piece that plays it; with no saved grid it says so.
/// borrow_rhythm from a reference kino never saw is refused in plain words. (Its own future:
/// the caller's is near the stack's size.)
async fn retime_snaps_cuts_to_the_song(svc: &AgentService, caller: &CallerContext) {
    let edit = |project: &str, ops: Value| {
        let input = json!({ "project": project, "ops": ops });
        async move {
            svc.call(ToolVerb::Edit, input, caller.clone())
                .await
                .expect("call")
        }
    };
    let mut song_doc = create_document();
    for (name, start) in [("A", 0.0), ("B", 1.0)] {
        let mut shot = kino_schema::create_layer(kino_schema::LayerType::Video);
        shot.name = name.into();
        shot.src = "/api/media/bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb.mp4".into();
        (shot.media_start, shot.media_duration) = (start, if start > 0.0 { 2.0 } else { 1.0 });
        (shot.media_offset, shot.media_source_duration) = (2.0, 10.0);
        song_doc.scenes[0].layers.push(shot);
    }
    let song_id = "cccccccc-cccc-cccc-cccc-cccccccccccc.mp3";
    let mut song = kino_schema::create_layer(kino_schema::LayerType::Audio);
    song.name = "Song".into();
    song.src = format!("/api/media/{song_id}");
    (song.media_duration, song.media_offset) = (3.0, 2.0);
    song_doc.scenes[0].layers.push(song);
    let snapped = svc
        .store()
        .create_project(song_doc, None)
        .await
        .expect("song project")
        .document
        .id;
    let snap_op = json!([{ "op": "retime", "snap": "song", "from": 0, "to": 3, "reach": 0.25 }]);
    let none = edit(&snapped, snap_op.clone()).await;
    assert!(
        none.ok
            && none
                .text
                .contains("snap to song: no change (no song with saved beats in"),
        "{}",
        none.text
    );
    let song_file = svc.media().media_path(song_id);
    std::fs::create_dir_all(song_file.parent().expect("media root")).expect("media root");
    std::fs::write(
        format!("{}.beats", song_file.display()),
        r#"{"bpm":120,"confidence":0.9,"duration":30,"beats":[2.5,3,3.5],"onsets":[{"time":3.1,"weight":0.9}]}"#,
    )
    .expect("beats");
    let snap = edit(&snapped, snap_op).await;
    assert!(
        snap.ok && snap.text.contains("snap to song: 1 cut moved, reach 0.25 s (given), each layer keeps its file time: 1→1.1 (onset 0.9)"),
        "{}",
        snap.text
    );
    let moved = svc
        .store()
        .get_project(&snapped)
        .await
        .expect("read")
        .expect("project")
        .document;
    let b = &moved.scenes[0].layers[1];
    assert_eq!(
        (b.media_start, b.media_duration, b.media_offset),
        (1.1, 1.9, 2.1)
    );
    let refused = edit(
        &snapped,
        json!([{ "op": "borrow_rhythm", "ref": "yt:sample00001" }]),
    )
    .await;
    assert!(
        !refused.ok
            && refused
                .text
                .contains("yt:sample00001 is not in kino's references: search for it first"),
        "{}",
        refused.text
    );
}
