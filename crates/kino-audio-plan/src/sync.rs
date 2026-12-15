//! Multi-clip audio synchronization (`clipSync.js`), B-roll placement (`broll.js`),
//! and footage-pinned cue resolution (`footageCues.js`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::f64::consts::PI;

use kino_anim::{
    animates_speed, changes_speed, constant_speed, effective_media_duration, is_reversed,
    media_playback_range,
};
use kino_schema::limits::{MAX_CLIP_LINKS, MAX_TIME};
use kino_schema::{ClipLink, Document, Layer, LayerType, MediaFreeze, Scene};
use serde::{Deserialize, Serialize};

use crate::AudioPlanError;
use crate::beats::{fft, moving_average};
use crate::common::{round_places, round3};
use crate::speech::{
    SpeechWord, Transcript, check_speech_layer, check_transcript, plain_word, speech_pieces,
    speech_words,
};

// ---------------------------------------------------------------- clipSync.js

pub const SYNC_VERSION: u32 = 1;
/// Envelope frames per second (10 ms frames).
pub const SYNC_RATE: usize = 100;
pub const SYNC_SAMPLE_RATE: usize = 16_000;
/// Below this confidence the clips are not matched: `sync_clips` refuses and changes nothing.
pub const SYNC_CONFIDENT: f64 = 0.4;

const FRAME: usize = 512; // 32 ms window
const HOP: usize = SYNC_SAMPLE_RATE / SYNC_RATE; // 160 samples, 10 ms
const BANDS: usize = 24;
const LOW_HZ: f64 = 150.0;
const HIGH_HZ: f64 = 6000.0;
const SLOW: usize = 25; // frames: moving average taken away (0.5 s across)
const LEVEL: usize = 150; // frames: stretch each part is scaled against (3 s across)
const APART: f64 = 0.25; // seconds: second-best shift must be at least this far from best

pub const SYNC_FALLBACK: &str = "Nothing was changed. Tell the person the clips could not be synced by sound and ask for a sync point (one moment seen or heard in both), or find one yourself with look {mode:\"source\", layer, t} on each clip (a tap, a screen change, a step), then send sync_clips with at: {layer: <seconds into its file>, to: <seconds into to's file>}.";

fn fail_sync(message: impl Into<String>) -> AudioPlanError {
    AudioPlanError::Plan(format!("sync_clips: {}", message.into()))
}

/// Step 1: onset envelopes of mono samples at `SYNC_SAMPLE_RATE`, `SYNC_RATE` values a second,
/// one vector per frequency band (`syncEnvelopes`).
pub fn sync_envelopes(
    samples: &[f32],
    sample_rate: usize,
) -> Result<Vec<Vec<f32>>, AudioPlanError> {
    if sample_rate != SYNC_SAMPLE_RATE {
        return Err(AudioPlanError::Plan(format!(
            "syncEnvelopes needs {SYNC_SAMPLE_RATE} Hz samples."
        )));
    }
    let count = if samples.len() >= FRAME {
        (samples.len() - FRAME) / HOP + 1
    } else {
        0
    };
    let mut window = vec![0.0_f64; FRAME];
    for (i, w) in window.iter_mut().enumerate() {
        *w = 0.5 - 0.5 * ((2.0 * PI * i as f64) / FRAME as f64).cos();
    }
    let mut edges = Vec::with_capacity(BANDS + 1);
    for band in 0..=BANDS {
        let hz = LOW_HZ * (HIGH_HZ / LOW_HZ).powf(band as f64 / BANDS as f64);
        let bin = ((hz * FRAME as f64) / sample_rate as f64).round() as usize;
        edges.push(bin.max(1));
    }
    let mut energy = vec![0.0_f64; count * BANDS];
    let mut re = vec![0.0_f64; FRAME];
    let mut im = vec![0.0_f64; FRAME];
    for frame in 0..count {
        let offset = frame * HOP;
        for i in 0..FRAME {
            re[i] = samples[offset + i] as f64 * window[i];
            im[i] = 0.0;
        }
        fft(&mut re, &mut im);
        for band in 0..BANDS {
            let start_bin = edges[band];
            let end_bin = (start_bin + 1).max(edges[band + 1]).min(FRAME / 2);
            let mut sum = 0.0;
            for bin in start_bin..end_bin {
                sum += re[bin] * re[bin] + im[bin] * im[bin];
            }
            energy[frame * BANDS + band] = sum;
        }
    }

    let mut floors = [0.0_f64; BANDS];
    for band in 0..BANDS {
        let mut values = Vec::with_capacity(count / 4 + 1);
        let mut frame = 0;
        while frame < count {
            values.push(energy[frame * BANDS + band]);
            frame += 4;
        }
        values.sort_by(|a, b| a.total_cmp(b));
        let idx = (values.len() as f64 * 0.1).floor() as usize;
        let tenth = values.get(idx).copied().unwrap_or(0.0);
        floors[band] = tenth.max(1e-10);
    }

    let mut envelopes = Vec::with_capacity(BANDS);
    for band in 0..BANDS {
        let mut rises = vec![0.0_f64; count];
        for frame in 1..count {
            let now = (floors[band] + energy[frame * BANDS + band]).ln();
            let before = (floors[band] + energy[(frame - 1) * BANDS + band]).ln();
            rises[frame] = (now - before).max(0.0);
        }
        envelopes.push(leveled(&rises));
    }
    Ok(envelopes)
}

