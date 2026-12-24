//! Tests of `edit` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn a_name_made_in_an_edit_works_for_its_later_ops_and_programs() {
    let ws = TempWorkspace::new("names-in-one-edit");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Names").await;
    let caller = CallerContext::for_channel("test");
    let word = |name: &str| json!({ "op": "add_layer", "layerType": "text", "name": name, "properties": { "text": name, "z": -1 } });
    let ops = json!([
        word("a"), word("b"), word("tag"),
        { "op": "set_code", "name": "ink", "code": "fn ink(c: vec4f) -> vec4f { return c; }" },
        { "op": "add_layer", "layerType": "rectangle", "name": "page", "properties": { "width": 1280, "height": 720 } },
        { "op": "group_layers", "layers": ["a", "b"], "name": "note" },
        { "op": "update_layer", "layer": "note", "properties": { "opacity": 0.5 } },
        { "op": "add_animation", "layer": "note", "preset": "preset-fade", "start": 0, "duration": 0.5 },
        { "op": "add_animation", "layer": "page", "effect": "program", "start": 0, "duration": 5,
          "code": "//! input note\n//! input tag\n//! use ink\nfn paint(uv: vec2f) -> vec4f { return ink(note(uv)) + tag(uv); }",
          "inputs": { "note": "note", "tag": "tag" } },
    ]);
    let made = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": ops }),
            caller,
        )
        .await
        .expect("one edit");
    assert!(made.ok, "{}", made.text);
    assert!(made.text.contains("ignored z on \"tag\""), "{}", made.text);
    let saved = svc.store().get_project_readonly(&pid).await;
    let doc = &saved.expect("read").expect("project").document;
    let layer = |name: &str| {
        let found = doc.scenes[0].layers.iter().find(|l| l.name == name);
        found.unwrap_or_else(|| panic!("{name}"))
    };
    assert_eq!(
        (layer("note").opacity, layer("note").animations.len()),
        (0.5, 1)
    );
    let program = serde_json::to_value(&layer("page").animations[0]).expect("program");
    let ids = json!({ "note": layer("note").id, "tag": layer("tag").id });
    assert_eq!(program["inputs"], ids, "{program}");

    // A group made as a layer, an empty scene made as long as its layer, a layer moved in
    // time, and a group read by a program with everything in it hidden.
    let send = async |ops: Value| {
        let input = json!({ "project": pid, "ops": ops });
        let caller = CallerContext::for_channel("test");
        svc.call(ToolVerb::Edit, input, caller).await.expect("edit")
    };
    let said = send(json!([
        { "op": "add_scene", "name": "water", "properties": { "id": "water", "duration": 5 } },
        { "op": "add_layer", "scene": "water", "layerType": "text", "name": "drop", "duration": 15,
          "properties": { "text": "drop", "x": 200, "y": 100, "visible": false } },
        { "op": "add_layer", "scene": "water", "layerType": "text", "name": "drip",
          "properties": { "text": "drip", "x": 200, "y": 300, "visible": false } },
        { "op": "add_layer", "scene": "water", "layerType": "group", "name": "words",
          "properties": { "children": ["drop", "drip"], "opacity": 0.5 } },
        { "op": "update_layer", "layer": "drop", "properties": { "x": 10, "y": 20 } },
        { "op": "update_layer", "layer": "drop", "start": 2, "duration": 3 },
        { "op": "add_layer", "scene": "water", "layerType": "rectangle", "name": "sea" },
        { "op": "add_animation", "layer": "sea", "effect": "program", "start": 0, "duration": 5,
          "inputs": { "words": "words" }, "code": "//! input words\nfn paint(uv: vec2f) -> vec4f { return words(uv); }" },
    ]))
    .await;
    for line in [
        "the scene is 15 s long now (was 5 s)",
        "drop is on screen 2-5 s (was 0-15 s)",
        "add_layer group with children -> group_layers",
        "drop is inside the group words, so its x and y count from the group's corner: in the frame it is at 210, 120",
        "words is read by a program but draws nothing",
    ] {
        assert!(said.text.contains(line), "{line}: {}", said.text);
    }
    // letterSpacing is a percentage of the font size, so a pixel value comes out huge.
    let wide = json!([{ "op": "update_layer", "layer": "tag",
        "properties": { "letterSpacing": 60, "fontSize": 200 } }]);
    let said = send(wide).await.text;
    assert!(said.contains("120 px after every letter"), "{said}");
    assert!(said.contains("For 60 px write 30"), "{said}");
    let look = json!({ "project": pid, "targets": ["drop"] });
    let listed = svc.call(ToolVerb::Inspect, look, CallerContext::for_channel("test"));
    let listed = listed.await.expect("inspect").text;
    assert!(listed.contains("2 animations:"), "{listed}");
    assert!(listed.contains("Hide (hide) at 5 s"), "{listed}");

    // A shared piece that changes in a later edit changes the program, and is read back alone.
    let new = json!([{ "op": "set_code", "name": "ink", "code": "fn ink(c: vec4f) -> vec4f { return c * 0.5; }" }]);
    for (verb, input, says) in [
        (
            ToolVerb::Edit,
            json!({ "project": pid, "ops": new }),
            "the piece ink changed, and with it the programs on page",
        ),
        (
            ToolVerb::Inspect,
            json!({ "project": pid, "targets": ["code:ink"] }),
            "return c * 0.5;",
        ),
        (
            ToolVerb::Library,
            json!({ "topic": "op", "name": "velocity" }),
            "\"op\":\"move\"",
        ),
    ] {
        let answer = svc
            .call(verb, input, CallerContext::for_channel("test"))
            .await;
        let answer = answer.expect("an answer");
        assert!(answer.text.contains(says), "{}", answer.text);
    }

    // A new version of a piece that its program cannot use: refused, unless a later op of the
    // same edit gives the layer another program. The old piece may go in that edit too.
    let try_edit = async |ops: Value| {
        let input = json!({ "project": pid, "ops": ops });
        let caller = CallerContext::for_channel("test");
        match svc.call(ToolVerb::Edit, input, caller).await {
            Ok(answer) => (answer.ok, answer.text),
            Err(e) => (false, e.to_string()),
        }
    };
    let other = json!({ "op": "set_code", "name": "ink", "code": "fn dye(c: vec4f) -> vec4f { return c; }" });
    let (ok, said) = try_edit(json!([other])).await;
    assert!(!ok && said.contains("A later op of this edit"), "{said}");
    let gone = json!({ "op": "delete_layer", "layer": "page" });
    let page = json!({ "op": "add_layer", "scene": "s1", "layerType": "rectangle", "name": "sheet",
        "properties": { "width": 1280, "height": 720 } });
    let drawn = json!({ "op": "add_animation", "layer": "sheet", "effect": "program", "start": 0,
        "duration": 5, "code": "//! use ink\nfn paint(uv: vec2f) -> vec4f { return dye(vec4f(uv, 1.0, 1.0)); }" });
    let (ok, said) = try_edit(json!([other, gone, page, drawn])).await;
    assert!(ok, "{said}");
    let none = json!({ "op": "set_code", "name": "ink", "code": null });
    let (ok, said) = try_edit(json!([none, page])).await;
    assert!(!ok && said.contains("still used by sheet"), "{said}");
    let (ok, said) = try_edit(json!([none, { "op": "delete_layer", "layer": "sheet" }])).await;
    assert!(ok, "{said}");
}

