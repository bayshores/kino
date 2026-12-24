//! Measured facts beside check's mix line:
//! the mix over the 1 s before and after each song cue in the scene (the drop first) with the
//! loudest kept line before it, how the song ends (its saved beat grid for onsets and bar lines)
//! with the hits near the end and the one edit that ends on the first, how long the song is out
//! or under half its volume, and the share-under-half-volume clause for the mix line. Read from
//! the windows the mix line already measured (`mix_peaks.rs`): nothing is heard again here.

use std::collections::HashMap;

use kino_anim::media_playback_range;
use kino_audio_plan::common::is_effect;
use kino_audio_plan::mix::{
    CUES_READ, MixWindow, SongEndingGrid, cue_rise, cue_rise_text, ending_text, kept_lines_of,
    presence_text, quiet_share, quiet_text, short_name, song_ending_readout, song_presence,
};
use kino_audio_plan::music::{
    ECHO_MIN, end_on_hit_ops, hit_after_silence, hits_around, hits_text, holds_text, ringing_hit,
    song_event_grid, song_plays,
};
use kino_audio_plan::peaks::{MixPeaks, PeakWindow};
use kino_schema::{Document, Layer, LayerRole, LayerType, Scene};

use crate::AgentService;

/// The readout: its own lines (after the mix line) and the clause the mix line ends with.
#[derive(Debug, Default)]
pub(crate) struct Readout {
    pub lines: Vec<String>,
    pub quiet: String,
}

fn mix_windows(windows: &[PeakWindow]) -> Vec<MixWindow> {
    windows
        .iter()
        .map(|w| MixWindow {
            t: w.t,
            m: Some(w.m),
            peak: w.peak,
        })
        .collect()
}

/// A number with its sign, then " dB" (`signedDb`: "+0 dB" for 0).
fn signed_db(value: f64) -> String {
    format!("{}{value} dB", if value >= 0.0 { "+" } else { "" })
}

/// The shot starts after 0 saved in a video file's media record (no FFmpeg run).
fn saved_seams(svc: &AgentService, src: &str) -> Option<Vec<f64>> {
    let id = kino_store::parse_media_source(src)?.id;
    let record = svc.media().read_record(&id).ok().flatten()?;
    let shots = record.extra.get("shots")?.as_array()?;
    Some(
        shots
            .iter()
            .filter_map(|shot| shot["start"].as_f64())
            .filter(|time| *time > 0.0)
            .collect(),
    )
}

