//! Where a scene's mix passes the master limiter, measured from the render's own mix (no file
//! written), ported from `backend/export-audio.mjs` measureMixPeaks and `service-look.mjs`
//! mixPeaksOf, plus place_sounds' room for a new effect (`service-edit-sound.mjs` roomForPlaced).
//!
//! The mix is heard as export hears it with the limiter off, every 0.1 s (`analyze_loudness`):
//! each window's true peak and momentary loudness. Kept by what is heard (the sound layers, the
//! scene's length and each file's size and modified time): the newest 32 in memory, and on disk
//! (`mix_store`) so a restarted app reads them back.

use std::path::Path;
use std::sync::{Arc, Mutex};

use kino_anim::{media_playback_range, volume_at};
use kino_audio::{DecodedClipCache, analyze_loudness};
use kino_audio_plan::common::audible_ranges;
use kino_audio_plan::music::{PEAK_RAMP, dip_at};
use kino_audio_plan::peaks::{
    AutoGain, HeardMix, LIMITER_CEILING_DB, LimiterPlace, MixPeaks, PeakWindow, Playing, RoomDip,
    RoomEntry, js_round, limiter_places, peak_over, room_line, shifted_limiter_summary,
};
use kino_audio_plan::sfx::{ROOM_DUCK_MOST, effect_room};
use kino_schema::{Document, Layer, LayerType, Scene};
use kino_store::MediaLibrary;
use kino_store::media::parse_media_source;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::AgentService;
use crate::sound_map::only;
use crate::stage_media::scene_sound;

/// Measured mixes kept in memory.
const KEPT: usize = 32;

fn is_sound(layer: &Layer) -> bool {
    matches!(layer.layer_type, LayerType::Audio | LayerType::Video) && !layer.src.is_empty()
}

/// Each stretch a layer is heard (`sceneSoundClips`' clips): its layer, start and end (s).
fn clip_spans(scene: &Scene) -> Vec<(&Layer, f64, f64)> {
    let duration = scene.duration.max(0.0);
    let mut spans = Vec::new();
    for layer in scene.layers.iter().filter(|l| l.visible && is_sound(l)) {
        let ranges = if layer.layer_type == LayerType::Video {
            audible_ranges(&scene.layers, layer, duration)
        } else {
            media_playback_range(layer, duration).into_iter().collect()
        };
        spans.extend(ranges.into_iter().map(|r| (layer, r.start, r.end)));
    }
    spans
}

/// The 0.1 s windows of `scene`'s mix over its first `seconds`, its integrated loudness and true
/// peak, without the limiter; `None` when a file cannot be read.
struct Heard {
    windows: Vec<PeakWindow>,
    integrated: Option<f64>,
    true_peak: Option<f64>,
}

fn hear(
    library: &MediaLibrary,
    scene: &Scene,
    cache: &DecodedClipCache,
    seconds: f64,
    limited: bool,
) -> Option<(Heard, kino_audio::dsp::AudioMixer)> {
    let made = scene_sound(library, scene, cache);
    if !made.problems.is_empty() {
        return None;
    }
    let mut mixer = made.mixer;
    if mixer.tracks().is_empty() {
        let none = Heard {
            windows: Vec::new(),
            integrated: None,
            true_peak: None,
        };
        return Some((none, mixer));
    }
    mixer.set_limiter_enabled(limited);
    let report = analyze_loudness(&mixer.render_all(seconds.max(0.1))).ok()?;
    let windows = report
        .curve
        .iter()
        .filter_map(|p| {
            Some(PeakWindow {
                t: js_round(p.t, 2),
                peak: p.true_peak_dbtp?,
                m: p.momentary_lufs.unwrap_or(-70.0).max(-70.0),
            })
        })
        .collect();
    let heard = Heard {
        windows,
        integrated: report
            .integrated_lufs
            .filter(|l| l.is_finite() && *l > -70.0)
            .map(|l| js_round(l, 1)),
        true_peak: report
            .true_peak_dbtp
            .filter(|p| p.is_finite())
            .map(|p| js_round(p, 1)),
    };
    Some((heard, mixer))
}

