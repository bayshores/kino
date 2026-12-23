//! Tests of `surface_track` through whole agent calls.

use kino_schema::create_document;
use serde_json::{Value, json};

use crate::test_support::TempWorkspace;
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn a_layer_lies_on_a_flat_rectangle_of_a_moving_shot() {
    let ws = TempWorkspace::new("surface");
    let svc = ws.service();
    // A still picture seen by a camera that slides 44 pixels right and 14 down in a second.
    let file = ws.dir.join("wall.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "nullsrc=s=480x270:d=2:r=30",
        ])
        .args([
            "-vf",
            "geq=lum='128+90*sin(X/9)*cos(Y/7+X/31)':cb=128:cr=128,loop=-1:1,crop=320:180:x='20+n*1.5':y='20+n/2',trim=duration=2",
        ])
        .args(["-pix_fmt", "yuv444p"])
        .arg(&file)
        .status()
        .is_ok_and(|s| s.success());
    if !made {
        eprintln!("skipping the surface: no ffmpeg here");
        return;
    }
    let call = async |tool: ToolVerb, args: Value| {
        let answer = svc.call(tool, args, CallerContext::for_channel("test"));
        let answer = Box::pin(answer).await.expect("an answer");
        assert!(answer.ok, "{}", answer.text);
        answer
    };
    let made = svc.store().create_project(create_document(), None).await;
    let id = made.expect("a project").document.id;
    let import = json!({ "action": "import", "file": file, "project": id });
    let imported = call(ToolVerb::Project, import).await;
    let src = &imported.data["media"]["src"];
    let ops = json!([
        { "op": "add_layer", "layerType": "video", "name": "Wall",
          "properties": { "src": src, "x": 0, "y": 0, "width": 1920, "height": 1080 } },
        { "op": "add_layer", "layerType": "text", "name": "Tag",
          "properties": { "text": "Tag", "x": 100, "y": 100, "width": 200, "height": 80 } },
        { "op": "track", "layer": "Wall", "at": 0, "name": "page",
          "corners": [[40, 30], [90, 30], [90, 80], [40, 80]] },
        { "op": "pin", "layer": "Tag", "to": "page", "fill": true },
    ]);
    let edited = call(ToolVerb::Edit, json!({ "project": id, "ops": ops })).await;
    let said = "\"Tag\" lies on \"page\" in perspective";
    assert!(edited.text.contains(said), "{}", edited.text);
    let document = svc
        .store()
        .get_project(&id)
        .await
        .unwrap()
        .unwrap()
        .document;
    let scene = &document.scenes[0];
    let tag = scene.layers.iter().find(|l| l.name == "Tag").expect("tag");
    let context = kino_anim::evaluate::EvalContext::layer_default();
    for (t, wanted) in [(0.0, (1248.0, 594.0)), (1.0, (984.0, 510.0))] {
        let now = kino_anim::evaluate::evaluate_layer(tag, t, &context).expect("a place");
        let center = (now.x + tag.width / 2.0, now.y + tag.height / 2.0);
        let off = (center.0 - wanted.0).hypot(center.1 - wanted.1);
        assert!(off < 2.0, "{t} s: {center:?}, not {wanted:?}");
        assert!((now.scale_x * tag.width - 960.0).abs() < 12.0);
    }
}
