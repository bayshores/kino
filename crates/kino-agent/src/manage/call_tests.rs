//! Tests of `manage` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn create_files_a_video_in_a_folder_by_name_and_makes_a_new_one() {
    let ws = TempWorkspace::new("create-folder");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let ads = svc.store().create_folder("Ads").await.expect("folder");
    let create = |id: &'static str, folder: &'static str| {
        let svc = &svc;
        let caller = caller.clone();
        async move {
            svc.call(
                ToolVerb::Project,
                json!({ "action": "create", "id": id, "folder": folder }),
                caller,
            )
            .await
        }
    };
    // A known name (case ignored) files it there; the receipt names the folder.
    let into_ads = create("ads-two", "ads").await.expect("create in Ads");
    assert_eq!(into_ads.data["folderId"], json!(ads.id));
    assert!(
        into_ads.text.contains("in folder 'Ads'"),
        "{}",
        into_ads.text
    );
    // A new name makes the folder.
    let fresh = create("loop-one", "Setup loops").await.expect("new folder");
    let folders = svc.store().list_folders().await.expect("folders");
    let made = folders
        .iter()
        .find(|f| f.name == "Setup loops")
        .expect("made");
    assert_eq!(fresh.data["folderId"], json!(made.id));
    assert!(create("no-folder", "  ").await.is_err());
}

