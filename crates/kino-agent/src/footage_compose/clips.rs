//! The clips and the song as the compiler takes them: from the media records, then from what was
//! measured in the files.

use super::*;

fn infer_clip_scale(record: &MediaRecord) -> kino_schema::ShotScale {
    if let Some(s) = record.extra.get("scale").and_then(Value::as_str)
        && let Ok(parsed) = serde_json::from_value::<kino_schema::ShotScale>(json!(s))
    {
        return parsed;
    }
    let lower = record_name(record).to_ascii_lowercase();
    if lower.contains("ui") || lower.contains("dash") || lower.contains("screen") {
        kino_schema::ShotScale::Ui
    } else if lower.contains("macro") || lower.contains("ecu") || lower.contains("detail") {
        kino_schema::ShotScale::Ecu
    } else if lower.contains("close") || lower.contains("founder") || lower.contains("face") {
        kino_schema::ShotScale::Cu
    } else if lower.contains("wide") || lower.contains("workspace") || lower.contains("office") {
        kino_schema::ShotScale::Ws
    } else {
        kino_schema::ShotScale::Ms
    }
}

fn dna_clip_meta_from_record(
    record: &MediaRecord,
    in_s: Option<f64>,
    out_s: Option<f64>,
) -> kino_blocks::DnaClipMeta {
    let dur_s = record
        .extra
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|d| d.is_finite() && *d > 0.5)
        .unwrap_or(10.0);
    let width = record
        .extra
        .get("width")
        .and_then(Value::as_f64)
        .filter(|v| *v > 0.0)
        .unwrap_or(1920.0);
    let height = record
        .extra
        .get("height")
        .and_then(Value::as_f64)
        .filter(|v| *v > 0.0)
        .unwrap_or(1080.0);
    let motion = record
        .extra
        .get("motion")
        .and_then(Value::as_f64)
        .unwrap_or(0.42) as f32;
    let luma = record
        .extra
        .get("luma")
        .and_then(Value::as_f64)
        .unwrap_or(0.48) as f32;
    let faces: Vec<[f64; 4]> = record
        .extra
        .get("faces")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|box_val| {
                    let b = box_val.as_array()?;
                    if b.len() == 4 {
                        Some([
                            b[0].as_f64()?,
                            b[1].as_f64()?,
                            b[2].as_f64()?,
                            b[3].as_f64()?,
                        ])
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let speech_spans: Vec<(f64, f64)> = record
        .extra
        .get("speechSpans")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|sp| {
                    let s = sp.as_array()?;
                    if s.len() >= 2 {
                        Some((s[0].as_f64()?, s[1].as_f64()?))
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let has_audio = record
        .extra
        .get("hasAudio")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    kino_blocks::DnaClipMeta {
        id: record.id.clone(),
        src: record_src(record),
        name: record_name(record),
        dur_s,
        width,
        height,
        scale: infer_clip_scale(record),
        motion: motion.clamp(0.0, 1.0),
        faces,
        luma: luma.clamp(0.0, 1.0),
        speech_spans,
        has_audio,
        in_s,
        out_s,
        picture: kind_of(record) == "image",
        ..kino_blocks::DnaClipMeta::default()
    }
}

/// Collect analyzed [`kino_blocks::DnaClipMeta`] records from the media library, optionally
/// filtered/ordered by an explicit `footage` list.
pub(crate) fn collect_project_dna_clips(
    all_media: &[MediaRecord],
    footage_list: Option<&[Value]>,
) -> Result<Vec<kino_blocks::DnaClipMeta>, String> {
    let find_media = |query: &str| -> Option<&MediaRecord> {
        let q = query.trim();
        all_media.iter().find(|r| {
            r.id == q
                || r.src.as_deref() == Some(q)
                || r.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(q))
                || bare(&record_name(r)) == bare(q)
        })
    };
    let mut clips: Vec<kino_blocks::DnaClipMeta> = Vec::new();
    if let Some(list) = footage_list {
        for item in list {
            let (media_key, in_s, out_s) = match item {
                Value::String(s) => (s.as_str(), None, None),
                Value::Object(obj) => (
                    obj.get("media").and_then(Value::as_str).unwrap_or(""),
                    obj.get("in").and_then(Value::as_f64),
                    obj.get("out").and_then(Value::as_f64),
                ),
                _ => continue,
            };
            let rec = find_media(media_key).ok_or_else(|| {
                format!("compose {{footage}}: media \"{media_key}\" was not found in the library.")
            })?;
            // A sound in the footage list plays with the clip of its length (`measure`).
            if kind_of(rec) != "audio" {
                clips.push(dna_clip_meta_from_record(rec, in_s, out_s));
            }
        }
    } else {
        for rec in all_media {
            if matches!(kind_of(rec), "video" | "image") {
                clips.push(dna_clip_meta_from_record(rec, None, None));
            }
        }
    }
    Ok(clips)
}

/// The imported sound `music` names, or `None` when it is left out. A name nothing has is refused
/// with the sounds there are, the longest first.
pub(super) fn named_music(
    all_media: &[MediaRecord],
    music: Option<&Value>,
) -> Result<Option<MediaRecord>, String> {
    let Some(value) = music.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let reference = value
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .ok_or("music is an imported sound's name or id.")?;
    let of_kind = |kind: &str| -> Vec<MediaRecord> {
        let mut list: Vec<MediaRecord> = all_media
            .iter()
            .filter(|r| kind_of(r) == kind)
            .cloned()
            .collect();
        let length = |r: &MediaRecord| record_number(r, "duration");
        list.sort_by(|a, b| length(b).total_cmp(&length(a)));
        list
    };
    find(&of_kind("audio"), reference, "music")
        .cloned()
        .or_else(|refusal| {
            find(&of_kind("video"), reference, "music")
                .cloned()
                .map_err(|_| refusal)
        })
        .map(Some)
}

/// Whether a media record is a sound effect kino imported: one of its library, or one it found
/// online. Compose brings these in itself, and a long one must not become the song.
fn is_imported_effect(record: &MediaRecord) -> bool {
    record.extra.get("credit").is_some_and(|credit| {
        (credit["id"].as_str()).is_some_and(|id| id.starts_with("sfx:"))
            || crate::inspire_sounds::is_found_effect(credit)
    })
}

/// Build a [`kino_blocks::MusicPlan`] from the sound `named_music` found, or from the first long
/// imported audio track in `all_media`.
pub(crate) fn build_project_music_plan(
    svc: &crate::AgentService,
    all_media: &[MediaRecord],
    named: Option<&MediaRecord>,
    fallback_bpm: f32,
) -> kino_blocks::MusicPlan {
    let song = named.or_else(|| first_song(all_media, &[]));
    music_plan_of(svc, song, fallback_bpm)
}

/// The first long imported sound that is no effect and not one of `not_songs` (names, ids, srcs).
fn first_song<'a>(all_media: &'a [MediaRecord], not_songs: &[&str]) -> Option<&'a MediaRecord> {
    let other = |r: &MediaRecord| {
        (not_songs.iter()).any(|name| find(std::slice::from_ref(r), name, "").is_ok())
    };
    all_media.iter().find(|r| {
        kind_of(r) == "audio"
            && !other(r)
            && r.extra
                .get("duration")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                >= 5.0
            && !kino_audio_plan::sfx::is_game_pack_sfx_id(&record_name(r))
            && !kino_audio_plan::sfx::is_game_pack_sfx_source(&record_src(r))
            && !is_imported_effect(r)
    })
}

