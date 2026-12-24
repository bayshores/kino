//! Tests of `look` through whole agent calls.

use kino_schema::Scene;
use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project};
use crate::{
    AgentError, CallerContext, ToolResponse, ToolVerb, WORKER_STACK, board_ask, references, render,
    tries,
};

#[test]
fn look_honors_its_fields_and_shows_what_changed_since() {
    // Look renders and checks in one call: like the app's workers (WORKER_STACK), the body
    // gets a larger stack than the 2 MiB test default.
    std::thread::Builder::new()
        .name("look-fields".into())
        .stack_size(WORKER_STACK)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(Box::pin(look_fields_body()));
        })
        .expect("start the test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

async fn look_fields_body() {
    let ws = TempWorkspace::new("look-frames");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Look").await;
    let call = async |verb, mut input: serde_json::Value| {
        input["project"] = json!(pid);
        svc.call(verb, input, CallerContext::for_channel("test"))
            .await
    };
    let look = async |input| call(ToolVerb::Look, input).await;
    let edit = async |op| call(ToolVerb::Edit, json!({ "ops": [op] })).await;
    edit(json!({
        "op": "add_layer", "layerType": "rectangle", "name": "box",
        "properties": { "x": 100, "y": 100, "width": 200, "height": 100, "fill": "#ff0000" },
        "animations": [{ "preset": "preset-fade", "start": 1, "duration": 0.5 }],
    }))
    .await
    .expect("add a box");

    let early = look(json!({ "mode": "changed" })).await.unwrap_err();
    assert!(early.to_string().contains("No earlier look"), "{early}");
    let zoom = match look(json!({ "mode": "zoom", "layer": "box" })).await {
        Err(AgentError::Render(_)) => return, // This machine has no graphics device.
        zoom => zoom.expect("zoom"),
    };
    // The box with 24 px around it, once it has faded in.
    assert_eq!(zoom.data["at"], 1.55);
    assert_eq!(
        zoom.data["crop"],
        json!({ "x": 76.0, "y": 76.0, "width": 248.0, "height": 148.0 })
    );
    let frames = look(json!({ "mode": "frames", "from": 0, "to": 5 })).await;
    let frames = frames.expect("frames");
    assert_eq!(frames.data["times"].as_array().map(Vec::len), Some(36));
    // The saved look says when it looked, so the app can put it under its turn. It travels to
    // the call's one state write in the answer, which leaves without it.
    let looks = svc.agent_state().read(&pid).await.expect("state").looks;
    assert!(!looks.is_empty() && frames.data.get(crate::look_frames::SEEN_KEY).is_none());
    assert!(
        looks
            .values()
            .all(|seen| seen["at"].as_i64().is_some_and(|at| at > 0))
    );
    assert_eq!(
        frames.next.as_deref(),
        Some("look {mode:\"frames\", from:1.2, to:5}")
    );
    let chosen = look(json!({ "mode": "frame", "times": "1, 2" })).await;
    assert_eq!(chosen.expect("times").data["times"], json!([1.0, 2.0]));
    // Full detail: a frame at the video's own width, and a part of it at 100 percent.
    let size = |shown: &ToolResponse| {
        image::image_dimensions(shown.data["path"].as_str().expect("path")).expect("size")
    };
    let whole = look(json!({ "mode": "frame", "t": 2, "width": 1920 })).await;
    assert_eq!(size(&whole.expect("whole")), (1920, 1080));
    let part = json!({ "mode": "frame", "t": 2, "crop": [90, 90, 220, 121] });
    let part = look(part).await.expect("part");
    assert_eq!(size(&part), (220, 121), "{}", part.text);
    let pixels = image::open(part.data["path"].as_str().expect("path")).expect("png");
    let pixels = pixels.to_rgba8();
    let red = |x| {
        let [r, g, b, _] = pixels.get_pixel(x, 50).0;
        r > 200 && g < 60 && b < 60
    };
    assert!(!red(6) && red(13), "the box starts at 10");
    // Tiles as wide as asked, every 1.5 seconds.
    let wide = json!({ "mode": "frames", "from": 0, "to": 3, "every": 1.5, "width": 900 });
    let wide = look(wide).await.expect("wide");
    assert_eq!(wide.data["times"], json!([0.0, 1.5, 3.0]));
    assert!(wide.text.contains("tiles 900x506"), "{}", wide.text);
    let strip = look(json!({ "mode": "strip", "anim": "box.in" })).await;
    let strip = strip.expect("strip");
    assert_eq!(strip.data["times"], json!([1.0, 1.1, 1.2, 1.3, 1.4, 1.5]));
    // Motion reads the model (no render): the trace and its graph.
    let motion = look(json!({ "mode": "motion", "from": 1 }))
        .await
        .expect("motion");
    assert!(
        motion
            .text
            .starts_with("motion s1 1\u{2013}5s from the model (no render). Each 0.5 s:"),
        "{}",
        motion.text
    );
    assert!(motion.data["images"][0]["data"].is_string());
    // The sound map (look sound, or motion ref:"sound") of a scene with no sound, and lines
    // heard (motion ref:"lines") with no kept line.
    for input in [
        json!({ "mode": "sound" }),
        json!({ "mode": "motion", "ref": "sound" }),
    ] {
        let sound = look(input).await.expect("sound");
        let head = sound.text.lines().next().unwrap_or_default();
        assert_eq!(
            head,
            "sound s1 5 s: short-term loudness every 0.5 s, loudest -70 LUFS at 0 s (nothing is heard)"
        );
        assert!(sound.text.contains("\nmix check: passed"), "{}", sound.text);
        assert!(sound.data["images"][0]["data"].is_string());
    }
    let silent = look(json!({ "mode": "audio" })).await.expect("no sound");
    assert!(
        silent.text.starts_with("nothing sounds here"),
        "{}",
        silent.text
    );
    let lines = look(json!({ "mode": "motion", "ref": "lines" }))
        .await
        .expect("lines heard");
    assert_eq!(
        lines.text,
        "lines heard s1: no kept lines here (keep_line keeps one; this listens to each in the mix)"
    );

    // A second box comes in at 3 s: only the time after that changed.
    let seen = strip.data["rev"].clone();
    edit(json!({
        "op": "add_layer", "layerType": "rectangle", "name": "late",
        "properties": {
            "x": 600, "y": 300, "width": 200, "height": 200, "fill": "#00ff00",
        },
        "animations": [{ "preset": "preset-fade", "start": 3, "duration": 0.5 }],
    }))
    .await
    .expect("add a late box");
    let changed = look(json!({ "mode": "changed" })).await.expect("changed");
    assert_eq!(changed.data["against"], seen);
    assert_eq!(changed.data["spans"].as_array().map(Vec::len), Some(1));
    let from = changed.data["spans"][0]["from"].as_f64().expect("from");
    assert!((2.9..3.2).contains(&from), "{}", changed.data["spans"]);
    let again = look(json!({ "mode": "changed" })).await.expect("again");
    assert!(again.data.get("path").is_none(), "{}", again.text);
    let compare = look(json!({ "mode": "compare", "rev": seen })).await;
    let compare = compare.expect("compare");
    assert!(compare.data["differing"][0].as_f64() >= Some(3.0));

    // Review: its key moments until every one is seen; the final render notes the rest.
    let open_notes = async || {
        let entry = svc.store().get_project_readonly(&pid).await;
        let entry = entry.expect("read").expect("project");
        let (doc, caller) = (&entry.document, CallerContext::for_channel("test"));
        let notes = render::final_open_notes(
            &svc,
            &caller,
            &pid,
            entry.revision,
            doc,
            &doc.scenes[0],
            false,
            None,
        );
        Box::pin(notes).await.expect("open notes")
    };
    let unseen = open_notes().await;
    assert!(unseen.contains("review: 4 of 4 moments in "), "{unseen}");
    // The person looked at 3.4 to 3.7 s again: the moment there says so.
    let entry = svc.store().get_project_readonly(&pid).await;
    let entry = entry.expect("read").expect("project");
    let looked = json!({ "entries": [{ "kind": "again", "a": 3.4, "b": 3.7 }] });
    let state = svc.agent_state().update(&pid, |state| {
        crate::reactions::record_reactions(state, &looked, &entry.document, entry.revision)
    });
    state.await.expect("record a reaction");
    let review = look(json!({ "mode": "review" })).await.expect("review");
    assert_eq!(review.data["events"], 4, "{}", review.text);
    assert_eq!(review.data["left"], 0, "{}", review.text);
    assert!(review.text.contains("Every moment is reviewed."));
    assert!(
        review
            .text
            .contains("@3.54s person: looked again 3.4 to 3.7 s once"),
        "{}",
        review.text
    );
    let scene = &entry.document.scenes[0];
    let returns = crate::returns::scene_returns_line(scene, &entry.document.scenes);
    assert!(review.text.contains(&returns), "{}", review.text);
    // The last frame shows what 3.54 s showed: counted as reviewed, not drawn again.
    assert!(review.text.contains("4.97s (as 3)"), "{}", review.text);
    assert!(review.data["images"][0]["data"].is_string());
    let again = look(json!({ "mode": "review" }))
        .await
        .expect("review again");
    assert!(
        again.text.contains("nothing changed since"),
        "{}",
        again.text
    );
    assert!(!open_notes().await.contains("review:"));
    // A change to the late box: only the moments it is on screen are shown again.
    let fill = json!({ "fill": "#0000ff" });
    let late = json!({ "op": "update_layer", "layer": "late", "properties": fill });
    edit(late).await.expect("recolor the late box");
    let changed = look(json!({ "mode": "review" }))
        .await
        .expect("review the change");
    let times = changed.data["times"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(!times.is_empty(), "{}", changed.text);
    assert!(times.iter().all(|t| t.as_f64() >= Some(3.0)), "{times:?}");

    // References: versus needs one saved, and the final render's gate refuses without one.
    let missing = look(json!({ "mode": "versus" })).await.unwrap_err();
    assert!(
        missing
            .to_string()
            .contains("versus needs a saved reference"),
        "{missing}"
    );
    let entry = svc.store().get_project_readonly(&pid).await;
    let entry = entry.expect("read").expect("project");
    let scene = entry.document.scenes[0].clone();
    let gate = async |channel: &str| {
        let caller = CallerContext::for_channel(channel);
        let gate = references::reference_gate(
            &svc,
            &caller,
            &pid,
            entry.revision,
            &entry.document,
            &scene,
            false,
            None,
        );
        Box::pin(gate).await.expect("gate")
    };
    let refused = gate("test").await.expect_err("no saved reference");
    assert_eq!(refused.error_code.as_deref(), Some("reference_needed"));
    assert_eq!(gate("desktop").await.expect("the person's own render"), "");
    // A video file on this Mac, saved with a take, gets frame strips.
    let clip = ws.dir.join("two-shots.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=320x180:d=1:r=24",
        ])
        .args(["-f", "lavfi", "-i", "color=c=blue:s=320x180:d=1:r=24"])
        .args([
            "-filter_complex",
            "[0][1]concat=n=2:v=1",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&clip)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        return; // No ffmpeg on this machine.
    }
    let name = format!("save {} as two-shots", clip.display());
    let save = async |take: Option<&str>| {
        let input = json!({ "topic": "inspire", "name": name, "take": take });
        call(ToolVerb::Library, input).await
    };
    let untaken = save(None).await.unwrap_err().to_string();
    assert!(
        untaken.contains("a save says what this edit takes"),
        "{untaken}"
    );
    let saved = save(Some("pacing: one hard cut at the middle")).await;
    let saved = saved.expect("save");
    assert!(saved.text.contains(" as two-shots in "), "{}", saved.text);
    assert!(saved.data["strips"].as_u64() >= Some(1), "{}", saved.text);
    let strips = look(json!({ "mode": "reference", "ref": "two-shots" })).await;
    let strips = strips.expect("reference strips");
    assert!(
        strips.text.starts_with("reference file:"),
        "{}",
        strips.text
    );
    assert!(strips.data["images"][0]["data"].is_string());
    // seen labels the moment this look shows in the same call; a wrong label is named, not saved.
    let wrong = json!({ "mode": "reference", "ref": "two-shots", "seen": "typo: red" });
    let wrong = look(wrong).await.expect("reference strips");
    assert!(
        wrong
            .text
            .contains("\nseen not saved: seen needs a saved reference"),
        "{}",
        wrong.text
    );
    let seen = json!({ "mode": "reference", "ref": "two-shots", "seen": "overlay: red frame" });
    let seen = look(seen).await.expect("reference strips");
    let id = saved.data["id"].as_str().expect("id");
    assert!(
        seen.text.contains(&format!("\nseen {id}: 1 of ")),
        "{}",
        seen.text
    );
    let state = svc.agent_state().read(&pid).await.expect("state");
    let labels = &state.extra["references"]["seen"][id];
    assert_eq!(labels[0]["words"], "red frame", "{labels}");
    let versus = look(json!({ "mode": "versus" })).await.expect("versus");
    assert!(
        versus.text.contains("you take from file:"),
        "{}",
        versus.text
    );
    assert_eq!(versus.data["rows"][0]["ref"], saved.data["id"]);
    // Above the rows (versusLook): the drift line (no check kept for this revision), and the
    // skeleton gap to the saved reference's measured cut.
    assert_eq!(
        versus.text.lines().nth(1),
        Some("reference_drift not measured on this revision: check measures it."),
        "{}",
        versus.text
    );
    // Once a full check of this revision is kept (the state's `checked` names it), versus
    // reads its drift rows as kept, whatever facts it was checked with, and builds no fonts
    // or facts for them; a check of another revision is not read.
    let rev = versus.data["rev"].as_u64().expect("rev");
    let drift = kino_quality::Finding::new("reference_drift", kino_quality::Severity::Warn, "far")
        .with_measured("big type on screen 40% (reference 5%)", "near");
    let report: kino_quality::CheckReport = serde_json::from_value(json!({
        "sceneId": scene.id, "sceneName": scene.name, "findings": [drift],
        "topFindings": [], "waived": [], "counts": { "error": 0, "warn": 1, "info": 0, "waived": 0 },
        "autoFixes": [], "notes": [], "tasteNotes": "", "finalRenderBlocked": false,
        "staleWaivers": [], "ms": 0
    }))
    .expect("report");
    let other_facts = crate::check_facts::CheckFacts::default();
    svc.keep_full_check(&pid, rev, &entry.document, None, &other_facts, &report);
    let drift_of = async |checked: u64| {
        let set = |state: &mut kino_store::AgentState| {
            state.checked = Some(json!({ "rev": checked }));
            state.clone()
        };
        let state = svc.agent_state().update(&pid, set).await.expect("state");
        let doc = &entry.document;
        let scenes: Vec<&Scene> = doc.scenes.iter().collect();
        let found = crate::check::versus_findings(&svc, &pid, rev, doc, &state, &scenes, 1);
        found.expect("versus findings")[0].drift.clone()
    };
    assert_eq!(drift_of(rev + 1).await, None);
    let kept = drift_of(rev).await.expect("the kept check's drift");
    assert_eq!(
        kept[0].measured.as_deref(),
        Some("big type on screen 40% (reference 5%)")
    );
    let unset = |state: &mut kino_store::AgentState| state.checked = None;
    svc.agent_state().update(&pid, unset).await.expect("state");
    let skeleton_gap = format!(
        "\nskeleton gap {}: shot lengths distance ",
        saved.data["id"].as_str().unwrap_or("?")
    );
    assert!(
        versus.text.contains(&skeleton_gap) && versus.text.contains(" vs 2 shots); lettering on "),
        "{}",
        versus.text
    );
    // The two shots of the reference are one change of picture in 2 s, and a stretch of the
    // edit runs beside it.
    assert!(
        versus.text.contains("two-shots 0.5 (0.5)"),
        "{}",
        versus.text
    );
    let running = json!({ "mode": "versus", "from": 0, "to": 2, "ref": "two-shots@0" });
    let running = look(running).await.expect("running versus");
    assert_eq!(
        running.data["newPictures"]["theirs"],
        json!(0.5),
        "{}",
        running.text
    );
    assert!(
        running
            .text
            .contains("two-shots 0.0 to 2.0 s: 0.5 new pictures a second, at 1.00."),
        "{}",
        running.text
    );
    assert!(running.data["images"][0]["data"].is_string());
    // Versus reads the whole video: a moment past the first scene is drawn in the next one.
    let (mut one, mut two) = (scene.clone(), scene.clone());
    (one.duration, two.duration) = (2.0, 3.0);
    assert_eq!(references::scene_at(&[&one, &two], 3.5), (1, 1.5));
    assert_eq!(references::scene_at(&[&one, &two], 1.0), (0, 1.0));
    // Rows paired by place and kind of shot: the header counts them, each row
    // says why its moment; a reference saved for its pacing is not compared on its light.
    assert!(
        versus
            .text
            .contains(" at the same place (opening, ending, the rest by position): ")
            && versus.text.contains(" of the same kind of shot"),
        "{}",
        versus.text
    );
    assert!(
        !versus.text.contains("\nsoftness: ") && !versus.text.contains("\naccent: "),
        "{}",
        versus.text
    );
    let first_row = &versus.data["rows"][0];
    assert!(
        first_row["kind"].is_string() && first_row["match"].is_string(),
        "{first_row}"
    );
    // A row within a second of a labeled moment says what is on their screen there.
    let labeled_at = labels[0]["at"].as_f64().expect("label at");
    let rows = versus.data["rows"].as_array().expect("rows");
    let near = rows
        .iter()
        .find(|row| (row["refAt"].as_f64().unwrap_or(f64::NAN) - labeled_at).abs() <= 1.0)
        .expect("a row near the label");
    assert_eq!(near["seen"], "overlay \"red frame\"", "{}", versus.text);
    assert!(
        versus.text.contains(&format!(
            "\n  theirs on screen @{}s: overlay \"red frame\"",
            near["refAt"].as_f64().unwrap_or_default()
        )),
        "{}",
        versus.text
    );
    // Seen beside the references at this revision: the gate lets the render through.
    assert_eq!(gate("test").await.expect("seen beside them"), "");
    // A briefed video built before any reference was saved: the ones saved afterwards do not
    // count, and the gate asks for the waiver; one studied before the build counts.
    let first_build = async |studied: Value| {
        let first = json!({ "rev": 2, "saved": [], "studied": studied });
        let set = |state: &mut kino_store::AgentState| {
            state.extra.insert("firstBuild".to_string(), first);
        };
        svc.agent_state().update(&pid, set).await.expect("state");
    };
    first_build(json!([])).await;
    let late = gate("test").await.expect_err("saved after the build");
    assert_eq!(
        late.text,
        "This edit was built without references: none was saved or studied before the first build (rev 2), and one saved now does not count."
    );
    assert_eq!(
        late.data["nextCall"]["input"]["ops"][0]["op"],
        "waive_check"
    );
    first_build(json!([id])).await;
    assert_eq!(gate("test").await.expect("studied before the build"), "");
    // Its measured cut lends the scene a rhythm mark, scaled from its 2 s to the scene.
    let lent = edit(json!({ "op": "borrow_rhythm", "ref": "two-shots" })).await;
    let lent = lent.expect("borrow_rhythm");
    assert!(
        lent.ok && lent.text.contains("borrow_rhythm from file:"),
        "{}",
        lent.text
    );
    assert!(
        lent.text.contains("marks rhythm-1 to rhythm-1"),
        "{}",
        lent.text
    );
    let entry = svc.store().get_project_readonly(&pid).await;
    let cues = entry.expect("read").expect("project").document.cues.clone();
    let mark = cues
        .unwrap_or_default()
        .into_iter()
        .find(|c| c.name == "rhythm-1");
    assert!(mark.is_some_and(|mark| mark.time > 0.0));

    // A try round: a refused option refuses it all; else each option renders as a clip.
    let notes = async |input| call(ToolVerb::Notes, input).await;
    let blue = json!({ "op": "update_layer", "layer": "box", "properties": { "fill": "#0000ff" } });
    let round = |second: serde_json::Value| {
        json!({ "action": "try", "question": "Which color?", "at": 1.5,
            "options": [{ "name": "red", "ops": [] }, { "name": "blue", "ops": [second] }] })
    };
    let nowhere = json!({ "op": "update_layer", "layer": "nowhere", "properties": {} });
    let refused = notes(round(nowhere)).await.unwrap_err().to_string();
    assert!(refused.contains("option B (blue) was refused"), "{refused}");
    let made = notes(round(blue)).await.expect("try round");
    assert_eq!(made.data["round"]["status"], "rendering");
    let early = look(json!({ "mode": "try", "option": "B" })).await;
    let early = early
        .map(|_| String::new())
        .unwrap_or_else(|e| e.to_string());
    assert!(
        early.is_empty() || early.contains("still rendering"),
        "{early}"
    );
    let mut status = json!("rendering");
    for _ in 0..600 {
        let state = svc.agent_state().read(&pid).await.expect("state");
        status = tries::list_tries(&state)[0]["status"].clone();
        if status != "rendering" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(status, "waiting");
    let clips = ws.dir.join("agent").join("try").join(&pid);
    assert!(clips.join("T1-B.mp4").is_file());
    let rows = look(json!({ "mode": "try" })).await.expect("try rows");
    assert!(
        rows.text
            .starts_with("try T1 (options, 2 s, scene 0.5-2.5 s): one row"),
        "{}",
        rows.text
    );
    let one = look(json!({ "mode": "try", "option": "T1-B", "t": 0.5 })).await;
    let one = one.expect("try frame");
    assert!(one.text.starts_with("try T1 B (blue; 2 s"), "{}", one.text);
    assert!(one.text.contains(" @0.5s "), "{}", one.text);
    assert!(one.data["images"][0]["data"].is_string());
    // The app shows the saved reference with its take, a strip picture and that it was studied.
    let state = svc.agent_state().read(&pid).await.expect("agent state");
    let shown = references::studied_refs(&svc.config().data_dir, &state, 4);
    assert_eq!(shown.len(), 1);
    assert_eq!(
        shown[0].take.as_deref(),
        Some("pacing: one hard cut at the middle")
    );
    assert!(shown[0].strip.as_ref().is_some_and(|p| p.is_file()));
    assert!(shown[0].studied);

    // Heroes: none without a video clip; then each clip is measured once (kept beside it),
    // its moments ranked with strips, and a pick saved for the board.
    let none = look(json!({ "mode": "heroes" })).await.unwrap_err();
    assert!(
        none.to_string()
            .contains("No video clips in this project yet"),
        "{none}"
    );
    let moving = ws.dir.join("moving.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:d=4:r=24",
        ])
        .args(["-pix_fmt", "yuv420p"])
        .arg(&moving)
        .status();
    assert!(made.is_ok_and(|status| status.success()));
    let import = json!({ "action": "import", "file": moving });
    call(ToolVerb::Project, import).await.expect("import");
    let heroes = look(json!({ "mode": "heroes" })).await.expect("heroes");
    assert!(heroes.text.starts_with("heroes: "), "{}", heroes.text);
    assert!(heroes.text.contains("\n1 moving.mp4 "), "{}", heroes.text);
    assert!(heroes.data["images"][0]["data"].is_string());
    let first = heroes.data["heroes"][0].clone();
    let record = svc.media().read_all_records().expect("records");
    let record = record
        .iter()
        .find(|r| r.name.as_deref() == Some("moving.mp4"));
    let file = svc.media().media_path(&record.expect("clip record").id);
    let kept = std::fs::read(format!("{}.footage-v2", file.display())).expect("kept");
    let kept: serde_json::Value = serde_json::from_slice(&kept).expect("measure");
    assert_eq!(kept["samples"].as_array().map(Vec::len), Some(16));
    let helper = kino_platform::helpers::HelperDiscovery::for_current_process(None)
        .resolve(kino_platform::helpers::HelperKind::Measure);
    if helper.is_some() {
        assert_eq!(kept["vision"]["flow"], true, "{}", kept["vision"]);
        assert!(kept["samples"][1]["motion"].as_f64() > Some(0.0));
    } else {
        eprintln!("skipping the measured motion: no kino-measure helper here");
    }
    let wrong = look(json!({ "mode": "heroes", "pick": [1, 1] }))
        .await
        .unwrap_err();
    assert!(
        wrong.to_string().contains("pick is 1 to 3 different"),
        "{wrong}"
    );
    let picked = look(json!({ "mode": "heroes", "pick": [1] }))
        .await
        .expect("pick");
    assert!(
        picked
            .text
            .starts_with("heroes picked (saved; the board says where they are): 1 moving.mp4 "),
        "{}",
        picked.text
    );
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(state.extra["heroPicks"][0]["src"], first["src"]);
    // Look source lists the candidates with the pick; the board says it is not in the edit.
    let source = look(json!({ "mode": "source" })).await.expect("source");
    assert!(
        source
            .text
            .contains("hero candidates (measured rank, file s; ")
            && source.text.contains("; picked: moving.mp4 "),
        "{}",
        source.text
    );
    // Look source of one clip answers what it says (clipSoundLine): its kept transcript's
    // lines as a sound: line before the frames call, and as `heard`.
    let model = crate::transcripts::current_model_name();
    let words = json!({ "version": 2, "model": model, "language": "en", "duration": 4.0,
        "tail": 4.0, "words": [
        { "text": "Hello", "start": 0.4, "end": 0.8, "p": 0.95 },
        { "text": "there,", "start": 0.9, "end": 1.2, "p": 0.95 },
        { "text": "friend.", "start": 1.3, "end": 1.8, "p": 0.95 },
    ] });
    crate::audio_measure::keep(&file, &format!(".words-{model}"), &words);
    // More chosen times than one picture holds: the rest is named, with the call that draws it.
    let times: Vec<f64> = (0..30).map(|i| f64::from(i) / 10.0).collect();
    let many = look(json!({ "mode": "source", "layer": "moving.mp4", "times": times })).await;
    let many = many.expect("source at times");
    let rest = "look {mode:\"source\", layer:\"moving.mp4\", times:[2.4, 2.5, 2.6, 2.7, 2.8, 2.9]}";
    assert_eq!(many.next.as_deref(), Some(rest));
    assert!(
        many.text
            .contains("not drawn: 6 more times (24 a picture); look {"),
        "{}",
        many.text
    );
    // Words over an imported film: without the image model it says what is missing, and the
    // next call shows the film's pictures.
    let words = json!({ "topic": "footage", "scan": "moving.mp4", "want": "a red square" });
    let words = call(ToolVerb::Library, words).await.expect("words");
    assert_eq!(words.error_code.as_deref(), Some("unavailable"));
    assert!(
        words
            .text
            .contains("\"a red square\" was not looked for in moving.mp4. The image model "),
        "{}",
        words.text
    );
    assert_eq!(
        words.next.as_deref(),
        Some("look {\"mode\":\"source\",\"layer\":\"moving.mp4\"}")
    );
    let said = look(json!({ "mode": "source", "layer": "moving.mp4" }))
        .await
        .expect("source of one clip");
    assert!(
        said.text.contains("\nsound: heard \"")
            && said.text.contains(" s (file s)\nExact frames: ")
            && said.data["heard"][0]["text"]
                .as_str()
                .is_some_and(|t| t.contains("friend")),
        "{}\n{}",
        said.text,
        said.data["heard"]
    );
    // Every clip: the shortest saved lines, before the last line and the hero candidates.
    let every = look(json!({ "mode": "source" })).await.expect("source");
    let heard_at = every.text.find("\nheard (shortest first): moving.mp4 \"");
    assert!(
        heard_at.is_some()
            && heard_at < every.text.find("\nhero candidates ")
            && every.data["heard"][0]["clip"] == "moving.mp4",
        "{}",
        every.text
    );
    // A found clip is named by its shot code (foundClipTag label: the video's code, its shot).
    let clip_id = record.expect("clip record").id.clone();
    let tag = |footage: Option<Value>| {
        let svc = svc.clone();
        let clip_id = clip_id.clone();
        async move {
            svc.media()
                .update_record(&clip_id, move |current| {
                    let mut next = current.clone();
                    match footage {
                        Some(footage) => next.extra.insert("footage".into(), footage),
                        None => next.extra.remove("footage"),
                    };
                    Some(next)
                })
                .await
                .expect("record");
        }
    };
    tag(Some(json!({ "candidate": "clip:yt-found", "shot": 2 }))).await;
    svc.agent_state()
        .update(&pid, |state| {
            let found = json!({ "candidates": [{ "id": "clip:yt-found", "code": "F1" }] });
            state.extra.insert("footage".into(), found);
        })
        .await
        .expect("footage");
    let coded = look(json!({ "mode": "source" })).await.expect("source");
    assert!(
        coded.text.contains("\nheard (shortest first): F1.2 \"")
            && coded.data["heard"][0]["clip"] == "F1.2",
        "{}",
        coded.text
    );
    tag(None).await;
    svc.agent_state()
        .update(&pid, |state| {
            state.extra.remove("footage");
        })
        .await
        .expect("no footage");
    // The board look draws document.board: none yet is refused; then one shot of the clip.
    let empty = look(json!({ "mode": "board" })).await.unwrap_err();
    assert!(
        empty
            .to_string()
            .contains("No storyboard yet: edit {ops:[{op:\"board\", music, shots}]}"),
        "{empty}"
    );
    let clip_shot = json!({ "id": "S1", "cue": 0, "dur": 2, "pacing": "free",
        "media": first["src"], "in": 1, "crop": "whole", "subject": "none",
        "follow": "steady", "text": { "text": "Hello" }, "sound": "none", "why": "open on it" });
    let card = json!({ "id": "S2", "cue": 2, "dur": scene.duration - 2.0, "pacing": "free",
        "media": "none", "in": "none", "crop": "none", "subject": "none", "follow": "none",
        "text": "none", "sound": "none", "move": { "none": "a plain card" }, "why": "end" });
    let shots = json!([clip_shot, card]);
    let boarded = edit(json!({ "op": "board", "music": "none", "shots": shots })).await;
    let boarded = boarded.expect("board");
    assert!(boarded.ok, "{}", boarded.text);
    let page = look(json!({ "mode": "board", "page": 2 }))
        .await
        .unwrap_err();
    assert!(
        page.to_string()
            .contains("page is 1 to 1 (2 shots, 4 a page)."),
        "{page}"
    );
    // A saved scan of found footage: page 1 says what it holds for a face and the place.
    let shots = json!([{ "n": 1, "start": 0.0, "end": 2.0, "face": 1, "flags": [] }]);
    let scan = json!({ "version": 5, "id": "yt-vidBOARD01", "shots": shots,
        "vision": { "faces": true, "people": false } });
    crate::footage_scans::keep_scan(&ws.dir, "yt-vidBOARD01", &scan, &[]).expect("scan");
    svc.agent_state()
        .update(&pid, |state| {
            state.extra.insert(
                "footage".into(),
                json!({ "want": "two people", "candidates": [{ "code": "F1",
                    "id": "yt-vidBOARD01", "scan": { "id": "yt-vidBOARD01", "shots": 1 } }] }),
            );
        })
        .await
        .expect("footage state");
    let board = look(json!({ "mode": "board" })).await.expect("board");
    assert!(
        board.text.contains("\nfootage: want \"two people\": a face and a figure in one frame at medium or wider (a face under 25% of the frame's height, a starting guess; the place itself is not measured): not measured in the 1 scanned video. Not read: F1 figures not read in this scan.\n"),
        "{}",
        board.text
    );
    let head = format!(
        "board r1, page 1 of 1: shots 1\u{2013}2 of 2, {} s, ",
        scene.duration
    );
    assert!(board.text.starts_with(&head), "{}", board.text);
    let lines = [
        ", music none, sound search off\n1 (S1) 0\u{2013}2 s: text \"Hello\"; sound none",
        " \u{b7} look: no subject, plain\n2 (S2) 2\u{2013}",
        " s: no footage; text none; sound none\nstep: ask the person (notes checkpoint board)",
    ];
    assert!(
        lines.iter().all(|line| board.text.contains(line)),
        "{}",
        board.text
    );
    assert_eq!(
        board.next.as_deref(),
        Some("notes {action:\"checkpoint\", id:\"board\"}")
    );
    // The board ask's style frame: the picked type direction over the clip's shot, drawn at
    // the video's width and kept in the look cache.
    let entry = svc.store().get_project_readonly(&pid).await.expect("read");
    let entry = entry.expect("project");
    let mut typed = svc.agent_state().read(&pid).await.expect("state");
    typed.brief = Some(json!({ "style": { "type": "all caps, heavy" } }));
    let (facts, path) =
        board_ask::style_frame_for(&svc, &pid, entry.revision, &entry.document, &typed)
            .await
            .expect("style frame");
    assert_eq!(
        (facts["shot"].as_str(), facts["text"].as_str()),
        (Some("S1"), Some("HELLO"))
    );
    let drawn = std::fs::read(&path).expect("style frame file");
    assert!(drawn.starts_with(&[0xff, 0xd8]), "{}", path.display());
    // A words-only signature starts from the project's picture: no image, so its longest clip.
    assert_eq!(
        crate::order::product_picture(&svc, &pid).as_deref(),
        Some("moving.mp4")
    );
    // The header says whether sound search is on in Settings.
    let mut settings = svc.dashboard_state().settings();
    settings.sounds.search = true;
    svc.dashboard_state()
        .replace_settings(settings.clone())
        .await
        .expect("settings");
    let searching = look(json!({ "mode": "board" })).await.expect("board");
    assert!(
        searching.text.contains(", music none, sound search on\n"),
        "{}",
        searching.text
    );
    settings.sounds.search = false;
    svc.dashboard_state()
        .replace_settings(settings)
        .await
        .expect("settings");
    assert_eq!(
        (board.data["page"].clone(), board.data["pages"].clone()),
        (json!(1), json!(1))
    );
    assert_eq!(
        board.data["shots"][0]["flags"],
        json!(["no subject marked"])
    );
    assert_eq!(board.data["shots"][1]["plain"], json!(false));
    assert!(board.data["images"][0]["data"].is_string());
    // Page 1 says what plays on the story's cues: the last shot is the payoff, a card.
    assert!(
        board
            .text
            .contains("\non the last shot at 2.00 s: shot 2 new (no footage)\n"),
        "{}",
        board.text
    );
    assert!(
        board.text.contains("\nheroes picked: 1 moving.mp4 ")
            && board
                .text
                .contains(" s not in the edit. Put them on the hook"),
        "{}",
        board.text
    );

    // match_references: the saved reference's brightness is read on its strips; with 2 it
    // grades the clip toward their range (brighter ones only with lower:true).
    let one = edit(json!({ "op": "match_references" }))
        .await
        .expect("one");
    assert!(
        one.text
            .contains("needs 2 saved references with a measured brightness (1 now)"),
        "{}",
        one.text
    );
    let blue = ws.dir.join("blue.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .args(["color=c=blue:s=320x180:d=2:r=24", "-pix_fmt", "yuv420p"])
        .arg(&blue)
        .status();
    assert!(made.is_ok_and(|status| status.success()));
    let input = json!({ "topic": "inspire", "name": format!("save {} as blue", blue.display()),
        "take": "pacing: one long hold" });
    call(ToolVerb::Library, input).await.expect("save blue");
    let src = first["src"].clone();
    let (w, h) = (scene.width, scene.height);
    let clip = json!({ "op": "add_layer", "layerType": "video", "name": "Clip",
        "properties": { "src": src, "x": 0, "y": 0, "width": w, "height": h } });
    edit(clip).await.expect("add the clip");
    let kept = edit(json!({ "op": "match_references" })).await;
    let kept = kept.expect("brighter kept");
    assert!(
        kept.text
            .contains("no shot is darker than your 2 references ")
            && kept
                .text
                .contains("1 brighter than every reference kept (Clip: "),
        "{}",
        kept.text
    );
    let graded = edit(json!({ "op": "match_references", "lower": true })).await;
    let graded = graded.expect("graded");
    assert!(
        graded
            .text
            .contains("mean brightness of 255, your 2 references ")
            && graded.text.contains(" stops)")
            && graded.text.contains("each grade is <layer>.match-ref"),
        "{}",
        graded.text
    );
    let entry = svc.store().get_project_readonly(&pid).await;
    let doc = entry.expect("read").expect("project").document;
    let layer = doc.scenes[0].layers.iter().find(|l| l.name == "Clip");
    let grades = layer.expect("clip").animations.iter();
    assert_eq!(grades.filter(|a| a.id().ends_with(".match-ref")).count(), 1);
    let off = edit(json!({ "op": "match_references", "remove": true })).await;
    assert!(
        off.expect("remove")
            .text
            .ends_with("took off 1 match grade"),
        "removed"
    );
    let board = look(json!({ "mode": "board" }))
        .await
        .expect("board in the edit");
    assert!(board.text.contains(" s at "), "{}", board.text);
    // A film of a minute or more: all of it on one sheet of its key frames, or a part of it.
    let film = ws.dir.join("film.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .args(["testsrc2=s=160x90:d=80:r=5", "-g", "5"])
        .args(["-pix_fmt", "yuv420p"])
        .arg(&film)
        .status();
    assert!(made.is_ok_and(|status| status.success()));
    let import = json!({ "action": "import", "file": film });
    call(ToolVerb::Project, import).await.expect("import");
    for (from, to) in [(0.0, 80.0), (20.0, 60.0)] {
        let mut ask = json!({ "mode": "source", "layer": "film.mp4" });
        if to < 80.0 {
            ask["from"] = json!(from);
            ask["to"] = json!(to);
        }
        let sheet = look(ask).await.expect("film");
        let times: Vec<f64> = serde_json::from_value(sheet.data["times"].clone()).unwrap();
        assert!(sheet.text.contains(" on one sheet, "), "{}", sheet.text);
        assert!(times.len() > 30 && times.is_sorted(), "{times:?}");
        assert!((times[0] - from).abs() < 2.0, "{times:?}");
        assert!((times[times.len() - 1] - to).abs() < 2.0, "{times:?}");
    }
    // What to point at is read from the clip itself, large, in % of its own picture.
    let src = first["src"].clone();
    edit(
        json!({ "op": "add_layer", "layerType": "video", "name": "pointed at",
        "properties": { "src": src, "width": 320, "height": 180, "mediaOffset": 1 } }),
    )
    .await
    .expect("add the clip");
    let close =
        json!({ "mode": "source", "layer": "pointed at", "t": 1, "crop": [50, 20, 10, 10] });
    let close = look(close).await.expect("a close-up");
    assert_eq!(close.data["fileTime"], 2.0);
    assert!(close.text.contains("x 50-60%, y 20-30%"), "{}", close.text);
    let outside = json!({ "mode": "source", "layer": "pointed at", "crop": [95, 20, 10, 10] });
    let outside = look(outside).await.unwrap_err();
    assert!(
        outside.to_string().contains("in % of the clip"),
        "{outside}"
    );
}