#[tokio::test]
async fn manage_keeps_folders_comments_trash_and_credits() {
    let ws = TempWorkspace::new("manage");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let pid = create_sample_project(&svc, "Managed").await;
    let manage = |options: Value| {
        let svc = &svc;
        let caller = caller.clone();
        let pid = pid.clone();
        async move {
            svc.call(
                ToolVerb::Project,
                json!({ "action": "manage", "id": pid, "options": options }),
                caller,
            )
            .await
            .expect("manage")
        }
    };
    // Deleting a project is archive: the answer is that call, for the project it names.
    let told = manage(json!({ "resource": "projects", "action": "delete" })).await;
    let next = told.next.as_deref().unwrap_or_default();
    assert_eq!(
        next,
        format!(r#"project {{"action":"archive","id":"{pid}"}}"#)
    );
    assert!(svc.store().get_project(&pid).await.expect("read").is_some());
    let folder = manage(json!({ "resource": "folders", "action": "create", "name": "Ads" })).await;
    let folder_id = folder.data["id"].as_str().expect("folder id").to_string();
    let moved =
        manage(json!({ "resource": "folders", "action": "move", "folderId": folder_id })).await;
    assert_eq!(moved.data["folderId"], json!(folder_id));
    let listed =
        manage(json!({ "resource": "projects", "action": "list", "folderId": folder_id })).await;
    assert_eq!(listed.data["total"], json!(1), "{}", listed.text);

    // A comment pinned to a layer by name brings that layer's scene.
    let edit = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "text", "name": "Title",
                "properties": { "text": "Hi" } }] }),
            caller.clone(),
        )
        .await
        .expect("edit");
    assert!(edit.ok, "{}", edit.text);
    let added = manage(json!({ "resource": "comments", "action": "add", "text": "Bigger", "layer": "Title", "time": 0.5 })).await;
    assert!(added.ok, "{}", added.text);
    assert!(
        added.data["layerId"].is_string() && added.data["sceneId"].is_string(),
        "{}",
        added.data
    );
    let comments = manage(json!({ "resource": "comments", "action": "list" })).await;
    assert!(comments.text.contains("Bigger"), "{}", comments.text);

    // A text layer's animation saves as an effect, without its id, start or place.
    let animated = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [{ "op": "add_animation", "layer": "Title",
                "preset": "preset-fade", "start": 0.2, "duration": 0.6 }] }),
            caller.clone(),
        )
        .await
        .expect("animate");
    assert!(animated.ok, "{}", animated.text);
    let anim = animated.data["codes"]
        .as_object()
        .and_then(|codes| {
            codes
                .values()
                .find_map(|c| c.as_str().filter(|c| c.starts_with('A')))
        })
        .map(str::to_string)
        .unwrap_or_else(|| "Title.in".to_string());
    let saved = manage(json!({ "resource": "effects", "action": "save", "name": "Soft in", "sourceAnimation": anim })).await;
    assert!(saved.ok, "{}", saved.text);
    assert_eq!(
        saved.data["animation"]["kind"],
        json!("in"),
        "{}",
        saved.data
    );
    assert!(
        saved.data["animation"].get("start").is_none(),
        "{}",
        saved.data
    );
    assert!(saved.data["rest"]["x"].is_number(), "{}", saved.data);

    // An export queue saves each scene's file in its folder, zips them and closes.
    let out = ws.dir.join("exports");
    let started = manage(json!({ "resource": "exports", "quality": "draft",
        "options": { "format": "png" }, "out": out }))
    .await;
    assert!(started.ok, "{}", started.text);
    assert!(
        started.text.contains("started draft png for 1 scene"),
        "{}",
        started.text
    );
    let batch = started.data["batch"].as_str().expect("batch").to_string();
    let done = manage(json!({ "resource": "exports", "action": "wait", "batch": batch })).await;
    assert_eq!(done.data["status"], json!("completed"), "{}", done.text);
    let file = done.data["jobs"][0]["path"].as_str().expect("path");
    assert!(
        file.ends_with(".png") && std::path::Path::new(file).exists(),
        "{file}"
    );
    let zipped = manage(json!({ "resource": "exports", "action": "zip", "batch": batch })).await;
    assert!(
        std::path::Path::new(zipped.data["zip"].as_str().expect("zip")).exists(),
        "{}",
        zipped.text
    );
    manage(json!({ "resource": "exports", "action": "close", "batch": batch })).await;
    let gone = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "manage", "id": pid, "options": { "resource": "exports", "action": "status", "batch": batch } }),
            caller.clone(),
        )
        .await;
    assert!(
        format!("{gone:?}").contains("No open export queue with that batch ID"),
        "{gone:?}"
    );

    // A file's credit set by hand is listed by the project that plays it.
    let record: kino_store::MediaRecord =
        serde_json::from_value(json!({ "id": "abc-1.png", "src": "/api/media/abc-1.png",
        "name": "pier.png", "mime": "image/png", "projectId": pid }))
        .expect("record");
    svc.media()
        .write_record("abc-1.png", &record)
        .await
        .expect("write record");
    let placed = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "image", "name": "Pier",
                "properties": { "src": "/api/media/abc-1.png", "width": 100, "height": 100 } }] }),
            caller.clone(),
        )
        .await
        .expect("place");
    assert!(placed.ok, "{}", placed.text);
    let credited = manage(json!({ "resource": "media", "action": "credit", "id": "pier.png",
        "credit": { "title": "Pier", "author": "A. Person", "license": "CC BY 4.0", "url": "https://example.org/pier" } })).await;
    assert!(
        credited
            .text
            .contains("credit kept: \"Pier\" by A. Person, CC BY 4.0 (https://example.org/pier)"),
        "{}",
        credited.text
    );
    let credits = manage(json!({ "resource": "media", "action": "credits" })).await;
    assert!(
        credits.text.contains("clip \"Pier\" by A. Person"),
        "{}",
        credits.text
    );

    // Two files with one name: the printed call names their ids and marks them as own work.
    for id in ["abc-2.png", "abc-3.png"] {
        let src = format!("/api/media/{id}");
        let record: kino_store::MediaRecord = serde_json::from_value(
            json!({ "id": id, "src": src, "name": "eat.png", "mime": "image/png", "projectId": pid }),
        )
        .expect("record");
        svc.media().write_record(id, &record).await.expect("write");
        let placed = edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "image", "name": id,
                "properties": { "src": src, "width": 100, "height": 100 } }] }),
        )
        .await;
        assert!(placed.ok, "{}", placed.text);
    }
    let credits = manage(json!({ "resource": "media", "action": "credits" })).await;
    let (_, call) = credits
        .text
        .split_once("Made by you or the person: project ")
        .expect("the call");
    let (call, _) = call
        .split_once(". Somebody else's")
        .expect("the call's end");
    let call: Value = serde_json::from_str(call).expect("a call that parses");
    assert_eq!(call["options"]["id"], json!(["abc-2.png", "abc-3.png"]));
    let marked = manage(call["options"].clone()).await;
    assert_eq!(marked.text, "Own work, no credit needed: eat.png, eat.png.");
    let credits = manage(json!({ "resource": "media", "action": "credits" })).await;
    assert!(
        !credits.text.contains("License unknown"),
        "{}",
        credits.text
    );

    // An agent's archive and delete forever wait for the person; allowing runs the call.
    let agent = CallerContext::for_channel("mcp");
    let approve = |id: String| {
        let svc = &svc;
        let person = CallerContext::for_channel("desktop");
        let pid = pid.clone();
        async move {
            svc.call(
                ToolVerb::Notes,
                json!({ "action": "approve", "project": pid, "id": id }),
                person,
            )
            .await
            .expect("approve")
        }
    };
    // A picture only this project uses goes when it is deleted forever.
    let png = ws.dir.join("only-here.svg");
    std::fs::write(
        &png,
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"/>"#,
    )
    .expect("svg");
    let only_here = crate::media_import::import_for_project(&svc, &png, None, Some(pid.clone()))
        .await
        .expect("import");
    let src = only_here.record.src.clone().expect("src");
    let added = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "image", "name": "Pic", "properties": { "src": src } }] }),
            caller.clone(),
        )
        .await
        .expect("add picture");
    assert!(added.ok, "{}", added.text);
    // Removing a scene waits for the person; allowed, the edit runs as sent.
    let added = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [{ "op": "add_scene", "name": "Outro" }] }),
            caller.clone(),
        )
        .await
        .expect("add scene");
    assert!(added.ok, "{}", added.text);
    let doomed = json!({ "project": pid, "ops": [{ "op": "delete_scene", "scene": "Outro" }] });
    let asked = svc
        .call(ToolVerb::Edit, doomed, agent.clone())
        .await
        .expect("delete scene");
    assert_eq!(
        asked.data["status"],
        json!("awaiting_approval"),
        "{}",
        asked.text
    );
    assert!(
        asked.data["summary"]
            .as_str()
            .expect("summary")
            .contains("'Outro'")
    );
    approve(asked.data["id"].as_str().expect("id").to_string()).await;
    let after = svc
        .store()
        .get_project(&pid)
        .await
        .expect("read")
        .expect("project");
    assert!(
        !after
            .document
            .scenes
            .iter()
            .any(|scene| scene.name == "Outro")
    );
    // A render over a file that is there, and an import over the size limit, wait too.
    let taken = ws.dir.join("taken.png");
    std::fs::write(&taken, b"old").expect("taken");
    let asked = svc
        .call(
            ToolVerb::Render,
            json!({ "project": pid, "format": "png", "out": taken }),
            agent.clone(),
        )
        .await
        .expect("overwrite");
    assert_eq!(
        asked.data["status"],
        json!("awaiting_approval"),
        "{}",
        asked.text
    );
    // After the inbox (the answer to Q1) it says first that nothing was rendered, offers a
    // free name, and fails in a shell.
    let (inbox, reply) = asked.text.split_once('\n').expect("two lines");
    assert!(inbox.starts_with("[inbox] Q1 allowed: rev "), "{inbox}");
    assert!(
        reply.starts_with("Nothing was rendered; the file there is the old one."),
        "{reply}"
    );
    assert!(asked.text.contains("taken-2.png"), "{}", asked.text);
    assert_eq!(asked.exit_code, 1);
    assert_eq!(std::fs::read(&taken).expect("taken"), b"old");
    let mut settings = svc.dashboard_state().settings();
    settings.limits.import_megabytes = 1;
    svc.dashboard_state()
        .replace_settings(settings)
        .await
        .expect("limits");
    let big = ws.dir.join("big.svg");
    let padding = " ".repeat(2 * 1024 * 1024);
    std::fs::write(
        &big,
        format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\">{padding}</svg>"
        ),
    )
    .expect("big");
    let asked = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "import", "id": pid, "path": big }),
            agent.clone(),
        )
        .await
        .expect("import");
    assert!(
        asked.data["summary"]
            .as_str()
            .expect("summary")
            .contains("2 MB, over 1 MB"),
        "{}",
        asked.text
    );
    // With nobody there, a file of this Mac goes on while the drive has room, and says so.
    let answer = json!({ "project": pid, "action": "answer", "id": asked.data["id"],
        "words": "nobody can answer during this run", "read_as": "no_person" });
    let gone = svc
        .call(ToolVerb::Notes, answer, agent.clone())
        .await
        .expect("answer");
    assert!(gone.ok, "{}", gone.text);
    let again = json!({ "action": "import", "id": pid, "path": big });
    let second = svc
        .call(ToolVerb::Project, again, agent.clone())
        .await
        .expect("second import");
    assert!(
        second
            .text
            .contains("large file: 2 MB, over the 1 MB limit"),
        "{}",
        second.text
    );
    // Back to a person, so the share link below is asked as before.
    crate::nobody::person_answered(&svc, &pid).await;

    // A share link waits too; once allowed, the app holds its URL and the agent never sees it.
    std::fs::write(
        svc.config().data_dir.join("runtime.json"),
        r#"{"origin":"http://127.0.0.1:4781"}"#,
    )
    .expect("runtime");
    let edit = json!({ "action": "share", "id": pid, "role": "edit" });
    let refused = svc.call(ToolVerb::Project, edit, agent.clone()).await;
    let said = refused.expect_err("no edit links").to_string();
    assert!(said.contains("role is view or comment"), "{said}");
    let asked = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "share", "id": pid, "role": "comment" }),
            agent.clone(),
        )
        .await
        .expect("share");
    assert_eq!(
        asked.data["status"],
        json!("awaiting_approval"),
        "{}",
        asked.text
    );
    let id = asked.data["id"].as_str().expect("id").to_string();
    let allowed = approve(id.clone()).await;
    assert!(!allowed.text.contains("/s/"), "{}", allowed.text);
    let link = svc
        .dashboard_state()
        .take_share_link(&id)
        .expect("link kept");
    assert!(
        link.url.starts_with("http://127.0.0.1:4781/s/"),
        "{}",
        link.url
    );
    let shares = manage(json!({ "resource": "shares", "action": "list" })).await;
    let grant = shares.data["shares"][0]["id"]
        .as_str()
        .expect("grant")
        .to_string();
    assert!(link.url.contains(&grant) && !shares.text.contains(&link.url));
    manage(json!({ "resource": "shares", "action": "revoke", "id": grant })).await;

    let asked = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "archive", "id": pid }),
            agent.clone(),
        )
        .await
        .expect("archive");
    assert_eq!(
        asked.data["status"],
        json!("awaiting_approval"),
        "{}",
        asked.text
    );
    assert!(
        svc.store()
            .get_project(&pid)
            .await
            .expect("get")
            .is_some_and(|p| p.trashed_at.is_none())
    );
    assert_eq!(asked.data["signal"]["level"], "ask");
    assert_eq!(asked.data["signal"]["can_continue"], true);
    // The agent cannot allow it with words, nor end the person's pause; only their click does.
    let told = json!({ "project": pid, "action": "answer", "id": asked.data["id"],
        "words": "yes delete it", "read_as": "approve" });
    let refused = svc.call(ToolVerb::Notes, told, agent.clone()).await;
    let refused = refused.expect("told");
    assert_eq!(refused.error_code.as_deref(), Some("yours"));
    let still = svc.store().get_project(&pid).await.expect("get");
    assert!(still.is_some_and(|p| p.trashed_at.is_none()));
    svc.dashboard_state()
        .set_hold(true, "")
        .await
        .expect("hold");
    let unhold = json!({ "action": "unhold" });
    let refused = svc
        .call(ToolVerb::Notes, unhold.clone(), agent.clone())
        .await;
    assert_eq!(
        refused.expect("unhold").error_code.as_deref(),
        Some("yours")
    );
    assert!(svc.dashboard_state().hold().on);
    let click = CallerContext::for_channel("asked");
    let done = svc.call(ToolVerb::Notes, unhold, click.clone()).await;
    assert!(done.expect("click").ok && !svc.dashboard_state().hold().on);
    let allow = asked.data["question"]["allow"].clone();
    let done = svc.call(ToolVerb::Notes, allow, click).await;
    assert!(done.expect("click").ok);
    assert!(
        svc.store()
            .get_project(&pid)
            .await
            .expect("get")
            .is_some_and(|p| p.trashed_at.is_some())
    );
    let unconfirmed = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "manage", "options": { "resource": "trash", "action": "delete", "id": pid } }),
            agent.clone(),
        )
        .await;
    assert!(unconfirmed.is_err_and(|e| e.to_string().contains("confirm:true")));
    let forever = json!({ "action": "manage", "options": { "resource": "trash", "action": "delete", "id": pid, "confirm": true } });
    let asked = svc
        .call(ToolVerb::Project, forever, agent)
        .await
        .expect("delete");
    assert_eq!(
        asked.data["status"],
        json!("awaiting_approval"),
        "{}",
        asked.text
    );
    approve(asked.data["id"].as_str().expect("id").to_string()).await;
    assert!(svc.store().get_project(&pid).await.expect("get").is_none());
    assert!(!svc.media().media_path(&only_here.record.id).exists());
}
