//! Tests of `footage_compose` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn compose_footage_builds_an_edit_from_the_clips_and_again_replaces_it() {
    let ws = TempWorkspace::new("compose-footage");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Orbit trailer").await;
    // Its fields are checked before anything is measured.
    let empty = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "compose", "footage": [] }] }),
    ))
    .await;
    assert!(
        empty
            .text
            .contains("footage is a list of 1 to 12 imported clips"),
        "{}",
        empty.text
    );
    // An eight-second moving clip, no sound (made by ffmpeg); skipped without ffmpeg.
    let clip = ws.dir.join("moving.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .args(["testsrc2=s=320x180:d=8:r=24", "-pix_fmt", "yuv420p"])
        .arg(&clip)
        .status()
        .is_ok_and(|s| s.success());
    if !made {
        eprintln!("skipped: ffmpeg is not on this computer");
        return;
    }
    let caller = CallerContext::for_channel("test");
    let import = json!({ "action": "import", "file": clip, "project": pid });
    Box::pin(svc.call(ToolVerb::Project, import, caller))
        .await
        .expect("import");
    let compose = json!({ "project": pid, "ops": [{ "op": "compose", "footage": ["moving"] }] });
    // A dry run shows the whole plan in words and saves nothing.
    let mut dry = compose.clone();
    dry["dry_run"] = json!(true);
    let planned = Box::pin(edit_call(&svc, dry)).await;
    let plan = planned.data["plan"].as_array().cloned().unwrap_or_default();
    assert!(
        planned.ok
            && plan.len() > 2
            && plan
                .iter()
                .any(|l| l.as_str().is_some_and(|l| l.starts_with("shot 1: ")))
            && planned.data.get("finished").is_none(),
        "{}",
        planned.text
    );
    let built = Box::pin(edit_call(&svc, compose.clone())).await;
    // The edit is finished before it is saved: check's safe fixes, what is left, and the
    // next call; the receipt keeps 2 lines of the plan.
    let finished = &built.data["finished"];
    // The synthetic 320x180 clip upscaled to 1920x1080 always leaves at least one
    // `soft_upscale` error regardless of which seeded deck treatment the project UUID deals,
    // so finished.next must deterministically route to check {fix:"auto"}.
    assert!(
        finished["errors"].as_u64().is_some_and(|n| n >= 1)
            && finished["left"].as_array().is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item.as_str().is_some_and(|s| s.contains("soft_upscale")))
            }),
        "{}",
        built.data
    );
    assert!(
        finished["fixed"].is_u64()
            && finished["next"].as_str() == Some("check {\"fix\":\"auto\"}")
            && built.data["plan"].as_array().is_some_and(|p| p.len() == 2),
        "{}",
        built.data
    );
    assert!(
        built.ok
            && built
                .text
                .contains("compose 'Scene 1' from footage: 1920×1080 ")
            && !built.text.contains(".0 s, ")
            && built.text.contains("brand orbit made for this edit: "),
        "{}",
        built.text
    );
    let made_ids = |doc: &kino_schema::Document| {
        doc.scenes[0].footage.clone().expect("footage")["made"].clone()
    };
    let first = svc
        .store()
        .get_project(&pid)
        .await
        .expect("project")
        .expect("saved")
        .document;
    let made = made_ids(&first);
    assert!(
        made.as_array()
            .is_some_and(|m| m.iter().any(|id| id == "shot-1")),
        "{made}"
    );
    assert_eq!(
        first.scenes[0].background,
        kino_schema::Paint::Solid("#0A0A0C".into())
    );
    // Composing again replaces only what it made.
    let again = Box::pin(edit_call(&svc, compose)).await;
    assert!(again.ok, "{}", again.text);
    let second = svc
        .store()
        .get_project(&pid)
        .await
        .expect("project")
        .expect("saved")
        .document;
    assert_eq!(made_ids(&second), made);
    assert_eq!(second.scenes[0].layers.len(), first.scenes[0].layers.len());
    // In a tall frame the wide clip is a card over its blurred copy, until the people scan
    // saved beside the file (with saliency) says where the eye goes: then it fills the frame
    // around it.
    let shot_kind = |doc: &kino_schema::Document| {
        let shot = doc.scenes[0].layers.iter().find(|l| l.id == "shot-1");
        shot.map(|l| l.layer_type).expect("shot-1")
    };
    let tall = json!({ "project": pid, "ops": [{ "op": "compose", "footage": ["moving"], "format": "9:16" }] });
    let card = Box::pin(edit_call(&svc, tall.clone())).await;
    assert!(card.ok, "{}", card.text);
    let store = svc.store();
    let carded = store.get_project(&pid).await.expect("read").expect("saved");
    let carded = carded.document;
    // Default framing fills the 9:16 frame (blur-fill card default retired in P1).
    assert_eq!(shot_kind(&carded), kino_schema::LayerType::Video);
    let src = carded.scenes[0].layers.iter().find(|l| l.id == "shot-1");
    let id = src
        .and_then(|l| l.src.rsplit('/').next())
        .expect("media id");
    let samples: Vec<Value> = (0..16)
        .map(|i| json!({ "t": f64::from(i) * 0.5, "faces": [], "subjects": [{ "box": [0.1, 0.3, 0.12, 0.3], "kind": "saliency" }] }))
        .collect();
    let sidecar = svc.media().sidecar_path(id, ".subjects-v1");
    let scan = json!({ "version": 1, "saliency": true, "samples": samples });
    std::fs::write(&sidecar, scan.to_string()).expect("people scan");
    let filled = Box::pin(edit_call(&svc, tall)).await;
    assert!(filled.ok, "{}", filled.text);
    let filled = store.get_project(&pid).await.expect("read").expect("saved");
    let filled = filled.document;
    let shot = filled.scenes[0].layers.iter().find(|l| l.id == "shot-1");
    let shot = shot.expect("shot-1");
    assert!(
        shot.layer_type == kino_schema::LayerType::Video && shot.width > 1080.0,
        "{shot:?}"
    );
}
