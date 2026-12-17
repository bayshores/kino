//! Mix measures on disk (the original's createMixMeasureStore in mix-measure-cache.mjs), so a
//! restarted kino reads a scene's measured mix instead of hearing it again: one `<key>.json` per
//! measure in `<data>/agent/mix-measure`, holding `{key, mix}`. At most 128 files and 32 MiB in
//! all; each write deletes the least recently used first (a read counts as a use: it sets the
//! file's modified time to now). Written through a temp file and a rename, so a reader never sees
//! half a file. JSON keeps no -Infinity or NaN (a silent stretch's peak): they are written as
//! `{"$number": "-Infinity"}`, as the original writes them.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use kino_audio_plan::peaks::{AutoGain, HeardMix, LimiterPlace, MixPeaks, PeakWindow, Playing};
use serde_json::{Map, Value, json};

/// Raise it when the measure gives another answer for the same sound.
pub(crate) const MIX_MEASURE_VERSION: u32 = 3;
/// Files kept (MIX_MEASURES_KEPT).
pub(crate) const MIX_MEASURES_KEPT: usize = 128;
/// Bytes kept in all (MIX_MEASURE_BYTES): a 24 s scene's measure is about 30 KB.
pub(crate) const MIX_MEASURE_BYTES: u64 = 32 * 1024 * 1024;

/// The store's folder under a data folder.
pub(crate) fn store_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("agent").join("mix-measure")
}

/// A number as JSON: a non-finite one as `{"$number": "-Infinity"}` (writeNumber).
fn num(value: f64) -> Value {
    if value.is_finite() {
        json!(value)
    } else if value.is_nan() {
        json!({ "$number": "NaN" })
    } else if value > 0.0 {
        json!({ "$number": "Infinity" })
    } else {
        json!({ "$number": "-Infinity" })
    }
}

/// A number read back (readNumber).
fn read_num(value: &Value) -> Option<f64> {
    if let Some(n) = value.as_f64() {
        return Some(n);
    }
    let object = value.as_object().filter(|o| o.len() == 1)?;
    match object.get("$number")?.as_str()? {
        "NaN" => Some(f64::NAN),
        "Infinity" => Some(f64::INFINITY),
        "-Infinity" => Some(f64::NEG_INFINITY),
        other => other.parse().ok(),
    }
}

fn opt_num(value: Option<f64>) -> Value {
    value.map_or(Value::Null, num)
}

fn read_opt(value: Option<&Value>) -> Option<f64> {
    value.filter(|v| !v.is_null()).and_then(read_num)
}

fn windows_json(windows: &[PeakWindow]) -> Value {
    Value::Array(
        windows
            .iter()
            .map(|w| json!({ "t": num(w.t), "peak": num(w.peak), "m": num(w.m) }))
            .collect(),
    )
}

fn read_windows(value: Option<&Value>) -> Option<Vec<PeakWindow>> {
    value?
        .as_array()?
        .iter()
        .map(|w| {
            Some(PeakWindow {
                t: read_num(w.get("t")?)?,
                peak: read_num(w.get("peak")?)?,
                m: read_num(w.get("m")?)?,
            })
        })
        .collect()
}

/// A fitted gain's (trials, first dB) as `[trials, first]`, or null.
fn fitted_json(fitted: Option<(usize, f64)>) -> Value {
    fitted.map_or(Value::Null, |(trials, first)| json!([trials, num(first)]))
}

fn read_fitted(value: Option<&Value>) -> Option<(usize, f64)> {
    let row = value?.as_array()?;
    Some((
        usize::try_from(row.first()?.as_u64()?).ok()?,
        read_num(row.get(1)?)?,
    ))
}