#[tokio::test]
async fn edit_dry_run_and_retry_cache() {
    let ws = TempWorkspace::new("retry");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let pid = create_sample_project(&svc, "Retry Test").await;

    // Dry run validates without incrementing revision.
    let dry = svc
        .call(
            ToolVerb::Edit,
            json!({
                "project": pid,
                "dryRun": true,
                "ops": [{ "op": "add_rect", "name": "Card", "width": 200, "height": 100 }]
            }),
            caller.clone(),
        )
        .await
        .expect("dry run");
    assert!(dry.ok);
    assert_eq!(dry.data["dryRun"], true);
    assert_eq!(dry.data["rev"], 1);

    // Bad op caches under E1 and gives fix hint.
    let bad = svc
        .call(
            ToolVerb::Edit,
            json!({
                "project": pid,
                "ops": [{ "op": "totally_fake_op" }]
            }),
            caller.clone(),
        )
        .await
        .expect("bad op response");
    assert!(!bad.ok);
    let retry_id = bad.data["retryId"].as_str().expect("retryId").to_string();
    assert!(retry_id.starts_with('E'));

    // Retry with patched ops succeeds.
    let retried = svc
        .call(
            ToolVerb::Edit,
            json!({
                "retry": retry_id,
                "ops": [{ "op": "add_rect", "name": "Fixed Card", "width": 160, "height": 80 }]
            }),
            caller.clone(),
        )
        .await
        .expect("retry edit");
    assert!(retried.ok);
    assert_eq!(retried.data["rev"], 2);
}

