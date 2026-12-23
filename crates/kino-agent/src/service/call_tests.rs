//! Tests of `service` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project};
use crate::{AgentError, CallerContext, ToolResponse, ToolVerb, look, service};

#[tokio::test]
async fn status_edit_inspect_check_history_pipeline() {
    let ws = TempWorkspace::new("pipeline");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let pid = create_sample_project(&svc, "Launch Promo").await;

    // 1. status (empty scene)
    let st = svc
        .call(ToolVerb::Status, json!({ "project": pid }), caller.clone())
        .await
        .expect("status");
    assert!(st.ok);
    assert_eq!(st.data["rev"], 1);
    assert!(st.text.contains("Launch Promo"));

    // 2. edit with ergonomic aliases + common-mistakes auto-repair (add_text, color:"white", "48px", opacity 80)
    let ed = svc
        .call(
            ToolVerb::Edit,
            json!({
                "project": pid,
                "receiptId": "rcpt-001",
                "ops": [
                    {
                        "op": "add_text",
                        "id": "hero-title",
                        "name": "Hero Title",
                        "text": "Hello Kino",
                        "color": "white",
                        "fontSize": "48px",
                        "fontWeight": "bold",
                        "opacity": 80,
                        "x": 120,
                        "y": 140,
                        "width": 500,
                        "height": 90
                    },
                    {
                        "op": "add_animation",
                        "layer": "Hero Title",
                        "preset": "fade",
                        "start": "0.2s",
                        "duration": "500ms",
                        "easing": "easeOutBack"
                    },
                    { "op": "set_cues", "cues": [
                        { "name": "b1", "time": 0.5, "kind": "beat" },
                        { "name": "b2", "time": 1, "kind": "beat" },
                        { "name": "drop", "time": 1.5, "kind": "marker" },
                        { "name": "b3", "time": 2, "kind": "beat" }
                    ] }
                ]
            }),
            caller.clone(),
        )
        .await
        .expect("edit");
    assert!(ed.ok, "edit failed: {}", ed.text);
    assert_eq!(ed.data["rev"], 2);
    assert!(!ed.data["fixed"].as_array().unwrap().is_empty());

    // 3. inspect layer at t=0.5s (evaluated frame snapshot)
    let ins = svc
        .call(
            ToolVerb::Inspect,
            json!({ "project": pid, "layer": "L1", "at": 0.5 }),
            caller.clone(),
        )
        .await
        .expect("inspect");
    assert!(ins.ok);
    assert_eq!(ins.data["layer"]["name"], "Hero Title");
    assert_eq!(ins.data["at"], 0.5);
    let fade = &ins.data["layer"]["animations"][0];
    assert_eq!(fade["code"], "A1", "{}", ins.data);
    assert!(fade["from"].is_object() && fade["to"].is_object(), "{fade}");

    // 3b. inspect target forms: filtered cues beside a name (a comma inside [...] stays),
    // selectors, globs, and the original's refusals.
    let inspect = |input: Value| {
        let svc = &svc;
        let caller = caller.clone();
        async move {
            match svc.call(ToolVerb::Inspect, input, caller).await {
                Ok(r) => (r.ok, r.text, r.data),
                Err(e) => (false, e.to_string(), Value::Null),
            }
        }
    };
    let (ok, text, data) =
        inspect(json!({ "project": pid, "targets": "cues[kind=beat,from=1],Hero Title" })).await;
    assert!(ok, "{text}");
    assert!(text.starts_with("rev 2\nbeat 2: b2 1, b3 2\n"), "{text}");
    assert_eq!(
        (data["cues"].as_u64(), data["matched"].as_u64()),
        (Some(2), Some(1))
    );
    let (ok, text, _) = inspect(json!({ "project": pid, "ref": "Hero Title" })).await;
    assert!(
        ok && text.contains("inspect has no ref: it takes targets"),
        "{text}"
    );
    let (_, text, _) = inspect(json!({ "project": pid, "target": "cues[from=5]" })).await;
    assert!(text.ends_with("no cues in that time"), "{text}");
    let (ok, text, _) = inspect(json!({ "project": pid, "targets": ["cues[kind=drum]"] })).await;
    assert!(
        !ok && text.contains("kind is one of marker, beat"),
        "{text}"
    );
    for selector in [
        "text[fontSize>40]",
        "*[name~=\"hero\"]",
        "hero*",
        "animation[kind=in]",
    ] {
        let (ok, text, data) = inspect(json!({ "project": pid, "targets": [selector] })).await;
        assert!(ok && data["matched"] == 1, "{selector}: {text}");
    }
    let (_, text, data) =
        inspect(json!({ "project": pid, "targets": ["text[fontSize<20]"] })).await;
    assert!(
        text.ends_with("Nothing matched.") && data["matched"] == 0,
        "{text}"
    );
    for (input, says) in [
        (json!({ "targets": ["Hero Titel"] }), "Did you mean"),
        (json!({ "targets": [] }), "targets lists 1 to 10 names"),
        (
            json!({ "targets": ["cuts", "L1"] }),
            "cuts is inspected on its own",
        ),
        (
            json!({ "speech": "Hero Title" }),
            "is a text layer; give the audio",
        ),
    ] {
        let mut input = input;
        input["project"] = json!(pid);
        let (ok, text, _) = inspect(input).await;
        assert!(!ok && text.contains(says), "{says}: {text}");
    }
    let (ok, text, data) = inspect(json!({ "project": pid, "targets": ["cuts[from=1]"] })).await;
    assert!(
        ok && text.ends_with(": 0, 0 from 1s\nno cuts: the scene has no video or audio clips")
            && data["cuts"] == 0,
        "{text}"
    );

    // 4. check (155-rule data quality suite)
    let chk = svc
        .call(ToolVerb::Check, json!({ "project": pid }), caller.clone())
        .await
        .expect("check");
    assert!(chk.ok);
    assert!(chk.data["counts"]["error"].is_u64());

    // 5. edit via blocks_bridge (recipe + doodle)
    let blk = svc
        .call(
            ToolVerb::Edit,
            json!({
                "project": pid,
                "ops": [
                    { "op": "recipe", "name": "headline-reveal", "text": "Rust Engine" },
                    { "op": "doodle", "kind": "underline", "width": 200, "height": 24 }
                ]
            }),
            caller.clone(),
        )
        .await
        .expect("block edit");
    assert!(blk.ok, "block edit failed: {}", blk.text);
    assert_eq!(blk.data["rev"], 3);
    // The turn's save names the layers it added, so the app can mark them.
    let turns = svc.agent_state().read(&pid).await.expect("state").turns;
    let saved = turns
        .iter()
        .rev()
        .find_map(|t| t.edits.last())
        .expect("an edit record");
    assert!(
        saved["layers"]
            .as_array()
            .is_some_and(|ids| !ids.is_empty()),
        "edit record lists touched layers: {saved}"
    );

    // 6. history list, diff, undo, redo, restore
    let h_list = svc
        .call(
            ToolVerb::History,
            json!({ "project": pid, "action": "list" }),
            caller.clone(),
        )
        .await
        .expect("history list");
    assert!(h_list.ok);
    assert_eq!(h_list.data["rev"], 3);

    let h_diff = svc
        .call(
            ToolVerb::History,
            json!({ "project": pid, "action": "diff", "from": 1, "to": 3 }),
            caller.clone(),
        )
        .await
        .expect("history diff");
    assert!(h_diff.ok);
    assert!(
        !h_diff.data["diff"]["layersAdded"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let h_undo = svc
        .call(
            ToolVerb::History,
            json!({ "project": pid, "action": "undo" }),
            caller.clone(),
        )
        .await
        .expect("history undo");
    assert!(h_undo.ok);
    assert_eq!(h_undo.data["rev"], 4);

    let h_redo = svc
        .call(
            ToolVerb::History,
            json!({ "project": pid, "action": "redo" }),
            caller.clone(),
        )
        .await
        .expect("history redo");
    assert!(h_redo.ok);
    assert_eq!(h_redo.data["rev"], 5);

    let h_restore = svc
        .call(
            ToolVerb::History,
            json!({ "project": pid, "action": "restore", "rev": 2 }),
            caller.clone(),
        )
        .await
        .expect("history restore");
    assert!(h_restore.ok);
    assert_eq!(h_restore.data["rev"], 6);

    // A deleted scene comes back on its own, past the 50 kept versions, and later work stays.
    let read = || async { svc.store().get_project(&pid).await.unwrap().unwrap() };
    let mut entry = read().await;
    let mut outro = entry.document.scenes[0].clone();
    (outro.id, outro.name) = ("outro".to_string(), "Outro".to_string());
    outro.layers.clear();
    for step in 0..60 {
        let mut doc = entry.document.clone();
        match step {
            0 => doc.scenes.insert(0, outro.clone()),
            1 => drop(doc.scenes.remove(0)),
            _ => doc.name = format!("Later {step}"),
        }
        svc.store()
            .update_project(&pid, doc, entry.revision, Default::default())
            .await
            .expect("save");
        entry = read().await;
    }
    let restore = json!({ "project": pid, "action": "restore", "scene": "outro" });
    let list = svc
        .call(ToolVerb::History, json!({ "project": pid }), caller.clone())
        .await
        .expect("list");
    assert!(list.text.contains("'Outro' last in rev 7"), "{}", list.text);
    let back = svc
        .call(ToolVerb::History, restore.clone(), caller.clone())
        .await
        .expect("scene back");
    assert!(back.ok, "{}", back.text);
    let now = read().await.document;
    assert_eq!((&now.scenes[0], now.name.as_str()), (&outro, "Later 59"));
    // Asked again, it says the scene is there already and saves nothing.
    let again = svc.call(ToolVerb::History, restore, caller.clone()).await;
    assert!(again.is_err() || !again.unwrap().ok);
}

#[tokio::test]
async fn all_ten_verbs_dispatch_cleanly() {
    let ws = TempWorkspace::new("all-ten");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");

    // 1. project (new)
    let proj = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "new", "name": "Ten Verb Demo" }),
            caller.clone(),
        )
        .await
        .expect("project new");
    assert!(proj.ok);
    let pid = proj.data["project"]
        .as_str()
        .or_else(|| proj.data["project"]["id"].as_str())
        .or_else(|| proj.data["id"].as_str())
        .expect("project id")
        .to_string();

    // 2. status
    let st = svc
        .call(ToolVerb::Status, json!({ "project": pid }), caller.clone())
        .await
        .expect("status");
    assert!(st.ok);

    // 3. edit
    let ed = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [{ "op": "add_rect", "name": "Box", "width": 120, "height": 80 }] }),
            caller.clone(),
        )
        .await
        .expect("edit");
    assert!(ed.ok);

    // 4. inspect
    let ins = svc
        .call(ToolVerb::Inspect, json!({ "project": pid }), caller.clone())
        .await
        .expect("inspect");
    assert!(ins.ok);

    // 5. check
    let chk = svc
        .call(ToolVerb::Check, json!({ "project": pid }), caller.clone())
        .await
        .expect("check");
    assert!(chk.ok);

    // 6. notes (add + list)
    let nt = svc
        .call(
            ToolVerb::Notes,
            json!({ "project": pid, "action": "add", "text": "Tighten intro timing" }),
            caller.clone(),
        )
        .await
        .expect("notes add");
    assert!(nt.ok);

    // 7. library (summary + looks)
    let lib = svc
        .call(
            ToolVerb::Library,
            json!({ "topic": "summary" }),
            caller.clone(),
        )
        .await
        .expect("library");
    assert!(lib.ok);

    // 8. history (list)
    let hist = svc
        .call(
            ToolVerb::History,
            json!({ "project": pid, "action": "list" }),
            caller.clone(),
        )
        .await
        .expect("history");
    assert!(hist.ok);

    // 9. render (list)
    let rnd = svc
        .call(
            ToolVerb::Render,
            json!({ "project": pid, "action": "list" }),
            caller.clone(),
        )
        .await
        .expect("render list");
    assert!(rnd.ok);

    // 10. look (bounds / palette or frame; if headless without GPU, clean error or ok)
    let lk = svc
        .call(
            ToolVerb::Look,
            json!({ "project": pid, "mode": "palette" }),
            caller,
        )
        .await;
    match lk {
        Ok(answer) => {
            let image = &answer.data["images"][0];
            assert_eq!(image["mime"], "image/jpeg");
            assert!(
                image["data"]
                    .as_str()
                    .is_some_and(|d| d.starts_with("/9j/"))
            );
        }
        Err(error) => assert!(matches!(error, AgentError::Render(_)), "{error}"),
    }

    // The videos page asks for one small picture per video: kept on disk per revision, so
    // the second ask returns the same file without rendering again.
    match look::list_poster(&svc, &pid).await {
        Ok(Some(path)) => {
            assert!(path.starts_with(ws.dir.join("cache").join("posters")));
            assert!(std::fs::metadata(&path).is_ok_and(|m| m.len() > 0));
            let again = look::list_poster(&svc, &pid).await.expect("kept poster");
            assert_eq!(again, Some(path));
        }
        Ok(None) | Err(AgentError::Render(_)) => {}
        Err(err) => panic!("list poster: {err}"),
    }
}