/// A measured mix as the store writes it.
pub(crate) fn mix_json(mix: &MixPeaks) -> Value {
    let places: Vec<Value> = mix
        .places
        .iter()
        .map(|p| {
            let playing: Vec<Value> = p
                .playing
                .iter()
                .map(|c| {
                    json!({ "name": c.name, "layerId": c.layer_id, "volume": num(c.volume),
                        "peakDbfs": opt_num(c.peak_dbfs) })
                })
                .collect();
            let rest: Vec<Value> = p.rest_dbfs.iter().map(|r| opt_num(*r)).collect();
            json!({ "at": num(p.at), "from": num(p.from), "to": num(p.to),
                "peakDbtp": num(p.peak_dbtp), "overDb": num(p.over_db), "factor": num(p.factor),
                "playing": playing, "restDbfs": rest })
        })
        .collect();
    let auto = mix.auto.as_ref().map_or(Value::Null, |a| {
        let mut auto = json!({ "target": a.target, "targetLufs": num(a.target_lufs), "gainDb": num(a.gain_db),
            "held": a.held, "places": a.places,
            "worst": a.worst.map_or(Value::Null, |(at, over)| json!([num(at), num(over)])),
            "fitted": fitted_json(a.fitted) });
        if let Some(why) = &a.why {
            auto["why"] = json!(why);
        }
        auto
    });
    let heard = mix.heard.as_ref().map_or(Value::Null, |h| {
        json!({ "gainDb": num(h.gain_db), "ceilingDb": num(h.ceiling_db),
            "windows": windows_json(&h.windows), "fitted": fitted_json(h.fitted) })
    });
    json!({
        "integratedLufs": opt_num(mix.integrated_lufs),
        "truePeakDbtp": opt_num(mix.true_peak_dbtp),
        "limitedLufs": opt_num(mix.limited_lufs),
        "places": places,
        "auto": auto,
        "windows": windows_json(&mix.windows),
        "heard": heard,
    })
}

