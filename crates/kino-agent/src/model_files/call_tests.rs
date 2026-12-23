//! Tests of `model_files` through whole agent calls.

use std::path::PathBuf;

use kino_schema::create_document;
use serde_json::json;

use crate::test_support::TempWorkspace;
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn an_imported_model_and_rive_file_draw_in_a_look_frame_and_a_render() {
    use base64::Engine as _;
    if kino_platform::WkWebViewScriptHost::discover_binary(None).is_none() {
        eprintln!("skipped: this build has no kino-script-host");
        return;
    }
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    if kino_platform::WkWebViewScriptHost::discover_libs(Some(&repo)).is_none() {
        eprintln!("skipped: no script-libraries (scripts/fetch-script-libraries.sh makes them)");
        return;
    }
    let ws = TempWorkspace::new("script-files");
    let svc = ws.service();
    let mut doc = create_document();
    let scene = &mut doc.scenes[0];
    (scene.width, scene.height, scene.duration) = (320.0, 180.0, 1.0);
    scene.background = kino_schema::Paint::solid("#000000");
    let pid = svc
        .store()
        .create_project(doc, None)
        .await
        .expect("create")
        .document
        .id;
    let call = async |verb, mut input: serde_json::Value| {
        input["project"] = json!(pid);
        Box::pin(svc.call(verb, input, CallerContext::for_channel("test")))
            .await
            .expect("call")
    };
    // The middle of a look frame and of a PNG render at 0.5 s.
    let pixels = async |name: &str, x: u32, y: u32| {
        let look = call(
            ToolVerb::Look,
            json!({ "mode": "frame", "t": 0.5, "width": 320 }),
        )
        .await;
        let png = base64::engine::general_purpose::STANDARD
            .decode(look.data["images"][0]["data"].as_str().expect("image"))
            .expect("base64");
        let looked = image::load_from_memory(&png).expect("png").to_rgba8();
        let out = ws.dir.join(format!("{name}.png"));
        let rendered = call(
            ToolVerb::Render,
            json!({ "format": "png", "at": 0.5, "out": out, "wait": true }),
        )
        .await;
        assert!(rendered.ok, "{}", rendered.text);
        let still = image::open(&out).expect("still").to_rgba8();
        (looked.get_pixel(x, y).0, still.get_pixel(x, y).0)
    };
    let red = |p: [u8; 4]| p[0] > 120 && p[1] < 60 && p[2] < 60;

    // The skill's 3D example as written, with the imported cube.
    let cube = ws.dir.join("cube.glb");
    std::fs::write(&cube, crate::model_files::cube_glb(None, None)).expect("glb");
    let imported = call(
        ToolVerb::Project,
        json!({ "action": "import", "file": cube }),
    )
    .await;
    let src = imported.data["media"]["src"]
        .as_str()
        .expect("src")
        .to_string();
    let skill = include_str!("../../../../skills/kino/references/script-3d.md");
    let section = &skill[skill
        .find("## Example: a model that turns once")
        .expect("example")..];
    let block = &section[section.find("```json\n").expect("json") + 8..];
    let mut example: serde_json::Value =
        serde_json::from_str(&block[..block.find("\n```").expect("end")]).expect("op");
    example["properties"]["values"]["model"] = json!(src);
    for (key, value) in [("x", 70), ("y", 0), ("width", 180), ("height", 180)] {
        example["properties"][key] = json!(value);
    }
    let added = call(ToolVerb::Edit, json!({ "ops": [example] })).await;
    assert!(added.ok, "{}", added.text);
    let (looked, still) = pixels("cube", 160, 90).await;
    assert!(
        red(looked) && red(still),
        "the red cube: {looked:?} {still:?}"
    );

    // A .riv's answer is the edit that plays it, as big as the video.
    let truck =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/test-fixtures/rive/truck.riv");
    let imported = call(
        ToolVerb::Project,
        json!({ "action": "import", "file": truck }),
    )
    .await;
    let next = imported.next.expect("next");
    let mut edit: serde_json::Value =
        serde_json::from_str(next.strip_prefix("edit ").expect("an edit")).expect("ops");
    assert_eq!(edit["ops"][0]["properties"]["width"], json!(320));
    edit["ops"]
        .as_array_mut()
        .expect("ops")
        .insert(0, json!({ "op": "delete_layer", "layer": "cube" }));
    let added = call(ToolVerb::Edit, edit).await;
    assert!(added.ok, "{}", added.text);
    // The truck's red ground fills the frame's left edge.
    let (looked, still) = pixels("truck", 20, 90).await;
    let lit = |p: [u8; 4]| u16::from(p[0]) + u16::from(p[1]) + u16::from(p[2]) > 120;
    assert!(lit(looked) && lit(still), "the truck: {looked:?} {still:?}");
}