fn music_plan_of(
    svc: &crate::AgentService,
    music_rec: Option<&MediaRecord>,
    fallback_bpm: f32,
) -> kino_blocks::MusicPlan {
    let mut music = kino_blocks::MusicPlan {
        src: music_rec.map(record_src),
        name: music_rec.map(record_name),
        duration_s: music_rec
            .and_then(|r| r.extra.get("duration").and_then(Value::as_f64))
            .unwrap_or(30.0),
        bpm: fallback_bpm,
        ..kino_blocks::MusicPlan::default()
    };
    if let Some(mrec) = music_rec {
        let path = svc.media().media_path(&mrec.id);
        if let Some(beats) = crate::timeline_ops::music_beats(&path) {
            if let Some(arr) = beats.get("beats").and_then(Value::as_array) {
                music.beats = arr.iter().filter_map(Value::as_f64).collect();
            }
            if let Some(arr) = beats.get("downbeats").and_then(Value::as_array) {
                music.downbeats = arr.iter().filter_map(Value::as_f64).collect();
            }
            if let Some(bpm) = beats.get("bpm").and_then(Value::as_f64)
                && bpm > 40.0
            {
                music.bpm = bpm as f32;
            }
        }
    }
    music
}

/// The song of a cut, measured: its beat, how loud it is and where it rises. `named` goes before
/// the first song in the library, which is never one of `not_songs`.
pub(super) async fn find_song(
    svc: &crate::AgentService,
    all_media: &[MediaRecord],
    named: Option<&MediaRecord>,
    not_songs: &[&str],
    fallback_bpm: f32,
) -> kino_blocks::MusicPlan {
    let song = named.or_else(|| first_song(all_media, not_songs));
    let file = song.map(|r| svc.media().media_path(&r.id));
    let file = file.filter(|f| f.is_file());
    if let Some(file) = &file {
        // Kept beside the file, where the plan reads it; a file with no beat has a plan too.
        let _ = facts::beats_of(file.clone(), false).await;
    }
    let mut music = music_plan_of(svc, song, fallback_bpm);
    if let Some(file) = file
        && let Ok(measured) = Box::pin(crate::footage_measure::loudness(&file)).await
    {
        music.loud = measured["loud"].as_f64();
        music.curve = (measured["curve"].as_array().into_iter().flatten())
            .filter_map(Value::as_f64)
            .collect();
    }
    music
}