fn leveled(rises: &[f64]) -> Vec<f32> {
    let slow = moving_average(rises, SLOW);
    let fast: Vec<f64> = rises
        .iter()
        .zip(slow.iter())
        .map(|(&v, &s)| (v - s).max(0.0))
        .collect();
    let fast_sq: Vec<f64> = fast.iter().map(|&v| v * v).collect();
    let power = moving_average(&fast_sq, LEVEL);
    let mean = if power.is_empty() {
        0.0
    } else {
        power.iter().sum::<f64>() / power.len() as f64
    };
    let scaled: Vec<f64> = fast
        .iter()
        .zip(power.iter())
        .map(|(&v, &p)| v / (p + mean * 0.05 + 1e-12).sqrt())
        .collect();
    let local = moving_average(&scaled, SLOW);
    scaled
        .iter()
        .zip(local.iter())
        .map(|(&v, &l)| (v - l) as f32)
        .collect()
}

fn next_power_of_two(value: usize) -> usize {
    let mut size = 1usize;
    while size < value {
        size <<= 1;
    }
    size
}

fn prefix_squares(values: &[f32]) -> Vec<f64> {
    let mut sums = vec![0.0_f64; values.len() + 1];
    for (i, &v) in values.iter().enumerate() {
        let vf = v as f64;
        sums[i + 1] = sums[i] + vf * vf;
    }
    sums
}

fn correlation(a: &[f32], b: &[f32]) -> Vec<f64> {
    let a_len = a.len();
    let b_len = b.len();
    if a_len == 0 || b_len == 0 {
        return Vec::new();
    }
    let size = next_power_of_two(a_len + b_len);
    let mut a_re = vec![0.0_f64; size];
    let mut a_im = vec![0.0_f64; size];
    let mut b_re = vec![0.0_f64; size];
    let mut b_im = vec![0.0_f64; size];
    for (i, &v) in a.iter().enumerate() {
        a_re[i] = v as f64;
    }
    for (i, &v) in b.iter().enumerate() {
        b_re[i] = v as f64;
    }
    fft(&mut a_re, &mut a_im);
    fft(&mut b_re, &mut b_im);
    for i in 0..size {
        let re = a_re[i] * b_re[i] + a_im[i] * b_im[i];
        let im = a_im[i] * b_re[i] - a_re[i] * b_im[i];
        a_re[i] = re;
        a_im[i] = -im;
    }
    fft(&mut a_re, &mut a_im);
    let a_sq = prefix_squares(a);
    let b_sq = prefix_squares(b);
    let mut out = vec![0.0_f64; a_len + b_len - 1];
    let min_shift = -((b_len - 1) as isize);
    let max_shift = a_len as isize;
    for shift in min_shift..max_shift {
        let from = 0isize.max(-shift) as usize;
        let to = (b_len as isize).min(a_len as isize - shift) as usize;
        let a_from = (from as isize + shift) as usize;
        let a_to = (to as isize + shift) as usize;
        let strength =
            ((a_sq[a_to] - a_sq[a_from]).max(0.0) * (b_sq[to] - b_sq[from]).max(0.0)).sqrt();
        let idx = (shift + (b_len - 1) as isize) as usize;
        let fft_idx = ((shift + size as isize) as usize) % size;
        out[idx] = if strength > 1e-9 {
            a_re[fft_idx] / size as f64 / strength
        } else {
            0.0
        };
    }
    out
}

/// Options for `match_envelopes`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatchOptions {
    pub search: f64,
    pub around: f64,
    pub rate: usize,
}

impl Default for MatchOptions {
    fn default() -> Self {
        Self {
            search: f64::INFINITY,
            around: 0.0,
            rate: SYNC_RATE,
        }
    }
}