#[tokio::test]
async fn perf_budget_readonly_verbs_never_write_store() {
    let ws = TempWorkspace::new("perf-budget");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let pid = create_sample_project(&svc, "Perf Budget").await;

    // Warm caches once.
    let _ = svc
        .call(ToolVerb::Status, json!({ "project": pid }), caller.clone())
        .await
        .expect("warm status");

    // Verify read-only verbs perform 0 store writes and <= 1 state write.
    for (verb, payload) in [
        (ToolVerb::Status, json!({ "project": pid })),
        (ToolVerb::Inspect, json!({ "project": pid })),
        (ToolVerb::Check, json!({ "project": pid })),
        (
            ToolVerb::History,
            json!({ "project": pid, "action": "list" }),
        ),
    ] {
        let before = (
            svc.store().counters().snapshot(),
            svc.agent_state().counters().snapshot(),
        );
        let resp = svc
            .call(verb, payload, caller.clone())
            .await
            .expect("readonly call");
        assert!(resp.ok);
        let store = svc.store().counters().snapshot().delta(&before.0);
        let state = svc.agent_state().counters().snapshot().delta(&before.1);
        assert_eq!(
            store.store_writes,
            0,
            "{} must not write store.json",
            verb.as_str()
        );
        assert!(
            state.state_writes <= 1,
            "{} wrote agent state {} times (budget <= 1)",
            verb.as_str(),
            state.state_writes
        );
    }

    // Verify edit writes store.json exactly once and agent state <= 2 times.
    let before_edit = (
        svc.store().counters().snapshot(),
        svc.agent_state().counters().snapshot(),
    );
    let edit_resp = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [{ "op": "add_rect", "name": "Perf Box", "width": 100, "height": 60 }] }),
            caller,
        )
        .await
        .expect("edit");
    assert!(edit_resp.ok);
    let store = svc.store().counters().snapshot().delta(&before_edit.0);
    let state = svc
        .agent_state()
        .counters()
        .snapshot()
        .delta(&before_edit.1);
    assert_eq!(store.store_writes, 1, "edit must write store.json once");
    assert!(
        state.state_writes <= 2,
        "edit wrote agent state {} times (budget <= 2)",
        state.state_writes
    );
}

