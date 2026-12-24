//! Tests of `audio_measure` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};

#[tokio::test]
async fn hear_media_measures_a_real_waveform_tempo_and_beats() {
    let ws = TempWorkspace::new("hear-media");
    let svc = ws.service();
    // Eight seconds of clicks at 100 beats a minute.
    let rate = 22_050u32;
    let mut left = vec![0.0f32; rate as usize * 8];
    for beat in 0..13 {
        let at = (beat as f64 * 0.6 * f64::from(rate)) as usize;
        for (i, sample) in left.iter_mut().skip(at).take(400).enumerate() {
            *sample = 0.9 * (1.0 - i as f32 / 400.0) * if i % 2 == 0 { 1.0 } else { -1.0 };
        }
    }
    let audio = kino_audio::StereoAudio::new(left.clone(), left, rate, rate, 2);
    // Straight into the media folder: importing needs ffprobe, which the agent CI job lacks.
    let id = "0123abcd-0000-4000-8000-00000000c11c.wav";
    let wav = svc.media().media_path(id);
    std::fs::create_dir_all(wav.parent().expect("media dir")).expect("media dir");
    kino_audio::write_wav_file(&wav, &audio, kino_audio::WavSampleFormat::Pcm16).expect("wav");
    let heard = crate::look::hear_media(&svc, id).await.expect("heard");
    assert!((heard.duration - 8.0).abs() < 0.05, "{heard:?}");
    assert!(heard.peaks.iter().any(|&p| p > 0.5), "{heard:?}");
    let bpm = heard.bpm.expect("bpm");
    assert!((bpm - 100.0).abs() < 3.0, "{bpm}");
    assert!(heard.beats.len() >= 8, "{heard:?}");
    assert!(crate::look::hear_media(&svc, "missing.wav").await.is_none());

    // detect_beats through edit measures the sound first and keeps the beats beside the file,
    // as the original does; sent again, it reads them back instead of measuring again.
    let pid = create_sample_project(&svc, "Beats").await;
    let src = format!("/api/media/{id}");
    let beats = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "add_layer", "layerType": "audio", "name": "Clicks", "properties": { "src": src } },
            { "op": "detect_beats", "layer": "Clicks" },
        ] }),
    ))
    .await;
    assert!(beats.ok, "{}", beats.text);
    let kept = format!("{}.beats", wav.display());
    let saved: Value = serde_json::from_slice(&std::fs::read(&kept).expect("beats kept")).unwrap();
    assert_eq!(
        saved["version"],
        json!(kino_audio_plan::beats::BEAT_ANALYSIS_VERSION)
    );
    assert!(
        (saved["bpm"].as_f64().expect("bpm") - 100.0).abs() < 3.0,
        "{saved}"
    );
    let receipt = &beats.data["reports"][0]["report"];
    assert_eq!(
        (receipt["layer"].clone(), receipt["bpm"].clone()),
        (json!("Clicks"), saved["bpm"].clone())
    );
    let written = std::fs::metadata(&kept).unwrap().modified().unwrap();
    let again = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "detect_beats", "layer": "Clicks" }] }),
    ))
    .await;
    assert!(again.ok, "{}", again.text);
    assert_eq!(
        std::fs::metadata(&kept).unwrap().modified().unwrap(),
        written
    );
    // One part of the song: its own hits, on the whole song's beats. The model is not here in a
    // test, so the receipt says the split is rough.
    let part = |part: &str| json!({ "project": pid, "ops": [{ "op": "detect_beats", "layer": "Clicks", "part": part }] });
    let drums = Box::pin(edit_call(&svc, part("drums"))).await;
    assert!(drums.ok, "{}", drums.text);
    let heard = &drums.data["reports"][0]["report"];
    assert_eq!(
        (&heard["part"], &heard["bpm"], &heard["beats"]),
        (&json!("drums"), &saved["bpm"], &receipt["beats"]),
        "{heard}"
    );
    assert!(heard["onsets"].as_u64().is_some_and(|n| n >= 8), "{heard}");
    assert!(drums.text.contains("the rough way"), "{}", drums.text);
    let bass = Box::pin(edit_call(&svc, part("bass"))).await;
    assert!(
        !bass.ok && bass.text.contains("has no bass to hear"),
        "{}",
        bass.text
    );
    let wrong = Box::pin(edit_call(&svc, part("guitar"))).await;
    assert!(!wrong.ok && wrong.text.contains("vocals"), "{}", wrong.text);
    // fit_music gets the beats and the song's shape (kept as `.song`); 8 s is too short to
    // have sections, so the engine says the song has no drop instead of a missing field.
    let fit = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "fit_music", "layer": "Clicks" }] }),
    ))
    .await;
    assert!(fit.text.contains("the song has no drop"), "{}", fit.text);
    let song: Value = serde_json::from_slice(
        &std::fs::read(format!("{}.song", wav.display())).expect("song kept"),
    )
    .unwrap();
    assert_eq!(
        (song["version"].clone(), song["vocals"].clone()),
        (
            json!(kino_audio_plan::song_shape::SONG_SHAPE_VERSION),
            json!("none")
        )
    );
}