/// Output of `match_envelopes` (`clipSync.js`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvelopeMatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<f64>,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub overlap: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Steps 2 and 3 of clip sync: cross-correlate multi-band onset envelopes (`matchEnvelopes`).
/// `offset` is in seconds: the moment at `b`'s time `T` is `a`'s time `T + offset`.
pub fn match_envelopes(a: &[Vec<f32>], b: &[Vec<f32>], opts: MatchOptions) -> EnvelopeMatch {
    let rate = opts.rate.max(1);
    let a_len = a.first().map_or(0, Vec::len);
    let b_len = b.first().map_or(0, Vec::len);
    let shorter = a_len.min(b_len);
    if shorter < rate {
        return EnvelopeMatch {
            offset: None,
            confidence: 0.0,
            overlap: 0.0,
            reason: Some("too short".to_string()),
        };
    }
    let min_overlap = shorter.min((2 * rate).max((shorter as f64 / 2.0).round() as usize));
    let bands = a.len().min(b.len());
    let curves: Vec<Vec<f64>> = (0..bands).map(|g| correlation(&a[g], &b[g])).collect();

    let min_possible = -((b_len - 1) as isize);
    let max_possible = (a_len - 1) as isize;
    let lowest = if opts.search.is_finite() {
        min_possible.max(((opts.around - opts.search) * rate as f64).ceil() as isize)
    } else {
        min_possible
    };
    let highest = if opts.search.is_finite() {
        max_possible.min(((opts.around + opts.search) * rate as f64).floor() as isize)
    } else {
        max_possible
    };

    let mut scores: HashMap<isize, f64> = HashMap::new();
    let mut best: Option<(isize, f64, usize)> = None;
    for shift in lowest..=highest {
        let overlap_i = (b_len as isize).min(a_len as isize - shift) - 0isize.max(-shift);
        if overlap_i < min_overlap as isize {
            continue;
        }
        let overlap = overlap_i as usize;
        let root = (overlap as f64).sqrt();
        let idx = (shift + (b_len - 1) as isize) as usize;
        let mut score = f64::NEG_INFINITY;
        for curve in &curves {
            let v = curve[idx] * root;
            if v > score {
                score = v;
            }
        }
        scores.insert(shift, score);
        if best.is_none_or(|b_val| score > b_val.1) {
            best = Some((shift, score, overlap));
        }
    }

    let Some((best_shift, best_score, best_overlap)) = best else {
        return EnvelopeMatch {
            offset: None,
            confidence: 0.0,
            overlap: 0.0,
            reason: Some("no overlap".to_string()),
        };
    };

    let apart_frames = APART * rate as f64;
    let mut second = 0.0_f64;
    for (&shift, &score) in &scores {
        if ((shift - best_shift).abs() as f64) > apart_frames && score > second {
            second = score;
        }
    }

    let mut fine = best_shift as f64;
    if let (Some(&left), Some(&right)) =
        (scores.get(&(best_shift - 1)), scores.get(&(best_shift + 1)))
    {
        let bend = left - 2.0 * best_score + right;
        if bend < 0.0 {
            fine += (0.5 * (left - right) / bend).clamp(-0.5, 0.5);
        }
    }
    let confidence = if best_score > 0.0 {
        (1.0 - second.max(0.0) / best_score).max(0.0)
    } else {
        0.0
    };
    EnvelopeMatch {
        offset: Some(fine / rate as f64),
        confidence,
        overlap: best_overlap as f64 / rate as f64,
        reason: None,
    }
}

fn file_shift(layer: &Layer) -> f64 {
    layer.media_offset.max(0.0) - layer.media_start
}

/// Current lag between `layer` and `to`: `layer`'s file time minus `to`'s at the same scene time.
pub fn current_lag(layer: &Layer, to: &Layer) -> f64 {
    file_shift(layer) - file_shift(to)
}

/// Explicit sync point `{ layer, to }` in seconds into each file.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPoint {
    pub layer: f64,
    pub to: f64,
}

/// Parameters for `sync_clips`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncClipsOp {
    pub scene_id: String,
    pub layer_id: String,
    pub to_id: String,
    #[serde(default)]
    pub at: Option<SyncPoint>,
    #[serde(default, rename = "match")]
    pub envelope_match: Option<EnvelopeMatch>,
}

/// Receipt returned by `apply_sync_clips`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncClipsReceipt {
    pub layer: String,
    pub to: String,
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap: Option<f64>,
    pub same: String,
    pub media_start: String,
    pub media_offset: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Validate and locate `(scene, layer, to)` for `sync_clips` (`syncLayers`).