/// A measured mix read back; `None` when any part is missing or of another shape.
pub(crate) fn mix_from_json(value: &Value) -> Option<MixPeaks> {
    let places = value
        .get("places")?
        .as_array()?
        .iter()
        .map(|p| {
            let playing = p
                .get("playing")?
                .as_array()?
                .iter()
                .map(|c| {
                    Some(Playing {
                        name: c.get("name")?.as_str()?.to_string(),
                        layer_id: c.get("layerId")?.as_str()?.to_string(),
                        volume: read_num(c.get("volume")?)?,
                        peak_dbfs: read_opt(c.get("peakDbfs")),
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            let rest_dbfs = p
                .get("restDbfs")?
                .as_array()?
                .iter()
                .map(|r| read_opt(Some(r)))
                .collect();
            Some(LimiterPlace {
                at: read_num(p.get("at")?)?,
                from: read_num(p.get("from")?)?,
                to: read_num(p.get("to")?)?,
                peak_dbtp: read_num(p.get("peakDbtp")?)?,
                over_db: read_num(p.get("overDb")?)?,
                factor: read_num(p.get("factor")?)?,
                playing,
                rest_dbfs,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let auto = match value.get("auto") {
        None | Some(Value::Null) => None,
        Some(a) => Some(AutoGain {
            target: a.get("target")?.as_str()?.to_string(),
            target_lufs: read_num(a.get("targetLufs")?)?,
            gain_db: read_num(a.get("gainDb")?)?,
            held: a.get("held")?.as_bool()?,
            places: usize::try_from(a.get("places")?.as_u64()?).ok()?,
            worst: match a.get("worst") {
                None | Some(Value::Null) => None,
                Some(w) => Some((read_num(w.get(0)?)?, read_num(w.get(1)?)?)),
            },
            fitted: read_fitted(a.get("fitted")),
            why: a.get("why").and_then(Value::as_str).map(str::to_string),
        }),
    };
    let heard = match value.get("heard") {
        None | Some(Value::Null) => None,
        Some(h) => Some(HeardMix {
            gain_db: read_num(h.get("gainDb")?)?,
            ceiling_db: read_num(h.get("ceilingDb")?)?,
            windows: read_windows(h.get("windows"))?,
            fitted: read_fitted(h.get("fitted")),
        }),
    };
    Some(MixPeaks {
        integrated_lufs: read_opt(value.get("integratedLufs")),
        true_peak_dbtp: read_opt(value.get("truePeakDbtp")),
        limited_lufs: read_opt(value.get("limitedLufs")),
        places,
        auto,
        windows: read_windows(value.get("windows"))?,
        heard,
    })
}

fn file_of(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{key}.json"))
}

/// The measure kept under `key`, or `None`; a read counts as a use (its modified time is now).
pub(crate) fn get(dir: &Path, key: &str) -> Option<MixPeaks> {
    let file = file_of(dir, key);
    let saved: Value = serde_json::from_slice(&fs::read(&file).ok()?).ok()?;
    if saved.get("key").and_then(Value::as_str) != Some(key) {
        return None;
    }
    let mix = mix_from_json(saved.get("mix")?)?;
    if let Ok(handle) = fs::File::options().write(true).open(&file) {
        let _ = handle.set_modified(SystemTime::now());
    }
    Some(mix)
}

/// Keeps `mix` under `key`, then deletes the least recently used past the limits.
pub(crate) fn set(dir: &Path, key: &str, mix: &MixPeaks) -> std::io::Result<()> {
    set_within(dir, key, mix, MIX_MEASURES_KEPT, MIX_MEASURE_BYTES)
}

fn set_within(
    dir: &Path,
    key: &str,
    mix: &MixPeaks,
    entries: usize,
    bytes: u64,
) -> std::io::Result<()> {
    create_private_dir(dir)?;
    let file = file_of(dir, key);
    let temporary = dir.join(format!("{key}.json.{}.tmp", std::process::id()));
    let mut saved = Map::new();
    saved.insert("key".into(), json!(key));
    saved.insert("mix".into(), mix_json(mix));
    write_private(&temporary, &serde_json::to_vec(&Value::Object(saved))?)?;
    if let Err(error) = fs::rename(&temporary, &file) {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    prune(dir, entries, bytes);
    Ok(())
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    fs::write(path, bytes)
}

/// Keeps the most recently used files: at most `entries` and `bytes` in all, oldest deleted first.
fn prune(dir: &Path, entries: usize, bytes: u64) {
    let Ok(names) = fs::read_dir(dir) else {
        return;
    };
    let mut dated: Vec<(SystemTime, u64, PathBuf)> = names
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".json"))
        .map(|entry| {
            let meta = entry.metadata().ok();
            let time = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            (time, meta.map_or(0, |m| m.len()), entry.path())
        })
        .collect();
    dated.sort_by_key(|(time, _, _)| *time);
    let mut count = dated.len();
    let mut total: u64 = dated.iter().map(|(_, size, _)| size).sum();
    for (_, size, path) in dated {
        if count <= entries && total <= bytes {
            break;
        }
        let _ = fs::remove_file(path);
        count -= 1;
        total = total.saturating_sub(size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mix(peak: f64) -> MixPeaks {
        MixPeaks {
            integrated_lufs: Some(-14.2),
            true_peak_dbtp: Some(peak),
            limited_lufs: None,
            places: vec![LimiterPlace {
                at: 1.2,
                from: 1.1,
                to: 1.4,
                peak_dbtp: peak,
                over_db: 1.5,
                factor: 0.84,
                playing: vec![Playing {
                    name: "Song".into(),
                    layer_id: "song".into(),
                    volume: 1.0,
                    peak_dbfs: None,
                }],
                rest_dbfs: vec![Some(f64::NEG_INFINITY), None],
            }],
            auto: Some(AutoGain {
                target: "music".into(),
                target_lufs: -14.0,
                gain_db: 0.2,
                held: false,
                places: 1,
                worst: Some((1.2, 0.7)),
                fitted: Some((3, 1.5)),
                why: Some("median of 1 saved reference (r1 -9)".into()),
            }),
            windows: vec![PeakWindow {
                t: 0.0,
                peak: f64::NEG_INFINITY,
                m: -70.0,
            }],
            heard: Some(HeardMix {
                gain_db: 0.2,
                ceiling_db: -1.0,
                windows: Vec::new(),
                fitted: None,
            }),
        }
    }

    #[test]
    fn a_kept_measure_reads_back_whole_and_the_least_used_goes_first() {
        let dir = std::env::temp_dir().join(format!("kino-mix-store-{}", uuid::Uuid::new_v4()));
        set_within(&dir, "a", &mix(0.5), 2, MIX_MEASURE_BYTES).expect("a");
        let raw = fs::read_to_string(dir.join("a.json")).expect("raw");
        assert!(raw.contains("{\"$number\":\"-Infinity\"}"), "{raw}");
        assert_eq!(get(&dir, "a"), Some(mix(0.5)));
        assert_eq!(get(&dir, "b"), None);
        // "a" read again counts as used: a third file deletes "b", the least recently used.
        let old = SystemTime::now() - std::time::Duration::from_secs(60);
        set_within(&dir, "b", &mix(0.6), 2, MIX_MEASURE_BYTES).expect("b");
        fs::File::options()
            .write(true)
            .open(dir.join("b.json"))
            .and_then(|f| f.set_modified(old))
            .expect("age b");
        set_within(&dir, "c", &mix(0.7), 2, MIX_MEASURE_BYTES).expect("c");
        assert!(dir.join("a.json").is_file() && dir.join("c.json").is_file());
        assert!(!dir.join("b.json").exists());
        // The byte limit deletes too, oldest first, and a file under another key is not read.
        set_within(&dir, "d", &mix(0.8), 10, 1).expect("d");
        assert_eq!(fs::read_dir(&dir).expect("dir").count(), 0);
        set_within(&dir, "e", &mix(0.9), 10, MIX_MEASURE_BYTES).expect("e");
        fs::copy(dir.join("e.json"), dir.join("f.json")).expect("copy");
        assert_eq!(get(&dir, "f"), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
