//! Master loudness leveling for renders: applies a single gain toward the target LUFS while
//! the master limiter holds true peak at -1 dBTP.

use std::fs;
use std::path::Path;
use std::sync::Mutex;

use kino_audio::analyze::{MAX_GAIN_DB, MAX_LIMITING_DB};
use kino_audio::dsp::AudioMixer;
use kino_audio::{LoudnessTarget, StereoAudio, TRUE_PEAK_TARGET_DBTP, analyze_loudness};
use kino_audio_plan::peaks::{js_round, signed};
use kino_schema::LayerType;
use kino_store::MediaLibrary;
use kino_store::media::parse_media_source;
use serde_json::{Value, json};

/// A song at this volume or more leads the mix; under it, it is a bed.
const BED_VOLUME: f64 = 0.5;
/// A song leads when it plays at least this share of the scene.
const SONG_SHARE: f64 = 0.5;
/// A voice leads when its words last at least this share of the song's played seconds.
const VOICE_SHARE: f64 = 0.5;
/// A beat this confident makes a sound a song.
pub(crate) const SONG_CONFIDENCE: f64 = 0.65;

/// What the render asked for: `options.loudness` or a top-level `loudness`.
#[derive(Debug, Clone, PartialEq)]
pub enum Choice {
    /// A song-led mix keeps the song's own level when over -14 LUFS, else -14.
    Auto,
    /// A named target (web, podcast, broadcast) or a number of LUFS.
    Fixed(String, f64),
    /// The mix keeps its own level.
    Off,
}

/// Reads the render input's loudness, or says why it cannot be used.
pub fn choice_of(input: &Value) -> Result<Choice, String> {
    let given = input
        .get("options")
        .and_then(|o| o.get("loudness"))
        .or_else(|| input.get("loudness"));
    let Some(given) = given.filter(|v| !v.is_null()) else {
        return Ok(Choice::Auto);
    };
    if let Some(lufs) = given.as_f64() {
        return if (-30.0..=-6.0).contains(&lufs) {
            Ok(Choice::Fixed("asked".to_string(), lufs))
        } else {
            Err(format!(
                "loudness {lufs} is outside -30 to -6 LUFS; use a number in that range, or auto, web, podcast, broadcast or off"
            ))
        };
    }
    let named = |target: LoudnessTarget| target.target_lufs().unwrap_or(-14.0);
    match given.as_str().unwrap_or("") {
        "auto" => Ok(Choice::Auto),
        "off" => Ok(Choice::Off),
        "web" => Ok(Choice::Fixed("web".into(), named(LoudnessTarget::Web))),
        "podcast" => Ok(Choice::Fixed(
            "podcast".into(),
            named(LoudnessTarget::Podcast),
        )),
        "broadcast" => Ok(Choice::Fixed(
            "broadcast".into(),
            named(LoudnessTarget::Broadcast),
        )),
        other => Err(format!(
            "loudness {other:?} is not one of auto, web, podcast, broadcast, off or a number of LUFS"
        )),
    }
}

/// One song's part of a mix: the seconds it plays, its loudest volume and its own loudness.
#[derive(Debug, Clone, PartialEq)]
pub struct Song {
    pub seconds: f64,
    pub volume: f64,
    pub lufs: Option<f64>,
}

/// The target "auto" picks and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Lead {
    pub target: String,
    pub target_lufs: f64,
    pub why: Option<String>,
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Allowed LUFS target range for reference-derived loudness leads.
pub(crate) const LOUDNESS_RANGE: (f64, f64) = (-30.0, -6.0);

/// A saved reference's loudness as a render reads it: the LUFS its
/// sound measure heard, `None` for one measured without it.
#[derive(Debug, Clone, PartialEq)]
pub struct RefLoudness {
    pub id: String,
    pub lufs: Option<f64>,
    /// Why it does not count, when it does not.
    pub left: Option<&'static str>,
}