pub fn sync_layers<'a>(
    document: &'a Document,
    op: &SyncClipsOp,
) -> Result<(&'a Scene, &'a Layer, &'a Layer), AudioPlanError> {
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == op.scene_id)
        .ok_or_else(|| fail_sync(format!("scene {} was not found.", op.scene_id)))?;
    let layer = scene
        .layers
        .iter()
        .find(|l| l.id == op.layer_id)
        .ok_or_else(|| fail_sync(format!("layer {} is not in this scene.", op.layer_id)))?;
    let to = scene.layers.iter().find(|l| l.id == op.to_id).ok_or_else(|| {
        fail_sync(
            "to must name the other video or audio layer, in the same scene: the clip to play in step with.",
        )
    })?;
    if layer.id == to.id {
        return Err(fail_sync(
            "layer and to are the same layer; give the other clip as to.",
        ));
    }
    for item in [layer, to] {
        if !matches!(item.layer_type, LayerType::Video | LayerType::Audio) || item.src.is_empty() {
            return Err(fail_sync(format!(
                "\"{}\" is a {} layer; only video and audio layers can be synced.",
                item.name,
                item.layer_type.as_str()
            )));
        }
        if changes_speed(item) || is_reversed(item) {
            return Err(fail_sync(format!(
                "\"{}\" plays at another speed or backwards; sync clips at speed 1 (remove mediaSpeed, Speed animations and mediaReverse first).",
                item.name
            )));
        }
    }
    Ok((scene, layer, to))
}

fn same_moment(lag: f64) -> (f64, f64) {
    let to = (-lag).max(0.0);
    (round_places(to + lag, 2), round_places(to, 2))
}

/// Apply `sync_clips` to `document` in place (`applySyncClips`).
pub fn apply_sync_clips(
    document: &mut Document,
    op: &SyncClipsOp,
) -> Result<SyncClipsReceipt, AudioPlanError> {
    let (scene_idx, layer_idx, to_clone, scene_duration, layer_name, layer_src, layer_src_dur) = {
        let (scene, layer, to) = sync_layers(document, op)?;
        let scene_idx = document
            .scenes
            .iter()
            .position(|s| s.id == scene.id)
            .unwrap();
        let layer_idx = scene.layers.iter().position(|l| l.id == layer.id).unwrap();
        (
            scene_idx,
            layer_idx,
            to.clone(),
            scene.duration,
            layer.name.clone(),
            layer.src.clone(),
            layer.media_source_duration,
        )
    };

    let (lag, by, confidence, overlap) = if let Some(at) = op.at {
        if !at.layer.is_finite() || !at.to.is_finite() || at.layer < 0.0 || at.to < 0.0 {
            return Err(fail_sync(
                "at is {layer, to}: seconds into each clip's file that show the same moment, such as {\"layer\": 3.2, \"to\": 41.5}.",
            ));
        }
        if layer_src_dur > 0.0 && at.layer > layer_src_dur {
            return Err(fail_sync(format!(
                "at gives {} s for \"{layer_name}\", but its file is {} s long.",
                at.layer,
                round_places(layer_src_dur, 2)
            )));
        }
        if to_clone.media_source_duration > 0.0 && at.to > to_clone.media_source_duration {
            return Err(fail_sync(format!(
                "at gives {} s for \"{}\", but its file is {} s long.",
                at.to,
                to_clone.name,
                round_places(to_clone.media_source_duration, 2)
            )));
        }
        (at.layer - at.to, "at".to_string(), None, None)
    } else {
        let pair = format!("\"{layer_name}\" and \"{}\"", to_clone.name);
        let m = op.envelope_match.as_ref().ok_or_else(|| {
            fail_sync(format!(
                "{pair} overlap too little to be matched by sound (half of the shorter clip, and at least 2 s, must overlap). {SYNC_FALLBACK}"
            ))
        })?;
        let offset = match m.offset {
            Some(o) if o.is_finite() => o,
            _ => {
                return Err(fail_sync(format!(
                    "{pair} overlap too little to be matched by sound (half of the shorter clip, and at least 2 s, must overlap). {SYNC_FALLBACK}"
                )));
            }
        };
        if m.confidence.is_nan() || m.confidence < SYNC_CONFIDENT {
            let (gl, gt) = same_moment(offset);
            return Err(fail_sync(format!(
                "{pair} could not be matched by sound: confidence {}, needs {SYNC_CONFIDENT}. The best guess ({gl} s of \"{layer_name}\" = {gt} s of \"{}\") is barely better than other places, so they may not be the same moment. {SYNC_FALLBACK}",
                round_places(m.confidence, 2),
                to_clone.name
            )));
        }
        (
            offset,
            "sound".to_string(),
            Some(round_places(m.confidence, 2)),
            Some(round_places(m.overlap, 1)),
        )
    };

    let shift = file_shift(&to_clone) + lag;
    let to_range = media_playback_range(&to_clone, scene_duration).ok_or_else(|| {
        fail_sync(format!(
            "\"{}\" does not play in this scene; check its mediaStart and mediaDuration.",
            to_clone.name
        ))
    })?;

    let file_start = -shift;
    let file_end = if layer_src_dur > 0.0 {
        file_start + layer_src_dur
    } else {
        f64::INFINITY
    };
    let both_start = to_range.start.max(file_start);
    let both_end = to_range.end.min(file_end);
    if both_end.partial_cmp(&both_start) != Some(std::cmp::Ordering::Greater) {
        return Err(fail_sync(format!(
            "in step, \"{layer_name}\" covers {} to {} s of the scene but \"{}\" plays {} to {} s, so they never play together. Lengthen or move \"{}\", or lengthen the scene, then sync again.",
            round_places(file_start, 2),
            round_places(file_end, 2),
            to_clone.name,
            round_places(to_range.start, 2),
            round_places(to_range.end, 2),
            to_clone.name
        )));
    }

    let layer = &mut document.scenes[scene_idx].layers[layer_idx];
    let before_start = layer.media_start;
    let before_offset = layer.media_offset;
    let mut start = before_start;
    if start + shift < 0.0 || start >= file_end {
        start = file_start.max(0.0);
    }
    if start > MAX_TIME {
        return Err(fail_sync(format!(
            "in step, \"{layer_name}\" would start after {MAX_TIME} s, past the longest scene."
        )));
    }
    layer.media_start = round3(start);
    layer.media_offset = round3((start + shift).max(0.0));
    let plays = effective_media_duration(layer);
    let layer_end = if plays.is_finite() {
        layer.media_start + plays
    } else {
        scene_duration
    };
    let in_step_start = round_places(both_start.max(layer.media_start), 2);
    let in_step_end = round_places(both_end.min(layer_end), 2);
    let new_start = layer.media_start;
    let new_offset = layer.media_offset;

    let (ml, mt) = same_moment(lag);
    let media_start_str = if (before_start - new_start).abs() < 1e-12 {
        format!("{new_start}")
    } else {
        format!("{before_start} -> {new_start}")
    };
    let media_offset_str = if (before_offset - new_offset).abs() < 1e-12 {
        format!("{new_offset}")
    } else {
        format!("{before_offset} -> {new_offset}")
    };
    let (in_step, note) = if in_step_end > in_step_start {
        (
            Some(format!("{in_step_start}-{in_step_end} s of the scene")),
            None,
        )
    } else {
        (
            None,
            Some(format!(
                "\"{layer_name}\" does not play while \"{}\" does; give it a longer mediaDuration.",
                to_clone.name
            )),
        )
    };

    record_clip_link(
        document,
        ClipLink {
            a: to_clone.src.clone(),
            b: layer_src,
            lag: round3(lag),
            confidence,
            extra: BTreeMap::new(),
        },
    );

    let to_name = to_clone.name.clone();
    Ok(SyncClipsReceipt {
        layer: layer_name,
        to: to_name.clone(),
        by,
        confidence,
        overlap,
        same: format!(
            "{ml} s of \"{}\" = {mt} s of \"{to_name}\"",
            document.scenes[scene_idx].layers[layer_idx].name
        ),
        media_start: media_start_str,
        media_offset: media_offset_str,
        in_step,
        note,
    })
}

