//! The master loudness of a native render, ported from `backend/export-audio.mjs` (fitSound,
//! autoLoudness) and `backend/audio-levels.mjs` (mixLead, loudnessGain): the whole mix gets one
//! gain toward a target (LUFS), and the master limiter holds the true peak at -1 dBTP.

use std::fs;
use std::path::Path;
use std::sync::Mutex;

use kino_audio::analyze::{MAX_GAIN_DB, MAX_LIMITING_DB};
use kino_audio::dsp::AudioMixer;
use kino_audio::{LoudnessTarget, StereoAudio, TRUE_PEAK_TARGET_DBTP, analyze_loudness};
use kino_schema::LayerType;
use kino_store::MediaLibrary;
use kino_store::media::parse_media_source;
use serde_json::{Value, json};

/// A song at this volume or more leads the mix; under it, it is a bed (`mixLevels.js` BED_VOLUME).
const BED_VOLUME: f64 = 0.5;
/// A song leads when it plays at least this share of the scene.
const SONG_SHARE: f64 = 0.5;
/// A voice leads when its words last at least this share of the song's played seconds.
const VOICE_SHARE: f64 = 0.5;
/// A beat this confident makes a sound a song (`audio-analysis.mjs` SONG_CONFIDENCE).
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

/// The target "auto" picks and why (`audio-levels.mjs` mixLead).
#[derive(Debug, Clone, PartialEq)]
pub struct Lead {
    pub target: String,
    pub target_lufs: f64,
    pub why: Option<String>,
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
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
    if credit.is_some_and(|id| id.starts_with("sfx:")) {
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

/// The target "auto" means for this mix: the songs that play in it and the words spoken.
pub(crate) fn auto_lead(library: &MediaLibrary, mixer: &AudioMixer, duration: f64) -> Lead {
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
        let played = (track.end_seconds().min(duration) - track.start_seconds.max(0.0)).max(0.0);
        if played <= 0.0 {
            continue;
        }
        let from = track.offset_seconds + (track.start_seconds.max(0.0) - track.start_seconds);
        let to = from + played * track.speed.abs().max(0.01);
        let key = path.display().to_string();
        if is_song(&path, &track.audio, layer.layer_type == LayerType::Audio) {
            let lufs = span_lufs(&track.audio, from, to);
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
    mix_lead(duration, &songs, voice_seconds)
}

/// The one master gain (dB) toward `target_lufs` for a mix at `integrated` LUFS with a true peak of
/// `peak` dBTP: at most +20 dB and at most 6 dB of limiting past -1 dBTP; `held` when the peak
/// stopped it short.
pub(crate) fn gain_toward(target_lufs: f64, integrated: f64, peak: f64) -> (f64, bool) {
    let wanted = target_lufs - integrated;
    let headroom = TRUE_PEAK_TARGET_DBTP + MAX_LIMITING_DB - peak;
    let gain_db = round1(wanted.min(MAX_GAIN_DB).min(headroom));
    (gain_db, headroom < wanted.min(MAX_GAIN_DB))
}

/// Levels `mixer` for `choice`: measures the mix without the limiter, sets one master gain toward
/// the target (at most +20 dB, and at most 6 dB of limiting past -1 dBTP), and turns the limiter
/// back on. Returns the receipt's `loudness` facts, or `None` for off or a silent mix.
pub fn level_mix(
    library: &MediaLibrary,
    mixer: &mut AudioMixer,
    duration: f64,
    choice: &Choice,
) -> Option<Value> {
    let lead = match choice {
        Choice::Off => return None,
        Choice::Fixed(name, lufs) => Lead {
            target: name.clone(),
            target_lufs: *lufs,
            why: None,
        },
        Choice::Auto => auto_lead(library, mixer, duration),
    };
    mixer.set_limiter_enabled(false);
    let measured = analyze_loudness(&mixer.render_all(duration));
    mixer.set_limiter_enabled(true);
    let report = measured.ok()?;
    let (integrated, peak) = (report.integrated_lufs?, report.true_peak_dbtp?);
    let wanted = lead.target_lufs - integrated;
    let headroom = TRUE_PEAK_TARGET_DBTP + MAX_LIMITING_DB - peak;
    let (gain_db, held) = gain_toward(lead.target_lufs, integrated, peak);
    mixer.set_master_gain_db(gain_db);
    let mut facts = json!({
        "target": lead.target,
        "targetLufs": lead.target_lufs,
        "gainDb": gain_db,
        "held": held,
    });
    if wanted > MAX_GAIN_DB {
        facts["capped"] = json!(true);
    }
    if let Some(why) = lead.why {
        facts["why"] = json!(why);
    }
    if held {
        facts["heldBy"] = json!(format!(
            "the mix's true peak ({} dBTP) allows {} dB of gain with at most {MAX_LIMITING_DB} dB of limiting",
            round1(peak),
            round1(headroom)
        ));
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
}
