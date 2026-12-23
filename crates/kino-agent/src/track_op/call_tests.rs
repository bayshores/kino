//! Tests of `track_op` through whole agent calls.

use kino_schema::create_document;
use serde_json::{Value, json};

use crate::cutout_op::call_tests::cut_out_body;
use crate::test_support::TempWorkspace;
use crate::{CallerContext, ToolVerb};

/// Footage that follows and steadies: track keeps a path on the scene, pin makes a layer
/// follow it, stabilize plays a steadied copy. They run on the kino-cutout helper
/// (KINO_CUTOUT_HELPER, or kino.app's own); without it each is refused in plain words.
#[tokio::test]
async fn footage_follows_and_steadies() {
    let ws = TempWorkspace::new("footage");
    let svc = &ws.service();
    let created = svc.store().create_project(create_document(), None).await;
    let clips = created.expect("clip project").document.id;
    let clips = clips.as_str();
    let edit = |ops: Value| {
        let input = json!({ "project": clips, "ops": ops });
        async move {
            svc.call(ToolVerb::Edit, input, CallerContext::for_channel("test"))
                .await
                .expect("edit")
        }
    };
    let doc = || async {
        let found = svc.store().get_project(clips).await.expect("read");
        found.expect("project").document
    };
    // engine "color" (no helper, no FFmpeg): a gray card on a white screenshot keeps its fill
    // with keepInside, and the layer itself plays "<name> (clear).png".
    let tile = ws.dir.join("tile.png");
    let card = image::RgbaImage::from_fn(40, 30, |x, y| {
        let on_card = (10..30).contains(&x) && (8..22).contains(&y);
        image::Rgba(if on_card {
            [200, 200, 200, 255]
        } else {
            [255; 4]
        })
    });
    card.save(&tile).expect("tile.png");
    let import = json!({ "action": "import", "file": tile, "project": clips });
    let caller = CallerContext::for_channel("test");
    let imported = svc.call(ToolVerb::Project, import, caller).await;
    let tile_src = imported.expect("import").data["media"]["src"]
        .as_str()
        .expect("src")
        .to_string();
    let tile_layer = json!({ "op": "add_layer", "layerType": "image", "name": "Tile",
        "properties": { "src": tile_src, "x": 0, "y": 0, "width": 400, "height": 300 } });
    let grow = json!({ "op": "cut_out", "layer": "Tile", "engine": "color", "grow": 2 });
    let refused = edit(json!([tile_layer, grow])).await;
    assert!(
        !refused.ok && refused.text.contains("grow is for the subject engines"),
        "{}",
        refused.text
    );
    let cleared = edit(json!([tile_layer,
        { "op": "cut_out", "layer": "Tile", "engine": "color", "keepInside": true }
    ]))
    .await;
    assert!(
        cleared.ok
            && cleared
                .text
                .contains("cleared #ffffff (border) and the layer now plays tile (clear).png")
            && cleared.text.contains("76.7% clear, 0% partly"),
        "{}",
        cleared.text
    );
    let plays = doc().await.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Tile")
        .map(|l| l.src.clone());
    assert!(plays.is_some_and(|src| src != tile_src));
    // A shaky clip: a still pattern seen through a window that jumps a few pixels a frame.
    let walk = ws.dir.join("walk.mp4");
    let made_walk = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "smptehdbars=s=480x270:d=2:r=30",
        ])
        .args([
            "-vf",
            "crop=320:180:x='80+12*sin(n*1.7)':y='45+9*cos(n*2.3)'",
        ])
        .args(["-pix_fmt", "yuv420p"])
        .arg(&walk)
        .status()
        .is_ok_and(|s| s.success());
    if !made_walk {
        eprintln!("skipping track, pin and stabilize: no ffmpeg here");
        return;
    }
    let import = json!({ "action": "import", "file": walk, "project": clips });
    let imported = svc
        .call(
            ToolVerb::Project,
            import,
            CallerContext::for_channel("test"),
        )
        .await
        .expect("import");
    let walk_src = imported.data["media"]["src"].as_str().expect("src");
    let added = edit(json!([
        { "op": "add_layer", "layerType": "video", "name": "Walk",
          "properties": { "src": walk_src, "x": 0, "y": 0, "width": 1920, "height": 1080 } },
        { "op": "add_layer", "layerType": "text", "name": "Tag",
          "properties": { "text": "Tag", "x": 100, "y": 100, "width": 200, "height": 80 } },
    ]))
    .await;
    assert!(added.ok, "{}", added.text);
    let no_track = edit(json!([{ "op": "pin", "layer": "Tag", "to": "dot" }])).await;
    assert!(
        !no_track.ok && no_track.text.contains("make one first with track"),
        "{}",
        no_track.text
    );
    let tracked = edit(json!([
        { "op": "track", "layer": "Walk", "at": 1, "point": [50, 50], "name": "dot" }
    ]))
    .await;
    let helper = kino_platform::helpers::HelperDiscovery::for_current_process(None)
        .resolve(kino_platform::helpers::HelperKind::Cutout);
    if helper.is_none() {
        assert!(
            !tracked.ok && tracked.text.contains("kino-cutout helper"),
            "{}",
            tracked.text
        );
        let steadied = edit(json!([{ "op": "stabilize", "layer": "Walk" }])).await;
        assert!(
            !steadied.ok && steadied.text.contains("kino-cutout helper"),
            "{}",
            steadied.text
        );
        let cut = edit(json!([{ "op": "cut_out", "layer": "Walk" }])).await;
        assert!(
            !cut.ok && cut.text.contains("kino-cutout helper"),
            "{}",
            cut.text
        );
        // A move's own cut-out is optional: without the engine the move goes on and tints.
        let flash = json!([{ "op": "move", "name": "backdrop-flash", "layer": "Walk", "at": 0.3 }]);
        let flash = edit(flash).await;
        assert!(
            flash.ok
                && flash.text.contains("no cut-out made (")
                && flash.text.contains("the move goes on without it")
                && !flash.text.contains("made the subject"),
            "{}",
            flash.text
        );
        return;
    }
    Box::pin(cut_out_body(&ws, svc, clips)).await;
    assert!(
        tracked.ok && tracked.text.contains("frames at 30 fps"),
        "{}",
        tracked.text
    );
    let pinned = edit(json!([
        { "op": "pin", "layer": "Tag", "to": "dot", "offset": [0, -80] }
    ]))
    .await;
    assert!(pinned.ok, "{}", pinned.text);
    let pinned_doc = doc().await;
    let scene = &pinned_doc.scenes[0];
    let dot = &scene.tracks.as_ref().expect("tracks")[0];
    // The tracked point starts in the middle of the full-frame clip at file second 1.
    let mid = dot.samples.iter().find(|s| (s[0] - 1.0).abs() < 0.02);
    let mid = mid.expect("a sample at 1 s");
    assert!(
        (mid[1] - 960.0).abs() < 60.0 && (mid[2] - 540.0).abs() < 60.0,
        "{mid:?}"
    );
    let tag = scene.layers.iter().find(|l| l.name == "Tag").expect("tag");
    let pin = tag.pin.as_ref().expect("pin");
    assert_eq!(
        (pin.path.len(), pin.offset),
        (dot.samples.len(), [0.0, -80.0])
    );
    let freed = edit(json!([{ "op": "pin", "layer": "Tag", "to": null }])).await;
    assert!(
        freed.ok && freed.text.contains("unpinned"),
        "{}",
        freed.text
    );
    let steadied = edit(json!([{ "op": "stabilize", "layer": "Walk", "smooth": 1 }])).await;
    let replaced = steadied.text.contains("plays /api/media/");
    assert!(
        steadied.ok && (replaced || steadied.text.contains("kept original")),
        "{}",
        steadied.text
    );
    if replaced {
        let steady_doc = doc().await;
        let walk_layer = steady_doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Walk");
        let plays = walk_layer.map(|l| l.src.as_str());
        assert!(plays.is_some_and(|src| src != walk_src), "{plays:?}");
    }
}
