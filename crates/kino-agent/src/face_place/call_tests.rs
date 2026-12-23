//! Tests of `face_place` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};

#[tokio::test]
async fn place_on_a_face_puts_layers_where_the_shot_shows_it() {
    let ws = TempWorkspace::new("place-on-face");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Faces").await;
    std::fs::create_dir_all(ws.dir.join("media")).expect("media dir");
    // Dummy bytes: the faces come from the measure kept beside the file, never from a decode.
    let clip = |id: &str, samples: Value| {
        let file = svc.media().media_path(id);
        std::fs::write(&file, b"not-a-real-mp4").expect("clip");
        let record = json!({ "id": id, "name": id, "width": 1920, "height": 1080, "duration": 4 });
        std::fs::write(ws.dir.join(format!("media/{id}.json")), record.to_string())
            .expect("record");
        if samples.is_array() {
            let kept = json!({ "version": 2, "duration": 4, "samples": samples });
            crate::audio_measure::keep(&file, ".footage-v2", &kept);
        }
        json!({ "op": "add_layer", "layerType": "video", "name": if samples.is_array() { "Talk" } else { "Plain" },
            "properties": { "src": format!("/api/media/{id}"), "x": 100, "y": 50, "width": 640, "height": 360 } })
    };
    let ops = json!([
        clip("33333333-0000-4000-8000-000000000001.mp4", json!([
            { "t": 0.5, "faces": [[0.4, 0.2, 0.2, 0.4], [0.0, 0.0, 0.1, 0.1]] },
            { "t": 3.0, "faces": [] },
        ])),
        clip("33333333-0000-4000-8000-000000000002.mp4", Value::Null),
        { "op": "add_layer", "layerType": "ellipse", "name": "Dot", "properties": { "x": 0, "y": 0, "width": 40, "height": 40 } },
    ]);
    let made = edit_call(&svc, json!({ "project": pid, "ops": ops })).await;
    assert!(made.ok, "{}", made.text);
    let place = async |more: Value| {
        let mut op = json!({ "op": "place", "layers": ["Dot"], "of": "Talk", "at": 0.5 });
        for (key, value) in more.as_object().expect("fields") {
            op[key] = value.clone();
        }
        let answer = edit_call(&svc, json!({ "project": pid, "ops": [op] })).await;
        let saved = svc.store().get_project_readonly(&pid).await;
        let doc = saved.expect("read").expect("project").document.clone();
        let dot = doc.scenes[0].layers.iter().find(|l| l.name == "Dot");
        let dot = dot.expect("dot");
        (answer, [dot.x.round(), dot.y.round()])
    };
    // The biggest face is 40-60% across and 20-60% down: its mouth is 78% down that box.
    let (answer, at) = place(json!({ "on": "mouth" })).await;
    assert!(answer.ok, "{}", answer.text);
    assert_eq!(at, [400.0, 214.0], "{}", answer.text);
    assert!(answer.text.contains("the face kino found") && answer.text.contains("estimate"));
    // Above the head: the bottom edge, a gap over the face (16 px at 720p).
    let (answer, at) = place(json!({ "on": "above-head" })).await;
    assert!(answer.ok, "{}", answer.text);
    assert_eq!(at, [400.0, 66.0], "{}", answer.text);
    // A marked mouth wins over the found face.
    let mark = json!({ "op": "mark_subject", "layer": "Talk", "t": 0.5, "box": [40, 60, 20, 10], "part": "mouth" });
    let marked = edit_call(&svc, json!({ "project": pid, "ops": [mark] })).await;
    assert!(marked.ok, "{}", marked.text);
    let (answer, at) = place(json!({ "on": "mouth" })).await;
    assert_eq!(at, [400.0, 264.0], "{}", answer.text);
    assert!(answer.text.contains("(exact)"), "{}", answer.text);
    // No face there, or no such part: refused with the next call, and nothing moves.
    for (more, says) in [
        (
            json!({ "on": "mouth", "of": "Plain" }),
            "mark_subject {layer:\"Plain\", t:0.5, box:[x, y, w, h], part:\"face\"}",
        ),
        (
            json!({ "on": "mouth", "at": 3 }),
            "kino found no face in the saved samples",
        ),
        (
            json!({ "on": "nose" }),
            "on is mouth, eyes, between-eyes, face or above-head",
        ),
        (
            json!({ "on": "mouth", "of": "Dot" }),
            "needs a video layer in of",
        ),
    ] {
        let (answer, at) = place(more).await;
        assert!(
            !answer.ok && answer.text.contains(says),
            "{says}: {}",
            answer.text
        );
        assert_eq!(at, [400.0, 264.0]);
    }
}