/// Where saved references may take `"auto"` loudness.
const REFERENCE_BAND: (f64, f64) = (-18.0, -9.0);

fn counted(refs: &[RefLoudness]) -> Vec<(&str, f64)> {
    refs.iter()
        .filter(|r| r.left.is_none())
        .filter_map(|r| r.lufs.filter(|l| l.is_finite()).map(|l| (r.id.as_str(), l)))
        .collect()
}

/// `"auto"` follows the saved references' measured loudness: the median of those that count, kept
/// inside -18 to -9 LUFS, and why. `None` with fewer than two: one reference does not move it.
pub fn reference_lead(refs: &[RefLoudness]) -> Option<Lead> {
    let mut measured = counted(refs);
    if measured.len() < 2 {
        return None;
    }
    measured.sort_by(|a, b| a.1.total_cmp(&b.1));
    let (count, middle) = (measured.len(), measured.len() / 2);
    let median = js_round(
        if count % 2 == 1 {
            measured[middle].1
        } else {
            (measured[middle - 1].1 + measured[middle].1) / 2.0
        },
        1,
    );
    let (low, high) = REFERENCE_BAND;
    let target_lufs = median.max(low).min(high);
    let mut named: Vec<String> = measured
        .iter()
        .take(4)
        .map(|(id, lufs)| format!("{id} {lufs}"))
        .collect();
    if count > 4 {
        named.push(format!("{} more", count - 4));
    }
    let kept = if target_lufs == median {
        String::new()
    } else {
        format!(" ({median} kept inside {low} to {high})")
    };
    let unmeasured = refs.len() - count;
    let left = if unmeasured > 0 {
        format!("; {unmeasured} saved without measured loudness")
    } else {
        String::new()
    };
    Some(Lead {
        target: "references".into(),
        target_lufs,
        why: Some(format!(
            "median of {count} saved references ({}){kept}{left}",
            named.join(", ")
        )),
    })
}

/// `"auto"` when the saved references do not lead it: what they are, and why they do not count.
fn without_references(lead: Lead, refs: &[RefLoudness]) -> Lead {
    let measure = |id: &str| format!("library {{topic:\"inspire\", name:\"measure {id}\"}}");
    let note = if let [(id, lufs)] = counted(refs)[..] {
        format!(
            "one saved reference ({id} {lufs}) does not move it: two or more do, or pass loudness:{lufs}"
        )
    } else if let Some(out) = refs.iter().find(|r| r.left.is_some()) {
        let lufs = out.lufs.map_or(String::new(), |lufs| format!(" {lufs}"));
        format!(
            "saved reference {}{lufs} does not count: {}",
            out.id,
            out.left.unwrap_or_default()
        )
    } else if let Some(first) = refs.first() {
        format!(
            "no saved reference with measured loudness ({} saved without it; {} measures one)",
            refs.len(),
            measure(&first.id)
        )
    } else {
        "no saved reference with measured loudness".to_string()
    };
    let why = match lead.why {
        Some(why) if !why.is_empty() => format!("{why}; {note}"),
        _ => note,
    };
    Lead {
        why: Some(why),
        ..lead
    }
}

