//! Tests of `frame_shot_op` through whole agent calls.

use kino_schema::create_document;
use serde_json::json;

use crate::test_support::{TempWorkspace, edit_call};

#[tokio::test]
async fn frame_shot_frames_a_video_from_its_media_record_and_burned_marks() {
    let ws = TempWorkspace::new("frame-shot");
    let svc = ws.service();
    let mut doc = create_document();
    doc.scenes[0].width = 1280.0;
    doc.scenes[0].height = 720.0;
    let mut clip = kino_schema::create_layer(kino_schema::LayerType::Video);
    clip.name = "Clip".to_string();
    clip.src = "/api/media/ab12cd34.mp4".to_string();
    (clip.x, clip.y, clip.width, clip.height) = (100.0, 100.0, 640.0, 360.0);
    let drift = json!({ "kind": "custom", "id": "drift", "name": "Drift", "start": 0, "duration": 1,
        "easing": "linear", "from": { "x": 100 }, "to": { "x": 200 } });
    clip.animations
        .push(serde_json::from_value(drift).expect("animation"));
    doc.scenes[0].layers.push(clip);
    let pid = svc
        .store()
        .create_project(doc, None)
        .await
        .expect("create project")
        .document
        .id;
    let frame = json!({ "project": pid, "ops": [{ "op": "frame_shot", "layer": "Clip" }] });

    // Not in the media library: refused with the original's words.
    let missing = Box::pin(edit_call(&svc, frame.clone())).await;
    assert!(
        !missing.ok
            && missing
                .text
                .contains("frame_shot needs Clip's file in kino's media library"),
        "{}",
        missing.text
    );

    // The record gives the size; no people scan yet, and the drift still moves the old box.
    let record_file = ws.dir.join("media/ab12cd34.mp4.json");
    let record = json!({ "id": "ab12cd34.mp4", "name": "clip.mp4", "width": 1920, "height": 1080 });
    std::fs::write(&record_file, record.to_string()).expect("record");
    let filled = Box::pin(edit_call(&svc, frame.clone())).await;
    assert!(filled.ok, "{}", filled.text);
    for note in [
        "frame_shot Clip: filled the frame (1280×720 at 0, 0)",
        "frame_shot Clip: no faces measured for this file yet",
        "frame_shot Clip: 1 animation on it still move or scale the layer",
    ] {
        assert!(filled.text.contains(note), "{note}: {}", filled.text);
    }

    // A logo burned into the top-right corner: the crop zooms past it.
    let marked = json!({ "id": "ab12cd34.mp4", "name": "clip.mp4", "width": 1920, "height": 1080,
        "footage": { "marks": [{ "box": [0.88, 0.04, 0.08, 0.06], "where": "top-right" }] } });
    std::fs::write(&record_file, marked.to_string()).expect("marked record");
    let past = Box::pin(edit_call(&svc, frame.clone())).await;
    assert!(
        past.ok
            && past.text.contains(
                "frame_shot Clip: the mark burned into its top-right stays outside the crop ("
            ),
        "{}",
        past.text
    );
    let again = Box::pin(edit_call(&svc, frame)).await;
    assert!(
        again
            .text
            .contains("frame_shot Clip: already framed (kino's crop is where it is)"),
        "{}",
        again.text
    );
}
