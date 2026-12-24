//! Tests of `inspire_sounds` through whole agent calls.

use serde_json::json;

use crate::test_support::{TempWorkspace, create_sample_project};
use crate::{AgentService, CallerContext, ServiceConfig, ToolVerb};

/// inspire {kind:"sounds"} asks yt-dlp (a stub here) for 20 "<words> sound effect" results,
/// keeps those of 60 s or less that are not junk, measures each (its sounding stretch, 64-bar
/// shape and a kept preview), and project import source:"yt:<id>" brings the preview in with
/// its credit. A bad kind and an offline search are refused.
#[cfg(unix)]
#[tokio::test]
async fn an_inspire_sounds_search_measures_and_imports_a_youtube_sound() {
    use std::os::unix::fs::PermissionsExt;
    let ws = TempWorkspace::new("yt-sounds");
    std::fs::create_dir_all(ws.dir.join("bin")).expect("bin");
    let wav = ws.dir.join("knock.wav");
    // 0.3 s of silence, a 0.5 s tone, 0.4 s of silence.
    let made = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:d=0.5:sample_rate=22050",
        ])
        .args(["-af", "adelay=300,apad=pad_dur=0.4", "-ac", "1"])
        .arg(&wav)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        return; // No ffmpeg on this machine.
    }
    let line = |id: &str, title: &str, seconds: u32| {
        json!({ "id": id, "title": title, "channel": "Foley Pro", "duration": seconds,
            "url": format!("https://www.youtube.com/watch?v={id}"), "view_count": 12345 })
        .to_string()
    };
    let found = [
        line("knock000001", "Door knock", 2),
        line("knock000002", "Knock loop", 30),
        line("knock000003", "Door knock long take", 120),
        line("knock000004", "Top 10 knock sounds", 3),
    ];
    let results = ws.dir.join("results.jsonl");
    std::fs::write(&results, found.join("\n")).expect("results");
    let log = ws.dir.join("yt-dlp.log");
    let stub = ws.dir.join("bin").join("yt-dlp");
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> '{log}'\nfor a in \"$@\"; do\n  if [ \"$a\" = --flat-playlist ]; then cat '{}'; exit 0; fi\ndone\nprev=''\nfor a in \"$@\"; do\n  if [ \"$prev\" = -o ]; then out=\"$a\"; fi\n  prev=\"$a\"\ndone\ncp '{}' \"$(dirname \"$out\")/sound.wav\"\n",
        results.display(),
        wav.display(),
        log = log.display(),
    );
    std::fs::write(&stub, script).expect("stub");
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let mut cfg = ServiceConfig::new(&ws.dir);
    cfg.ytdlp = Some(stub);
    let svc = AgentService::open(cfg).expect("open AgentService");
    let pid = create_sample_project(&svc, "Sounds").await;
    let call = async |verb, mut input: serde_json::Value| {
        input["project"] = json!(pid);
        svc.call(verb, input, CallerContext::for_channel("test"))
            .await
    };
    let bad = json!({ "topic": "inspire", "search": "door knock", "kind": "music" });
    let refused = call(ToolVerb::Library, bad).await.unwrap_err();
    assert!(
        refused
            .to_string()
            .ends_with("\"sounds\" (sound effects, 60 s or less), not \"music\"."),
        "{refused}"
    );
    let search = json!({ "topic": "inspire", "search": "door knock", "kind": "sounds" });
    let listed = call(ToolVerb::Library, search).await.expect("search");
    let head = "inspire sounds \"door knock\": 1 sound effect on YouTube (60 s or less).";
    assert!(listed.text.starts_with(head), "{}", listed.text);
    assert!(
        listed.text.contains("\n1) yt:knock000001 \"Door knock\" ")
            && listed.text.contains(" · Foley Pro\n")
            && !listed.text.contains("knock000002")
            && !listed.text.contains("knock000004"),
        "{}",
        listed.text
    );
    assert_eq!(
        (&listed.data["search"], &listed.data["kind"]),
        (&json!(1), &json!("sounds"))
    );
    let asked = std::fs::read_to_string(&log).expect("log");
    assert!(
        asked.contains("ytsearch20:door knock sound effect"),
        "{asked}"
    );

    let name = json!({ "topic": "inspire", "name": "yt:knock000001" });
    let read = call(ToolVerb::Library, name).await.expect("read");
    let sound = &read.data["ref"]["sound"];
    let (start, length) = (sound["start"].as_f64(), sound["length"].as_f64());
    assert!(
        start.is_some_and(|s| (0.28..=0.32).contains(&s))
            && length.is_some_and(|l| (0.48..=0.52).contains(&l))
            && sound["peaks"].as_array().map(Vec::len) == Some(64),
        "{}",
        read.text
    );
    assert!(
        read.text.contains("\nshape (64 bars, loudest 9): ")
            && read
                .text
                .contains("import: project {action:\"import\", source:\"yt:knock000001\"}"),
        "{}",
        read.text
    );
    assert!(ws.dir.join("inspire/sounds/knock000001.m4a").is_file());
    let ranked = json!({ "topic": "inspire", "name": "sounds 1" });
    let ranked = call(ToolVerb::Library, ranked).await.expect("sounds 1");
    assert!(
        ranked
            .text
            .starts_with("sounds 1 \"door knock\": nothing ranked yet (0 still measuring;"),
        "{}",
        ranked.text
    );
    // CLAP's vectors (stubbed where the installed model keeps them: on the sound's record and
    // in the words cache) rank the search by match to the words.
    use kino_ml::embeddings::{CLAP_MODEL, encode_vector};
    let vector = encode_vector(&[1.0, 0.0, 0.0]);
    let file = ws.dir.join("inspire/sounds/knock000001.json");
    let mut record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).expect("record")).expect("json");
    record["sound"]["embedding"] = json!({ "model": CLAP_MODEL, "vector": vector });
    std::fs::write(&file, record.to_string()).expect("embedded");
    let words = json!({ "model": CLAP_MODEL, "prompts": [["the sound of a door knock", vector]] });
    std::fs::create_dir_all(ws.dir.join("models")).expect("models");
    std::fs::write(ws.dir.join("models/clap-words.json"), words.to_string()).expect("words");
    let sounds_1 = json!({ "topic": "inspire", "name": "sounds 1" });
    let ranked = call(ToolVerb::Library, sounds_1.clone())
        .await
        .expect("ranked");
    let lines: Vec<&str> = ranked.text.lines().collect();
    assert_eq!(
        lines[0], "sounds 1 \"door knock\" ranked by match to the words:",
        "{}",
        ranked.text
    );
    assert!(
        lines[1].starts_with("1) yt:knock000001 \"Door knock\" ")
            && lines[1].ends_with(" · match 75"),
        "{}",
        ranked.text
    );
    assert_eq!(ranked.data["ranks"]["yt:knock000001"]["order"], 1);
    let read = call(
        ToolVerb::Library,
        json!({ "topic": "inspire", "name": "yt:knock000001" }),
    );
    let sound = read.await.expect("read").data["ref"]["sound"].clone();
    assert!(sound["embedded"] == true && sound.get("embedding").is_none());
    // use and no are the person's: the agent is refused; the person's use is kept as taste,
    // ranks the search again and reaches the agent's inbox.
    let mark = json!({ "topic": "inspire", "name": "use yt:knock000001", "project": pid });
    let refused = call(ToolVerb::Library, mark.clone())
        .await
        .expect("refused");
    assert_eq!(
        (refused.ok, refused.text.as_str()),
        (
            false,
            "Only the person marks a sound to use, on the inspire screen."
        )
    );
    let person = CallerContext::for_channel("desktop");
    // A no in another video ranks the sound last there, and changes nothing in this one.
    let other = create_sample_project(&svc, "Another video").await;
    let in_other = async |caller: &CallerContext, mut input: serde_json::Value| {
        input["project"] = json!(other);
        svc.call(ToolVerb::Library, input, caller.clone()).await
    };
    let agent = CallerContext::for_channel("test");
    let search = json!({ "topic": "inspire", "search": "door knock", "kind": "sounds" });
    in_other(&agent, search).await.expect("search there");
    let no = json!({ "topic": "inspire", "name": "no yt:knock000001" });
    let marked = in_other(&person, no).await.expect("no");
    assert_eq!(
        marked.text,
        "No: Door knock. Counts in this video only; the agent hears it on its next call."
    );
    let there = in_other(&agent, sounds_1.clone()).await.expect("there");
    assert!(
        there.text.contains(" · taste 0 (you said no)\n"),
        "{}",
        there.text
    );
    let here = call(ToolVerb::Library, sounds_1.clone())
        .await
        .expect("here");
    assert_eq!(here.text, ranked.text);
    let marked = svc
        .call(ToolVerb::Library, mark, person)
        .await
        .expect("use");
    assert_eq!(
        marked.text,
        "Use: Door knock. Kept as your sound taste; the agent hears it on its next call."
    );
    let state = svc.agent_state().read(&pid).await.expect("state");
    let heard = state.inbox.last().map(|n| n["text"].clone());
    assert_eq!(
        heard,
        Some(json!("use sound yt:knock000001 \"Door knock\""))
    );
    let ranked = call(ToolVerb::Library, sounds_1.clone())
        .await
        .expect("tasted");
    assert!(
        ranked.text.starts_with(
            "[inbox] use sound yt:knock000001 \"Door knock\"\nsounds 1 \"door knock\" ranked by match to the words and your taste:"
        ) && ranked
                .text
                .contains(" · match 75 · taste 100 (you used it)\n"),
        "{}",
        ranked.text
    );

    // The use here does not take back the no there.
    let there = in_other(&agent, sounds_1.clone()).await.expect("there");
    assert!(there.text.contains(" · taste 0 (you said no)\n"));

    let import = json!({ "action": "import", "source": "yt:knock000001" });
    let imported = call(ToolVerb::Project, import).await.expect("import");
    let credit = "credit kept with the file: \"Door knock\" by Foley Pro (YouTube) https://www.youtube.com/watch?v=knock000001.";
    assert!(
        imported.ok && imported.text.ends_with(credit),
        "{}",
        imported.text
    );
    assert_eq!(imported.data["media"]["credit"]["license"], "unknown");

    let away = TempWorkspace::new("yt-sounds-offline");
    let mut cfg = ServiceConfig::new(&away.dir);
    cfg.no_outside = true;
    let offline = AgentService::open(cfg).expect("open AgentService");
    let search = json!({ "topic": "inspire", "search": "door knock", "kind": "sounds" });
    let refused = offline
        .call(
            ToolVerb::Library,
            search,
            CallerContext::for_channel("test"),
        )
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("(kino is offline)"),
        "{refused}"
    );
}
