//! Tests of `match_cuts` through whole agent calls.

use kino_schema::create_document;
use serde_json::{Value, json};

use crate::test_support::TempWorkspace;
use crate::{CallerContext, ToolVerb};

/// `look source` names the pairs once there are two videos, the pairs come as a picture with
/// codes, and `match_cut` puts one in the scene. Two clips with the same lines in other
/// colors match without the kino-measure helper too.
#[tokio::test]
async fn two_clips_that_line_up_are_found_and_cut_together() {
    let ws = TempWorkspace::new("match-cut");
    let svc = &ws.service();
    let created = svc.store().create_project(create_document(), None).await;
    let pid = created.expect("project").document.id;
    let call = |verb: ToolVerb, mut input: Value| {
        input["project"] = json!(pid);
        async move {
            let caller = CallerContext::for_channel("test");
            svc.call(verb, input, caller).await.expect("an answer")
        }
    };
    let pairs_call = r#"look {"mode":"source","pairs":true}"#;
    for (name, hue) in [("red", 0), ("blue", 140)] {
        let file = ws.dir.join(format!("{name}.mp4"));
        let picture = format!("testsrc=s=320x180:d=4:r=12,hue=h={hue}");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", &picture])
            .args(["-pix_fmt", "yuv420p"])
            .arg(&file)
            .status();
        assert!(made.is_ok_and(|status| status.success()));
        call(
            ToolVerb::Project,
            json!({ "action": "import", "file": file }),
        )
        .await;
        let source = call(ToolVerb::Look, json!({ "mode": "source" })).await;
        let named = source.next.as_deref() == Some(pairs_call);
        assert_eq!(named, name == "blue", "{:?}", source.next);
    }
    let found = call(ToolVerb::Look, json!({ "mode": "source", "pairs": true })).await;
    assert!(found.text.contains("\nC1 "), "{}", found.text);
    let picture = found.data["path"].as_str().expect("a picture");
    assert!(std::path::Path::new(picture).is_file());
    assert!(found.next.is_some_and(|next| next.contains("match_cut")));

    let ops = json!([
        { "op": "add_layer", "layerType": "text", "name": "title", "text": "Hi" },
        { "op": "match_cut", "pair": "C1", "at": 1 },
        { "op": "match_cut", "from": { "layer": "c1-in" }, "to": { "clip": "red.mp4", "t": 1 }, "at": 2 },
    ]);
    let made = call(ToolVerb::Edit, json!({ "ops": ops })).await;
    assert!(made.ok, "{}", made.text);
    let saved = svc.store().get_project(&pid).await.expect("read");
    let scene = saved.expect("project").document.scenes.remove(0);
    let layers: Vec<(&str, f64, f64)> = scene
        .layers
        .iter()
        .map(|l| (l.name.as_str(), l.media_start, l.media_duration))
        .collect();
    assert_eq!(layers.len(), 4, "{layers:?}");
    assert_eq!((layers[0].0, layers[0].1 + layers[0].2), ("c1-out", 1.0));
    assert_eq!(layers[1], ("c1-in", 1.0, 1.0));
    // The second cut leaves the first one as it was, though that one needed no correction.
    assert_eq!(
        found.data["pairs"][0]["to"]["t"],
        scene.layers[1].media_offset
    );
    assert_eq!((layers[2].0, layers[2].1), ("red-in", 2.0));
    assert_eq!(layers[3].0, "title");
    let seen = json!({ "mode": "frame", "times": [0.9667, 1, 1.9667, 2] });
    assert!(call(ToolVerb::Look, seen).await.ok);
}