/// The windows of only the layers `keep` picks, over the first `seconds` (`measurePeakWindows`).
fn windows_of(
    library: &MediaLibrary,
    scene: &Scene,
    cache: &DecodedClipCache,
    seconds: f64,
    keep: impl Fn(&Layer) -> bool,
) -> Option<Vec<PeakWindow>> {
    hear(library, &only(scene, keep), cache, seconds, false).map(|(heard, _)| heard.windows)
}

/// `measureMixPeaks`: the mix's level, true peak, limiter places with what plays there, the level
/// after the limiter, and what "auto" does. `per_layer`: each layer sharing a place measured alone
/// too, and the rest without the loudest ones (check {fix:"auto"}). `song`: the mix as a default
/// render plays it too, for the song's readout.
fn measure_mix(
    library: &MediaLibrary,
    scene: &Scene,
    per_layer: bool,
    song: bool,
    refs: &[crate::loudness::RefLoudness],
) -> Option<MixPeaks> {
    let cache = DecodedClipCache::default_budget();
    let duration = scene.duration.max(0.1);
    let (heard, mut mixer) = hear(library, scene, &cache, duration, false)?;
    if mixer.tracks().is_empty() {
        return None;
    }
    let limited_lufs = if heard.true_peak.is_some() {
        mixer.set_limiter_enabled(true);
        analyze_loudness(&mixer.render_all(duration))
            .ok()
            .and_then(|r| r.integrated_lufs)
            .filter(|l| l.is_finite() && *l > -70.0)
            .map(|l| js_round(l, 1))
    } else {
        None
    };
    let spans = clip_spans(scene);
    let mut places = limiter_places(&heard.windows, LIMITER_CEILING_DB);
    for place in &mut places {
        place.playing = spans
            .iter()
            .filter(|(_, start, end)| *start < place.at + 0.1 && *end > place.at)
            .map(|(layer, _, _)| Playing {
                name: layer.name.clone(),
                layer_id: layer.id.clone(),
                volume: volume_at(layer, place.at),
                peak_dbfs: None,
            })
            .collect();
    }
    if per_layer && !places.is_empty() {
        let until = scene
            .duration
            .min(places.iter().map(|p| p.to).fold(0.0, f64::max) + 0.1);
        let mut shared: Vec<String> = Vec::new();
        for place in &places {
            let mut ids: Vec<&str> = place.playing.iter().map(|c| c.layer_id.as_str()).collect();
            ids.sort_unstable();
            ids.dedup();
            if ids.len() > 1 {
                for id in ids {
                    if !shared.iter().any(|s| s == id) {
                        shared.push(id.to_string());
                    }
                }
            }
        }
        for id in &shared {
            let own = windows_of(library, scene, &cache, until, |l| &l.id == id)?;
            for place in &mut places {
                let peak = peak_over(&own, place.from, place.to);
                for clip in place.playing.iter_mut().filter(|c| &c.layer_id == id) {
                    clip.peak_dbfs = peak;
                }
            }
        }
        let mut rests: Vec<(String, Vec<PeakWindow>)> = Vec::new();
        for place in &mut places {
            let mut loudest: Vec<(String, f64)> = Vec::new();
            for clip in &place.playing {
                let peak = clip.peak_dbfs.unwrap_or(f64::NEG_INFINITY);
                match loudest.iter_mut().find(|(id, _)| *id == clip.layer_id) {
                    Some(entry) => entry.1 = peak,
                    None => loudest.push((clip.layer_id.clone(), peak)),
                }
            }
            loudest.sort_by(|a, b| b.1.total_cmp(&a.1));
            if loudest.len() < 3 {
                continue;
            }
            for count in 1..=loudest.len() - 2 {
                let mut out: Vec<String> =
                    loudest[..count].iter().map(|(id, _)| id.clone()).collect();
                out.sort();
                let key = out.join(" ");
                if !rests.iter().any(|(k, _)| *k == key) {
                    let windows =
                        windows_of(library, scene, &cache, until, |l| !out.contains(&l.id))?;
                    rests.push((key.clone(), windows));
                }
                let windows = &rests.iter().find(|(k, _)| *k == key)?.1;
                place
                    .rest_dbfs
                    .push(peak_over(windows, place.from, place.to));
            }
        }
    }
    let mut auto = match (heard.integrated, heard.true_peak) {
        (Some(integrated), Some(peak)) => {
            // The saved references lead, as a render's "auto" (`referenceLead`), else its own lead.
            let lead = crate::loudness::reference_lead(refs)
                .unwrap_or_else(|| crate::loudness::auto_lead(library, &mixer, (0.0, duration)));
            let (gain_db, held) = crate::loudness::gain_toward(lead.target_lufs, integrated, peak);
            let (count, worst) = shifted_limiter_summary(&heard.windows, gain_db);
            Some(AutoGain {
                target: lead.target,
                target_lufs: lead.target_lufs,
                gain_db,
                held,
                places: count,
                worst,
                fitted: None,
                why: lead.why,
            })
        }
        _ => None,
    };
    // With a song, "auto"'s gain is fitted as a render fits it (trials through the limiter); the
    // "auto" clause takes the fitted gain when it moved.
    let mut fitted = None;
    if let (true, Some(a), Some(integrated), Some(peak)) =
        (song, auto.as_mut(), heard.integrated, heard.true_peak)
    {
        let (gain, trials, first) =
            crate::loudness::fit_gain(a.target_lufs, integrated, peak, |gain_db| {
                crate::loudness::trial_lufs(&mut mixer, (0.0, duration), gain_db)
            });
        fitted = Some((gain.gain_db, trials, first));
        if gain.gain_db != a.gain_db {
            let (count, worst) = shifted_limiter_summary(&heard.windows, gain.gain_db);
            a.gain_db = gain.gain_db;
            a.held = gain.held;
            a.places = count;
            a.worst = worst;
            a.fitted = Some((trials, first));
        }
    }
    // The mix as a default render plays it ("auto"'s fitted gain, else none, then the limiter),
    // read every 0.1 s for the cue readout (`measureMixPeaks`' heard; a native render fits no
    // ceiling).
    let gain_db = fitted.map_or(0.0, |(gain_db, _, _)| gain_db);
    let played = song
        .then(|| played_windows(&mut mixer, &heard.windows, gain_db, duration))
        .flatten()
        .map(|mut played| {
            played.fitted = fitted.map(|(_, trials, first)| (trials, first));
            played
        });
    Some(MixPeaks {
        integrated_lufs: heard.integrated,
        true_peak_dbtp: heard.true_peak,
        limited_lufs,
        places,
        auto,
        windows: heard.windows,
        heard: played,
    })
}

