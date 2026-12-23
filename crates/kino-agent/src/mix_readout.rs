//! Measured facts beside check's mix line:
//! the mix over the 1 s before and after each song cue in the scene (the drop first) with the
//! loudest kept line before it, how the song ends (its saved beat grid for onsets and bar lines)
//! with the hits near the end and the one edit that ends on the first, how long the song is out
//! or under half its volume, and the share-under-half-volume clause for the mix line. Read from
//! the windows the mix line already measured (`mix_peaks.rs`): nothing is heard again here.

use std::collections::HashMap;

use kino_anim::media_playback_range;
use kino_audio_plan::mix::{
    CUES_READ, MixWindow, SongEndingGrid, cue_rise, cue_rise_text, ending_text, kept_lines_of,
    presence_text, quiet_share, quiet_text, short_name, song_ending_readout, song_presence,
};
use kino_audio_plan::music::{
    RING_MIN, end_on_hit_ops, hit_after_silence, hits_around, hits_text, holds_text, ringing_hit,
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
        let rung = ringing_hit(layer, &hits, scene.duration);
        // A stop, a silence and one last hit is an ending of its own: nothing to change.
        let songs: Vec<&Layer> = scene
            .layers
            .iter()
            .filter(|other| {
                other.id == layer.id
                    || (other.layer_type == LayerType::Audio
                        && other.visible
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
                .is_some_and(|hit| hit.at + RING_MIN > scene.duration + 0.005)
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
        let how = match (rung, &call) {
            (Some(rung), _) => format!("; {name} rings from the hit at {} s to the end", rung.at),
            (None, Some(call)) => format!(
                "; end on {} (rings to {} s, fit_music's ring){}: edit {{ops:{}}}",
                hits[0].at,
                call.end,
                holds_text(&call.holds),
                call.ops_text()
            ),
            _ => String::new(),
        };
        let near = if let Some((stop, hit)) = last_hit.filter(|_| rung.is_none()) {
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