/// Measures the clips of the `footage` list whose files are here and writes what was found into
/// `clips` (the same list without its sounds). Gives the measures one per clip, for the lines.
pub(super) async fn measure(
    svc: &crate::AgentService,
    doc: &Document,
    brief: Option<&Value>,
    footage: &[Value],
    clips: &mut [kino_blocks::DnaClipMeta],
    notes: &mut Vec<String>,
) -> Result<Vec<Value>, String> {
    let here = |id: &str| svc.media().media_path(id).is_file();
    let records = svc.media().read_all_records().unwrap_or_default();
    let list: Vec<Value> = (footage.iter())
        .map(|entry| match entry {
            Value::String(media) => json!({ "media": media }),
            other => other.clone(),
        })
        .filter(|entry| {
            find(&records, entry["media"].as_str().unwrap_or(""), "footage")
                .is_ok_and(|r| here(&r.id))
        })
        .collect();
    let count = clips.len();
    let mut found: Vec<&mut kino_blocks::DnaClipMeta> = Vec::new();
    for clip in clips {
        if here(&clip.id) {
            found.push(clip);
        } else {
            notes.push(format!(
                "{} is not in kino's media folder, so it was not measured; import it again",
                clip.name
            ));
        }
    }
    // The lines name a clip by its place, so they need every clip measured.
    let all_here = found.len() == count;
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let mut input = Map::new();
    input.insert("footage".into(), Value::Array(list));
    let facts = Box::pin(facts::footage_facts(svc, doc, brief, &input)).await?;
    for (clip, measured) in found.into_iter().zip(&facts.clips) {
        write_measures(clip, measured);
    }
    notes.extend(facts.notes);
    Ok(if all_here { facts.clips } else { Vec::new() })
}