/// Save a clip link between two files, replacing any older link between the same pair (`recordClipLink`).
pub fn record_clip_link(document: &mut Document, link: ClipLink) {
    if link.a.is_empty() || link.b.is_empty() || link.a == link.b {
        return;
    }
    let mut others: Vec<ClipLink> = document
        .clip_links
        .take()
        .unwrap_or_default()
        .into_iter()
        .filter(|old| {
            !((old.a == link.a && old.b == link.b) || (old.a == link.b && old.b == link.a))
        })
        .collect();
    others.push(link);
    if others.len() > MAX_CLIP_LINKS {
        let drop_count = others.len() - MAX_CLIP_LINKS;
        others.drain(0..drop_count);
    }
    document.clip_links = Some(others);
}

/// Copy every link of `from_src` onto `to_src` (`aliasClipLinks`).
pub fn alias_clip_links(document: &mut Document, from_src: &str, to_src: &str) {
    if from_src.is_empty() || to_src.is_empty() || from_src == to_src {
        return;
    }
    let existing = document.clip_links.clone().unwrap_or_default();
    for link in existing {
        if link.a == from_src && link.b != to_src {
            let mut next = link;
            next.a = to_src.to_string();
            record_clip_link(document, next);
        } else if link.b == from_src && link.a != to_src {
            let mut next = link;
            next.b = to_src.to_string();
            record_clip_link(document, next);
        }
    }
}

/// Lag between files `x` and `y` (`x` at `t` = `y` at `t + lag`), or `None` when unlinked (`linkLag`).
pub fn link_lag(links: Option<&[ClipLink]>, x: &str, y: &str) -> Option<f64> {
    for link in links.unwrap_or(&[]) {
        if link.a == x && link.b == y {
            return Some(link.lag);
        }
        if link.a == y && link.b == x {
            return Some(-link.lag);
        }
    }
    None
}

// ---------------------------------------------------------------- broll.js

const BROLL_LEAD: f64 = 0.2;
const BROLL_TAIL: f64 = 0.15;
const BROLL_MIN_LENGTH: f64 = 1.0;
const BROLL_WINDOW: usize = 6;