/// A song-led mix keeps the song's own level when that is over the web's -14; anything else gets
/// -14. `why` appears only when a song plays.
pub fn mix_lead(duration: f64, songs: &[Song], voice_seconds: f64) -> Lead {
    let web = LoudnessTarget::Web.target_lufs().unwrap_or(-14.0);
    let lead = |why: Option<String>| Lead {
        target: "web".into(),
        target_lufs: web,
        why,
    };
    let named: Vec<&Song> = songs
        .iter()
        .filter(|s| s.seconds > 0.0 && s.lufs.is_some_and(f64::is_finite))
        .collect();
    if named.is_empty() {
        return lead(None);
    }
    let led: Vec<&&Song> = named.iter().filter(|s| s.volume >= BED_VOLUME).collect();
    if led.is_empty() {
        return lead(Some(format!(
            "the song is a bed (volume under {BED_VOLUME})"
        )));
    }
    let played: f64 = led.iter().map(|s| s.seconds).sum();
    if played < duration * SONG_SHARE {
        return lead(Some(format!(
            "the song plays {} of {} s",
            round1(played),
            round1(duration)
        )));
    }
    if voice_seconds >= played * VOICE_SHARE {
        return lead(Some(format!(
            "a voice leads ({} s of words)",
            round1(voice_seconds)
        )));
    }
    let own = round1(
        led.iter()
            .filter_map(|s| s.lufs)
            .fold(f64::NEG_INFINITY, f64::max),
    );
    if own <= web {
        return lead(Some(format!("the song ({own}) is under {web}")));
    }
    Lead {
        target: "song".into(),
        target_lufs: own,
        why: Some("the song's own level, no voice leads".into()),
    }
}

/// Whether the file is a song: not a credited sound effect, and a steady beat in its saved
/// `.beats` or, for an audio layer with none, in a fresh analysis of `audio` (kept by file).
fn is_song(path: &Path, audio: &StereoAudio, analyze: bool) -> bool {
    let sidecar = |suffix: &str| fs::read_to_string(format!("{}{suffix}", path.display())).ok();
    let credit = sidecar(".json")
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v["credit"]["id"].as_str().map(str::to_string));
    let credit = credit.unwrap_or_default();
    let short = audio.duration_seconds() < crate::timeline_ops::MADE_SONG_SECONDS;
    if credit.starts_with("sfx:") || (credit.starts_with("made:") && short) {
        return false;
    }
    let steady = |bpm: Option<f64>, confidence: f64| {
        bpm.is_some_and(|b| b > 0.0) && confidence >= SONG_CONFIDENCE
    };
    if let Some(saved) = sidecar(".beats").and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
        return steady(
            saved["bpm"].as_f64(),
            saved["confidence"].as_f64().unwrap_or(1.0),
        );
    }
    if !analyze {
        return false;
    }
    static KEPT: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());
    let key = fs::metadata(path)
        .map(|m| format!("{}:{}:{:?}", path.display(), m.len(), m.modified().ok()))
        .unwrap_or_default();
    if let Some(&(_, song)) = KEPT
        .lock()
        .ok()
        .and_then(|k| k.iter().find(|(k, _)| *k == key).cloned())
        .as_ref()
    {
        return song;
    }
    let beats = kino_audio_plan::beats::analyze_beats(&audio.to_mono(), audio.sample_rate as f64);
    let song = steady(beats.bpm, beats.confidence);
    if let Ok(mut kept) = KEPT.lock() {
        kept.push((key, song));
        if kept.len() > 64 {
            kept.remove(0);
        }
    }
    song
}

/// Seconds of saved words (a `.words-*` sidecar) between `from` and `to` in the file's own time.
fn word_seconds(path: &Path, from: f64, to: f64) -> f64 {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
        return 0.0;
    };
    let mut names: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(&format!("{name}.words-")) && !n.ends_with(".tmp"))
        .collect();
    names.sort();
    for file in names.iter().rev() {
        let Some(saved) = fs::read_to_string(dir.join(file))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        else {
            continue;
        };
        if let Some(words) = saved["words"].as_array() {
            return words
                .iter()
                .filter_map(|w| Some((w["start"].as_f64()?, w["end"].as_f64()?)))
                .map(|(s, e)| (e.min(to) - s.max(from)).max(0.0))
                .sum();
        }
    }
    0.0
}

/// The loudness of `audio` from `from` to `to` seconds.
fn span_lufs(audio: &StereoAudio, from: f64, to: f64) -> Option<f64> {
    let rate = audio.sample_rate.max(1) as f64;
    let a = ((from.max(0.0) * rate) as usize).min(audio.left.len());
    let b = ((to.max(0.0) * rate) as usize).clamp(a, audio.left.len());
    let part = StereoAudio {
        left: audio.left[a..b].to_vec(),
        right: audio.right[a..b].to_vec(),
        sample_rate: audio.sample_rate,
        source_channels: audio.source_channels,
        source_sample_rate: audio.source_sample_rate,
    };
    analyze_loudness(&part).ok()?.integrated_lufs
}