/// The 0.1 s windows of `mixer` with `gain_db` and the limiter on, as a render plays it. While no
/// window comes within 0.5 dB of the ceiling after the gain (and no bus compressor runs), the
/// limiter leaves the mix alone and the gain is linear: the windows are `unlimited` moved by the
/// gain, with no second render.
fn played_windows(
    mixer: &mut kino_audio::dsp::AudioMixer,
    unlimited: &[PeakWindow],
    gain_db: f64,
    duration: f64,
) -> Option<HeardMix> {
    let config = mixer.config();
    let ceiling_db = config.limiter_ceiling_db;
    if !config.bus_compressor.enabled
        && unlimited
            .iter()
            .all(|w| w.peak + gain_db <= ceiling_db - 0.5)
    {
        let windows = unlimited
            .iter()
            .map(|w| PeakWindow {
                t: w.t,
                peak: w.peak + gain_db,
                m: if w.m <= -70.0 {
                    -70.0
                } else {
                    (w.m + gain_db).max(-70.0)
                },
            })
            .collect();
        return Some(HeardMix {
            gain_db,
            ceiling_db,
            windows,
            fitted: None,
        });
    }
    mixer.set_limiter_enabled(true);
    mixer.set_master_gain_db(gain_db);
    let report = analyze_loudness(&mixer.render_all(duration));
    mixer.set_master_gain_db(0.0);
    let windows = report
        .ok()?
        .curve
        .iter()
        .filter_map(|p| {
            Some(PeakWindow {
                t: js_round(p.t, 2),
                peak: p.true_peak_dbtp?,
                m: p.momentary_lufs.unwrap_or(-70.0).max(-70.0),
            })
        })
        .collect();
    Some(HeardMix {
        gain_db,
        ceiling_db,
        windows,
        fitted: None,
    })
}