const BROLL_STOP: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "our", "your", "you", "are", "was", "were",
    "from", "into", "onto", "its", "his", "her", "their", "them", "they", "then", "than", "but",
    "not", "all", "any", "out", "about", "over", "just", "very", "some", "has", "have", "had",
    "can", "will", "who", "what", "when", "where", "how", "why", "of", "at", "on", "in", "to", "a",
    "an", "is", "it", "be", "as", "by", "or", "so", "we", "i",
];

fn fail_broll(message: impl Into<String>) -> AudioPlanError {
    AudioPlanError::Plan(format!("place_broll: {}", message.into()))
}

/// Simple stemmer for B-roll concept matching (`engine/broll.js stem`).
pub fn stem(text: &str) -> String {
    let mut word = plain_word(text);
    if let Some(stripped) = word.strip_suffix("'s") {
        word = stripped.to_string();
    } else if let Some(stripped) = word.strip_suffix('\'') {
        word = stripped.to_string();
    }
    for (ending, swap) in [("ies", "y"), ("ing", ""), ("ed", ""), ("es", ""), ("s", "")] {
        if word.ends_with(ending) && word.len() - ending.len() >= 3 {
            word.truncate(word.len() - ending.len());
            word.push_str(swap);
            break;
        }
    }
    let chars: Vec<char> = word.chars().collect();
    if chars.len() >= 2 && chars[chars.len() - 1] == chars[chars.len() - 2] {
        word.pop();
    }
    word
}

/// Unique stemmed concept words from an `about` phrase (`engine/broll.js conceptStems`).
pub fn concept_stems(about: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for part in about.split_whitespace() {
        let p = plain_word(part);
        if p.chars().count() < 3 || BROLL_STOP.contains(&p.as_str()) {
            continue;
        }
        let s = stem(&p);
        if seen.insert(s.clone()) {
            out.push(s);
        }
    }
    out
}

fn ends_sentence(text: &str) -> bool {
    let trimmed = text.trim();
    let without_closers = trimmed.trim_end_matches(['"', '\'', ')', ']']);
    without_closers.ends_with('.')
        || without_closers.ends_with('?')
        || without_closers.ends_with('!')
}

fn best_match(
    words: &[SpeechWord],
    stems: &[String],
    taken: &[(f64, f64)],
) -> Option<(usize, Vec<String>)> {
    let mut best: Option<(usize, usize, Vec<String>)> = None;
    for (at, word) in words.iter().enumerate() {
        let st = stem(&word.text);
        if !stems.contains(&st) {
            continue;
        }
        if taken
            .iter()
            .any(|&(s, e)| word.start >= s - 1e-6 && word.start < e - 1e-6)
        {
            continue;
        }
        let mut near_keys: Vec<String> = Vec::new();
        let mut near_vals: Vec<String> = Vec::new();
        let end = (at + BROLL_WINDOW).min(words.len());
        for item in &words[at..end] {
            let item_stem = stem(&item.text);
            if stems.contains(&item_stem) && !near_keys.contains(&item_stem) {
                near_keys.push(item_stem);
                near_vals.push(plain_word(&item.text));
            }
        }
        if best.as_ref().is_none_or(|b| near_keys.len() > b.1) {
            best = Some((at, near_keys.len(), near_vals));
        }
    }
    best.map(|(at, _, said)| (at, said))
}

fn topic_end(words: &[SpeechWord], at: usize, stems: &[String]) -> f64 {
    let mut end = at;
    while end + 1 < words.len() && !ends_sentence(&words[end].text) {
        end += 1;
    }
    loop {
        let next = end + 1;
        if next >= words.len() {
            break;
        }
        let mut last = next;
        while last + 1 < words.len() && !ends_sentence(&words[last].text) {
            last += 1;
        }
        let repeats = words[next..=last]
            .iter()
            .any(|item| stems.contains(&stem(&item.text)));
        if !repeats {
            break;
        }
        end = last;
    }
    words[end].end + BROLL_TAIL
}

/// Shot interval inside a B-roll media file.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ShotSpan {
    pub start: f64,
    pub end: f64,
}

fn pick_shot(
    shots: Option<&[ShotSpan]>,
    need: f64,
    used: &mut HashSet<usize>,
) -> Option<(usize, f64)> {
    let shots = shots?;
    let usable: Vec<(usize, &ShotSpan)> = shots
        .iter()
        .enumerate()
        .filter(|(idx, _)| !used.contains(idx))
        .collect();
    if usable.is_empty() {
        return None;
    }
    let chosen = usable
        .iter()
        .find(|(_, shot)| shot.end - shot.start >= need)
        .copied()
        .unwrap_or_else(|| {
            usable
                .iter()
                .copied()
                .max_by(|(_, a), (_, b)| (a.end - a.start).total_cmp(&(b.end - b.start)))
                .unwrap()
        });
    used.insert(chosen.0);
    let offset = chosen.1.start + if chosen.0 > 0 { 0.04 } else { 0.0 };
    Some((chosen.0 + 1, offset))
}

