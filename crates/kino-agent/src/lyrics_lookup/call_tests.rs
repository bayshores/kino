//! Tests of `lyrics_lookup` through whole agent calls.

use serde_json::json;

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};

#[tokio::test]
async fn add_captions_replace_takes_a_found_songs_kept_lrclib_lines() {
    let ws = TempWorkspace::new("lyrics");
    let svc = ws.service();
    let rate = 16_000u32;
    let silence = vec![0.0f32; rate as usize * 3];
    let audio = kino_audio::StereoAudio::new(silence.clone(), silence, rate, rate, 2);
    let id = "0123abcd-0000-4000-8000-0000000017c5.wav";
    let wav = svc.media().media_path(id);
    std::fs::create_dir_all(wav.parent().expect("media dir")).expect("media dir");
    kino_audio::write_wav_file(&wav, &audio, kino_audio::WavSampleFormat::Pcm16).expect("wav");
    // A song kino found (credit yt:), its LRCLIB answer kept beside it: no whisper, no network
    // (the test service has no outside connections).
    let credit = json!({ "id": "yt:abc", "title": "Song", "creator": "Singer" });
    std::fs::write(
        format!("{}.json", wav.display()),
        json!({ "id": id, "duration": 3.0, "credit": credit }).to_string(),
    )
    .expect("record");
    let lines = json!([{ "text": "First sung line", "start": 0.5 }, { "text": "Second one", "start": 1.5 }]);
    let kept = json!({ "version": 1, "found": true, "source": "lrclib", "artist": "Singer", "title": "Song", "lines": lines });
    std::fs::write(crate::lyrics_lookup::sidecar(&wav), kept.to_string()).expect("lyrics");
    let pid = create_sample_project(&svc, "Lyrics").await;
    let edited = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "add_layer", "layerType": "audio", "name": "Song", "properties": { "src": format!("/api/media/{id}") } },
            { "op": "add_layer", "layerType": "text", "name": "Lyric", "properties": { "text": "lyric line 1", "width": 900, "height": 200 } },
            { "op": "add_captions", "speech": "Song", "replace": "placeholders" },
        ] }),
    ))
    .await;
    assert!(edited.ok, "{}", edited.text);
    let report = edited.data["reports"]
        .as_array()
        .and_then(|r| {
            r.iter()
                .find(|r| r["operationType"] == json!("add_captions"))
        })
        .map(|r| r["report"].clone())
        .unwrap_or_default();
    assert_eq!(
        (report["source"].clone(), report["song"].clone()),
        (json!("lrclib"), json!("Singer - Song")),
        "{}",
        edited.data
    );
    let doc = svc
        .store()
        .get_project(&pid)
        .await
        .unwrap()
        .unwrap()
        .document;
    let lyric = doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.name == "Lyric")
        .expect("lyric");
    assert_eq!(lyric.text, "First sung line");
}