#[tokio::test]
async fn edit_retry_applies_fix_by_op_number() {
    let ws = TempWorkspace::new("retry-fix");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Fix").await;
    // Each round uses its own layer name, so a name never matches two layers.
    let ops_for = |name: &str| {
        json!([
            { "op": "add_rect", "name": name, "width": 200, "height": 100 },
            { "op": "update_layers", "layers": [name], "properties": { "startTime": 3 } }
        ])
    };
    let two_ops = ops_for("Card");

    // A field patch: op 1 gets a real property, op 0 stays as sent.
    let bad = edit_call(&svc, json!({ "project": pid, "ops": two_ops })).await;
    assert_eq!(bad.data["opIndex"], 1);
    let code = bad.data["retryId"].as_str().expect("retryId").to_string();
    assert_eq!(
        bad.next.as_deref(),
        Some(r#"library {"topic":"op","name":"update_layers"}"#)
    );
    // The `kino` command is a new process for every call, so the retry uses a new service.
    let fixed = edit_call(
        &ws.service(),
        json!({ "retry": code, "fix": { "1": { "properties": { "opacity": 0.5 } } } }),
    )
    .await;
    assert!(fixed.ok, "{}", fixed.text);
    assert_eq!(fixed.data["opsApplied"], 2);
    assert!(fixed.text.contains("retried"), "{}", fixed.text);
    let doc = svc
        .store()
        .get_project(&pid)
        .await
        .unwrap()
        .unwrap()
        .document;
    assert_eq!(doc.scenes[0].layers[0].opacity, 0.5);

    // null drops the op.
    let bad = edit_call(&svc, json!({ "project": pid, "ops": ops_for("Dot") })).await;
    let code = bad.data["retryId"].as_str().expect("retryId").to_string();
    let dropped = edit_call(&svc, json!({ "retry": code, "fix": { "1": null } })).await;
    assert!(dropped.ok, "{}", dropped.text);
    assert_eq!(dropped.data["opsApplied"], 1);

    // A field set to null is removed, and a fix without retry is refused.
    let bad = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "add_rect", "name": "Bar", "zorder": 3 }] }),
    )
    .await;
    assert!(!bad.ok);
    let code = bad.data["retryId"].as_str().expect("retryId").to_string();
    let removed = edit_call(
        &svc,
        json!({ "retry": code, "fix": { "0": { "zorder": null } } }),
    )
    .await;
    assert!(removed.ok, "{}", removed.text);
    let caller = CallerContext::for_channel("test");
    let alone = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "fix": { "0": null } }),
            caller,
        )
        .await;
    assert!(alone.is_err());

    // The whole edit sent again beside its code replaces it: no layer is made twice.
    let whole = |x: Value| {
        json!([{ "op": "add_layer", "layerType": "rectangle", "name": "Once",
            "properties": { "x": x, "y": 10, "width": 20, "height": 20 } }])
    };
    let bad = edit_call(&svc, json!({ "project": pid, "ops": whole(json!("left")) })).await;
    assert!(!bad.ok, "{}", bad.text);
    let sent = json!({ "project": pid, "retry": bad.data["retryId"],
        "fix": { "0": { "properties": { "x": 10 } } }, "ops": whole(json!(10)) });
    let again = edit_call(&svc, sent).await;
    assert!(again.ok, "{}", again.text);
    let entry = svc.store().get_project(&pid).await.unwrap().unwrap();
    let layers = &entry.document.scenes[0].layers;
    assert_eq!(layers.iter().filter(|l| l.name == "Once").count(), 1);
}