/// The target "auto" means for this mix over `(start, end)` seconds of the scene: the songs that
/// play in that window and the words spoken (the original's autoLoudness from `start`).
pub(crate) fn auto_lead(
    library: &MediaLibrary,
    mixer: &AudioMixer,
    (start, end): (f64, f64),
) -> Lead {
    let start = start.max(0.0);
    let mut songs: Vec<(String, Song)> = Vec::new();
    let mut voice_seconds = 0.0;
    for track in mixer.tracks() {
        let Some(layer) = track.layer.as_ref() else {
            continue;
        };
        let Some(path) = parse_media_source(&layer.src)
            .map(|src| library.media_path(&src.id))
            .filter(|p| p.is_file())
        else {
            continue;
        };
        let played = (track.end_seconds().min(end) - track.start_seconds.max(start)).max(0.0);
        if played <= 0.0 {
            continue;
        }
        let from = track.offset_seconds + (track.start_seconds.max(start) - track.start_seconds);
        let to = from + played * track.speed.abs().max(0.01);
        let key = path.display().to_string();
        let song = kino_audio_plan::common::told_music(layer)
            .unwrap_or_else(|| is_song(&path, &track.audio, layer.layer_type == LayerType::Audio));
        if song {
            let lufs = span_lufs(&track.audio, from - track.audio_from, to - track.audio_from);
            match songs.iter_mut().find(|(k, _)| *k == key) {
                Some((_, song)) => {
                    song.seconds += played;
                    song.volume = song.volume.max(track.volume);
                }
                None => songs.push((
                    key,
                    Song {
                        seconds: played,
                        volume: track.volume,
                        lufs,
                    },
                )),
            }
        } else if track.volume >= BED_VOLUME {
            voice_seconds += word_seconds(&path, from, to);
        }
    }
    let songs: Vec<Song> = songs.into_iter().map(|(_, s)| s).collect();
    mix_lead((end - start).max(0.0), &songs, voice_seconds)
}

/// The one master gain (dB) toward `target_lufs` for a mix at `integrated` LUFS with a true peak of
/// `peak` dBTP: at most +20 dB and at most 6 dB of limiting past -1 dBTP; `held` when the peak
/// stopped it short.
pub(crate) fn gain_toward(target_lufs: f64, integrated: f64, peak: f64) -> (f64, bool) {
    let gain = gain_with(target_lufs, integrated, peak, 0.0);
    (gain.gain_db, gain.held)
}

/// A trial further than this (LU) from the target corrects the gain (`TARGET_TOLERANCE_LU`).
const TARGET_TOLERANCE_LU: f64 = 0.3;
/// The most trials a fitted gain takes (`LOUDNESS_TRIALS`).
const LOUDNESS_TRIALS: usize = 5;

/// One gain toward a target (`loudnessGain`): `correction` (dB, at 0.1) adds to it after a trial
/// came out off target; `capped` past +20 dB, `held` (with why) where the limiter would take more
/// than 6 dB off the mix's true peak.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Gain {
    pub gain_db: f64,
    pub correction: f64,
    pub capped: bool,
    pub held: bool,
    pub held_by: Option<String>,
}

pub(crate) fn gain_with(target_lufs: f64, integrated: f64, peak: f64, correction: f64) -> Gain {
    let correction = js_round(correction, 1);
    let wanted = target_lufs - integrated + correction;
    let top = wanted.min(MAX_GAIN_DB);
    let headroom = TRUE_PEAK_TARGET_DBTP + MAX_LIMITING_DB - peak;
    let held = headroom < top;
    Gain {
        gain_db: round1(top.min(headroom)),
        correction,
        capped: wanted > MAX_GAIN_DB,
        held,
        held_by: held.then(|| {
            format!(
                "the mix's true peak ({} dBTP) allows {} dB of gain with at most {MAX_LIMITING_DB} dB of limiting",
                round1(peak),
                round1(headroom)
            )
        }),
    }
}