/// `mixReadoutFor`: the readout of `scene`'s song from `mix`, empty with no song or no windows.
pub(crate) fn mix_readout_for(
    svc: &AgentService,
    doc: &Document,
    scene: &Scene,
    mix: &MixPeaks,
) -> Readout {
    if mix.windows.is_empty() {
        return Readout::default();
    }
    let Some(song) = crate::timeline_ops::scene_song(svc, doc, scene) else {
        return Readout::default();
    };
    // A song cut into pieces: the ending, its hits and its ring are the piece that plays last
    // (the first of equal ends); the cues are read through every piece.
    let plays = song_plays(scene, &song.layer.src);
    let layer = plays
        .iter()
        .fold(
            None::<&kino_audio_plan::music::SongPlay>,
            |last, play| match last {
                Some(last) if play.end <= last.end => Some(last),
                _ => Some(play),
            },
        )
        .map_or(song.layer, |play| play.layer);
    if media_playback_range(layer, scene.duration).is_none() {
        return Readout::default();
    }
    let file_seconds = song
        .beats
        .as_ref()
        .and_then(|beats| beats["duration"].as_f64())
        .filter(|seconds| seconds.is_finite());
    let events = song_event_grid(scene, song.layer, song.beats.as_ref(), song.shape.as_ref());
    let name = short_name(layer);
    let mut lines = Vec::new();

    let sections = song.shape.as_ref().map_or_else(Vec::new, |shape| {
        crate::scene_cues::played_sections(&plays, shape, scene.duration)
    });
    let cues: Vec<(f64, &str)> = sections
        .iter()
        .filter(|part| {
            part.starts
                && part.from > 0.05
                && part.from < scene.duration - 0.05
                && part.kind != "open"
        })
        .map(|part| (part.from, part.kind.as_str()))
        .collect();
    let mut read: Vec<(f64, &str)> = cues
        .iter()
        .filter(|cue| cue.1.contains("drop"))
        .chain(cues.iter().filter(|cue| !cue.1.contains("drop")))
        .take(CUES_READ)
        .copied()
        .collect();
    read.sort_by(|a, b| a.0.total_cmp(&b.0));
    let kept: Vec<_> = kept_lines_of(scene, true)
        .into_iter()
        .map(|mut line| {
            if let Some(owner) = scene.layers.iter().find(|l| l.id == line.name) {
                line.name = short_name(owner);
            }
            line
        })
        .collect();
    // Read as a default render plays the mix ("auto"'s gain, then the limiter), else at loudness
    // "off" before the limiter.
    let heard = mix.heard.as_ref().filter(|h| !h.windows.is_empty());
    let which = match heard {
        Some(heard) => format!(
            "the mix as a default render plays it: loudness \"auto\" {}{}, then the limiter at its starting {} dBFS",
            signed_db(heard.gain_db),
            kino_audio_plan::peaks::fitted_text(heard.fitted, signed_db),
            heard.ceiling_db
        ),
        None => "the mix at loudness \"off\", before the limiter".to_string(),
    };
    let cue_windows = mix_windows(heard.map_or(&mix.windows, |h| &h.windows));
    for (at, kind) in read {
        let rise = cue_rise(&cue_windows, at, kind, &kept, Some(layer));
        lines.push(format!(
            "cue: {} (momentary 0.4 s readings, energy mean; {which})",
            cue_rise_text(&rise)
        ));
    }

    let grid = events.as_ref().map(|events| SongEndingGrid {
        onsets: events.onsets.iter().map(|onset| onset.at).collect(),
        beats: events.beats.clone(),
        bars: events.bars.clone(),
    });
    let windows = mix_windows(&mix.windows);
    if let Some(ending) =
        song_ending_readout(layer, scene.duration, &windows, grid.as_ref(), file_seconds)
    {
        // The strong onsets around the end, phrase and bar lines first, and the one edit that
        // ends on the first; once it rings from one of them, it says so.
        let plays_to = file_seconds.map_or(f64::INFINITY, |seconds| {
            let speed = layer.media_speed.filter(|s| *s > 0.0).unwrap_or(1.0);
            layer.media_start + (seconds - layer.media_offset) / speed
        });
        let hits = events
            .as_ref()
            .map(|events| hits_around(events, scene.duration, plays_to, 3))
            .unwrap_or_default();
        let rung = ringing_hit(layer, scene);
        // A stop, a silence and one last hit is an ending of its own: nothing to change.
        let songs: Vec<&Layer> = scene
            .layers
            .iter()
            .filter(|other| {
                other.id == layer.id
                    || (other.layer_type == LayerType::Audio
                        && other.visible
                        && !is_effect(other)
                        && (other.src == layer.src || other.role == Some(LayerRole::Music)))
            })
            .collect();
        let last_hit = hit_after_silence(scene, &songs);
        // The saved shot starts of the videos that end with the scene: a later end plays them on
        // only to their next shot change.
        let mut seams: HashMap<String, Vec<f64>> = HashMap::new();
        if rung.is_none()
            && last_hit.is_none()
            && hits
                .first()
                .is_some_and(|hit| hit.at + ECHO_MIN > scene.duration + 0.005)
        {
            for picture in &scene.layers {
                if picture.layer_type != LayerType::Video
                    || picture.src.is_empty()
                    || (picture.media_start + picture.media_duration - scene.duration).abs() > 0.02
                {
                    continue;
                }
                if let Some(starts) = saved_seams(svc, &picture.src) {
                    seams.insert(picture.id.clone(), starts);
                }
            }
        }
        let call = match (hits.first().filter(|_| last_hit.is_none()), rung) {
            (Some(hit), None) => Some(end_on_hit_ops(scene, layer, hit, layer.volume, &seams)),
            _ => None,
        };
        let how = match &call {
            Some(call) => format!(
                "; end on {} (an echo of it rings to {} s){}: edit {{ops:{}}}",
                hits[0].at,
                call.end,
                holds_text(&call.holds),
                call.ops_text()
            ),
            None => String::new(),
        };
        let near = if let Some(hit) = rung {
            format!("; {name} rings from the hit at {hit} s to the end")
        } else if let Some((stop, hit)) = last_hit {
            format!("; the song stops at {stop} s and one last hit plays from {hit} s")
        } else if hits.is_empty() {
            String::new()
        } else {
            format!("; {}{how}", hits_text(&hits))
        };
        lines.push(format!("{}{near}", ending_text(&name, &ending)));
    }
    lines.push(presence_text(&name, &song_presence(layer, scene)));
    let line = kept.iter().find(|entry| entry.name != name);
    let call = format!(
        "edit {{dry_run:true, ops:[{{op:\"keep_line\", layer:{}, from:{}, to:{}, lift:true}}]}}",
        serde_json::to_string(line.map_or("<the line's layer>", |l| l.name.as_str()))
            .unwrap_or_default(),
        line.map_or("<s>".to_string(), |l| kino_audio_plan::common::round2(
            l.start
        )
        .to_string()),
        line.filter(|l| l.end.is_finite())
            .map_or("<s>".to_string(), |l| kino_audio_plan::common::round2(
                l.end
            )
            .to_string()),
    );
    let quiet = quiet_text(
        &name,
        quiet_share(layer, scene.duration).as_ref(),
        Some(&call),
    );
    Readout {
        lines,
        quiet: if quiet.is_empty() {
            String::new()
        } else {
            format!("; {quiet}")
        },
    }
}