/// How much picture change counts as a clip full of motion (the hook score's own measure).
const FULL_MOTION: f64 = 0.35;
/// Words closer than this belong to one stretch of speech.
const SPEECH_REST: f64 = 0.5;

fn write_measures(clip: &mut kino_blocks::DnaClipMeta, measured: &Value) {
    let number = |key: &str| measured[key].as_f64();
    clip.in_s = number("in");
    clip.out_s = number("out");
    if let Some(luma) = clip_mean_luma(measured) {
        clip.luma = luma as f32;
    }
    let samples = || measured["samples"].as_array().into_iter().flatten();
    let motions: Vec<f64> = samples()
        .filter_map(|s| {
            s["motion"]
                .as_f64()
                .or(s["change"].as_f64().map(|c| c * 3.0))
        })
        .collect();
    if !motions.is_empty() {
        let mean = motions.iter().sum::<f64>() / motions.len() as f64;
        clip.motion = (mean / FULL_MOTION).clamp(0.0, 1.0) as f32;
    }
    let box_of = |value: &Value, whole: f64| -> Option<[f64; 4]> {
        let side = |i: usize| value.get(i).and_then(Value::as_f64).map(|v| v / whole);
        Some([side(0)?, side(1)?, side(2)?, side(3)?])
    };
    // A marked subject says where to look; without one, the largest face of each moment does.
    let marks: Vec<(f64, [f64; 4])> = (measured["subjects"].as_array().into_iter().flatten())
        .filter_map(|m| Some((m["at"].as_f64()?, box_of(&m["box"], 100.0)?)))
        .collect();
    let mut faces: Vec<(f64, [f64; 4])> = samples()
        .filter_map(|s| {
            let largest = (s["faces"].as_array()?.iter().filter_map(|f| box_of(f, 1.0)))
                .max_by(|a, b| (a[2] * a[3]).total_cmp(&(b[2] * b[3])))?;
            Some((s["t"].as_f64()?, largest))
        })
        .collect();
    // What the saved people scan found: faces, people, or where the eye goes.
    let scanned = || {
        let samples = measured["subjectSamples"].as_array().into_iter().flatten();
        samples.filter_map(|s| {
            let first = s["subjects"].as_array()?.first()?;
            Some((s["t"].as_f64()?, box_of(&first["box"], 1.0)?))
        })
    };
    clip.looks = match (marks.is_empty(), faces.is_empty()) {
        (false, _) => marks,
        (true, false) => faces.clone(),
        (true, true) => scanned().collect(),
    };
    faces.sort_by(|a, b| a.1[3].total_cmp(&b.1[3]));
    if let Some((_, face)) = faces.get(faces.len() / 2) {
        clip.faces = vec![*face];
        clip.scale = match face[3] {
            h if h > 0.45 => kino_schema::ShotScale::Cu,
            h if h > 0.25 => kino_schema::ShotScale::Mcu,
            h if h > 0.12 => kino_schema::ShotScale::Ms,
            _ => clip.scale,
        };
    }
    clip.best = kino_blocks::parts_worth_showing(measured);
    clip.black = kino_blocks::black_parts(measured);
    let sound = &measured["sound"];
    // A steady hum measures as silence, but its file still has a sound track.
    clip.has_audio |= sound.is_object();
    clip.loud = sound["loud"].as_f64();
    clip.sound_src = (sound["own"] == false)
        .then(|| sound["src"].as_str().map(str::to_string))
        .flatten();
    for word in measured["words"].as_array().into_iter().flatten() {
        let (Some(start), Some(end)) = (word["start"].as_f64(), word["end"].as_f64()) else {
            continue;
        };
        match clip.speech_spans.last_mut() {
            Some(last) if start - last.1 < SPEECH_REST && start >= last.0 => {
                last.1 = last.1.max(end);
            }
            _ => clip.speech_spans.push((start, end)),
        }
    }
}