/// What a mix's measure is kept by, the same in every run (the store on disk reads it): the
/// store's version, the parts measured, the scene's length, the saved references' loudness ("auto"
/// follows it, `mixSoundKey`'s options), its sound layers as they are, and each file's size and
/// modified time.
fn key_of(
    library: &MediaLibrary,
    scene: &Scene,
    per_layer: bool,
    song: bool,
    refs: &[crate::loudness::RefLoudness],
) -> String {
    let mut hash = Sha256::new();
    hash.update(
        format!(
            "{} {per_layer} {song} {}\n",
            crate::mix_store::MIX_MEASURE_VERSION,
            scene.duration.to_bits()
        )
        .as_bytes(),
    );
    // With none measured "auto" reads no reference, so the key is the one a measure without
    // references keeps (keep_line's peak and place_sounds read it again).
    let measured = refs.iter().any(|r| r.lufs.is_some_and(f64::is_finite));
    for reference in refs.iter().filter(|_| measured) {
        let lufs = reference.lufs.map_or(0, f64::to_bits);
        hash.update(format!("ref {} {lufs}\n", reference.id).as_bytes());
    }
    for layer in scene.layers.iter().filter(|l| is_sound(l)) {
        hash.update(serde_json::to_string(layer).unwrap_or_default().as_bytes());
        if let Some(src) = parse_media_source(&layer.src) {
            let path = library.media_path(&src.id);
            hash.update(file_stamp(&path).as_bytes());
        }
        hash.update(b"\n");
    }
    format!("{:x}", hash.finalize())
}

/// ` <bytes> <modified ns>`, or ` none` for a missing file.
fn file_stamp(path: &Path) -> String {
    let Ok(meta) = std::fs::metadata(path) else {
        return " none".into();
    };
    let modified = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    format!(" {} {modified}", meta.len())
}

static MEASURED: Mutex<Vec<(String, Arc<MixPeaks>)>> = Mutex::new(Vec::new());

/// The scene's mix peaks (`mixPeaksOf`), kept by what is heard (the newest 32 in memory, 128 on
/// disk in `mix_store`); `None` when nothing is heard or a sound cannot be read. "auto" follows
/// `refs`, the project's saved references' loudness (`references::saved_loudness`), as a render
/// does; `&[]` for a measure that reads no project (place_sounds, keep_line's peak).
pub(crate) async fn mix_peaks_of(
    svc: &AgentService,
    scene: &Scene,
    per_layer: bool,
    refs: &[crate::loudness::RefLoudness],
) -> Option<Arc<MixPeaks>> {
    if !scene.layers.iter().any(is_sound) {
        return None;
    }
    let library = svc.media().as_ref().clone();
    // The played mix is read only for a song's readout: an audio file with its song shape or
    // beats saved (checked by the files being there, read later by the readout).
    let song = scene.layers.iter().any(|layer| {
        layer.layer_type == LayerType::Audio
            && parse_media_source(&layer.src).is_some_and(|src| {
                let file = library.media_path(&src.id).display().to_string();
                [".song", ".beats"]
                    .iter()
                    .any(|suffix| Path::new(&format!("{file}{suffix}")).is_file())
            })
    });
    let key = key_of(&library, scene, per_layer, song, refs);
    if let Some(kept) = MEASURED
        .lock()
        .ok()
        .and_then(|kept| kept.iter().find(|(k, _)| *k == key).map(|(_, m)| m.clone()))
    {
        return Some(kept);
    }
    let owned = scene.clone();
    let dir = crate::mix_store::store_dir(&svc.config().data_dir);
    let stored = key.clone();
    let refs = refs.to_vec();
    let measured = tokio::task::spawn_blocking(move || {
        if let Some(kept) = crate::mix_store::get(&dir, &stored) {
            return Some(kept);
        }
        let measured = measure_mix(&library, &owned, per_layer, song, &refs)?;
        let _ = crate::mix_store::set(&dir, &stored, &measured);
        Some(measured)
    })
    .await
    .ok()??;
    let measured = Arc::new(measured);
    if let Ok(mut kept) = MEASURED.lock() {
        kept.retain(|(k, _)| *k != key);
        kept.push((key, measured.clone()));
        if kept.len() > KEPT {
            kept.remove(0);
        }
    }
    Some(measured)
}

