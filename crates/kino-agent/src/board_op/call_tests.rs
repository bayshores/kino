//! Tests of `board_op` through whole agent calls.

use serde_json::json;

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn board_shots_keep_their_clip_sound_with_keep_line() {
    let ws = TempWorkspace::new("board-keep");
    let svc = ws.service();
    // A five-second clip with sound (made by ffmpeg, nothing plays); skipped without ffmpeg.
    let clip = ws.dir.join("talk.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=0x406080:s=160x90:d=5",
        ])
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=300:duration=5:sample_rate=48000",
        ])
        .args(["-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
        .arg(&clip)
        .status()
        .is_ok_and(|s| s.success());
    if !made {
        println!("skipped: ffmpeg is not on this computer");
        return;
    }
    let pid = create_sample_project(&svc, "Board keep").await;
    let caller = CallerContext::for_channel("test");
    let imported = Box::pin(svc.call(
        ToolVerb::Project,
        json!({ "action": "import", "file": clip, "project": pid }),
        caller,
    ))
    .await
    .expect("import");
    let name = imported.data["media"]["name"].as_str().expect("name");
    let src = imported.data["media"]["src"].as_str().expect("src");
    // library media finds a file by part of its name and lists the one video's shots.
    let media = |search: &str| {
        Box::pin(svc.call(
            ToolVerb::Library,
            json!({ "topic": "media", "search": search }),
            CallerContext::for_channel("test"),
        ))
    };
    let found = media("TAL").await.expect("media");
    assert!(
        found
            .text
            .starts_with(&format!("{src} '{name}' video/mp4 160×90 "))
            && found.text.contains(
                "s · 1 shot\nshots: 1 (no cuts found) · crop with look {mode:\"source\", layer}"
            )
            && found.data["total"] == 1,
        "{}",
        found.text
    );
    // A video imported before kino found shots gets them now, kept in its record.
    let id = kino_store::parse_media_source(src).expect("media src").id;
    svc.media()
        .update_record(&id, |now| {
            let mut next = now.clone();
            for key in ["shots", "holds", "shotsFound"] {
                next.extra.remove(key);
            }
            Some(next)
        })
        .await
        .expect("forget shots");
    let again = media("TAL").await.expect("media");
    let kept = svc.media().read_record(&id).expect("record").expect("kept");
    assert!(
        again.text.contains("\nshots: 1 (no cuts found) · crop")
            && kept.extra["shots"].as_array().map(Vec::len) == Some(1)
            && kept.extra["shotsFound"]["version"] == 5,
        "{}",
        again.text
    );
    let none = media("nothing-like-it").await.expect("media");
    assert_eq!(
        none.text,
        "No media matches. project {action:\"import\", file} adds a local file."
    );
    // The clip's sound is also the music, so the board covers its 5 s; shot 1 keeps 0.5 to
    // 1.5 s of its own sound.
    let shot = json!({ "cue": 0, "dur": 5, "pacing": "free", "media": name,
        "in": 0, "crop": "whole", "subject": "none", "follow": "steady",
        "sound": { "keep": [0.5, 1.5] }, "text": "none", "why": "the clip's own words" });
    let boarded = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "add_layer", "layerType": "audio", "name": "Song", "properties": { "src": src } },
            { "op": "board", "music": "Song", "shots": [shot] },
        ] }),
    ))
    .await;
    assert!(boarded.ok, "{}", boarded.text);
    let built = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "compose", "from": "board" }] }),
    ))
    .await;
    assert!(
        built
            .text
            .contains("board: 1 shot keeps the clip's own sound (1 s, keep_line, subtitle off)"),
        "{}",
        built.text
    );
    // board {snap:"beats"}: with the song's saved shape (a drop at 2 s) and beats (every
    // 0.5 s from 0.25 s), the cut after the drop moves onto every other beat from it.
    let file = svc.media().media_path(src.rsplit('/').next().expect("id"));
    let song = json!({ "version": 7, "sections": [{ "at": 2.0, "kind": "drop", "weight": 1.0 }] });
    let grid: Vec<f64> = (0..10).map(|i| 0.25 + f64::from(i) * 0.5).collect();
    std::fs::write(format!("{}.song", file.display()), song.to_string()).expect("song");
    let beats = json!({ "bpm": 120, "period": 0.5, "beats": grid });
    std::fs::write(format!("{}.beats", file.display()), beats.to_string()).expect("beats");
    let first = json!({ "cue": 0, "dur": 2.2, "pacing": "free", "media": name, "in": 0,
        "crop": "whole", "subject": "none", "follow": "steady", "sound": "none", "text": "none", "why": "open" });
    let second = json!({ "cue": 2.2, "dur": 2.8, "pacing": "beat_cut", "media": name, "in": 2.2,
        "crop": "whole", "subject": "none", "follow": "steady", "sound": "none", "text": "none", "why": "drop" });
    let snapped = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "board", "snap": "beats", "music": "Song", "shots": [first, second] },
        ] }),
    ))
    .await;
    assert!(
        snapped.ok
            && snapped.text.contains(
                "snap: 1 cut after the drop at 2 s moved onto the beat (every 2 beats; most 0.05 s): 2.2->2.25"
            ),
        "{}",
        snapped.text
    );
    // Neither shot keeps its clip's sound, so only the song plays: a clip's own score never runs
    // under it.
    let rebuilt = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "compose", "from": "board" }] }),
    ))
    .await;
    let saved = svc.store().get_project_readonly(&pid).await;
    let saved = saved.expect("read").expect("project");
    let volumes: Vec<(&str, f64)> = saved.document.scenes[0]
        .layers
        .iter()
        .map(|l| (l.name.as_str(), l.volume))
        .collect();
    assert!(
        rebuilt.text.contains(
            "board: 2 shots play silent under the music (sound {keep} plays a clip's own)"
        ),
        "{}",
        rebuilt.text
    );
    assert!(
        volumes.len() == 3
            && volumes
                .iter()
                .all(|(name, volume)| (*volume > 0.0) == (*name == "Song")),
        "{volumes:?}"
    );
}
