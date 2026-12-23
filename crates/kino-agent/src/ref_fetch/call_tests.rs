//! Tests of `ref_fetch` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project};
use crate::{AgentService, CallerContext, ServiceConfig, ToolVerb};

/// A YouTube reference is downloaded once with yt-dlp (here a stub that copies a local clip)
/// and studied like a file on this Mac: strips, then measure and borrow_rhythm work on it.
/// Without yt-dlp the save and measure say how to install it.
#[cfg(unix)]
#[tokio::test]
async fn a_youtube_reference_is_downloaded_once_and_studied() {
    use std::os::unix::fs::PermissionsExt;
    let ws = TempWorkspace::new("yt-ref");
    let stub = ws.dir.join("bin").join("yt-dlp");
    let mut cfg = ServiceConfig::new(&ws.dir);
    cfg.ytdlp = Some(stub.clone());
    let svc = AgentService::open(cfg).expect("open AgentService");
    let pid = create_sample_project(&svc, "Refs").await;
    let call = async |verb, mut input: serde_json::Value| {
        input["project"] = json!(pid);
        svc.call(verb, input, CallerContext::for_channel("test"))
            .await
    };
    let id = "yt:sample00001";
    let take = "pacing: one hard cut at the middle";
    let save = json!({ "topic": "inspire", "name": format!("save {id}"), "take": take });
    let measure = json!({ "topic": "inspire", "name": format!("measure {id}") });
    let borrow = json!({ "ops": [{ "op": "borrow_rhythm", "ref": id }] });
    let missing = call(ToolVerb::Library, save.clone()).await.expect("save");
    assert!(
        !missing.ok
            && missing
                .text
                .contains("was not saved, kino has no frame of it (yt-dlp is not installed"),
        "{}",
        missing.text
    );
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert!(crate::references::saved_refs(&state).saved.is_empty());
    let refused = call(ToolVerb::Library, measure.clone()).await.unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("Install it (brew install yt-dlp)"),
        "{refused}"
    );
    let unmeasured = call(ToolVerb::Edit, borrow.clone()).await.expect("edit");
    assert!(
        !unmeasured.ok && unmeasured.text.contains("name:\"measure yt:sample00001\"}"),
        "{}",
        unmeasured.text
    );

    let clip = ws.dir.join("two-shots.mp4");
    // The red shot says FILE in black blocks (this FFmpeg has no font to draw text with).
    let letters = [
        (50, 60, 10, 60),
        (50, 60, 35, 10),
        (50, 85, 27, 10),
        (100, 60, 10, 60),
        (125, 60, 10, 60),
        (125, 110, 35, 10),
        (175, 60, 10, 60),
        (175, 60, 35, 10),
        (175, 85, 27, 10),
        (175, 110, 35, 10),
    ]
    .map(|(x, y, w, h)| format!("drawbox={x}:{y}:{w}:{h}:black:fill"))
    .join(",");
    let made = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .arg("color=c=red:s=320x180:d=0.9:r=24")
        .args(["-f", "lavfi", "-i", "color=c=blue:s=320x180:d=0.9:r=24"])
        .arg("-filter_complex")
        .arg(format!("[0]{letters}[a];[a][1]concat=n=2:v=1"))
        .args(["-pix_fmt", "yuv420p"])
        .arg(&clip)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        return; // No ffmpeg on this machine.
    }
    let log = ws.dir.join("yt-dlp.log");
    std::fs::create_dir_all(ws.dir.join("bin")).expect("bin");
    // A page read (--dump-json) prints the video's metadata with its most replayed graph: a
    // 200 s video, flat at 0.2, high at the start and topping at 0.9 at 102-108 s.
    let heatmap: Vec<Value> = (0..100)
        .map(|i| {
            let value = match i {
                0 => 1.0,
                1 => 0.6,
                50..=54 => [0.5, 0.7, 0.9, 0.7, 0.5][i - 50],
                _ => 0.2,
            };
            json!({ "start_time": i as f64 * 2.0, "end_time": (i + 1) as f64 * 2.0, "value": value })
        })
        .collect();
    let page = ws.dir.join("page.json");
    let described = json!({ "id": "sample00001", "title": "Harbor", "channel": "Tide", "duration": 200.0, "heatmap": heatmap });
    std::fs::write(&page, described.to_string()).expect("page");
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in *--no-simulate*) ;; *) echo page >> '{log}'; cat '{}'; exit 0;; esac\necho run >> '{log}'\nprev=''\nfor a in \"$@\"; do\n  if [ \"$prev\" = -o ]; then out=\"$a\"; fi\n  prev=\"$a\"\ndone\ncp '{}' \"$(dirname \"$out\")/clip.mp4\"\ncat '{}'\n",
        page.display(),
        clip.display(),
        page.display(),
        log = log.display(),
    );
    std::fs::write(&stub, script).expect("stub");
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let saved = call(ToolVerb::Library, save).await.expect("save");
    assert!(saved.data["strips"].as_u64() >= Some(1), "{}", saved.text);
    assert!(ws.dir.join("inspire/clips/sample00001.mp4").is_file());
    // No search found it first, so its name and maker come from its page.
    let named = crate::references::read_record(&ws.dir, id).expect("record");
    assert_eq!((&*named.title, &*named.channel), ("Harbor", "Tide"));
    // The scan keeps its dark share (darkShare): the blue half is dark, the red half is not.
    let look = crate::references::read_record(&ws.dir, id).and_then(|r| r.look);
    let dark = look.and_then(|look| look.dark_share).expect("dark share");
    assert!((0.4..=0.6).contains(&dark), "{dark}");
    // Vision read the text on 4 frames a second (fingerprint.text): FILE on the 4 red
    // samples of 8, one line in place ("whole"), 1 entrance over 1.8 s. Without the helper
    // the text is null and vision.text says why.
    let print = crate::references::read_record(&ws.dir, id).and_then(|r| r.fingerprint);
    let print = print.expect("fingerprint");
    let helper = crate::ref_text::text_helper(None);
    match (&print.text, helper) {
        (Some(text), Ok(_)) => {
            let read = (
                text.share,
                text.counts.whole,
                text.per_second,
                print.seconds,
            );
            assert_eq!(read, (0.5, 1, 4.4, 1.8), "{print:?}");
            let rate = print.entrances_per_10s().expect("rate");
            assert!((rate - 10.0 / 1.8).abs() < 1e-9, "{rate}");
        }
        (None, Err(why)) => {
            eprintln!("skipping the text read: {why}");
            assert_eq!(print.vision["text"], json!(why));
        }
        (text, helper) => panic!("text {text:?} with helper {helper:?}"),
    }
    let again = call(ToolVerb::Library, measure).await.expect("measure");
    assert!(
        again.text.starts_with("Measured yt:sample00001 again: "),
        "{}",
        again.text
    );
    let runs = std::fs::read_to_string(&log).expect("log");
    let downloads = runs.lines().filter(|l| *l == "run").count();
    assert_eq!(downloads, 1, "downloaded once");
    let lent = call(ToolVerb::Edit, borrow).await.expect("edit");
    assert!(
        lent.ok && lent.text.contains("borrow_rhythm from yt:sample00001"),
        "{}",
        lent.text
    );

    // A record studied before text was kept, whose kept copy was deleted: a full check's later
    // measure downloads it again and reads its text, once.
    let mut old = crate::references::read_record(&ws.dir, id).expect("record");
    old.fingerprint = None;
    crate::references::write_record(&ws.dir, &old).expect("old record");
    std::fs::remove_file(ws.dir.join("inspire/clips/sample00001.mp4")).expect("delete copy");
    let state = svc.agent_state().read(&pid).await.expect("state");
    let later = crate::ref_heard::Later {
        listen: true,
        ytdlp: Some(stub.clone()),
        repo_root: None,
    };
    crate::ref_heard::measure_later(&ws.dir, &state, &later);
    assert!(crate::ref_heard::is_pending(id));
    crate::ref_heard::measure_later(&ws.dir, &state, &later);
    for _ in 0..600 {
        if !crate::ref_heard::is_pending(id) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let kept = crate::references::read_record(&ws.dir, id).expect("record");
    assert!(kept.fingerprint.is_some() && !crate::ref_heard::is_pending(id));
    assert!(ws.dir.join("inspire/clips/sample00001.mp4").is_file());
    let runs = std::fs::read_to_string(&log).expect("log");
    assert_eq!(runs.lines().filter(|l| *l == "run").count(), 2);

    // A read of the reference asks once for its most replayed graph and prints its humps
    // beside what kino measured (the first 1.8 s).
    let cached = json!([{ "id": id, "title": "Harbor", "maker": "Tide", "duration": 212.0, "source": "youtube" }]);
    std::fs::write(ws.dir.join("inspire/refs.json"), cached.to_string()).expect("cache");
    let read = json!({ "topic": "inspire", "name": id });
    for _ in 0..2 {
        let view = call(ToolVerb::Library, read.clone()).await.expect("read");
        let lines: Vec<&str> = view.text.lines().collect();
        assert!(lines.len() >= 3, "{}", view.text);
        assert!(
            view.text.contains("dna yt:sample00001"),
            "expected compact RefDna readout in {}",
            view.text
        );
        assert_eq!(
            lines[1],
            "most replayed (viewers' public graph, 100 parts of 2 s, graph median 0.2, a hump rises 0.1 over it (a starting guess), it spans 200 s, the video 212 s): 102-108 s top 0.9 (past the 1.8 s kino measured) · at the start, apart: 0-2 s top 1 (kino measured 0-1.8 s of it: 2 shots, median 0.92 s)"
        );
        assert!(lines[2].starts_with("each video's graph is scaled to itself"));
        assert!(view.data["ref"].get("replay").is_none());
    }
    let runs = std::fs::read_to_string(&log).expect("log");
    assert_eq!(
        runs.lines().filter(|l| *l == "page").count(),
        1,
        "the downloads say the name; the graph is asked once"
    );
    let entry = &crate::inspire::list_cached_refs(&ws.dir)[0];
    assert!(entry["replayAt"].is_string() && entry["replay"]["values"].as_array().is_some());

    // One call saves two references, each with its own plain-word take.
    let two = json!({ "topic": "inspire", "name": format!("save {id} yt:sample00003"),
        "take": "hard cut in the middle | big block letters" });
    let both = call(ToolVerb::Library, two).await.expect("two");
    assert!(both.ok, "{}", both.text);
    let state = svc.agent_state().read(&pid).await.expect("state");
    let kept = crate::references::saved_refs(&state);
    assert_eq!(kept.saved, [id, "yt:sample00003"]);
    assert!(kept.takes["yt:sample00003"].ends_with("big block letters"));
    // The plain list names what this video saved, each with its maker.
    let list = call(ToolVerb::Library, json!({ "topic": "inspire" }))
        .await
        .expect("list");
    let saved = list.text.split("saved for this video:").nth(1);
    let saved = saved.unwrap_or_default().lines().skip(1).take(2);
    assert!(
        saved.clone().count() == 2 && saved.clone().all(|line| line.contains("\" by ")),
        "{}",
        list.text
    );
}
