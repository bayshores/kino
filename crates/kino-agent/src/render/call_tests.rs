//! Tests of `render` through whole agent calls.

use serde_json::json;

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn final_render_waits_for_open_findings_then_writes_captions_and_credits() {
    let ws = TempWorkspace::new("render-sidecars");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let pid = create_sample_project(&svc, "Sidecars").await;
    let edit = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [
                { "op": "update_scene", "properties": { "duration": 1.0, "width": 320, "height": 180 } },
                { "op": "add_layer", "layerType": "text", "name": "Line", "properties": {
                    "text": "Hello there", "role": "caption", "fontFamily": "Inter", "fontSize": 24 } },
                { "op": "add_layer", "layerType": "text", "name": "Fine", "properties": {
                    "text": "Fine print", "fontFamily": "Inter", "fontSize": 3, "x": 40, "y": 140 } },
            ] }),
            caller.clone(),
        )
        .await
        .expect("edit");
    assert!(edit.ok, "{}", edit.text);

    let out = ws.dir.join("final.mp4");
    let render = json!({ "project": pid, "quality": "final", "out": out, "wait": true });
    // A blocking error that carries its own ops: the check gate's call is those ops as an edit.
    let held = svc
        .call(ToolVerb::Render, render.clone(), caller.clone())
        .await
        .expect("held render");
    assert!(!held.ok && held.text.contains("type_min"), "{}", held.text);
    let fix = r#"edit {"ops":[{"op":"update_layer","layerId":"L2","properties":{"fontSize":6.0"#;
    assert!(
        held.text.contains(&format!("(type_min): {fix}")),
        "{}",
        held.text
    );
    assert!(!out.exists());
    let fixed = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "delete_layer", "layer": "Fine" }] }),
    )
    .await;
    assert!(fixed.ok, "{}", fixed.text);
    // A warning holds a final render only in a real edit (a
    // brief and 30+ layers): this short sample with no brief is held by objective errors
    // alone. The gate reads the full check (pixel rules on) that check kept for this revision.
    let checked = svc
        .call(ToolVerb::Check, json!({ "project": pid }), caller.clone())
        .await
        .expect("check");
    assert!(checked.text.contains("default_font"), "{}", checked.text);
    let saved = svc
        .store()
        .get_project(&pid)
        .await
        .expect("get")
        .expect("p");
    let scene = saved.document.scenes[0].clone();
    let gate = crate::check::final_render_blockers(
        &svc,
        &pid,
        saved.revision,
        &saved.document,
        &scene,
        &Default::default(),
    )
    .await
    .expect("gate");
    assert_eq!(gate, None);

    // An objective pixel blocking defect (low text contrast on the white background) holds
    // the final render until fixed.
    let low_contrast = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "update_layer", "layer": "Line", "properties": { "color": "#f5f5f5" } }] }),
    )
    .await;
    assert!(low_contrast.ok, "{}", low_contrast.text);
    let checked_contrast = svc
        .call(ToolVerb::Check, json!({ "project": pid }), caller.clone())
        .await
        .expect("check contrast");
    assert!(
        checked_contrast.text.contains("contrast"),
        "{}",
        checked_contrast.text
    );
    let saved_bad = svc
        .store()
        .get_project(&pid)
        .await
        .expect("get")
        .expect("p");
    let bad_scene = saved_bad.document.scenes[0].clone();
    let bad_gate = crate::check::final_render_blockers(
        &svc,
        &pid,
        saved_bad.revision,
        &saved_bad.document,
        &bad_scene,
        &Default::default(),
    )
    .await
    .expect("contrast gate");
    assert!(
        bad_gate.as_ref().is_some_and(|b| b.names("contrast")),
        "expected contrast to block final render, got {bad_gate:?}"
    );
    // Another process, as each call of the command line is, reads what this check found.
    let known = crate::check::final_render_blockers(
        &ws.service(),
        &pid,
        saved_bad.revision,
        &saved_bad.document,
        &bad_scene,
        &crate::check::FinalGate {
            only_known: true,
            ..Default::default()
        },
    )
    .await
    .expect("the kept check");
    assert!(
        known.as_ref().is_some_and(|b| b.names("contrast")),
        "{known:?}"
    );

    // A program that cannot run holds it too, and one that runs does not. Without a graphics
    // adapter neither can be told, so both are refused.
    for (code, holds) in [
        ("return vec4f(vec3f(depth(uv)), 1.0);", true),
        ("return vec4f(0.1, uv.x * 0.1, 0.1, layer(uv).a);", false),
    ] {
        let mut document = saved.document.clone();
        let line = document.scenes[0]
            .layers
            .iter_mut()
            .find(|layer| layer.name == "Line")
            .expect("the line");
        let code = format!("fn paint(uv: vec2f) -> vec4f {{ {code} }}");
        let made = kino_anim::create_program_animation(
            &code,
            Default::default(),
            line,
            scene.duration,
            "fx",
            &Default::default(),
        );
        line.animations
            .push(kino_schema::Animation::Effect(made.expect("a program")));
        let scene = document.scenes[0].clone();
        // A revision no check kept: the gate draws the scene itself.
        let rev = saved_bad.revision + 1000 + u64::from(holds);
        let gate = crate::check::final_render_blockers(
            &svc,
            &pid,
            rev,
            &document,
            &scene,
            &Default::default(),
        )
        .await
        .expect("program gate");
        let named = gate.as_ref().is_some_and(|b| b.names("program"));
        let drawn = kino_render_gpu::GpuCompositor::new().is_ok();
        assert_eq!(named, holds || !drawn, "{code}: {gate:?}");
    }
    let restored = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "update_layer", "layer": "Line", "properties": { "color": "#111111" } }] }),
    )
    .await;
    assert!(restored.ok, "{}", restored.text);
    // The files themselves need FFmpeg, which the agent CI job does not install.
    if std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_err()
    {
        eprintln!("skipping the render half: no ffmpeg on PATH");
        return;
    }
    let waived = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [
                { "op": "waive_check", "code": "pure_frame", "target": "*", "reason": "a white card is the look" },
                { "op": "waive_check", "code": "default_font", "target": "*", "reason": "the brand font is Inter" },
            ] }),
            caller.clone(),
        )
        .await
        .expect("waive");
    assert!(waived.ok, "{}", waived.text);
    let done = svc
        .call(ToolVerb::Render, render, caller.clone())
        .await
        .expect("render");
    assert!(done.ok, "{}", done.text);
    // The receipt says what was called fine.
    assert!(
        done.text
            .contains(" 2 waived (default_font all, pure_frame all)."),
        "{}",
        done.text
    );
    // The finished file was probed and its picture compared with the frames it should hold.
    assert!(done.text.contains("file checks passed"), "{}", done.text);
    assert_eq!(done.data["job"]["validation"]["ok"], json!(true));
    assert!(
        done.data["job"]["artifact"]["audit"].is_object(),
        "{}",
        done.data
    );
    let read = |suffix: &str| std::fs::read_to_string(ws.dir.join(format!("final{suffix}")));
    assert!(read(".srt").expect("srt").contains("Hello there"));
    assert!(read(".vtt").expect("vtt").starts_with("WEBVTT"));
    // Only the person's own text plays: nothing to credit but the font.
    assert_eq!(
        read(".credits.txt").expect("credits"),
        "Fonts: Inter (SIL OFL)\n"
    );
    assert!(read(".credits.json").is_err());
    assert!(
        done.text.contains("final.srt") && done.text.contains("final.credits.txt"),
        "{}",
        done.text
    );

    // A render's .credits.json comes along when its file is imported, and a later render of
    // a video that plays the file lists those credits again.
    let size = std::fs::metadata(&out).expect("mp4").len();
    let listed = json!({ "kino": "render-credits", "version": 1, "project": "elsewhere", "rev": 4,
        "render": "R-1", "size": size, "credits": [{ "kind": "ccby", "title": "Pier",
        "creator": "A. Person", "license": "CC BY 4.0", "seconds": 1.0 }] });
    std::fs::write(ws.dir.join("final.credits.json"), listed.to_string()).expect("write");
    let imported = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "import", "file": out, "project": pid }),
            caller.clone(),
        )
        .await
        .expect("import");
    assert!(
        imported
            .text
            .contains("credits kept with the file: 1 from elsewhere R-1"),
        "{}",
        imported.text
    );
    let src = imported.data["media"]["src"]
        .as_str()
        .expect("src")
        .to_string();
    let added = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "video", "name": "Again",
                "properties": { "src": src, "width": 320, "height": 180 } }] }),
            caller.clone(),
        )
        .await
        .expect("add");
    assert!(added.ok, "{}", added.text);
    let again = ws.dir.join("again.mp4");
    let draft = svc
        .call(
            ToolVerb::Render,
            json!({ "project": pid, "out": again, "wait": true, "captions": false }),
            caller.clone(),
        )
        .await
        .expect("draft");
    assert!(draft.ok, "{}", draft.text);
    let carried = std::fs::read_to_string(ws.dir.join("again.credits.json")).expect("carried");
    assert!(carried.contains("\"Pier\""), "{carried}");
    assert!(!ws.dir.join("again.srt").exists() && !ws.dir.join("again.credits.txt").exists());
    // kino's own file, unchanged, is replaced without asking; a changed one still asks.
    let agent = CallerContext::for_channel("mcp");
    let same = json!({ "project": pid, "out": again, "wait": true, "captions": false });
    let replaced = svc
        .call(ToolVerb::Render, same.clone(), agent.clone())
        .await
        .expect("again");
    assert!(replaced.text.starts_with("Rendered "), "{}", replaced.text);
    std::fs::write(&again, b"their own cut").expect("changed");
    let asked = svc.call(ToolVerb::Render, same, agent).await.expect("asks");
    assert_eq!(asked.data["status"], json!("awaiting_approval"));
    // A final render that plays a CC BY item says the original's publish line once, with
    // the credits file to paste.
    let waived = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "waive_check", "code": "overlap", "target": "*", "reason": "the clip is the backdrop" },
            { "op": "waive_check", "code": "frozen_picture", "target": "*", "reason": "a held frame on purpose" },
        ] }),
    )
    .await;
    assert!(waived.ok, "{}", waived.text);
    let credited = svc
        .call(
            ToolVerb::Render,
            json!({ "project": pid, "quality": "final", "out": ws.dir.join("credited.mp4"),
                "wait": true, "captions": false }),
            caller.clone(),
        )
        .await
        .expect("credited");
    assert!(credited.ok, "{}", credited.text);
    let line = "publish: 1 CC BY item (credit needed). Credits to paste: credited.credits.txt. Options for a platform: notes {action:\"publish\", where:\"<platform>\"}. Credits file: ";
    assert_eq!(
        credited.text.matches("publish: ").count(),
        1,
        "{}",
        credited.text
    );
    assert!(credited.text.contains(line), "{}", credited.text);

    // A quiet tone comes out at the loudness asked, measured in the finished file.
    let rate = 48_000u32;
    let tone: Vec<f32> = (0..rate)
        .map(|i| 0.03 * (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin())
        .collect();
    let wav = ws.dir.join("tone.wav");
    let audio = kino_audio::StereoAudio::new(tone.clone(), tone, rate, rate, 2);
    kino_audio::write_wav_file(&wav, &audio, kino_audio::WavSampleFormat::Pcm16).expect("wav");
    let tone = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "import", "file": wav, "project": pid }),
            caller.clone(),
        )
        .await
        .expect("import tone");
    let src = tone.data["media"]["src"].as_str().expect("src").to_string();
    let added = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "delete_layer", "layer": "Again" },
            { "op": "add_layer", "layerType": "audio", "name": "Tone", "properties": { "src": src } },
        ] }),
    )
    .await;
    assert!(added.ok, "{}", added.text);
    let leveled = svc
        .call(
            ToolVerb::Render,
            json!({ "project": pid, "out": ws.dir.join("tone.mp4"), "wait": true,
                "captions": false, "options": { "loudness": "web" } }),
            caller.clone(),
        )
        .await
        .expect("leveled");
    assert!(leveled.ok, "{}", leveled.text);
    let validation = &leveled.data["job"]["validation"];
    assert_eq!(
        validation["checks"]["audioLoudness"]["status"],
        json!("pass"),
        "{validation}"
    );
    assert!(validation["facts"]["loudness"]["gainDb"].as_f64().unwrap() > 10.0);
    assert!(
        leveled.text.contains("(target -14 web)"),
        "{}",
        leveled.text
    );
    // A target the gain cannot reach (+20 dB at most) comes back as a warning.
    let short = svc
        .call(
            ToolVerb::Render,
            json!({ "project": pid, "out": ws.dir.join("loud.mp4"), "wait": true,
                "captions": false, "loudness": -6 }),
            caller.clone(),
        )
        .await
        .expect("loud");
    let validation = &short.data["job"]["validation"];
    assert_eq!(
        validation["checks"]["audioLoudness"]["status"],
        json!("warn"),
        "{validation}"
    );
    let wrong = svc
        .call(
            ToolVerb::Render,
            json!({ "project": pid, "wait": true, "loudness": "loud" }),
            caller.clone(),
        )
        .await;
    assert!(wrong.is_err() || !wrong.unwrap().ok);
}