/// Parameters for `place_broll`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceBrollOp {
    pub scene_id: String,
    pub speech_id: String,
    pub layer_ids: Vec<String>,
    pub about: Vec<String>,
    #[serde(default)]
    pub lead: Option<f64>,
    #[serde(default)]
    pub transcript: Option<Transcript>,
    #[serde(default)]
    pub shots: HashMap<String, Vec<ShotSpan>>,
}

/// Receipt returned by `apply_place_broll`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceBrollReceipt {
    pub placed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unmatched: Vec<String>,
}

/// Apply `place_broll` to `document` in place (`engine/broll.js applyPlaceBroll`).
pub fn apply_place_broll(
    document: &mut Document,
    op: &PlaceBrollOp,
) -> Result<PlaceBrollReceipt, AudioPlanError> {
    let scene_idx = document
        .scenes
        .iter()
        .position(|s| s.id == op.scene_id)
        .ok_or_else(|| fail_broll(format!("scene {} was not found.", op.scene_id)))?;
    let transcript = check_transcript(op.transcript.as_ref(), "place_broll")?;
    if op.layer_ids.is_empty() || op.layer_ids.len() != op.about.len() || op.layer_ids.len() > 50 {
        return Err(fail_broll(
            "clips is {\"<layer>\":\"<the words it shows>\"}, 1 to 50 clips.",
        ));
    }
    let lead = op.lead.unwrap_or(BROLL_LEAD);
    if !lead.is_finite() || !(0.0..=1.0).contains(&lead) {
        return Err(fail_broll(
            "lead is the seconds a clip comes in before its word, 0 to 1.",
        ));
    }

    struct PlacedItem {
        layer_id: String,
        word: SpeechWord,
        start: f64,
        topic: f64,
        said: Vec<String>,
    }

    let (mut placed, unmatched, scene_duration) = {
        let scene = &document.scenes[scene_idx];
        let voice = scene.layers.iter().find(|l| l.id == op.speech_id);
        let pieces = check_speech_layer(scene, voice, "place_broll")?;
        let piece_ids: HashSet<&str> = pieces.iter().map(|p| p.id.as_str()).collect();
        let all_pieces = speech_pieces(scene, voice.unwrap());
        let words: Vec<SpeechWord> = speech_words(scene, &all_pieces, transcript)
            .into_iter()
            .filter(|w| !w.unclear)
            .collect();

        let mut taken: Vec<(f64, f64)> = Vec::new();
        let mut placed: Vec<PlacedItem> = Vec::new();
        let mut unmatched: Vec<String> = Vec::new();
        for (idx, id) in op.layer_ids.iter().enumerate() {
            let layer = scene
                .layers
                .iter()
                .find(|l| l.id == *id)
                .ok_or_else(|| fail_broll(format!("layer {id} is not in this scene.")))?;
            if layer.layer_type != LayerType::Video {
                return Err(fail_broll(format!(
                    "\"{}\" is a {} layer; B-roll is a video layer.",
                    layer.name,
                    layer.layer_type.as_str()
                )));
            }
            if piece_ids.contains(layer.id.as_str()) {
                return Err(fail_broll(format!(
                    "\"{}\" is the voice; B-roll is another layer.",
                    layer.name
                )));
            }
            let stems = concept_stems(&op.about[idx]);
            if stems.is_empty() {
                return Err(fail_broll(format!(
                    "\"{}\" has no words to listen for (give a few words the voice says, like \"coffee beans\").",
                    op.about[idx]
                )));
            }
            let Some((match_at, said)) = best_match(&words, &stems, &taken) else {
                unmatched.push(format!(
                    "{}: no word of \"{}\" is said; left as it was",
                    layer.name, op.about[idx]
                ));
                continue;
            };
            let word = words[match_at].clone();
            let start = (word.start - lead).max(0.0);
            let topic = topic_end(&words, match_at, &stems);
            taken.push((start, topic));
            placed.push(PlacedItem {
                layer_id: layer.id.clone(),
                word,
                start,
                topic,
                said,
            });
        }
        (placed, unmatched, scene.duration)
    };

    placed.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut used_shots: HashMap<String, HashSet<usize>> = HashMap::new();
    let mut report = Vec::with_capacity(placed.len());
    let scene = &mut document.scenes[scene_idx];
    for i in 0..placed.len() {
        let next = placed.get(i + 1).map_or(f64::INFINITY, |p| p.start);
        let item = &placed[i];
        let end = scene_duration
            .min(next)
            .min(item.topic.max(item.start + BROLL_MIN_LENGTH));
        let length = round3(end - item.start);
        let layer = scene
            .layers
            .iter_mut()
            .find(|l| l.id == item.layer_id)
            .unwrap();
        let used = used_shots.entry(layer.src.clone()).or_default();
        let speed = layer
            .media_speed
            .filter(|s| s.is_finite() && *s > 0.0)
            .unwrap_or(1.0);
        let shot = pick_shot(
            op.shots.get(&layer.id).map(Vec::as_slice),
            length * speed,
            used,
        );
        layer.media_start = round3(item.start);
        layer.media_duration = length;
        layer.media_freeze = MediaFreeze::None;
        if let Some((_, shot_start)) = shot {
            layer.media_offset = round3(shot_start);
        }
        let also = if item.said.len() > 1 {
            format!(", also {}", item.said[1..].join(", "))
        } else {
            String::new()
        };
        let shot_desc = match shot {
            Some((num, shot_start)) => format!("shot {num} from {} s", round3(shot_start)),
            None => "shots unknown: file start kept".to_string(),
        };
        report.push(format!(
            "{} {}-{} s on \"{}\" (word {}{also}), {shot_desc}",
            layer.name,
            round3(item.start),
            round3(end),
            item.word.text.trim(),
            item.word.index
        ));
    }

    Ok(PlaceBrollReceipt {
        placed: report,
        unmatched,
    })
}

