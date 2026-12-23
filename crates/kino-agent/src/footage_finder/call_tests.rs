//! Tests of `footage_finder` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project};
use crate::{AgentService, CallerContext, ServiceConfig, ToolVerb};

/// library {topic:"footage", source:"youtube"} asks yt-dlp (a stub) for 20 results, drops
/// edits, reactions and streams over 3 h, ranks verified and named channels first and keeps
/// the candidates as F codes; scan downloads the stretch at 360p, measures and ranks its shots
/// and saves the scan (keep_scan), which a repeat reuses; note and the list follow. Offline,
/// the search is refused.
#[cfg(unix)]
#[tokio::test]
async fn footage_finder_searches_scans_and_lists_youtube_videos() {
    use std::os::unix::fs::PermissionsExt;
    let ws = TempWorkspace::new("footage-finder");
    std::fs::create_dir_all(ws.dir.join("bin")).expect("bin");
    // 6 s at 320x180: a moving test pattern, then a flat orange shot.
    let clip = ws.dir.join("clip.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .arg("testsrc=size=320x180:rate=25:duration=3")
        .args([
            "-f",
            "lavfi",
            "-i",
            "color=c=orange:size=320x180:rate=25:duration=3",
        ])
        .args([
            "-filter_complex",
            "[0][1]concat=n=2:v=1:a=0",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&clip)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        return; // No ffmpeg on this machine.
    }
    let line = |id: &str, title: &str, channel: &str, seconds: u32, extra: serde_json::Value| {
        let mut entry = json!({ "id": id, "title": title, "channel": channel,
            "duration": seconds, "url": format!("https://www.youtube.com/watch?v={id}"),
            "view_count": 5000 });
        for (key, value) in extra.as_object().expect("extra") {
            entry[key] = value.clone();
        }
        entry.to_string()
    };
    let found = [
        line(
            "vidaaaaaaa1",
            "Show fight scene raw 4K",
            "Small Fan",
            6,
            json!({ "view_count": 50 }),
        ),
        line("vidccccccc3", "Show fight edit", "Editor", 90, json!({})),
        line(
            "vidbbbbbbb2",
            "Show fight",
            "Big Studio",
            600,
            json!({ "channel_is_verified": true, "channel_follower_count": 2_000_000 }),
        ),
        line(
            "vidddddddd4",
            "Reacting to show fight",
            "Watcher",
            900,
            json!({}),
        ),
        line(
            "videeeeeee5",
            "Clips for edits show fight",
            "Show Clips",
            30,
            json!({}),
        ),
        line(
            "vidfffffff6",
            "Show fight full stream",
            "Streamer",
            20000,
            json!({}),
        ),
    ];
    let results = ws.dir.join("results.jsonl");
    std::fs::write(&results, found.join("\n")).expect("results");
    let probe = json!({ "id": "vidaaaaaaa1", "title": "Show fight scene raw 4K", "duration": 6,
        "formats": [{ "vcodec": "h264", "height": 360 }] });
    let probed = ws.dir.join("probe.json");
    std::fs::write(&probed, probe.to_string()).expect("probe");
    // Captions: a tagged cue, a 0.01 s rolling cue and a cue that repeats the row before it.
    let vtt_text = "WEBVTT\n\n00:00:00.500 --> 00:00:02.500\nWe go <c>now</c> &amp; fast\n\n00:00:02.500 --> 00:00:02.510\nWe go now & fast\n\n00:00:03.500 --> 00:00:05.500\nWe go now &amp; fast\nHold the \"line\"\n";
    let parsed = crate::footage_words::parse_captions(vtt_text);
    let said_line = |start: f64, end: f64, text: &str| crate::footage_words::Line {
        start,
        end,
        text: text.to_string(),
        gloss: None,
    };
    assert_eq!(
        parsed,
        [
            said_line(0.5, 2.5, "We go now & fast"),
            said_line(3.5, 5.5, "Hold the \"line\"")
        ]
    );
    assert!(crate::footage_words::said_matches(
        "Hold the line!",
        "hold the LINE"
    ));
    // NFKD accent folding: "cafe" matches "Café" and vice versa.
    assert!(crate::footage_words::said_matches(
        "Un café, señor",
        "cafe senor"
    ));
    assert!(crate::footage_words::said_matches("cafe", "Café"));
    // listening budget: whole windows up to 120 s, the first always, the rest counted as left.
    assert_eq!(
        crate::footage_spoken::spoken_budget(
            &[(0.0, 100.0), (100.0, 130.0), (130.0, 140.0)],
            120.0
        ),
        (vec![(0.0, 100.0), (130.0, 140.0)], 30)
    );
    assert!(!crate::footage_words::said_matches(
        "Hold on",
        "hold the line"
    ));
    assert_eq!(
        crate::footage_words::says_text(&parsed, 3.0, 3.0),
        "says \"Hold the 'line'\" 0.5-2.5 s"
    );
    assert_eq!(crate::footage_words::says_text(&parsed, 3.0, 1.0), "");
    // A logo in one corner of every read shot is a mark; subtitles in one shot are not.
    let logo = [0.02, 0.03, 0.1, 0.04];
    let mut read: Vec<Option<Vec<[f64; 4]>>> = vec![Some(vec![logo]); 4];
    read.push(Some(vec![logo, [0.3, 0.8, 0.4, 0.06]]));
    read.push(None);
    assert_eq!(
        crate::footage_finder::scan_marks(&read),
        [json!({ "where": "top-left", "box": [0.0, 0.0, 0.125, 0.083], "share": 1.0 })]
    );
    assert_eq!(
        crate::footage_finder::scan_marks(&read[..2]),
        Vec::<serde_json::Value>::new()
    );
    // A shot's figure: the body seen on a quarter of the frames read is its figure; less is
    // none (null); a shot whose frames never read people has no figure key.
    let body = [0.3, 0.2, 0.2, 0.7];
    let people = |t: f64, found: &[[f64; 4]]| json!({ "t": t, "luma": 0.5, "people": found });
    let samples = [
        people(0.0, &[body]),
        people(0.5, &[]),
        people(1.0, &[]),
        people(1.5, &[]),
        people(2.0, &[body]),
        people(2.5, &[]),
        people(3.0, &[]),
        people(3.5, &[]),
        people(4.0, &[]),
        json!({ "t": 5.0, "luma": 0.5 }),
    ];
    let facts = |start, end| crate::footage_finder::shot_facts(start, end, &samples, &[]);
    assert_eq!(
        facts(0.0, 2.0)["figure"],
        json!({ "kind": "figure", "box": body, "share": 0.14, "seen": 0.25 })
    );
    assert_eq!(
        facts(2.0, 4.5).get("figure"),
        Some(&serde_json::Value::Null)
    );
    assert_eq!(facts(5.0, 6.0).get("figure"), None);
    let vtt = ws.dir.join("captions.vtt");
    std::fs::write(&vtt, vtt_text).expect("vtt");
    let log = ws.dir.join("yt-dlp.log");
    let stub = ws.dir.join("bin").join("yt-dlp");
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> '{log}'\nfor a in \"$@\"; do\n  if [ \"$a\" = --flat-playlist ]; then cat '{results}'; exit 0; fi\n  if [ \"$a\" = -j ]; then cat '{probed}'; exit 0; fi\ndone\nprev=''\nfor a in \"$@\"; do\n  if [ \"$prev\" = -o ]; then out=\"$a\"; fi\n  if [ \"$prev\" = --download-sections ]; then sec=\"$a\"; fi\n  prev=\"$a\"\ndone\ncase \"$out\" in *take.*) s=\"${{sec#\\*}}\"; cp '{clip}' \"$(dirname \"$out\")/take.${{s%%-*}}.mp4\"; exit 0;; esac\ncase \"$out\" in */cap.*) cp '{vtt}' \"$(dirname \"$out\")/cap.vidaaaaaaa1.en.vtt\"; exit 0;; esac\ncp '{clip}' \"$(dirname \"$out\")/scan.0.mp4\"\n",
        log = log.display(),
        results = results.display(),
        probed = probed.display(),
        clip = clip.display(),
        vtt = vtt.display(),
    );
    std::fs::write(&stub, script).expect("stub");
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let mut cfg = ServiceConfig::new(&ws.dir);
    cfg.ytdlp = Some(stub.clone());
    let svc = AgentService::open(cfg).expect("open AgentService");
    let pid = create_sample_project(&svc, "Footage").await;
    let call = async |mut input: serde_json::Value| {
        input["project"] = json!(pid);
        svc.call(ToolVerb::Library, input, CallerContext::for_channel("test"))
            .await
            .expect("library")
    };
    let search = json!({ "topic": "footage", "search": "show fight", "source": "youtube",
        "want": "two people" });
    let listed = call(search).await;
    let lines: Vec<&str> = listed.text.lines().collect();
    assert_eq!(
        lines,
        [
            "Found 3 for \"show fight\"; want: \"two people\":",
            "F1 Big Studio (verified) · 10:00 · \"Show fight\"",
            "F2 Show Clips · 0:30 · \"Clips for edits show fight\"",
            "F3 Small Fan · 0:06 · \"Show fight scene raw 4K\" · doubt: few views, upscaled?",
            "Dropped 3: 1 edits, 1 reactions, 1 over 3 h.",
            "Scan one to see its best shots (it waits up to about 50 s).",
        ],
        "{}",
        listed.text
    );
    assert_eq!(
        listed.next.as_deref(),
        Some("library {\"topic\":\"footage\",\"scan\":\"top\"}")
    );
    let asked = std::fs::read_to_string(&log).expect("log");
    assert!(asked.contains("ytsearch20:show fight"), "{asked}");
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(
        state.extra["footage"]["candidates"]
            .as_array()
            .map(Vec::len),
        Some(3)
    );
    // The same search within 24 h answers from today's search: YouTube is not asked again.
    let again =
        call(json!({ "topic": "footage", "search": "Show  Fight", "source": "youtube" })).await;
    assert!(
        again.text.starts_with(
            "Found 3 for \"show fight\" (from today's search); want: \"two people\":\n"
        ),
        "{}",
        again.text
    );
    let asked = std::fs::read_to_string(&log).expect("log");
    assert_eq!(asked.matches("ytsearch20:").count(), 1, "{asked}");
    assert_eq!(
        std::fs::read_dir(ws.dir.join("footage/cache"))
            .map(Iterator::count)
            .ok(),
        Some(1)
    );
    // scan:"all" reads saved scans only; with none it says so.
    let none = call(json!({ "topic": "footage", "scan": "all" })).await;
    assert_eq!(
        none.text,
        "No scanned video in this project yet, so no shot to filter: library {\"topic\":\"footage\",\"scan\":\"top\"}"
    );
    // A saved scan of F1: scan:"all" narrows and orders its shots, says what it left out and
    // why, and the import of the first match is next.
    let face = |b: [f64; 4]| json!({ "kind": "face", "box": b, "share": b[2] * b[3] });
    let f1_shots = json!([
        { "n": 1, "start": 0.0, "end": 2.0, "luma": 0.6, "face": 1, "score": 5,
            "subject": face([0.4, 0.1, 0.2, 0.3]), "flags": [] },
        { "n": 2, "start": 2.0, "end": 3.0, "luma": 0.2, "face": 1, "score": 9,
            "subject": face([0.1, 0.4, 0.05, 0.1]), "flags": [] },
        { "n": 3, "start": 3.0, "end": 6.0, "luma": 0.9, "score": 7, "flags": [],
            "subject": { "kind": "saliency", "box": [0.6, 0.6, 0.3, 0.3], "share": 0.09 } },
        { "n": 4, "start": 6.0, "end": 7.0, "score": 1, "flags": [] },
    ]);
    let f1_scan = json!({ "version": 5, "id": "yt-vidbbbbbbb2", "shots": f1_shots,
        "vision": { "faces": true, "text": true, "flow": false, "people": false } });
    crate::footage_scans::keep_scan(&ws.dir, "yt-vidbbbbbbb2", &f1_scan, &[]).expect("scan");
    svc.agent_state()
        .update(&pid, |state| {
            let footage = state.extra.get_mut("footage").expect("footage");
            let list = footage["candidates"].as_array_mut().expect("candidates");
            let f1 = list.iter_mut().find(|c| c["code"] == "F1").expect("F1");
            f1["scan"] = json!({ "id": "yt-vidbbbbbbb2", "shots": 4 });
        })
        .await
        .expect("state");
    let narrowed = call(json!({ "topic": "footage", "scan": "all", "sort": "dark",
        "filter": { "brighter": 100, "scale": ["close", "medium"], "bogus": 1 } }))
    .await;
    let lines: Vec<&str> = narrowed.text.lines().collect();
    assert_eq!(
        lines[..2],
        [
            "1 scanned video, saved scans (nothing downloaded). Filter brighter:100 scale:[\"close\",\"medium\"], sorted by dark. 1 kept no light (an older scan) and are left out. 2 have no figure or face box and are left out. Not known, left out: bogus:1 (filter: face, speech, brighter, darker, longer, shorter, bigger, figure, scale, height, room, moving; sort: light, dark, length, size, motion, time, wide, close, room). 1 match.",
            "Per video: F1: 1 of 4",
        ],
        "{}",
        narrowed.text
    );
    assert!(
        lines[2].starts_with("F1.1 0:00.0-0:02.0 2.0s motion 0 light 153 face 1 (top, 6% of frame) close (face 30% high, top, room 94%)"),
        "{}",
        narrowed.text
    );
    assert_eq!(
        lines[3],
        "want \"two people\": a face and a figure in one frame at medium or wider (a face under 25% of the frame's height, a starting guess; the place itself is not measured): not measured in the 1 scanned video. Not read: F1 figures not read in this scan."
    );
    assert_eq!(
        narrowed.next.as_deref(),
        Some("project {\"action\":\"import\",\"file\":\"F1\",\"options\":{\"shots\":[1]}}")
    );
    // A key the scan never measured leaves that video out, never counted as no.
    let unmeasured = call(json!({ "topic": "footage", "scan": "all",
        "filter": { "moving": "still" } }))
    .await;
    assert!(
        unmeasured.text.starts_with("1 scanned video, saved scans (nothing downloaded). No filter. 0 matches.\nPer video: F1: not measured (no optical flow in this scan), left out"),
        "{}",
        unmeasured.text
    );
    // The video's song: its saved beats and shape say how many shots it needs.
    assert_eq!(crate::footage_needs::song_needs(&svc, &pid).await, None);
    let song_id = "60-0001.wav";
    let song_record: kino_store::MediaRecord = serde_json::from_value(json!({
        "id": song_id, "src": format!("/api/media/{song_id}"), "name": "Song.wav",
        "mime": "audio/wav", "projectId": pid, "duration": 30.0,
        "credit": { "id": "music:1", "title": "Song" },
    }))
    .expect("record");
    svc.media()
        .write_record(song_id, &song_record)
        .await
        .expect("record");
    let song_file = svc.media().media_path(song_id);
    std::fs::write(&song_file, b"RIFF").expect("song");
    let sidecar = |suffix: &str, value: serde_json::Value| {
        std::fs::write(
            format!("{}{suffix}", song_file.display()),
            value.to_string(),
        )
        .expect("sidecar");
    };
    sidecar(".beats", json!({ "bpm": 120.0, "confidence": 0.9 }));
    sidecar(
        ".song",
        json!({ "version": 7, "seconds": 30.0, "sections": [
            { "at": 0.0, "kind": "build" }, { "at": 10.0, "kind": "drop" },
            { "at": 20.0, "kind": "outro" },
        ] }),
    );
    let need = crate::footage_needs::song_needs(&svc, &pid)
        .await
        .expect("need");
    assert_eq!((need.shots, need.import), (18, 27));
    assert_eq!(
        crate::footage_needs::need_line(&need),
        "The song (120 bpm) needs about 18 shots: 10 on the drop (a cut every 2 beats, high motion), 8 on builds and lyrics (every 4 to 8 beats, calm faces). Import 1.5x: about 27."
    );

    // YouTube scans require a runtime (deno, node, or bun) for yt-dlp.
    let runtime = crate::ref_fetch::js_runtime(&crate::ref_fetch::tool_folders());
    if runtime.is_some() {
        let scanned = Box::pin(call(json!({ "topic": "footage", "scan": "F3" }))).await;
        assert!(
            scanned
                .text
                .starts_with("F3 \"Show fight scene raw 4K\" · scanned 0:06 of 0:06 · ")
                && scanned.text.contains("\nThe image model did not run, so \"two people\" was not looked for: shots rank on motion, faces and clean frames.")
                && scanned.text.contains("\nStills: look {mode:\"source\", ref:\"F3\"}"),
            "{}",
            scanned.text
        );
        let asked = std::fs::read_to_string(&log).expect("log");
        assert!(
            // The whole video is one plain download, not a stretch read through ffmpeg.
            asked.contains("-S res:360") && !asked.contains("--download-sections"),
            "{asked}"
        );
        let saved = crate::footage_scans::read_scan(&ws.dir, "yt-vidaaaaaaa1").expect("scan");
        let shots = saved["shots"].as_array().expect("shots");
        assert!(
            saved["version"] == 5 && saved["model"].is_null() && !shots.is_empty(),
            "{saved}"
        );
        assert_eq!(scanned.data["shots"][0]["n"], shots[0]["n"]);
        // The scan keeps a sheet of its best stills; look source ref cuts it back into them.
        let sheet = saved["sheet"].as_array().expect("sheet");
        assert!(
            !sheet.is_empty()
                && sheet.len() <= 12
                && ws.dir.join("footage/scans/yt-vidaaaaaaa1.jpg").is_file(),
            "{saved}"
        );
        assert_eq!(saved["stills"].as_array().map(Vec::len), Some(shots.len()));
        let look = json!({ "mode": "source", "ref": "F3", "project": pid });
        let looked = svc
            .call(ToolVerb::Look, look, CallerContext::for_channel("test"))
            .await
            .expect("look");
        let head = format!(
            "F3 \"Show fight scene raw 4K\" shot sheet: the best {} shot",
            sheet.len()
        );
        assert!(
            looked.ok
                && looked.text.starts_with(&head)
                && looked.data["labels"].as_array().map(Vec::len) == Some(sheet.len())
                && looked.data["labels"][0]
                    .as_str()
                    .is_some_and(|l| l.starts_with(&format!("F3.{} 0:0", sheet[0])))
                && looked.data["path"]
                    .as_str()
                    .is_some_and(|p| std::path::Path::new(p).is_file())
                && looked.next.as_deref().is_some_and(|n| n.starts_with(
                    "project {\"action\":\"import\",\"file\":\"F3\",\"options\":{\"shots\":["
                )),
            "{} | {:?}",
            looked.text,
            looked.next
        );
        // The video's captions: each shot says its lines, and the lines list the shots.
        assert!(
            scanned
                .text
                .contains("\nLines (en, captions):\n0:01 \"We go now & fast\" (F3.")
                && scanned.text.contains(" says: \""),
            "{}",
            scanned.text
        );
        assert!(ws.dir.join("footage/captions/vidaaaaaaa1.json").is_file());
        let again = Box::pin(call(json!({ "topic": "footage", "scan": "F3",
            "said": "hold the line" })))
        .await;
        assert!(
            again.text.starts_with(
                "F3: already on this computer: reused (its scan is saved here, nothing downloaded).\n"
            ),
            "{}",
            again.text
        );
        // Asked words: the line that says them is the next import, with 0.3 s each side.
        assert_eq!(
            again.next.as_deref(),
            Some(
                "project {\"action\":\"import\",\"file\":\"F3\",\"options\":{\"from\":3.2,\"to\":5.8}}"
            ),
            "{}",
            again.text
        );
        assert_eq!(again.data["captions"]["hits"], 1);
        let asked = std::fs::read_to_string(&log).expect("log");
        assert_eq!(asked.matches("--write-subs").count(), 1, "{asked}");
        // The song's need is said, and data.song carries it.
        assert!(
            again
                .text
                .contains("\nThe song (120 bpm) needs about 18 shots: "),
            "{}",
            again.text
        );
        assert_eq!(again.data["song"]["import"], 27);
        // filter and sort narrow the listed shots (and so the import call).
        let filtered = Box::pin(call(json!({ "topic": "footage", "scan": "F3",
            "filter": { "shorter": 100 }, "sort": "time" })))
        .await;
        assert!(
            filtered
                .text
                .contains("\nFilter shorter:100, sorted by time: ")
                && filtered.data["listed"] == json!(shots.len()),
            "{}",
            filtered.text
        );
        // A mark burned into the video: the import says where and how to crop it out.
        let mut marked = (*saved).clone();
        marked["marks"] = json!([{ "where": "top-left", "box": [0.02, 0.03, 0.16, 0.06],
            "share": 1.0 }]);
        crate::footage_scans::keep_scan(&ws.dir, "yt-vidaaaaaaa1", &marked, &[])
            .expect("keep scan");

        // The scan's next imports its best clean shots; the import downloads the shot's
        // stretch at 1080p at most and keeps the credit and F code with the clip.
        assert!(
            scanned.next.as_deref().is_some_and(|next| next.starts_with(
                "project {\"action\":\"import\",\"file\":\"F3\",\"options\":{\"shots\":["
            )),
            "{:?}",
            scanned.next
        );
        let first = shots[0]["n"].clone();
        let import = async || {
            Box::pin(svc.call(
                ToolVerb::Project,
                json!({ "project": pid, "action": "import", "file": "F3",
                    "options": { "shots": [first.clone()] } }),
                CallerContext::for_channel("test"),
            ))
            .await
            .expect("import")
        };
        let imported = import().await;
        assert!(
            imported
                .text
                .starts_with("Imported 1 clip of F3 \"Show fight scene raw 4K\" (")
                && imported.text.contains(" says \"")
                && imported.text.contains("\nNote: a mark is burned into this clip's top-left (2 to 18% across, 3 to 9% down). Pick a clean clip (library {topic:\"footage\"} lists marked ones last), or crop it out: ")
                && imported.text.contains(
                    "\ncredit kept with each file: \"Show fight scene raw 4K\" by Small Fan (https://www.youtube.com/watch?v=vidaaaaaaa1)"
                ),
            "{}",
            imported.text
        );
        let asked = std::fs::read_to_string(&log).expect("log");
        assert!(
            asked.contains("-S res:1080") && asked.contains("bv*[height<=1080]+ba/b[height<=1080]"),
            "{asked}"
        );
        let id = imported.data["media"][0]["id"].as_str().expect("media id");
        let record = svc
            .media()
            .read_all_records()
            .expect("records")
            .into_iter()
            .find(|r| r.id == id)
            .expect("record");
        assert_eq!(record.extra["footage"]["candidate"], "clip:yt-vidaaaaaaa1");
        assert_eq!(record.extra["footage"]["shot"], first);
        assert_eq!(record.extra["credit"]["title"], "Show fight scene raw 4K");
        let state = svc.agent_state().read(&pid).await.expect("state");
        let entry = &state.extra["footage"]["candidates"]
            .as_array()
            .expect("candidates")
            .iter()
            .find(|c| c["code"] == "F3")
            .expect("F3")["imported"];
        assert!(
            entry["seconds"].as_f64().is_some_and(|s| s > 0.0),
            "{entry}"
        );
        // The same shot again is the clip already cut: nothing is downloaded twice.
        let again = import().await;
        assert!(
            again
                .text
                .contains("; all already on this computer: reused, nothing downloaded:"),
            "{}",
            again.text
        );
        // Only scanned footage imports.
        let unscanned = Box::pin(svc.call(
            ToolVerb::Project,
            json!({ "project": pid, "action": "import", "file": "F2.2" }),
            CallerContext::for_channel("test"),
        ))
        .await
        .expect("unscanned");
        assert_eq!(unscanned.error_code.as_deref(), Some("not_ready"));

        // A video with no captions: the scan says how said:"..." listens here, once.
        std::fs::write(
            ws.dir.join("footage/captions/vidaaaaaaa1.json"),
            json!({ "at": chrono::Utc::now().timestamp_millis(),
                "languages": crate::footage_words::default_languages() })
            .to_string(),
        )
        .expect("no captions");
        // A line a studied reference says follows it, as a ready said: call.
        let heard: crate::references::RefRecord = serde_json::from_value(json!({
            "id": "yt:refaaaaaaa1", "title": "Ref", "channel": "Maker",
            "heard": { "lines": [{ "at": 4.26, "to": 6.0,
                "text": "Nobody moves until I say so, right?" }] } }))
        .expect("record");
        crate::references::write_record(&ws.dir, &heard).expect("write record");
        let searches = |ids: Value| {
            svc.agent_state().update(&pid, move |draft| {
                draft.extra.insert(
                    "refSearches".into(),
                    json!([{ "n": 1, "query": "q", "kind": "videos", "ids": ids }]),
                );
            })
        };
        searches(json!(["yt:refaaaaaaa1"])).await.expect("searches");
        let bare = Box::pin(call(
            json!({ "topic": "footage", "scan": "F3", "said": "" }),
        ))
        .await;
        assert!(
            bare.text.ends_with(&format!(
                "\nNo captions on this video. {}\nA line your reference yt:refaaaaaaa1 says \
                 at 4.3 s (a voice or the song): library {{\"topic\":\"footage\",\"scan\":\
                 \"F3\",\"said\":\"Nobody moves until I say so\"}}",
                crate::footage_spoken::LISTEN_HINT
            )),
            "{}",
            bare.text
        );
        searches(json!([])).await.expect("searches");
        // said:"..." listens to the scanned stretch here; a stretch heard before is kept per
        // video (no download, no whisper), and a line in another language matches by its gloss.
        let windows = &saved["windows"];
        let (from, to) = (windows[0]["start"].clone(), windows[0]["end"].clone());
        std::fs::create_dir_all(ws.dir.join("footage/spoken")).expect("spoken");
        std::fs::write(
            ws.dir.join("footage/spoken/vidaaaaaaa1.json"),
            json!({ "at": 0, "stretches": [{ "start": from, "end": to, "language": "es",
                "lines": [{ "start": 3.6, "end": 5.4, "text": "Un café, por favor",
                    "gloss": "A coffee, please" }] }] })
            .to_string(),
        )
        .expect("kept stretch");
        let listened = Box::pin(call(json!({ "topic": "footage", "scan": "F3",
            "said": "coffee please" })))
        .await;
        assert!(
            listened.text.contains(
                "\nLines (es, heard on this computer):\n0:04 \"Un café, por favor\" [gloss (machine, unverified): \"A coffee, please\"] (F3."
            ) && listened.text.ends_with(") says it"),
            "{}",
            listened.text
        );
        assert_eq!(listened.data["captions"]["local"], true);
        assert_eq!(listened.data["lines"][0]["gloss"], "A coffee, please");
        let unsaid = Box::pin(call(json!({ "topic": "footage", "scan": "F3",
            "said": "hold the line" })))
        .await;
        assert!(
            unsaid.text.ends_with(
                "\nNobody says \"hold the line\" in the scanned part (listened to 6 s here)."
            ),
            "{}",
            unsaid.text
        );
        let asked = std::fs::read_to_string(&log).expect("log");
        assert!(!asked.contains("said.%(section_start)s"), "{asked}");
    }
    let noted = call(json!({ "topic": "footage",
        "note": { "id": "F2", "verdict": "no", "why": "text over every shot" } }))
    .await;
    assert_eq!(noted.text, "F2: no saved.");
    let all = call(json!({ "topic": "footage" })).await;
    assert!(
        all.text
            .starts_with("3 found videos; want: \"two people\":")
            && all
                .text
                .contains("\"Clips for edits show fight\" · no: text over every shot"),
        "{}",
        all.text
    );

    let away = TempWorkspace::new("footage-offline");
    let mut cfg = ServiceConfig::new(&away.dir);
    cfg.ytdlp = Some(stub);
    cfg.no_outside = true;
    let offline = AgentService::open(cfg).expect("open offline");
    let away_id = create_sample_project(&offline, "Offline").await;
    let search = json!({ "topic": "footage", "search": "show fight", "source": "youtube",
        "project": away_id });
    let refused = offline
        .call(
            ToolVerb::Library,
            search,
            CallerContext::for_channel("test"),
        )
        .await
        .expect("offline");
    assert_eq!(refused.error_code.as_deref(), Some("offline"));
}