#[cfg(test)]
mod tests {
    use kino_audio::{
        AudioMixer, DecodedClipCache, MixerConfig, StereoAudio, WavSampleFormat, write_wav_file,
    };
    use kino_audio_plan::music::HitAround;
    use kino_quality::{CheckContext, CheckOptions, SpeechEntry};

    use super::*;

    #[test]
    fn a_song_ended_on_a_hit_is_still_heard_a_second_later() {
        // A loud steady song, ended by the `ending:` line's edit on a hit at 2 s.
        let root = std::env::temp_dir().join(format!("kino-ring-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("song.wav");
        let tone: Vec<f32> = (0..48_000 * 4)
            .map(|i| (i as f32 * 0.0576).sin() * 0.5)
            .collect();
        let sound = StereoAudio::new(tone.clone(), tone, 48_000, 48_000, 2);
        write_wav_file(&file, &sound, WavSampleFormat::Pcm16).unwrap();
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 2.5;
        let mut song = kino_schema::create_layer(LayerType::Audio);
        (song.name, song.src) = ("Song".into(), "/api/media/song.wav".into());
        (song.media_duration, song.media_source_duration) = (2.5, 4.0);
        song.role = Some(LayerRole::Music);
        doc.scenes[0].layers = vec![song.clone()];
        let hit = HitAround {
            at: 2.0,
            weight: 1.0,
            line: None,
            strongest: true,
        };
        let edit = end_on_hit_ops(&doc.scenes[0], &song, &hit, 1.0, &HashMap::new());
        let ops: Vec<serde_json::Value> = serde_json::from_str(&edit.ops_text()).unwrap();
        let mut names = crate::refs::RefResolver::new(&doc, &Default::default());
        let scene_id = &doc.scenes[0].id;
        let ops = crate::translate::translate_operations(&doc, &mut names, scene_id, &ops).unwrap();
        let context = kino_ops::OperationContext::default();
        let done = kino_ops::apply_operations(&doc, &ops.operations, &context).unwrap();
        let scene = &done.document.scenes[0];

        let cache = DecodedClipCache::default();
        let config = MixerConfig {
            limiter_enabled: false,
            ..MixerConfig::default()
        };
        let mut mix = AudioMixer::from_scene(scene, |_| Some(file.clone()), &cache, config);
        let heard = mix.mixer.render_all(scene.duration);
        let level = |at: f64| {
            let from = (at * 48_000.0) as usize;
            let part = &heard.left[from..from + 4_800];
            20.0 * (part.iter().map(|v| v * v).sum::<f32>() / 4_800.0)
                .sqrt()
                .log10()
        };
        assert!(
            level(3.0) > -45.0,
            "a second after the hit: {} dB",
            level(3.0)
        );
        assert!(level(3.0) < level(2.4) - 6.0, "it rings, then falls");

        // It is known as an ending, and no rule reads the echo as a song that stops.
        assert_eq!(ringing_hit(&scene.layers[0], scene), Some(2.0));
        let entry = |layer: &Layer| SpeechEntry {
            layer_id: layer.id.clone(),
            src: layer.src.clone(),
            music: true,
            transcript: None,
            missing: None,
            loudness: None,
            levels: None,
            change: None,
        };
        let context = CheckContext {
            speech: scene.layers.iter().map(entry).collect(),
            ..CheckContext::default()
        };
        let rules = ["music_hard_stop", "end_on_fade"]
            .map(String::from)
            .to_vec();
        let options = CheckOptions {
            codes: Some(rules),
            ..CheckOptions::data_only()
        };
        let report = kino_quality::check_scene(&done.document, scene, &options, &context).unwrap();
        assert!(report.findings.is_empty(), "{:?}", report.findings);
        std::fs::remove_dir_all(root).unwrap();
    }
}