/// The gain a render fits (`fitGain`): `trial(gain_db)` plays the mix at a gain through the
/// limiter and gives its integrated LUFS. While a trial lands more than 0.3 LU off target the
/// correction grows by the miss divided by how far the last correction moved the result, at most 5
/// trials; a capped or held gain cannot go higher, so it stops there. The closest trial wins; a miss
/// always says why. Returns it with the trial count and the first trial's gain (dB).
pub(crate) fn fit_gain(
    target_lufs: f64,
    integrated: f64,
    peak: f64,
    mut trial: impl FnMut(f64) -> Option<f64>,
) -> (Gain, usize, f64) {
    let gain = |correction: f64| gain_with(target_lufs, integrated, peak, correction);
    let mut loudness = gain(0.0);
    let first = loudness.gain_db;
    let mut best: Option<(Gain, f64)> = None;
    let mut previous: Option<(f64, f64)> = None;
    let mut trials = 0;
    loop {
        trials += 1;
        let off = trial(loudness.gain_db).map_or(0.0, |lufs| js_round(target_lufs - lufs, 1));
        if best.as_ref().is_none_or(|(_, b)| off.abs() < b.abs()) {
            best = Some((loudness.clone(), off));
        }
        if off.abs() <= TARGET_TOLERANCE_LU
            || trials == LOUDNESS_TRIALS
            || ((loudness.capped || loudness.held) && off > 0.0)
        {
            break;
        }
        let step = previous.map_or(0.0, |(correction, _)| loudness.correction - correction);
        let slope = match previous {
            Some((_, last_off)) if step != 0.0 => ((last_off - off) / step).clamp(0.25, 1.0),
            _ => 1.0,
        };
        previous = Some((loudness.correction, off));
        loudness = gain(loudness.correction + off / slope);
    }
    let Some((mut best, off)) = best else {
        return (loudness, trials, first);
    };
    // A peak that limited the gain but still let the mix land on target is not named as the
    // reason the target was missed.
    if best.held && off.abs() <= TARGET_TOLERANCE_LU {
        best.held = false;
        best.held_by = None;
    }
    // A miss always says why: the hold that stopped the trials, else the gain's cap, else the
    // trials themselves.
    if off.abs() > TARGET_TOLERANCE_LU && !best.held {
        let stop = &loudness;
        best.held = true;
        best.held_by = if stop.held {
            stop.held_by.clone()
        } else if stop.capped {
            Some(format!(
                "the gain stops at +{MAX_GAIN_DB} dB: raise the quiet sounds to reach it"
            ))
        } else {
            Some(format!(
                "{trials} trial encodes from {} to {} dB came no closer: the limiter and the encoder take back part of each gain",
                signed(first),
                signed(stop.gain_db)
            ))
        };
    }
    (best, trials, first)
}

/// The integrated LUFS of `mixer` over `(start, end)` seconds played through its limiter at
/// `gain_db` (one fitted trial).
pub(crate) fn trial_lufs(
    mixer: &mut AudioMixer,
    (start, end): (f64, f64),
    gain_db: f64,
) -> Option<f64> {
    mixer.set_limiter_enabled(true);
    mixer.set_master_gain_db(gain_db);
    let report = analyze_loudness(&mixer.render_range(start, (end - start).max(0.0))).ok();
    mixer.set_master_gain_db(0.0);
    report?.integrated_lufs.filter(|l| l.is_finite())
}