/// The 0.1 s windows of `scene`'s mix without the layers on `ids`, over its first `seconds`
/// (`measurePeakWindows` on the rest of the clips); `None` when a sound cannot be read.
pub(crate) async fn rest_windows(
    svc: &AgentService,
    scene: &Scene,
    ids: &[String],
    seconds: f64,
) -> Option<Vec<PeakWindow>> {
    let library = svc.media().as_ref().clone();
    let scene = scene.clone();
    let ids = ids.to_vec();
    tokio::task::spawn_blocking(move || {
        let cache = DecodedClipCache::default_budget();
        windows_of(&library, &scene, &cache, seconds, |l| !ids.contains(&l.id))
    })
    .await
    .ok()
    .flatten()
}

/// Whether a layer is a voice: a saved transcript on a file that is not music.
fn is_voice(svc: &AgentService, doc: &Document, brief: Option<&Value>, layer: &Layer) -> bool {
    let Some(file) = crate::audio_measure::library_file(svc, layer) else {
        return false;
    };
    crate::timeline_ops::music_beats(&file).is_none()
        && crate::transcripts::saved(&file, doc, brief, &layer.src, false).is_some()
}

/// The ids of a scene's songs and beds, from their saved sound kinds (`bedOf`: a beat found, or a
/// saved transcript with words), as `sound_map` tells them apart.
pub(crate) fn bed_ids(
    svc: &AgentService,
    doc: &Document,
    brief: Option<&Value>,
    scene: &Scene,
) -> Vec<String> {
    let mut beds = Vec::new();
    for layer in &scene.layers {
        if layer.layer_type != LayerType::Audio || layer.src.is_empty() {
            continue;
        }
        let Some(file) = crate::audio_measure::library_file(svc, layer) else {
            continue;
        };
        let song = crate::timeline_ops::music_beats(&file).is_some();
        let has_words = !song
            && crate::transcripts::saved(&file, doc, brief, &layer.src, false)
                .is_some_and(|t| !t.words.is_empty());
        if kino_audio_plan::common::is_music_layer(layer, scene, song.then_some(true), has_words) {
            beds.push(layer.id.clone());
        }
    }
    beds
}

/// What place_sounds planned at one limiter place.
struct Plan {
    gain: f64,
    factor: f64,
    other: Option<f64>,
    why: Option<String>,
    alone: bool,
    dipped: Vec<String>,
}