/// Moving lines, 320 x 180, whose light goes up and down four times a second for 2 s. False
/// without FFmpeg.
fn write_strobe(path: &std::path::Path) -> bool {
    std::process::Command::new(kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path)
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc2=s=320x180:r=24:d=2")
        .args([
            "-vf",
            "eq=brightness='if(lt(mod(t,0.25),0.125),-0.45,0.35)':eval=frame",
        ])
        .args(["-c:v", "libx264", "-pix_fmt", "yuv420p"])
        .arg(path)
        .status()
        .is_ok_and(|status| status.success())
}

#[tokio::test]
async fn a_clip_that_flashes_by_itself_holds_the_final_render() {
    if kino_render_gpu::GpuCompositor::new().is_err() {
        eprintln!("skipped: no GPU adapter here");
        return;
    }
    let ws = TempWorkspace::new("render-strobe");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let file = ws.dir.join("party.mp4");
    if !write_strobe(&file) {
        return;
    }
    let pid = create_sample_project(&svc, "Party").await;
    let import = async || {
        let imported =
            crate::media_import::import_for_project(&svc, &file, None, Some(pid.clone())).await;
        imported.expect("import").record
    };
    let (clip, hidden) = (import().await, import().await);
    let edit = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "update_scene", "properties": { "duration": 2.0, "width": 320, "height": 180 } },
            { "op": "add_layer", "layerType": "video", "name": "party", "properties": {
                "src": format!("/api/media/{}", clip.id), "x": 0, "y": 0, "width": 320,
                "height": 180, "mediaSourceDuration": 2 } },
            { "op": "add_layer", "layerType": "video", "name": "unused", "properties": {
                "src": format!("/api/media/{}", hidden.id), "visible": false } },
        ] }),
    )
    .await;
    assert!(edit.ok, "{}", edit.text);
    let check = async || {
        let call = json!({ "project": pid, "rules": ["flashing"] });
        (svc.call(ToolVerb::Check, call, caller.clone()).await).expect("check")
    };
    let found = check().await.text;
    assert!(
        found.contains("E flashing") && found.contains("4 times a second"),
        "{found}"
    );
    assert!(found.contains("made by \"party\""), "{found}");
    // Clips an older kino imported have never been read for this: the final render reads the one
    // it shows.
    let change = async |id: &str, fields: serde_json::Value| {
        let forget = |now: &kino_store::MediaRecord| {
            let mut next = now.clone();
            next.extra.remove("flicker");
            next.extra
                .extend(fields.as_object().cloned().unwrap_or_default());
            Some(next)
        };
        (svc.media().update_record(id, forget).await).expect("forget");
    };
    assert_ne!(clip.id, hidden.id);
    change(
        &clip.id,
        json!({ "shotsError": "failed to spawn ffmpeg: not found" }),
    )
    .await;
    change(&hidden.id, json!({})).await;
    let is_read = |id: &str| {
        let record = svc.media().read_record(id).expect("record").expect("kept");
        record.extra.contains_key("flicker")
    };
    let out = ws.dir.join("final.mp4");
    let render = json!({ "project": pid, "quality": "final", "out": out, "wait": true });
    let held = (svc
        .call(ToolVerb::Render, render.clone(), caller.clone())
        .await)
        .expect("render");
    assert!(!held.ok && held.text.contains("flashing"), "{}", held.text);
    assert!(!out.exists());
    assert!(is_read(&clip.id) && !is_read(&hidden.id));
    // In a corner, under a quarter of the block the guidance measures, it may blink.
    let small = json!({ "project": pid, "ops": [{ "op": "update_layer", "layer": "party",
        "properties": { "width": 32, "height": 18 } }] });
    assert!(edit_call(&svc, small).await.ok);
    let found = check().await.text;
    assert!(!found.contains("flashing"), "{found}");
    // One that cannot be read is no error, but the check and the finished film say so.
    let why = "too long to look for shots in: it is 25 min";
    change(&clip.id, json!({ "shotsError": why })).await;
    let large = json!({ "project": pid, "ops": [{ "op": "update_layer", "layer": "party",
        "properties": { "width": 320, "height": 180 } }] });
    assert!(edit_call(&svc, large).await.ok);
    let note = "I didn't check for flashing in the clip \"party\", because it's too long.";
    let all = json!({ "project": pid });
    let found = (svc.call(ToolVerb::Check, all, caller.clone()).await).expect("check");
    let found = found.text;
    assert!(
        found.contains(note) && !found.contains("E flashing"),
        "{found}"
    );
    let done = (svc.call(ToolVerb::Render, render, caller).await).expect("render");
    assert!(done.ok && done.text.contains(note), "{}", done.text);
}
