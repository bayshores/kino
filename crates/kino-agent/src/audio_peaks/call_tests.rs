//! Tests of `audio_peaks` through whole agent calls.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};
use crate::{AgentService, CallerContext, ServiceConfig, ToolVerb};

#[tokio::test]
async fn an_imported_sound_keeps_peaks_so_cuts_read_its_level() {
    let ws = TempWorkspace::new("import-peaks");
    let svc = ws.service();
    // FFmpeg decodes the peaks (nothing plays); skipped without it.
    let ffmpeg = std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_ok_and(|out| out.status.success());
    if !ffmpeg {
        println!("skipped: ffmpeg is not on this computer");
        return;
    }
    // A steady 2 s tone; the layer plays its first second, so the scene cuts to silence at 1 s.
    let rate = 16_000u32;
    let tone: Vec<f32> = (0..rate * 2)
        .map(|i| 0.5 * (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin())
        .collect();
    let audio = kino_audio::StereoAudio::new(tone.clone(), tone, rate, rate, 2);
    let wav = ws.dir.join("tone.wav");
    kino_audio::write_wav_file(&wav, &audio, kino_audio::WavSampleFormat::Pcm16).expect("wav");
    let pid = create_sample_project(&svc, "Peaks").await;
    let caller = CallerContext::for_channel("test");
    let imported = Box::pin(svc.call(
        ToolVerb::Project,
        json!({ "action": "import", "file": wav, "project": pid }),
        caller.clone(),
    ))
    .await
    .expect("import");
    let src = imported.data["media"]["src"].as_str().expect("src");
    let edited = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "audio",
            "name": "Tone", "properties": { "src": src, "mediaDuration": 1 } }] }),
    ))
    .await;
    assert!(edited.ok, "{}", edited.text);
    let inspect_cuts = || async {
        svc.call(
            ToolVerb::Inspect,
            json!({ "project": pid, "targets": "cuts" }),
            caller.clone(),
        )
        .await
        .expect("inspect cuts")
    };
    let cuts = inspect_cuts().await;
    // The tone's level comes from the peaks the import kept, so the cut has a dB change.
    assert!(
        cuts.ok && cuts.text.contains("\n1s L1 > nothing") && cuts.text.ends_with("· -60 dB"),
        "{}",
        cuts.text
    );

    // An imported song is measured once in the background (prepareImported): its beats and
    // song shape kept beside it. A 40 s click track at 120 bpm, kick and bass from 16 s.
    let rate = 22_050u32;
    let click: Vec<f32> = (0..rate * 40)
        .map(|i| {
            let t = f64::from(i) / f64::from(rate);
            let beat = t % 0.5;
            let tick = if beat < 0.01 {
                0.05 * (t * 6000.0 * std::f64::consts::TAU).sin()
            } else {
                0.0
            };
            let low = if t >= 16.0 {
                0.8 * (-beat * 12.0).exp() * (t * 60.0 * std::f64::consts::TAU).sin()
                    + 0.3 * (t * 80.0 * std::f64::consts::TAU).sin()
            } else {
                0.0
            };
            (tick + low) as f32
        })
        .collect();
    let track = kino_audio::StereoAudio::new(click.clone(), click, rate, rate, 2);
    let song_wav = ws.dir.join("song.wav");
    kino_audio::write_wav_file(&song_wav, &track, kino_audio::WavSampleFormat::Pcm16)
        .expect("song wav");
    let song_pid = create_sample_project(&svc, "Song").await;
    let song = Box::pin(svc.call(
        ToolVerb::Project,
        json!({ "action": "import", "file": song_wav, "project": song_pid }),
        caller.clone(),
    ))
    .await
    .expect("import song");
    let song_src = song.data["media"]["src"].as_str().expect("song src");
    let song_id = kino_store::parse_media_source(song_src)
        .expect("song src")
        .id;
    let song_file = svc.media().media_path(&song_id);
    let shape_file = std::path::PathBuf::from(format!("{}.song", song_file.display()));
    let waited = std::time::Instant::now();
    while !shape_file.is_file() && waited.elapsed().as_secs() < 60 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    println!("song measured in the background: {:?}", waited.elapsed());
    let shape_time = || {
        std::fs::metadata(&shape_file)
            .and_then(|m| m.modified())
            .ok()
    };
    let measured_at = shape_time().expect("the import kept the song's shape");
    // The order reads it as the song's facts once it is a soundtrack candidate; never a new
    // measure, and none before it is one.
    let song_state = svc.agent_state().read(&song_pid).await.expect("state");
    assert_eq!(
        crate::audio_measure::song_facts(&svc, &song_pid, &song_state),
        None
    );
    svc.media()
        .update_record(&song_id, |record| {
            let mut record = record.clone();
            record
                .extra
                .insert("credit".into(), json!({ "id": "yt:click" }));
            Some(record)
        })
        .await
        .expect("credit");
    let song_state = svc
        .agent_state()
        .update(&song_pid, |state| {
            let candidates = json!({ "candidates": [{ "id": "yt:click" }] });
            state.extra.insert("soundtrack".into(), candidates);
            state.clone()
        })
        .await
        .expect("candidates");
    let facts = crate::audio_measure::song_facts(&svc, &song_pid, &song_state)
        .expect("the measured song's facts");
    let drop = facts
        .sections
        .iter()
        .find(|part| part.kind == "drop")
        .expect("a drop");
    assert!(
        (drop.at - 16.0).abs() < 0.6
            && (facts.grid.beat - 0.5).abs() < 0.01
            && facts.seconds > 39.0,
        "{facts:?}"
    );
    // detect_beats and fit_music find the kept files; nothing is measured again.
    crate::audio_measure::measure(&song_file, true).expect("measure");
    assert_eq!(shape_time(), Some(measured_at));

    // A file imported before peaks were kept gets them where the original made them.
    let id = kino_store::parse_media_source(src).expect("library src").id;
    let kept = std::path::PathBuf::from(format!("{}.peaks", svc.media().media_path(&id).display()));
    let forget = || std::fs::remove_file(&kept).expect("remove peaks");
    forget();
    assert!(inspect_cuts().await.text.ends_with("dB unknown"));
    // manage media peaks keeps them from the decode it does anyway.
    let heard = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "manage", "id": pid, "options": { "resource": "media", "action": "peaks", "id": id } }),
            caller.clone(),
        )
        .await
        .expect("peaks");
    assert!(heard.ok && kept.is_file(), "{}", heard.text);
    assert!(inspect_cuts().await.text.ends_with("· -60 dB"));
    // A full check hears the sound clips it checks.
    forget();
    let checked = svc
        .call(
            ToolVerb::Check,
            json!({ "project": pid, "rules": ["music_hard_stop"] }),
            caller.clone(),
        )
        .await
        .expect("check");
    assert!(kept.is_file(), "{}", checked.text);
    // It measures the clip's loudness in LUFS (`.lufs`), and every data check (status, look,
    // review) reads it and the song's saved shape: the loudest section the scene plays.
    let file = svc.media().media_path(&id);
    assert!(
        std::path::PathBuf::from(format!("{}.lufs", file.display())).is_file(),
        "{}",
        checked.text
    );
    std::fs::write(
        format!("{}.song", file.display()),
        r#"{"version":7,"sections":[{"kind":"intro","at":0,"weight":3},{"kind":"verse","at":0.3,"weight":0.5},{"kind":"drop","at":0.5,"weight":1},{"kind":"drop","at":1.5,"weight":2}]}"#,
    )
    .expect("song shape");
    let entry = svc.store().get_project_readonly(&pid).await;
    let mut document = (*entry.expect("read").expect("project").document).clone();
    document.scenes[0].layers[0].name = "Song".to_string();
    let state = svc.agent_state().read(&pid).await.expect("state");
    let facts = crate::check_facts::gather(&svc, &pid, &document, &state, None);
    let heard = &facts.speech[&document.scenes[0].id][0];
    let levels = heard.levels.as_ref().expect("levels");
    assert!(levels.step == 0.1 && levels.lufs.iter().any(|v| v.is_finite()));
    // Not the intro, nor the drop at 1.5 s the layer never plays.
    let change = heard.change.as_ref().expect("change");
    assert_eq!((change.time, change.kind.as_str()), (0.5, "drop"));
    // check reads the song from the mix it measures (mixReadoutFor): the mix over the second
    // before and after each cue it plays, read as a default render plays it, then how long
    // the song is out or under half its volume.
    let started = std::time::Instant::now();
    let checked = Box::pin(svc.call(
        ToolVerb::Check,
        json!({ "project": pid, "pixels": false }),
        caller.clone(),
    ))
    .await
    .expect("check");
    println!("check with the song readout: {:?}", started.elapsed());
    let lines: Vec<&str> = checked.text.lines().collect();
    let mix_at = lines.iter().position(|l| l.starts_with("mix: "));
    let after_mix = &lines[mix_at.map_or(lines.len(), |at| at + 1)..];
    assert!(
        after_mix.iter().any(|l| l.starts_with("cue: drop at 0.5 s: the mix ")
            && l.contains(" (momentary 0.4 s readings, energy mean; the mix as a default render plays it: loudness \"auto\" ")
            && l.ends_with(" dB, then the limiter at its starting -1 dBFS)"))
            && after_mix
                .iter()
                .any(|l| l.contains(": out ") && l.contains(" s runtime")),
        "{}",
        checked.text
    );
    // A saved reference with measured loudness leads the "mix:" line's "auto", as a render's:
    // its target and why (the measure is kept under the references too).
    let records = ws.dir.join("inspire/records");
    std::fs::create_dir_all(&records).expect("records dir");
    let record = json!({ "id": "r1", "title": "r1", "channel": "local file",
        "duration": 12.0, "heard": { "lufs": -20.0 } });
    std::fs::write(records.join("r1.json"), record.to_string()).expect("record");
    std::fs::write(records.join("r2.json"), record.to_string()).expect("record");
    svc.agent_state()
        .update(&pid, |state| {
            let refs = json!({ "saved": ["r1", "r2"] });
            state.extra.insert("references".into(), refs);
        })
        .await
        .expect("saved references");
    let led = Box::pin(svc.call(
        ToolVerb::Check,
        json!({ "project": pid, "pixels": false }),
        caller.clone(),
    ))
    .await
    .expect("check");
    let mix_line = |text: &str| {
        text.lines()
            .find(|l| l.starts_with("mix: "))
            .unwrap_or_default()
            .to_string()
    };
    assert!(
        !mix_line(&checked.text).contains(" references")
            && mix_line(&led.text).contains(
                "loudness \"auto\" (the render default, target -18 references: median of 2 saved references (r1 -20, r2 -20) (-20 kept inside -18 to -9)) adds "
            ),
        "{}",
        led.text
    );
    // A try round's sketch clip (render_stretch with its sound) is leveled to them too, and
    // the round keeps the loudness it asked for (sketchLoudness).
    let state = svc.agent_state().read(&pid).await.expect("state");
    let refs = crate::references::saved_loudness(&svc.config().data_dir, &state);
    assert_eq!(
        crate::try_clips::asked_loudness(&refs),
        Some(json!({ "lufs": -18.0,
            "why": "median of 2 saved references (r1 -20, r2 -20) (-20 kept inside -18 to -9)" }))
    );
    assert_eq!(crate::try_clips::asked_loudness(&[]), None);
    // References saved after the film was built leave its level alone.
    let mut late = state.clone();
    late.extra.insert(
        "firstBuild".into(),
        json!({ "rev": 1, "saved": [], "studied": [] }),
    );
    let late = crate::references::saved_loudness(&svc.config().data_dir, &late);
    assert_eq!(crate::try_clips::asked_loudness(&late), None);
    // Without one, the round levels to its loudest sketch, inside -30 to -6 LUFS.
    let loudest = crate::try_clips::loudest_level;
    assert_eq!(loudest(&[Some(-19.0), None, Some(-15.3)]), Some(-15.3));
    assert_eq!(
        (loudest(&[Some(-3.0)]), loudest(&[None])),
        (Some(-6.0), None)
    );
    let doc = svc
        .store()
        .get_project_readonly(&pid)
        .await
        .unwrap()
        .unwrap()
        .document;
    // The video stream's own bytes (copied, not decoded): a leveled sketch keeps them.
    let video_md5 = |file: &std::path::Path| {
        let out = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(file)
            .args(["-map", "0:v:0", "-c", "copy", "-f", "md5", "-"])
            .output()
            .expect("ffmpeg");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let sketch_lufs = |refs: Vec<crate::loudness::RefLoudness>, level, name: &str| {
        let (svc, doc, out) = (svc.clone(), doc.clone(), ws.dir.join(name));
        async move {
            let scene_id = doc.scenes[0].id.clone();
            let made = tokio::task::spawn_blocking(move || {
                let leveled = crate::render::render_stretch(
                    &svc,
                    Arc::clone(&doc),
                    &scene_id,
                    (0.0, 1.0),
                    &out,
                    Some(&refs),
                )?;
                assert!(leveled.is_some(), "the sketch's sound was heard");
                // A quieter sketch gets the loudest one's level by its sound alone
                // (levelClip): the video stream is copied, never drawn or encoded again.
                if let Some(level) = level {
                    let drawn = video_md5(&out);
                    let again = crate::render::level_stretch(
                        &svc,
                        &doc,
                        &scene_id,
                        (0.0, 1.0),
                        &out,
                        &refs,
                        level,
                    )?;
                    assert!(again.is_some() && video_md5(&out) == drawn, "{drawn}");
                }
                Ok::<_, String>(out)
            })
            .await
            .expect("render worker")
            .expect("sketch clip");
            let said = std::process::Command::new("ffmpeg")
                .args(["-hide_banner", "-nostats", "-i"])
                .arg(&made)
                .args(["-af", "ebur128", "-f", "null", "-"])
                .output()
                .expect("ffmpeg");
            let said = String::from_utf8_lossy(&said.stderr).to_string();
            let at = said.rfind("I:").expect("integrated");
            said[at + 2..]
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<f64>().ok())
                .expect("lufs")
        }
    };
    let (led, own, quieter) = (
        sketch_lufs(refs, None, "led.mp4").await,
        sketch_lufs(Vec::new(), None, "own.mp4").await,
        // A quieter sketch's sound brought to the loudest one's level.
        sketch_lufs(Vec::new(), Some(-24.0), "level.mp4").await,
    );
    assert!(
        (led + 18.0).abs() < 1.0 && (own - led).abs() > 3.0 && (quieter + 24.0).abs() < 1.0,
        "{led} {own} {quieter}"
    );
    // A stretch from 0.6 s plays the scene's sound from 0.6 s (the original's audioStart): the
    // tone that stops at 1 s goes quiet 0.4 s into the clip, drawn and leveled alike.
    let quiet_at = |file: &std::path::Path| {
        let out = std::process::Command::new("ffmpeg")
            .args(["-hide_banner", "-nostats", "-i"])
            .arg(file)
            .args(["-af", "silencedetect=n=-40dB:d=0.1", "-f", "null", "-"])
            .output()
            .expect("ffmpeg");
        let said = String::from_utf8_lossy(&out.stderr).to_string();
        let at = said.find("silence_start: ").expect("silence");
        said[at + 15..]
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<f64>().ok())
            .expect("seconds")
    };
    let (svc_s, doc_s, late) = (svc.clone(), doc.clone(), ws.dir.join("late.mp4"));
    let (drawn_at, leveled_at) = tokio::task::spawn_blocking(move || {
        let scene_id = doc_s.scenes[0].id.clone();
        let span = (0.6, 2.0);
        crate::render::render_stretch(
            &svc_s,
            Arc::clone(&doc_s),
            &scene_id,
            span,
            &late,
            Some(&[]),
        )
        .expect("late stretch");
        let drawn_at = quiet_at(&late);
        crate::render::level_stretch(&svc_s, &doc_s, &scene_id, span, &late, &[], -24.0)
            .expect("level late stretch");
        (drawn_at, quiet_at(&late))
    })
    .await
    .expect("render worker");
    assert!(
        (drawn_at - 0.4).abs() < 0.08 && (leveled_at - 0.4).abs() < 0.08,
        "{drawn_at} {leveled_at}"
    );
    // A stretch is leveled by its own sound (the original's levelClip over from..to): with the
    // tone 20 dB quieter after 1 s, the stretch from 1.2 s lands on the asked level, not 20 dB
    // under it as the whole scene's loud first second would put it.
    let mut quiet_doc = (*doc).clone();
    let mut quiet = quiet_doc.scenes[0].layers[0].clone();
    (quiet.id, quiet.media_start, quiet.volume) = ("quiet".into(), 1.0, 0.1);
    quiet_doc.scenes[0].layers.push(quiet);
    let (svc_q, quiet_clip) = (svc.clone(), ws.dir.join("quiet.mp4"));
    let quiet_lufs = tokio::task::spawn_blocking(move || {
        let scene_id = quiet_doc.scenes[0].id.clone();
        let span = (1.2, 2.0);
        let quiet_doc = Arc::new(quiet_doc);
        let made = crate::render::render_stretch(
            &svc_q,
            Arc::clone(&quiet_doc),
            &scene_id,
            span,
            &quiet_clip,
            Some(&[]),
        );
        made.expect("quiet stretch");
        crate::render::level_stretch(&svc_q, &quiet_doc, &scene_id, span, &quiet_clip, &[], -24.0)
            .expect("level quiet stretch");
        crate::ref_heard::file_lufs(&quiet_clip)
    })
    .await
    .expect("render worker")
    .expect("quiet lufs");
    assert!((quiet_lufs + 24.0).abs() < 1.0, "{quiet_lufs}");
    // place_sounds reads each sound's peaks for its loudest moment.
    forget();
    let scene = svc
        .store()
        .get_project_readonly(&pid)
        .await
        .unwrap()
        .unwrap()
        .document
        .scenes[0]
        .id
        .clone();
    let placed = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "place_sounds", "sceneId": scene,
            "sounds": [{ "at": 0.5, "src": src }] }] }),
    ))
    .await;
    assert!(placed.ok && kept.is_file(), "{}", placed.text);
    // The agent's form: at names the imported file by its name, and it is placed there.
    let placed = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "place_sounds", "scene": scene,
            "at": [{ "at": 0.3, "sound": "tone.wav" }] }] }),
    ))
    .await;
    assert!(placed.ok, "{}", placed.text);
    let doc = svc
        .store()
        .get_project_readonly(&pid)
        .await
        .unwrap()
        .unwrap()
        .document;
    let effects: Vec<&kino_schema::Layer> = doc.scenes[0]
        .layers
        .iter()
        .filter(|l| l.id.starts_with("sfx-"))
        .collect();
    assert!(
        effects
            .iter()
            .any(|l| l.src == src && (l.media_start - 0.3).abs() < 0.5),
        "{}",
        placed.text
    );
    // An unknown name beside a known one: the known sound is placed, and the receipt gives the
    // nearest names and the call for the other.
    let partly = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "dryRun": true, "ops": [{ "op": "place_sounds", "scene": scene,
            "at": [{ "at": 0.6, "sound": "tone.wav" }, { "at": 1.2, "sound": "sfx:clickk" }] }] }),
    ))
    .await;
    let retry = format!(
        "Place only these: edit {{ops:[{{op:\"place_sounds\", scene:\"{scene}\", at:[{{at:1.2, sound:\"sfx:click-"
    );
    assert!(
        partly.ok
            && partly
                .text
                .contains("not placed, no such sound: \"clickk\" at 1.2 (nearest: sfx:click-")
            && partly.text.contains(&retry),
        "{}",
        partly.text
    );
    // Refusals in the original's words: an unknown action, a time without a sound, words no
    // sound has.
    for (at, says) in [
        (json!(["a9"]), "place_sounds: no action \"a9\" in "),
        (
            json!([0.3]),
            "place_sounds at 0.3: say what the sound is ({at:0.3, what:\"whoosh\"})",
        ),
        (
            json!([{ "at": 0.2, "what": "zzqx" }]),
            "place_sounds: no library sound for \"zzqx\". Nearest library kinds: swish, click, impact",
        ),
        (
            json!([{ "at": 0.2, "sound": "nope.wav" }]),
            "place_sounds: no sound \"nope.wav\" in the media library.",
        ),
    ] {
        let refused = Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "place_sounds", "scene": scene, "at": at }] }),
        ))
        .await;
        assert!(
            !refused.ok && refused.text.contains(says),
            "{}",
            refused.text
        );
    }
    // at:"all" reads the scene's visible actions and answers with the pass, even when it
    // places nothing.
    let started = std::time::Instant::now();
    let pass = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "place_sounds", "scene": scene, "at": "all" }] }),
    ))
    .await;
    assert!(pass.ok, "{}", pass.text);
    println!("at:\"all\" with nothing to place: {:?}", started.elapsed());

    // A loud click over a quiet bed passes the limiter, even after "auto" (held by the
    // click's peak): the click comes down to the room the bed leaves, and the bed keeps
    // its level.
    let wave = |name: &str, seconds: f32, amplitude: f32| {
        let samples: Vec<f32> = (0..(rate as f32 * seconds) as u32)
            .map(|i| amplitude * (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin())
            .collect();
        let audio = kino_audio::StereoAudio::new(samples.clone(), samples, rate, rate, 2);
        let path = ws.dir.join(name);
        kino_audio::write_wav_file(&path, &audio, kino_audio::WavSampleFormat::Pcm16).expect("wav");
        path
    };
    let room = create_sample_project(&svc, "Room").await;
    for file in [wave("bed.wav", 1.5, 0.05), wave("hit.wav", 0.01, 0.9)] {
        let imported = Box::pin(svc.call(
            ToolVerb::Project,
            json!({ "action": "import", "file": file, "project": room }),
            caller.clone(),
        ))
        .await
        .expect("import");
        assert!(imported.ok, "{}", imported.text);
        if file.ends_with("bed.wav") {
            let bed = imported.data["media"]["src"].as_str().expect("src");
            let added = Box::pin(edit_call(
                &svc,
                json!({ "project": room, "ops": [{ "op": "add_layer", "layerType": "audio",
                    "name": "Bed", "properties": { "src": bed } }] }),
            ))
            .await;
            assert!(added.ok, "{}", added.text);
        }
    }
    let room_scene = svc
        .store()
        .get_project_readonly(&room)
        .await
        .unwrap()
        .unwrap()
        .document
        .scenes[0]
        .id
        .clone();
    let started = std::time::Instant::now();
    let hit = Box::pin(edit_call(
        &svc,
        json!({ "project": room, "ops": [{ "op": "place_sounds", "scene": room_scene,
            "under": -24, "at": [{ "at": 0.5, "sound": "hit.wav" }] }] }),
    ))
    .await;
    println!("place_sounds over a bed: {:?}", started.elapsed());
    let receipt = &hit.data["reports"][0]["report"];
    let summary = receipt["summary"].as_str().unwrap_or_default();
    assert!(
        hit.ok
            && summary.contains(" · peak: sfx-")
            && summary.contains(" dB over the rest of the mix (-26 dBFS) at 0.")
            && summary.contains(" (the rest of the mix leaves room for -"),
        "{receipt}"
    );
    let doc = svc
        .store()
        .get_project_readonly(&room)
        .await
        .unwrap()
        .unwrap()
        .document;
    let bed = doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Bed")
        .expect("bed");
    let effect = doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.id.starts_with("sfx-"))
        .expect("hit");
    assert!(
        bed.animations.iter().all(|a| a.name() == "Auto tail fade") && effect.volume < 1.0,
        "{:?} {}",
        bed.animations,
        effect.volume
    );
    let mix = crate::mix_peaks::mix_peaks_of(&svc, &doc.scenes[0], false, &[]).await;
    let mix = mix.expect("a mix");
    assert!(mix.places.is_empty(), "{:?}", mix.places);
    // The same click put down by hand at twice its level passes the limiter: check names the
    // place on its "mix:" line, and check {fix:"auto"} turns it down and measures the mix
    // before and after.
    let added = Box::pin(edit_call(
        &svc,
        json!({ "project": room, "ops": [{ "op": "add_layer", "layerType": "audio",
            "name": "Click", "properties": { "src": effect.src, "mediaStart": 1.0,
            "mediaDuration": effect.media_duration,
            "mediaSourceDuration": effect.media_source_duration, "volume": 2.0 } }] }),
    ))
    .await;
    assert!(added.ok, "{}", added.text);
    let started = std::time::Instant::now();
    let checked = Box::pin(svc.call(
        ToolVerb::Check,
        json!({ "project": room, "pixels": false }),
        caller.clone(),
    ))
    .await
    .expect("check");
    println!("check with a mix line: {:?}", started.elapsed());
    let mix = checked
        .text
        .lines()
        .find(|l| l.starts_with("mix: "))
        .unwrap_or_default();
    assert!(
        mix.contains(" with render loudness \"off\"")
            && mix.contains("1 s +")
            && mix.contains("; check {fix:\"auto\"} turns down 1 of 1 place"),
        "{}",
        checked.text
    );
    let fixed = Box::pin(svc.call(
        ToolVerb::Check,
        json!({ "project": room, "pixels": false, "fix": "auto", "rules": ["mix"] }),
        caller.clone(),
    ))
    .await
    .expect("check fix");
    assert!(
        fixed.text.contains(" in one edit (now rev ")
            && fixed.text.contains(", mix at 1 s; each under fixed below")
            && fixed.text.contains("  fixed mix 1 s (")
            && fixed
                .text
                .lines()
                .any(|l| l.starts_with("mix fix: the limiter works at 1 -> ")),
        "{}",
        fixed.text
    );
    // data.applied says the same: the ops saved, the new revision and the mix line.
    let applied = &fixed.data["applied"];
    assert!(
        applied["ops"].as_u64().is_some_and(|ops| ops > 0)
            && applied["rev"] == fixed.data["rev"]
            && applied["mix"]
                .as_str()
                .is_some_and(|mix| mix.starts_with("mix fix: the limiter works at 1 -> ")),
        "{applied}"
    );

    // A library sound comes into the media library once, with its credit, and is reused: a
    // sound kino makes itself (footsteps) everywhere; a pack's sound when its download is kept
    // (copied from KINO_SOUND_PACKS or this Mac's kino data; never downloaded here, unless a
    // hand run sets KINO_SOUND_DOWNLOAD=1).
    let packs = std::env::var_os("KINO_SOUND_PACKS")
        .map(PathBuf::from)
        .or_else(|| {
            let home = std::env::var_os("HOME")?;
            Some(crate::setup::home_data_dir(std::path::Path::new(&home)).join("sound-library"))
        });
    let kept_packs = ws.dir.join("sound-library");
    std::fs::create_dir_all(&kept_packs).expect("packs");
    for pack in packs
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .into_iter()
        .flatten()
        .flatten()
    {
        if pack.path().extension().is_some_and(|e| e != "part") {
            let _ = std::fs::copy(pack.path(), kept_packs.join(pack.file_name()));
        }
    }
    let svc = if std::env::var("KINO_SOUND_DOWNLOAD").as_deref() == Ok("1") {
        AgentService::open(ServiceConfig::new(&ws.dir)).expect("open")
    } else {
        svc
    };
    let place = |at: Value| {
        Box::pin(edit_call(
            &svc,
            json!({ "project": pid, "ops": [{ "op": "place_sounds", "scene": scene, "at": at }] }),
        ))
    };
    let credited = |prefix: &str| {
        svc.media()
            .read_all_records()
            .expect("records")
            .into_iter()
            .filter(|r| {
                r.extra
                    .get("credit")
                    .and_then(|c| c["id"].as_str())
                    .is_some_and(|id| id.starts_with(prefix))
            })
            .collect::<Vec<_>>()
    };
    for round in 0..2 {
        let started = std::time::Instant::now();
        let placed = place(json!([{ "at": 0.2 + round as f64, "what": "footstep" }])).await;
        assert!(placed.ok, "{}", placed.text);
        println!(
            "place_sounds what:\"footstep\" (round {round}): {:?}",
            started.elapsed()
        );
        let made = credited("sfx:footstep");
        assert_eq!(made.len(), 1, "{}", placed.text);
        assert_eq!(
            made[0].extra["credit"]["line"].as_str().unwrap_or_default(),
            format!(
                "\"{}\" made by kino (synthesized, no source file)",
                &made[0].extra["credit"]["id"].as_str().unwrap_or_default()[4..]
            )
        );
    }
    let have = |file: &str| kept_packs.join(file).is_file() || !svc.config().no_outside;
    if have("artisticdude-swishes.zip") {
        let placed = place(json!([{ "at": 0.4, "sound": "sfx:swish-1" }])).await;
        assert!(placed.ok, "{}", placed.text);
        let made = credited("sfx:swish-1");
        assert!(
            made.len() == 1
                && made[0].name.as_deref() == Some("swish-1.wav")
                && made[0].extra["credit"]["line"]
                    .as_str()
                    .is_some_and(|l| l.starts_with("\"swish-1\" from ")),
            "{made:?}"
        );
    } else {
        println!("skipped the pack sound: artisticdude-swishes.zip is not kept here");
    }
    // The pass gives a giant word (a visible action) a library click when the keyboard pack is
    // kept; offline without it, the pack cannot come in and the edit says why.
    let big = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "text", "name": "Big",
            "properties": { "text": "GO", "fontSize": 300, "x": 640, "y": 360 } }] }),
    ))
    .await;
    assert!(big.ok, "{}", big.text);
    let pass = place(json!("all")).await;
    if have("unicaegames-keyboard.zip") {
        assert!(
            pass.ok
                && !credited("sfx:").iter().all(|r| r.extra["credit"]["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("sfx:footstep") || id == "sfx:swish-1")),
            "{}",
            pass.text
        );
    } else {
        assert!(
            !pass.ok && pass.text.contains("The sound library could not download "),
            "{}",
            pass.text
        );
    }

    // Without a checkout (as the packaged app runs) library sounds finds its catalog through
    // kino_platform::discover_asset.
    let library = |input: Value| Box::pin(svc.call(ToolVerb::Library, input, caller.clone()));
    let sounds = library(json!({ "topic": "sounds", "search": "whoosh" }))
        .await
        .expect("library sounds");
    assert!(
        svc.config().repo_root.is_none()
            && sounds.data["sounds"]
                .as_array()
                .is_some_and(|list| !list.is_empty())
            && sounds
                .text
                .contains("\nsfx:swish-1 to swish-13 0.1-0.2s: swish whoosh"),
        "{}",
        sounds.text
    );

    // A library track is measured for its beat when it comes in (a kept 1.5 s click track).
    let catalog = crate::sound_library::load_catalog(&svc).expect("catalog");
    let track = &catalog.music[0];
    assert!(track.url.ends_with(".mp3"), "{}", track.url);
    let clicks: Vec<f32> = (0..rate * 3 / 2)
        .map(|i| if i % (rate / 4) < 80 { 0.8 } else { 0.0 })
        .collect();
    let click_audio = kino_audio::StereoAudio::new(clicks.clone(), clicks, rate, rate, 2);
    let kept_track = kept_packs.join(format!("music-{}.mp3", track.id));
    kino_audio::write_wav_file(
        &kept_track,
        &click_audio,
        kino_audio::WavSampleFormat::Pcm16,
    )
    .expect("click track");
    let music = Box::pin(svc.call(
        ToolVerb::Project,
        json!({ "action": "import", "file": format!("music:{}", track.id) }),
        caller.clone(),
    ))
    .await
    .expect("music import");
    let music_id = music.data["media"]["id"].as_str().expect("media id");
    let beats = PathBuf::from(format!(
        "{}.beats",
        svc.media().media_path(music_id).display()
    ));
    assert!(beats.is_file(), "{}", music.text);

    // Openverse (a local stub here; nothing leaves this computer): off until Settings turns
    // sound search on, then found sounds list with their license and import with their credit.
    let off = library(json!({ "topic": "sounds", "name": "openverse", "search": "door slam" }))
        .await
        .expect_err("search off");
    assert!(off.to_string().contains("Sound search is off"), "{off}");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("stub");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let heads = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let id = "0e3c2b4a-1111-2222-3333-444455556666";
    let record = json!({ "id": id, "title": "Door slam", "creator": "ann", "license": "cc0",
        "duration": 500, "url": format!("{base}/files/door.wav"), "provider": "freesound",
        "foreign_landing_url": "https://freesound.org/s/1/" });
    let listing = json!({ "result_count": 2, "results": [record.clone(),
        { "id": "x", "title": "No", "license": "by-nc", "duration": 500, "url": format!("{base}/files/no.wav") }] });
    let door = {
        let short: Vec<f32> = tone_half(rate);
        let path = ws.dir.join("door.wav");
        let audio = kino_audio::StereoAudio::new(short.clone(), short, rate, rate, 2);
        kino_audio::write_wav_file(&path, &audio, kino_audio::WavSampleFormat::Pcm16)
            .expect("door");
        std::fs::read(&path).expect("door bytes")
    };
    // The same stub as Wikimedia Commons: one recording, and a busy answer.
    let commons = json!({ "query": { "pages": { "9": { "pageid": 9, "index": 1,
        "title": "File:Harbor foghorn.wav", "videoinfo": [{ "duration": 0.5, "size": 100,
            "mime": "audio/wav", "url": format!("{base}/files/door.wav"),
            "descriptionurl": "https://commons.wikimedia.org/wiki/File:Harbor_foghorn.wav",
            "extmetadata": { "LicenseShortName": { "value": "CC0" },
                "Artist": { "value": "<b>Cy</b>" } } }] } } } });
    let older = commons.clone();
    // A clip with a small picture, found on the second try of a busy search.
    let clips = json!({ "query": { "pages": { "8": { "pageid": 8, "index": 1,
        "title": "File:Harbor.webm", "videoinfo": [{ "duration": 9, "size": 100,
            "mime": "video/webm", "width": 640, "height": 360,
            "url": format!("{base}/files/harbor.webm"),
            "thumburl": format!("{base}/files/thumb.png"),
            "extmetadata": { "LicenseShortName": { "value": "CC0" } } }] } } } });
    let too_busy = json!({ "error": { "code": "cirrussearch-too-busy-error",
        "info": "Search is currently too busy. Please try again later." } });
    let thumb = {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(330, 186, image::Rgb([200, 40, 40]))
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("thumb");
        png.into_inner()
    };
    let seen = heads.clone();
    let server = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut crowded = 1;
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut head = Vec::new();
            let mut byte = [0u8; 1024];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                match socket.read(&mut byte).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => head.extend_from_slice(&byte[..n]),
                }
            }
            let head = String::from_utf8_lossy(&head).to_lowercase();
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            seen.lock().expect("heads").push(head);
            if path.contains("busy") {
                let _ = socket
                    .write_all(b"HTTP/1.1 429 Too Many Requests\r\nretry-after: 75\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                    .await;
                continue;
            }
            let (kind, body) = if path.starts_with("/w/api.php?") {
                if path.contains("web") {
                    ("text/html", b"<html>".to_vec())
                } else if path.contains("filetype%3avideo") && crowded > 0 {
                    crowded -= 1;
                    ("application/json", too_busy.to_string().into_bytes())
                } else if path.contains("filetype%3avideo") {
                    ("application/json", clips.to_string().into_bytes())
                } else {
                    ("application/json", commons.to_string().into_bytes())
                }
            } else if path.starts_with("/v1/audio/?") {
                ("application/json", listing.to_string().into_bytes())
            } else if path == format!("/v1/audio/{id}/") {
                ("application/json", record.to_string().into_bytes())
            } else if path == "/files/door.wav" {
                ("audio/wav", door.clone())
            } else if path == "/files/thumb.png" {
                ("image/png", thumb.clone())
            } else {
                ("text/plain", Vec::new())
            };
            let status = if body.is_empty() {
                "404 Not Found"
            } else {
                "200 OK"
            };
            let reply = format!(
                "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
            let _ = socket.write_all(&body).await;
        }
    });
    crate::sound_search::stub_api(Some(format!("{base}/v1/audio/")));
    let mut settings = svc.dashboard_state().settings();
    settings.sounds.search = true;
    svc.dashboard_state()
        .replace_settings(settings)
        .await
        .expect("settings");
    let found = library(json!({ "topic": "sounds", "name": "openverse", "search": "door  slam" }))
        .await
        .expect("openverse search");
    assert_eq!(
        found.text,
        format!(
            "1 commercial-use sounds for \"door slam\" (10 s or less; Freesound previews are MP3s):\nopenverse:{id} 'Door slam' 0.5s by ann (freesound, CC0)\nImport one: project {{action:\"import\", file:\"<id>\"}}; kino keeps its credit (license, creator, page) with the file.\nFreesound is not searched: no Freesound API key in kino Settings (optional, free).\nMade using Openverse. Not endorsed or certified by Openverse."
        )
    );
    let brought = Box::pin(svc.call(
        ToolVerb::Project,
        json!({ "action": "import", "file": format!("openverse:{}", id.to_uppercase()) }),
        caller.clone(),
    ))
    .await
    .expect("openverse import");
    assert!(
        brought.text.ends_with("\ncredit kept with the file: \"Door slam\" by ann, CC0 (https://freesound.org/s/1/) (Freesound preview (MP3), not the original file).")
            && brought.data["media"]["credit"]["source"] == "openverse",
        "{}",
        brought.text
    );
    crate::sound_search::stub_api(None);
    crate::commons::stub_api(Some(format!("{base}/w/api.php")));
    let ask =
        |search: &str| library(json!({ "topic": "sounds", "name": "commons", "search": search }));
    let found = ask("foghorn").await.expect("commons search");
    assert!(
        found
            .text
            .ends_with("\ncommons:9 \"Harbor foghorn\" 0:01 1 MB, CC0, Cy"),
        "{}",
        found.text
    );
    assert_eq!(
        found.next.as_deref(),
        Some(r#"project {"action":"import","file":"commons:9"}"#)
    );
    let brought = Box::pin(svc.call(
        ToolVerb::Project,
        json!({ "action": "import", "file": "commons:9" }),
        caller.clone(),
    ))
    .await
    .expect("commons import");
    assert_eq!(
        brought.data["media"]["credit"]["creator"], "Cy",
        "{}",
        brought.text
    );
    for (search, said) in [
        ("web", "sent a web page instead of data"),
        ("busy", "asked kino to wait 75 s (HTTP 429)"),
    ] {
        let refused = ask(search).await.expect("answer");
        assert!(
            !refused.ok && refused.text.contains(said),
            "{}",
            refused.text
        );
    }
    // The wait Commons named holds the next search back: it is not sent. (A test's second
    // is a millisecond.)
    let held = ask("another").await.expect("answer");
    assert!(held.text.contains("so it was not asked"), "{}", held.text);
    // An answer kept longer than a day is still given while Commons does not answer.
    let kept = crate::footage_finder::search_cache_file(
        &svc.config().data_dir,
        "commons\naudio\nold busy horn",
    );
    std::fs::create_dir_all(kept.parent().expect("folder")).expect("cache");
    std::fs::write(&kept, json!({ "at": 1, "results": older }).to_string()).expect("kept");
    let old = ask("old busy horn").await.expect("answer");
    assert!(old.text.contains("commons:9 "), "{}", old.text);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    // A song search that finds none names kino's own tracks.
    let songs = library(json!({ "topic": "soundtrack", "source": "commons",
        "search": "calm piano" }))
    .await
    .expect("songs");
    assert!(
        songs.text.contains("0 songs for") && songs.text.contains("\nmusic:"),
        "{}",
        songs.text
    );
    let clips = library(json!({ "topic": "footage", "search": "harbor" }))
        .await
        .expect("clips");
    assert!(
        clips.text.contains("commons:8 \"Harbor\""),
        "{}",
        clips.text
    );
    // A busy search is asked again, and a full answer is kept: no new request.
    ask("foghorn").await.expect("kept answer");
    let asked = |words: &str| -> Vec<String> {
        let heads = heads.lock().expect("heads");
        let found = heads.iter().filter(|h| h.contains(words)).cloned();
        found.collect()
    };
    let tries = asked("filetype%3avideo+harbor");
    assert_eq!(tries.len(), 2, "{tries:?}");
    assert_eq!(asked("another").len(), 0);
    assert_eq!(asked("filetype%3aaudio+foghorn").len(), 1);
    // Its small picture, drawn on one sheet and kept for the next search.
    let sheet = &clips.data["images"][0];
    let drawn = image::open(sheet["path"].as_str().expect("path")).expect("sheet");
    assert!(sheet["data"].is_string() && drawn.to_rgb8().get_pixel(120, 60)[0] > 150);
    let thumbs = std::fs::read_dir(ws.dir.join("footage/thumbs")).expect("thumbs");
    assert_eq!(thumbs.count(), 1);
    crate::commons::stub_api(None);
    server.abort();
    heads.lock().expect("heads").truncate(3);
    // Each request named kino and asked for nothing about the person.
    let heads = heads.lock().expect("heads").clone();
    assert!(
        heads.len() == 3
            && heads.iter().all(|h| h
                .contains("\r\nuser-agent: kino (https://github.com/bayshores/kino)\r\n")
                && !h.contains("cookie")
                && !h.contains("authorization")),
        "{heads:?}"
    );
}

/// A 0.5 s tone at `rate` (a found sound in the Openverse stub).
fn tone_half(rate: u32) -> Vec<f32> {
    (0..rate / 2)
        .map(|i| 0.4 * (i as f32 * 660.0 * std::f32::consts::TAU / rate as f32).sin())
        .collect()
}