/// Room for the effects place_sounds just added to `after` (`roomForPlaced`): where the mix with
/// them passes the limiter, the sounds under them dip (at most 8 dB) and an effect comes down only
/// for what a dip cannot fit. Changes `after` (the dips and volumes) and returns one entry per
/// effect it measured; nothing when nothing passes, "auto" alone keeps every peak under the
/// ceiling, or a sound cannot be read.
pub(crate) async fn room_for_placed(
    svc: &AgentService,
    doc: &Document,
    brief: Option<&Value>,
    before: &Scene,
    after: &mut Scene,
) -> Vec<RoomEntry> {
    let added: Vec<String> = after
        .layers
        .iter()
        .filter(|l| {
            !before.layers.iter().any(|b| b.id == l.id)
                && l.layer_type == LayerType::Audio
                && !l.src.is_empty()
                && l.id.starts_with("sfx-")
        })
        .map(|l| l.id.clone())
        .collect();
    if added.is_empty() {
        return Vec::new();
    }
    let Some(mix) = mix_peaks_of(svc, after, false, &[]).await else {
        return Vec::new();
    };
    if mix.auto_clears() {
        return Vec::new();
    }
    let places: Vec<LimiterPlace> = mix
        .places
        .iter()
        .filter(|p| p.playing.iter().any(|c| added.contains(&c.layer_id)))
        .cloned()
        .collect();
    if places.is_empty() {
        return Vec::new();
    }
    let until = after.duration.min(
        places
            .iter()
            .map(|p| p.to)
            .fold(f64::NEG_INFINITY, f64::max)
            + 0.1,
    );
    // The rest of the mix and each new sound alone, over the stretch the places need.
    let library = svc.media().as_ref().clone();
    let scene = after.clone();
    let ids = added.clone();
    let measured = tokio::task::spawn_blocking(move || {
        let cache = DecodedClipCache::default_budget();
        let rest = windows_of(&library, &scene, &cache, until, |l| !ids.contains(&l.id))?;
        let mut owns = Vec::new();
        for id in &ids {
            owns.push(windows_of(&library, &scene, &cache, until, |l| {
                &l.id == id
            })?);
        }
        Some((rest, owns))
    })
    .await
    .ok()
    .flatten();
    let Some((rest, owns)) = measured else {
        return Vec::new();
    };
    let own_of = |id: &str| -> &[PeakWindow] {
        added
            .iter()
            .position(|a| a == id)
            .map_or(&[], |i| owns[i].as_slice())
    };
    let linear = |db: f64| 10f64.powf(db / 20.0);
    let ceiling = linear(LIMITER_CEILING_DB);
    let duration = after.duration;
    let mut voices: Vec<(String, bool)> = Vec::new();
    let mut plans: Vec<Option<Plan>> = Vec::new();
    for place in &places {
        let other = peak_over(&rest, place.from, place.to);
        let rest_level = other.map_or(0.0, linear);
        let mix_level = linear(place.peak_dbtp);
        let mut own = 0.0;
        for id in added
            .iter()
            .filter(|id| place.playing.iter().any(|c| &c.layer_id == *id))
        {
            if let Some(peak) = peak_over(own_of(id), place.from, place.to) {
                own += linear(peak);
            }
        }
        let Some(room) = effect_room(mix_level, rest_level, own, ceiling) else {
            plans.push(None);
            continue;
        };
        let mut under: Vec<String> = Vec::new();
        for (layer, start, end) in clip_spans(after) {
            if !added.contains(&layer.id)
                && start < place.to + PEAK_RAMP
                && end > place.from - PEAK_RAMP
                && !under.contains(&layer.id)
            {
                under.push(layer.id.clone());
            }
        }
        let mut why: Option<String> = None;
        let mut dips: Vec<(String, Vec<kino_schema::Animation>)> = Vec::new();
        if room.gain < 1.0 {
            for id in &under {
                let Some(layer) = after.layers.iter().find(|l| &l.id == id) else {
                    continue;
                };
                let voice = match voices.iter().find(|(v, _)| v == id) {
                    Some((_, voice)) => *voice,
                    None => {
                        let voice = is_voice(svc, doc, brief, layer);
                        voices.push((id.clone(), voice));
                        voice
                    }
                };
                if voice {
                    why = Some(format!(
                        "{} speaks there and is not dipped under a hit",
                        name_of(layer)
                    ));
                    break;
                }
            }
            if why.is_none() {
                for id in &under {
                    let Some(layer) = after.layers.iter().find(|l| &l.id == id) else {
                        continue;
                    };
                    match dip_at(layer, place.from, place.to, room.gain, duration) {
                        None => {
                            why = Some(format!(
                                "{}'s volume moves there in a way a dip cannot follow",
                                name_of(layer)
                            ));
                            break;
                        }
                        Some(made) if !made.is_empty() => dips.push((id.clone(), made)),
                        Some(_) => {}
                    }
                }
            }
        }
        if why.is_some() || (room.gain < 1.0 && dips.is_empty()) {
            plans.push(Some(Plan {
                gain: 1.0,
                factor: 1f64.min(
                    (100.0 * (ceiling - rest_level) / (mix_level - rest_level)).floor() / 100.0,
                ),
                other,
                why: Some(why.unwrap_or_else(|| "nothing heard under it to dip".to_string())),
                alone: false,
                dipped: Vec::new(),
            }));
            continue;
        }
        let mut dipped = Vec::new();
        for (id, made) in dips {
            if let Some(layer) = after.layers.iter_mut().find(|l| l.id == id) {
                dipped.push(name_of(layer));
                layer.animations.extend(made);
            }
        }
        plans.push(Some(Plan {
            gain: room.gain,
            factor: room.factor,
            other,
            why: None,
            alone: own > ceiling,
            dipped,
        }));
    }
    let mut placed = Vec::new();
    for id in &added {
        let mine: Vec<(&LimiterPlace, &Plan)> = places
            .iter()
            .zip(&plans)
            .filter_map(|(place, plan)| Some((place, plan.as_ref()?)))
            .filter(|(place, _)| place.playing.iter().any(|c| &c.layer_id == id))
            .collect();
        let Some(&(mut worst)) = mine.first() else {
            continue;
        };
        for &(place, plan) in &mine[1..] {
            if plan.factor < worst.1.factor
                || (plan.factor == worst.1.factor && plan.gain < worst.1.gain)
            {
                worst = (place, plan);
            }
        }
        let (place, plan) = worst;
        let factor = mine
            .iter()
            .map(|(_, p)| p.factor)
            .fold(f64::INFINITY, f64::min);
        let Some(layer) = after.layers.iter_mut().find(|l| &l.id == id) else {
            continue;
        };
        if factor < 1.0 {
            layer.volume = 0.01f64.max(js_round(layer.volume * factor, 3));
        }
        let own = peak_over(own_of(id), place.from, place.to);
        let from = js_round((place.from - PEAK_RAMP).max(0.0), 2);
        let to = js_round(duration.min(place.to + PEAK_RAMP), 2);
        placed.push(RoomEntry {
            layer: id.clone(),
            at: place.at,
            own_dbfs: own,
            rest_dbfs: plan.other.map(|o| js_round(o, 1)),
            over_db: match (plan.other, own) {
                (Some(other), Some(own)) => Some(js_round(own - other, 1)),
                _ => None,
            },
            factor,
            volume: layer.volume,
            dip: (plan.gain < 1.0).then(|| RoomDip {
                db: js_round(-20.0 * plan.gain.log10(), 1),
                seconds: js_round(to - from, 2),
                from,
                to,
                layers: plan.dipped.clone(),
            }),
            why: plan.why.clone().or_else(|| {
                (factor < 1.0).then(|| {
                    if plan.alone {
                        "alone it passes the ceiling".to_string()
                    } else {
                        format!("the deepest dip ({ROOM_DUCK_MOST} dB) is not enough")
                    }
                })
            }),
        });
    }
    placed
}