// ---------------------------------------------------------------- footageCues.js

pub const FOOTAGE_CUE_TYPES: [LayerType; 2] = [LayerType::Video, LayerType::Audio];

/// Resolved footage cue placement (`footageCues.js footageCueTime`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FootageCuePlacement {
    pub time: f64,
    pub shown: bool,
    pub scene_id: String,
    pub layer_id: String,
}

fn find_clip<'a>(document: &'a Document, layer_id: &str) -> Option<(&'a Scene, &'a Layer)> {
    for scene in &document.scenes {
        if let Some(layer) = scene.layers.iter().find(|l| l.id == layer_id) {
            return Some((scene, layer));
        }
    }
    None
}

fn clip_time(
    document: &Document,
    layer_id: &str,
    media: f64,
) -> Result<FootageCuePlacement, AudioPlanError> {
    let (scene, layer) = find_clip(document, layer_id)
        .ok_or_else(|| AudioPlanError::Plan(format!("No layer {layer_id} for a footage cue.")))?;
    if !FOOTAGE_CUE_TYPES.contains(&layer.layer_type) {
        return Err(AudioPlanError::Plan(format!(
            "{} is a {} layer; a footage cue needs a video or audio layer.",
            if layer.name.is_empty() {
                layer_id
            } else {
                layer.name.as_str()
            },
            layer.layer_type.as_str()
        )));
    }
    if animates_speed(layer) {
        return Err(AudioPlanError::Plan(format!(
            "{} has a Speed animation, so its footage has no steady scene time; give the cue a scene time (at) or remove the Speed animation.",
            if layer.name.is_empty() {
                layer_id
            } else {
                layer.name.as_str()
            }
        )));
    }
    let speed = constant_speed(layer);
    let along = media - layer.media_offset.max(0.0);
    let duration = effective_media_duration(layer);
    let local = if is_reversed(layer) {
        if !duration.is_finite() {
            return Err(AudioPlanError::Plan(format!(
                "{} plays backwards without a known end; set mediaDuration first.",
                if layer.name.is_empty() {
                    layer_id
                } else {
                    layer.name.as_str()
                }
            )));
        }
        duration - along / speed
    } else {
        along / speed
    };
    let time = layer.media_start + local;
    let shown = local >= -1e-9 && local <= duration + 1e-9 && time <= scene.duration + 1e-9;
    Ok(FootageCuePlacement {
        time,
        shown,
        scene_id: scene.id.clone(),
        layer_id: layer.id.clone(),
    })
}

/// Resolve where a clip (or one of its split sibling pieces) plays `media` seconds of its file.
pub fn footage_cue_time(
    document: &Document,
    layer_id: &str,
    media: f64,
) -> Result<FootageCuePlacement, AudioPlanError> {
    let placed = clip_time(document, layer_id, media)?;
    if placed.shown {
        return Ok(placed);
    }
    let Some((scene, layer)) = find_clip(document, layer_id) else {
        return Ok(placed);
    };
    let mut shown: Vec<FootageCuePlacement> = scene
        .layers
        .iter()
        .filter(|item| {
            item.id != layer.id && item.layer_type == layer.layer_type && item.src == layer.src
        })
        .filter_map(|item| clip_time(document, &item.id, media).ok())
        .filter(|piece| piece.shown)
        .collect();
    shown.sort_by(|a, b| a.time.total_cmp(&b.time));
    Ok(shown.into_iter().next().unwrap_or(placed))
}