#[tokio::test]
async fn a_programs_default_name_and_layer_scope_the_animation_name() {
    let ws = TempWorkspace::new("program-names");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let pid = create_sample_project(&svc, "Program Names").await;
    let code = "fn paint(uv: vec2f) -> vec4f { return layer(uv); }";
    let edit = |ops: Value| {
        svc.call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": ops }),
            caller.clone(),
        )
    };
    let added = edit(json!([
        { "op": "add_text", "id": "bot6", "name": "bot6 word", "text": "Six" },
        { "op": "add_text", "id": "top1", "name": "top1 word", "text": "One" },
        { "op": "add_animation", "layer": "bot6", "effect": "program", "code": code },
        { "op": "add_animation", "layer": "top1", "effect": "program", "code": code },
        // The effect's own name, which both layers' programs answer to.
        { "op": "update_animation", "layer": "bot6", "animation": "program", "properties": { "duration": 1.5 } }
    ]))
    .await
    .expect("add");
    assert!(added.ok, "{}", added.text);
    let later = edit(json!([
        { "op": "update_animation", "layer": "top1", "animation": "program", "properties": { "duration": 2 } }
    ]))
    .await
    .expect("update");
    assert!(later.ok, "{}", later.text);
    let entry = svc
        .store()
        .get_project_readonly(&pid)
        .await
        .unwrap()
        .unwrap();
    let programs: Vec<(String, f64)> = entry.document.scenes[0]
        .layers
        .iter()
        .flat_map(|layer| &layer.animations)
        .map(|a| serde_json::to_value(a).unwrap())
        .map(|a| {
            (
                a["name"].as_str().unwrap().to_string(),
                a["duration"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        programs,
        [
            ("bot6 program".to_string(), 1.5),
            ("top1 program".to_string(), 2.0)
        ]
    );
}

#[tokio::test]
async fn outline_text_reads_a_bundled_face() {
    let ws = TempWorkspace::new("outline-bundled");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Outline").await;
    let edit = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [
                { "op": "add_text", "id": "word", "name": "word", "text": "HEAVY" },
                { "op": "set_font", "layers": ["word"], "family": "Montserrat" },
                { "op": "outline_text", "layer": "word" }
            ] }),
            CallerContext::for_channel("test"),
        )
        .await
        .expect("edit");
    assert!(edit.ok, "{}", edit.text);
    let entry = svc
        .store()
        .get_project_readonly(&pid)
        .await
        .unwrap()
        .unwrap();
    let layers = &entry.document.scenes[0].layers;
    assert!(
        layers.iter().any(|layer| layer.name == "word outlines"),
        "{}",
        edit.text
    );
}

#[tokio::test]
async fn edit_idempotent_receipt_and_three_way_merge() {
    let ws = TempWorkspace::new("idempotent-merge");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let pid = create_sample_project(&svc, "Merge Test").await;

    let req = json!({
        "project": pid,
        "baseRev": 1,
        "receiptId": "idemp-12345",
        "ops": [{ "op": "add_rect", "id": "box-a", "name": "Box A", "width": 100, "height": 100 }]
    });
    let first = svc
        .call(ToolVerb::Edit, req.clone(), caller.clone())
        .await
        .expect("first edit");
    assert!(first.ok);
    assert_eq!(first.data["rev"], 2);

    // Concurrent edit based on rev 1 touching a distinct layer merges cleanly via 3-way merge.
    let concurrent = svc
        .call(
            ToolVerb::Edit,
            json!({
                "project": pid,
                "baseRev": 1,
                "ops": [{ "op": "add_rect", "id": "box-b", "name": "Box B", "width": 120, "height": 80 }]
            }),
            caller,
        )
        .await
        .expect("concurrent edit");
    assert!(concurrent.ok);
    assert_eq!(concurrent.data["rev"], 3);
    assert_eq!(concurrent.data["merged"], true);
    let final_doc = svc
        .store()
        .get_project_readonly(&pid)
        .await
        .unwrap()
        .unwrap();
    let ids: Vec<&str> = final_doc.document.scenes[0]
        .layers
        .iter()
        .map(|l| l.id.as_str())
        .collect();
    assert!(ids.contains(&"box-a"));
    assert!(ids.contains(&"box-b"));
}