#[test]
fn token_budget_truncation_preserves_utf8() {
    let huge = "🎬 ".repeat(12_000);
    let resp = ToolResponse::ok(json!({}), huge);
    let bounded = service::enforce_token_budget(resp);
    assert!(bounded.text.len() <= service::MAX_RESPONSE_BYTES);
    assert!(
        bounded
            .text
            .contains("truncated to stay within 8,000-token budget")
    );
}

#[tokio::test]
#[ignore = "hand-run --release benchmark: 30 projects, 60 animated layers each"]
async fn perf_30_projects_60_layers_bench() {
    let ws = TempWorkspace::new("perf-30x60");
    let svc = ws.service();
    let caller = CallerContext::for_channel("perf");

    for p_idx in 0..30usize {
        let id = format!("perf-{p_idx}");
        let created = svc
            .call(
                ToolVerb::Project,
                json!({
                    "action": "create",
                    "id": id,
                    "name": format!("Perf {p_idx}"),
                    "width": 1920,
                    "height": 1080,
                    "duration": 6
                }),
                caller.clone(),
            )
            .await
            .expect("create perf project");
        assert!(created.ok, "create {id}: {}", created.text);

        let ops: Vec<Value> = (0..60usize)
            .map(|i| {
                let mut props = json!({
                    "x": 40 + (i % 10) * 180,
                    "y": 60 + (i / 10) * 160,
                    "width": 160,
                    "height": 120,
                });
                let layer_type = if i % 3 != 0 {
                    props["fill"] = json!("#3CC8B4");
                    "rectangle"
                } else {
                    props["text"] = json!(format!("Line {i}"));
                    props["fontSize"] = json!(48);
                    props["fill"] = json!("#F0F0F0");
                    "text"
                };
                json!({
                    "op": "add_layer",
                    "layerType": layer_type,
                    "name": format!("layer {i}"),
                    "properties": props,
                    "animations": [{
                        "preset": "preset-fade",
                        "start": (i % 12) as f64 * 0.2,
                        "duration": 0.6
                    }]
                })
            })
            .collect();

        let edited = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": id, "ops": ops }),
                caller.clone(),
            )
            .await
            .expect("seed 60 layers");
        assert!(edited.ok, "seed {id}: {}", edited.text);
    }

    let project = "perf-0";
    // Warmup once per verb.
    assert!(
        svc.call(
            ToolVerb::Status,
            json!({ "project": project }),
            caller.clone()
        )
        .await
        .unwrap()
        .ok
    );
    assert!(
        svc.call(
            ToolVerb::Inspect,
            json!({ "project": project, "targets": ["s1"] }),
            caller.clone()
        )
        .await
        .unwrap()
        .ok
    );
    assert!(
        svc.call(
            ToolVerb::Check,
            json!({ "project": project, "pixels": false }),
            caller.clone()
        )
        .await
        .unwrap()
        .ok
    );
    assert!(svc.call(ToolVerb::Edit, json!({ "project": project, "ops": [{ "op": "update_layer", "layer": "layer 1", "properties": { "x": 299 } }] }), caller.clone()).await.unwrap().ok);

    fn median_ms(mut samples: Vec<f64>) -> f64 {
        samples.sort_by(|a, b| a.total_cmp(b));
        samples[samples.len() / 2]
    }

    let iters = 10usize;
    let mut status_ms = Vec::with_capacity(iters);
    let mut inspect_ms = Vec::with_capacity(iters);
    let mut check_ms = Vec::with_capacity(iters);
    let mut edit_ms = Vec::with_capacity(iters);

    // Sequential benchmark batches (10 timed runs each after warmup).
    for _ in 0..iters {
        let t0 = std::time::Instant::now();
        assert!(
            svc.call(
                ToolVerb::Status,
                json!({ "project": project }),
                caller.clone()
            )
            .await
            .unwrap()
            .ok
        );
        status_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    for _ in 0..iters {
        let t0 = std::time::Instant::now();
        assert!(
            svc.call(
                ToolVerb::Inspect,
                json!({ "project": project, "targets": ["s1"] }),
                caller.clone()
            )
            .await
            .unwrap()
            .ok
        );
        inspect_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    for _ in 0..iters {
        let t0 = std::time::Instant::now();
        assert!(
            svc.call(
                ToolVerb::Check,
                json!({ "project": project, "pixels": false }),
                caller.clone()
            )
            .await
            .unwrap()
            .ok
        );
        check_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    for i in 0..iters {
        let t0 = std::time::Instant::now();
        assert!(
            svc.call(
                ToolVerb::Edit,
                json!({ "project": project, "ops": [{ "op": "update_layer", "layer": "layer 1", "properties": { "x": 310 + i } }] }),
                caller.clone()
            )
            .await
            .unwrap()
            .ok
        );
        edit_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    // The first check on a new revision: nothing kept for it yet.
    let mut fresh_check_ms = Vec::with_capacity(iters);
    for i in 0..iters {
        let moved = json!({ "project": project, "ops": [{ "op": "update_layer", "layer": "layer 1", "properties": { "x": 400 + i } }] });
        assert!(
            svc.call(ToolVerb::Edit, moved, caller.clone())
                .await
                .unwrap()
                .ok
        );
        let t0 = std::time::Instant::now();
        let checked = json!({ "project": project, "pixels": false });
        assert!(
            svc.call(ToolVerb::Check, checked, caller.clone())
                .await
                .unwrap()
                .ok
        );
        fresh_check_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    println!(
        "first check on a new revision, median of {iters}: {:.2}ms",
        median_ms(fresh_check_ms)
    );

    println!(
        "30-project 60-layer --release medians (10 runs): status={:.2}ms (Node 9.0ms) inspect={:.2}ms (Node 4.5ms) check={:.2}ms (Node 30.2ms) edit={:.2}ms (Node 67.1ms)",
        median_ms(status_ms),
        median_ms(inspect_ms),
        median_ms(check_ms),
        median_ms(edit_ms),
    );
}