/// Levels `mixer` for `choice`: measures the mix over `window` (`(start, end)` seconds of the
/// scene: the whole scene for a render, or a sketch clip's frame range) without the limiter,
/// fits one master gain toward the target as a render
/// fits it (trials through the limiter; at most +20 dB, and at most 6 dB of limiting past -1
/// dBTP), and leaves the limiter on at that gain. "auto" follows the saved references' measured
/// loudness (`refs`) before its own lead. Returns the receipt's `loudness` facts, or `None` for off
/// or a silent mix.
pub fn level_mix(
    library: &MediaLibrary,
    mixer: &mut AudioMixer,
    window: (f64, f64),
    choice: &Choice,
    refs: &[RefLoudness],
) -> Option<Value> {
    let lead = match choice {
        Choice::Off => return None,
        Choice::Fixed(name, lufs) => Lead {
            target: name.clone(),
            target_lufs: *lufs,
            why: None,
        },
        Choice::Auto => reference_lead(refs)
            .unwrap_or_else(|| without_references(auto_lead(library, mixer, window), refs)),
    };
    let (start, end) = window;
    mixer.set_limiter_enabled(false);
    let measured = analyze_loudness(&mixer.render_range(start, (end - start).max(0.0)));
    mixer.set_limiter_enabled(true);
    let report = measured.ok()?;
    let (integrated, peak) = (report.integrated_lufs?, report.true_peak_dbtp?);
    let (gain, _, _) = fit_gain(lead.target_lufs, integrated, peak, |gain_db| {
        trial_lufs(mixer, window, gain_db)
    });
    mixer.set_limiter_enabled(true);
    mixer.set_master_gain_db(gain.gain_db);
    let mut facts = json!({
        "target": lead.target,
        "targetLufs": lead.target_lufs,
        "gainDb": gain.gain_db,
        "held": gain.held,
    });
    if gain.capped {
        facts["capped"] = json!(true);
    }
    if let Some(why) = lead.why {
        facts["why"] = json!(why);
    }
    if let Some(held_by) = gain.held_by.filter(|_| gain.held) {
        facts["heldBy"] = json!(held_by);
    }
    Some(facts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_keeps_a_leading_songs_level_and_reads_the_asked_target() {
        let loud = |seconds, volume| Song {
            seconds,
            volume,
            lufs: Some(-9.0),
        };
        let lead = mix_lead(10.0, &[loud(9.0, 1.0)], 0.0);
        assert_eq!((lead.target.as_str(), lead.target_lufs), ("song", -9.0));
        assert_eq!(mix_lead(10.0, &[loud(9.0, 0.3)], 0.0).target_lufs, -14.0);
        assert!(
            mix_lead(10.0, &[loud(3.0, 1.0)], 0.0)
                .why
                .unwrap()
                .contains("plays 3 of 10")
        );
        assert!(
            mix_lead(10.0, &[loud(9.0, 1.0)], 6.0)
                .why
                .unwrap()
                .contains("a voice leads")
        );
        assert_eq!(mix_lead(10.0, &[], 0.0).why, None);

        // Saved references lead "auto" loudness by their median LUFS.
        let heard = |id: &str, lufs: Option<f64>| RefLoudness {
            id: id.into(),
            lufs,
            left: None,
        };
        assert_eq!(reference_lead(&[heard("r1", None)]), None);
        let lead = reference_lead(&[
            heard("r1", Some(-9.0)),
            heard("r2", Some(-12.25)),
            heard("r3", None),
        ])
        .unwrap();
        assert_eq!(
            (lead.target.as_str(), lead.target_lufs),
            ("references", -10.6)
        );
        assert_eq!(
            lead.why.as_deref(),
            Some(
                "median of 2 saved references (r2 -12.25, r1 -9); 1 saved without measured loudness"
            )
        );
        let loud: Vec<RefLoudness> = [-4.0, -5.0, -3.5, -2.0, -8.0]
            .iter()
            .enumerate()
            .map(|(n, lufs)| heard(&format!("r{}", n + 1), Some(*lufs)))
            .collect();
        let lead = reference_lead(&loud).unwrap();
        assert_eq!(lead.target_lufs, -9.0);
        assert_eq!(
            lead.why.as_deref(),
            Some(
                "median of 5 saved references (r5 -8, r2 -5, r1 -4, r3 -3.5, 1 more) (-4 kept inside -18 to -9)"
            )
        );
        // One reference, or one not saved for its sound, moves nothing, and says so.
        let quiet = heard("r1", Some(-19.1));
        let other = RefLoudness {
            left: Some("saved for another part, not its sound"),
            ..heard("r2", Some(-20.0))
        };
        assert_eq!(reference_lead(&[quiet.clone(), other.clone()]), None);
        let own = |why: Option<&str>| Lead {
            target: "web".into(),
            target_lufs: -14.0,
            why: why.map(str::to_string),
        };
        assert_eq!(
            without_references(own(None), &[quiet]).why.as_deref(),
            Some(
                "one saved reference (r1 -19.1) does not move it: two or more do, or pass loudness:-19.1"
            )
        );
        assert_eq!(
            without_references(own(None), &[other]).why.as_deref(),
            Some("saved reference r2 -20 does not count: saved for another part, not its sound")
        );
        assert_eq!(
            without_references(own(None), &[]).why.as_deref(),
            Some("no saved reference with measured loudness")
        );
        assert_eq!(
            without_references(own(Some("a song leads")), &[heard("r3", None)])
                .why
                .as_deref(),
            Some(
                "a song leads; no saved reference with measured loudness (1 saved without it; library {topic:\"inspire\", name:\"measure r3\"} measures one)"
            )
        );

        assert_eq!(choice_of(&json!({})), Ok(Choice::Auto));
        assert_eq!(
            choice_of(&json!({"options": {"loudness": "off"}})),
            Ok(Choice::Off)
        );
        assert_eq!(
            choice_of(&json!({"loudness": -10})),
            Ok(Choice::Fixed("asked".into(), -10.0))
        );
        assert_eq!(
            choice_of(&json!({"loudness": "podcast"})),
            Ok(Choice::Fixed("podcast".into(), -16.0))
        );
        assert!(choice_of(&json!({"loudness": -40})).is_err());
        assert!(choice_of(&json!({"loudness": "loud"})).is_err());
    }

    #[test]
    fn a_fitted_gain_corrects_toward_the_target_and_a_miss_says_why_as_the_original() {
        // The limiter gives back 30% of each gain: three trials land within 0.3 LU.
        let (gain, trials, first) = fit_gain(-14.0, -20.0, -10.0, |g| Some(-20.0 + g * 0.7));
        assert_eq!(
            (gain.gain_db, trials, first, gain.held),
            (8.5, 3, 6.0, false)
        );
        // Nothing comes back: the trials stop where the peak holds the gain, and say so.
        let (held, trials, _) = fit_gain(-14.0, -20.0, -10.0, |_| Some(-16.0));
        assert_eq!((held.gain_db, held.held, trials), (6.0, true, 3));
        assert!(held.held_by.unwrap().contains("allows 15 dB of gain"));
        let (capped, _, _) = fit_gain(-14.0, -20.0, -30.0, |_| Some(-16.0));
        assert_eq!(
            capped.held_by.as_deref(),
            Some("the gain stops at +20 dB: raise the quiet sounds to reach it")
        );
        let (missed, trials, _) = fit_gain(-14.0, -10.0, -20.0, |_| Some(-12.0));
        assert_eq!(
            (missed.gain_db, trials, missed.held_by.as_deref()),
            (
                -4.0,
                5,
                Some(
                    "5 trial encodes from -4 to -30 dB came no closer: the limiter and the encoder take back part of each gain"
                )
            )
        );
        // The mix line names the fit.
        assert_eq!(
            kino_audio_plan::peaks::fitted_text(Some((3, 6.0)), |db| format!("{} dB", signed(db))),
            " (fitted as a render fits it: 3 trials from +6 dB)"
        );
    }
}