/// After a place_sounds in the agent's form: room for its new effects in `doc`'s scene (as it was
/// `before`), and the receipt's "peak:" clause with the `peaks` it stores.
pub(crate) async fn make_room(
    svc: &AgentService,
    doc: &mut Document,
    brief: Option<&Value>,
    before: &Scene,
    report: Option<&mut Value>,
) {
    let Some(index) = doc.scenes.iter().position(|s| s.id == before.id) else {
        return;
    };
    let mut after = doc.scenes[index].clone();
    let capped = room_for_placed(svc, doc, brief, before, &mut after).await;
    doc.scenes[index] = after;
    let Some(report) = report.and_then(|r| r.get_mut("report")) else {
        return;
    };
    if capped.is_empty() || !report.is_object() {
        return;
    }
    let lines: Vec<String> = capped.iter().map(room_line).collect();
    let summary = report["summary"].as_str().unwrap_or_default().to_string();
    report["summary"] = Value::String(format!(
        "{summary} · peak: {}; so the mix stays under the limiter ({LIMITER_CEILING_DB} dBFS)",
        lines.join("; ")
    ));
    report["peaks"] = Value::Array(capped.iter().map(RoomEntry::to_json).collect());
}

fn name_of(layer: &Layer) -> String {
    if layer.name.is_empty() {
        layer.id.clone()
    } else {
        layer.name.clone()
    }
}
