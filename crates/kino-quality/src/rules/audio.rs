//! Audio, speech, music, loudness, and SFX quality rules (18 rules).

use std::collections::HashMap;

use kino_anim::{media_playback_range, media_sound_time, volume_at};
use kino_audio_plan::common::{
    audible_ranges, churn_run, is_music_layer, layer_enabled, volume_turns,
};
use kino_audio_plan::music::{hit_after_silence, planned_ending};
use kino_audio_plan::speech::{plain_word, speech_words};
use kino_schema::{Animation, CueKind, Layer, LayerType};
use serde_json::json;

use crate::check_view::{CheckView, box_at, longest_run, runs, sec};
use crate::types::{
    CheckContext, FadeChange, Finding, FixSpec, SampleRun, SavedLineSpec, Severity, SongBandHits,
    SpeechEntry,
};

fn layer_by_id<'a>(view: &'a CheckView, id: &str) -> Option<&'a Layer> {
    view.scene.layers.iter().find(|l| l.id == id)
}

fn layer_name(layer: &Layer) -> String {
    if !layer.name.is_empty() {
        format!("\"{}\"", layer.name)
    } else {
        format!("\"{}\"", layer.id)
    }
}

fn layer_span(layer: &Layer, duration: f64) -> (f64, f64) {
    let start = layer.media_start.max(0.0);
    let end = if layer.media_duration > 0.0 {
        (start + layer.media_duration).min(duration)
    } else {
        duration
    };
    (start, end)
}

fn run_times(view: &CheckView, r: SampleRun) -> (f64, f64, f64) {
    let start = view.times.get(r.from).copied().unwrap_or(0.0);
    let end = view.times.get(r.to).copied().unwrap_or(start);
    let dur = (r.length as f64) / view.fps.max(1.0);
    (start, end, dur)
}

fn is_layer_muted(layer: &Layer) -> bool {
    if !layer_enabled(layer) {
        return true;
    }
    if layer.layer_type == LayerType::Video && !layer.visible {
        return true;
    }
    if layer.volume > 0.01 {
        return false;
    }
    !layer
        .animations
        .iter()
        .any(|anim| kino_audio_plan::common::anim_to_volume(anim).is_some_and(|v| v > 0.01))
}

/// True when `layer` is audible (volume > 0.05) at any moment in `[from, to]` (`mutedBetween`).
fn layer_heard_between(layer: &Layer, from: f64, to: f64) -> bool {
    if !layer_enabled(layer) {
        return false;
    }
    if layer.layer_type == LayerType::Video && !layer.visible {
        return false;
    }
    let start = from.max(0.0);
    let end = to.max(start);
    let step = ((end - start) / 64.0).max(0.1);
    let mut t = start;
    while t <= end + 1e-6 {
        if volume_at(layer, t.min(end)) > 0.05 {
            return true;
        }
        t += step;
    }
    if volume_at(layer, end) > 0.05 {
        return true;
    }
    for anim in &layer.animations {
        let a_start = anim.start();
        let a_end = match anim {
            Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t.start + t.duration,
            Animation::Effect(e) => e.start + e.duration,
            _ => a_start,
        };
        for probe in [a_start, a_end] {
            if probe >= start && probe <= end && volume_at(layer, probe) > 0.05 {
                return true;
            }
        }
    }
    false
}

fn find_speech_entry<'a>(ctx: &'a CheckContext<'_>, layer_id: &str) -> Option<&'a SpeechEntry> {
    ctx.speech.iter().find(|s| s.layer_id == layer_id)
}

fn median_f64(mut vals: Vec<f64>) -> Option<f64> {
    vals.retain(|v| v.is_finite());
    if vals.is_empty() {
        return None;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let mid = vals.len() / 2;
    Some(if vals.len() % 2 == 1 {
        vals[mid]
    } else {
        (vals[mid - 1] + vals[mid]) * 0.5
    })
}

fn lufs_in_span(entry: &SpeechEntry, start: f64, end: f64) -> Option<f64> {
    let levels = entry.levels.as_ref()?;
    if levels.lufs.is_empty() || levels.step <= 0.0 {
        return levels.integrated;
    }
    let i0 = ((start / levels.step).floor() as isize).max(0) as usize;
    let i1 = (((end / levels.step).ceil() as isize).max(0) as usize).min(levels.lufs.len());
    if i0 >= i1 {
        return levels.integrated;
    }
    let slice: Vec<f64> = levels.lufs[i0..i1]
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > -70.0)
        .collect();
    median_f64(slice).or(levels.integrated)
}

fn peak_db_in_span(entry: &SpeechEntry, start: f64, end: f64) -> Option<f64> {
    let loud = entry.loudness.as_ref()?;
    if loud.db.is_empty() || loud.step <= 0.0 {
        return None;
    }
    let i0 = ((start / loud.step).floor() as isize).max(0) as usize;
    let i1 = (((end / loud.step).ceil() as isize).max(0) as usize).min(loud.db.len());
    if i0 >= i1 {
        return None;
    }
    loud.db[i0..i1]
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .reduce(f64::max)
}

fn has_volume_fade_out(layer: &Layer, end: f64) -> bool {
    layer.animations.iter().any(|a| match a {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            let t_end = t.start + t.duration;
            t_end >= end - 0.25
                && t.to
                    .get("volume")
                    .and_then(|v| v.as_f64())
                    .map(|v| v <= 0.05)
                    .unwrap_or(false)
        }
        _ => false,
    })
}

/// Whether a sound layer is the scene's music, by all that check heard of it.
pub(crate) fn plays_music(view: &CheckView, ctx: &CheckContext<'_>, layer: &Layer) -> bool {
    let heard = find_speech_entry(ctx, &layer.id);
    let has_words = heard
        .and_then(|entry| entry.transcript.as_ref())
        .is_some_and(|t| t.has_speech());
    is_music_layer(layer, &view.scene, heard.map(|e| e.music), has_words)
}

/// `speech_cut`: heard voice clip starts or stops inside a word or mid-sentence.
pub fn check_speech_cut(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for entry in &ctx.speech {
        let Some(transcript) = entry.transcript.as_ref() else {
            continue;
        };
        let Some(layer) = layer_by_id(view, &entry.layer_id) else {
            continue;
        };
        if is_layer_muted(layer) {
            continue;
        }
        let Some(range) = media_playback_range(layer, view.duration) else {
            continue;
        };
        let r_start = range.offset;
        let r_end = range.offset + range.duration;
        let (start, end) = layer_span(layer, view.duration);
        for w in transcript.said() {
            if w.start < r_start - 0.02 && w.end > r_start + 0.02 {
                let new_offset = sec((w.start - 0.03).max(0.0));
                let delta = (r_start - new_offset).max(0.0);
                let max_end = if layer.media_source_duration > 0.0 {
                    layer.media_source_duration
                } else {
                    f64::INFINITY
                };
                let max_dur = (max_end - new_offset).min((view.duration - range.start).max(0.0));
                let want_dur = range.duration + delta;
                let fix = if want_dur <= max_dur + 1e-6 {
                    let mut props = std::collections::BTreeMap::new();
                    props.insert("mediaOffset".to_string(), json!(new_offset));
                    props.insert("mediaDuration".to_string(), json!(sec(want_dur)));
                    FixSpec::Layer {
                        layer_id: layer.id.clone(),
                        properties: props,
                        auto: true,
                        why: Some(format!(
                            "adjusted mediaOffset to {new_offset}s to begin before \"{}\"",
                            w.text
                        )),
                    }
                } else if new_offset + max_dur >= w.end + 0.02 && max_dur >= 0.05 {
                    let mut props = std::collections::BTreeMap::new();
                    props.insert("mediaOffset".to_string(), json!(new_offset));
                    props.insert("mediaDuration".to_string(), json!(sec(max_dur)));
                    FixSpec::Layer {
                        layer_id: layer.id.clone(),
                        properties: props,
                        auto: true,
                        why: Some(format!(
                            "adjusted mediaOffset to {new_offset}s and clamped mediaDuration to {}s within source/scene bounds",
                            sec(max_dur)
                        )),
                    }
                } else {
                    FixSpec::hint(format!(
                        "Adjust mediaOffset earlier before \"{}\" or extend the scene/source so the word is not cut.",
                        w.text
                    ))
                };
                out.push(
                    Finding::new(
                        "speech_cut",
                        Severity::Error,
                        format!(
                            "{} starts in the middle of the word \"{}\" at {:.2}s.",
                            layer_name(layer),
                            w.text,
                            start
                        ),
                    )
                    .with_item(layer.id.clone())
                    .with_time(start)
                    .with_fix(fix),
                );
                break;
            }
            if w.start < r_end - 0.02 && w.end > r_end + 0.02 {
                let want_end = w.end + 0.03;
                let max_end = if layer.media_source_duration > 0.0 {
                    layer.media_source_duration
                } else {
                    f64::INFINITY
                };
                let new_dur = want_end - r_start;
                // Never auto-truncate a spoken word; extend only when source and scene have room.
                let fix = if want_end <= max_end + 1e-6
                    && range.start + new_dur <= view.duration + 1e-6
                {
                    let mut props = std::collections::BTreeMap::new();
                    props.insert("mediaDuration".to_string(), json!(sec(new_dur)));
                    FixSpec::Layer {
                        layer_id: layer.id.clone(),
                        properties: props,
                        auto: true,
                        why: Some(format!(
                            "extended mediaDuration to {}s to finish \"{}\"",
                            sec(new_dur),
                            w.text
                        )),
                    }
                } else {
                    FixSpec::hint(format!(
                        "Extend the source/scene past \"{}\" or trim before it explicitly so the word is not truncated.",
                        w.text
                    ))
                };
                out.push(
                    Finding::new(
                        "speech_cut",
                        Severity::Error,
                        format!(
                            "{} cuts off the word \"{}\" at {:.2}s.",
                            layer_name(layer),
                            w.text,
                            end
                        ),
                    )
                    .with_item(layer.id.clone())
                    .with_time(end)
                    .with_fix(fix),
                );
                break;
            }
        }
    }
    out
}

/// `speech_captions`: captions over a voice include its spoken words.
pub fn check_speech_captions(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    let caption_items: Vec<_> = view
        .items
        .iter()
        .filter(|i| {
            i.kind == "text"
                && (i.role.as_deref() == Some("caption")
                    || i.id.starts_with("cap-")
                    || i.id.starts_with("caption"))
        })
        .collect();
    if caption_items.is_empty() || ctx.speech.is_empty() {
        return out;
    }

    let mut caption_words: Vec<String> = Vec::new();
    for cap in &caption_items {
        if let Some(txt) = cap.text.as_deref() {
            for w in txt.split_whitespace() {
                let p = plain_word(w);
                if !p.is_empty() {
                    caption_words.push(p);
                }
            }
        }
    }

    for entry in &ctx.speech {
        let Some(transcript) = entry.transcript.as_ref() else {
            continue;
        };
        let Some(layer) = layer_by_id(view, &entry.layer_id) else {
            continue;
        };
        if is_layer_muted(layer) {
            continue;
        }
        let mut spoken = speech_words(&view.scene, &[layer], transcript);
        spoken.retain(|word| !word.unclear);
        if spoken.is_empty() {
            continue;
        }
        let missing: Vec<&str> = spoken
            .iter()
            .filter(|sw| {
                let p = plain_word(&sw.text);
                !p.is_empty() && !caption_words.contains(&p)
            })
            .map(|sw| sw.text.as_str())
            .collect();
        if missing.len() >= 3 && (missing.len() as f64 / spoken.len() as f64) > 0.25 {
            out.push(
                Finding::new(
                    "speech_captions",
                    Severity::Warn,
                    format!(
                        "Captions miss {} spoken words from {} (e.g. \"{}\").",
                        missing.len(),
                        layer_name(layer),
                        missing[0]
                    ),
                )
                .with_item(layer.id.clone())
                .with_fix(FixSpec::hint(
                    "Regenerate captions with add_captions from the voice transcript.",
                )),
            );
        }
    }
    out
}

/// `speech_unplayed`: when clips have transcripts with lines, at least one line should be heard.
pub fn check_speech_unplayed(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    // Primary path: saved lines of every enabled clip in the scene (heard or muted, `ctx.savedLines`).
    if !ctx.saved_lines.is_empty() {
        let playing: Vec<(&SavedLineSpec, &Layer)> = ctx
            .saved_lines
            .iter()
            .filter(|line| {
                !line.layer_id.is_empty()
                    && !line.text.trim().is_empty()
                    && line.from.is_finite()
                    && line.to.is_finite()
            })
            .filter_map(|line| {
                let layer = layer_by_id(view, &line.layer_id)?;
                layer_enabled(layer).then_some((line, layer))
            })
            .collect();
        if playing.is_empty()
            || playing
                .iter()
                .any(|(line, layer)| layer_heard_between(layer, line.from, line.to))
        {
            return Vec::new();
        }
        let word_count = |text: &str| text.split_whitespace().count().min(12);
        let best = playing.iter().copied().min_by(|(a, _), (b, _)| {
            a.partial
                .cmp(&b.partial)
                .then_with(|| a.slowed.cmp(&b.slowed))
                .then_with(|| word_count(&b.text).cmp(&word_count(&a.text)))
                .then_with(|| a.from.total_cmp(&b.from))
        });
        if let Some((best_line, best_layer)) = best {
            let name = if best_line.layer.is_empty() {
                layer_name(best_layer)
            } else {
                best_line.layer.clone()
            };
            let count = playing.len();
            return vec![
                Finding::new(
                    "speech_unplayed",
                    Severity::Warn,
                    format!(
                        "The clips say {count} line{} and the edit plays none: {} says \"{}\", muted.",
                        if count == 1 { "" } else { "s" },
                        name,
                        best_line.text.replace('"', "'").chars().take(60).collect::<String>()
                    ),
                )
                .with_item(best_layer.id.clone())
                .with_layer(best_layer.id.clone())
                .with_time((best_line.from * 100.0).round() / 100.0)
                .with_fix(FixSpec::hint(
                    "Unmute a strong line with keep_line, or waive_check for a silent/music-only edit.",
                )),
            ];
        }
        return Vec::new();
    }

    // Fallback when only `ctx.speech` is populated (direct unit tests).
    if ctx.speech.is_empty() {
        return Vec::new();
    }
    let mut has_spoken_clips = false;
    let mut any_heard = false;
    let mut best_muted: Option<(&Layer, String)> = None;

    for entry in &ctx.speech {
        let Some(transcript) = entry.transcript.as_ref() else {
            continue;
        };
        if transcript.said().count() < 3 {
            continue;
        }
        let Some(layer) = layer_by_id(view, &entry.layer_id) else {
            continue;
        };
        has_spoken_clips = true;
        if !is_layer_muted(layer) {
            any_heard = true;
            break;
        } else if best_muted.is_none() {
            let line: String = transcript
                .said()
                .take(8)
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            best_muted = Some((layer, line));
        }
    }

    if has_spoken_clips
        && !any_heard
        && let Some((layer, line)) = best_muted
    {
        return vec![
            Finding::new(
                "speech_unplayed",
                Severity::Warn,
                format!(
                    "All spoken clips are muted; {} says \"{}\".",
                    layer_name(layer),
                    line
                ),
            )
            .with_item(layer.id.clone())
            .with_fix(FixSpec::hint(
                "Unmute a strong line with keep_line, or waive_check for a silent/music-only edit.",
            )),
        ];
    }
    Vec::new()
}

/// `speech_quotes`: captions of heard speech should look visually distinct from unspoken caption-like text.
pub fn check_speech_quotes(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.speech.is_empty() {
        return Vec::new();
    }
    let caps: Vec<_> = view
        .items
        .iter()
        .filter(|i| i.kind == "text" && i.role.as_deref() == Some("caption"))
        .collect();
    if caps.len() < 2 {
        return Vec::new();
    }
    let mut heard_words: Vec<String> = Vec::new();
    for entry in &ctx.speech {
        if let (Some(tr), Some(layer)) = (
            entry.transcript.as_ref(),
            layer_by_id(view, &entry.layer_id),
        ) && !is_layer_muted(layer)
        {
            for w in speech_words(&view.scene, &[layer], tr) {
                heard_words.push(plain_word(&w.text));
            }
        }
    }
    if heard_words.is_empty() {
        return Vec::new();
    }
    let style_key = |cap: &&crate::check_view::ViewItem| {
        (
            cap.font_family.clone(),
            cap.font_size.map(|s| s.round() as i32),
            cap.fill.as_ref().map(|p| format!("{p:?}")),
        )
    };
    let mut spoken_styles = Vec::new();
    let mut unspoken = Vec::new();
    for cap in &caps {
        let Some(txt) = cap.text.as_deref() else {
            continue;
        };
        let words: Vec<String> = txt.split_whitespace().map(plain_word).collect();
        let is_spoken = words
            .iter()
            .any(|w| !w.is_empty() && heard_words.contains(w));
        let key = style_key(cap);
        if is_spoken {
            spoken_styles.push(key);
        } else {
            unspoken.push((*cap, key));
        }
    }
    let unspoken_same = unspoken
        .into_iter()
        .find(|(_, key)| spoken_styles.contains(key))
        .map(|(cap, _)| cap);
    if let Some(cap) = unspoken_same {
        return vec![
            Finding::new(
                "speech_quotes",
                Severity::Warn,
                format!(
                    "Unspoken caption {} shares the exact style of spoken captions.",
                    ctx.format_item_name(Some(&cap.name))
                ),
            )
            .with_item(cap.id.clone())
            .with_fix(FixSpec::hint(
                "Differentiate unspoken text with quotes, another font, or color.",
            )),
        ];
    }
    Vec::new()
}

/// `speech_fragment`: sound starts on the tail (up to 3 words, within 1.5s) of a sentence spoken before its in-point.
pub fn check_speech_fragment(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for entry in &ctx.speech {
        let Some(tr) = entry.transcript.as_ref() else {
            continue;
        };
        let Some(layer) = layer_by_id(view, &entry.layer_id) else {
            continue;
        };
        if !layer.visible || layer.volume <= 0.25 {
            continue;
        }
        let Some(range) = media_playback_range(layer, view.duration) else {
            continue;
        };
        let r_start = range.offset;
        let words: Vec<_> = tr.said().collect();
        let Some(idx) = words.iter().position(|w| w.start >= r_start - 0.05) else {
            continue;
        };
        if idx == 0 {
            continue;
        }
        let prev = words[idx - 1];
        if prev.text.ends_with('.') || prev.text.ends_with('!') || prev.text.ends_with('?') {
            continue;
        }
        for k in 0..3 {
            if let Some(w) = words.get(idx + k)
                && w.end - r_start <= 1.5
                && (w.text.ends_with('.') || w.text.ends_with('!') || w.text.ends_with('?'))
            {
                let (at, _) = layer_span(layer, view.duration);
                out.push(
                    Finding::new(
                        "speech_fragment",
                        Severity::Warn,
                        format!(
                            "{} starts on a {}-word sentence tail at {:.2}s.",
                            layer_name(layer),
                            k + 1,
                            at
                        ),
                    )
                    .with_item(layer.id.clone())
                    .with_time(at)
                    .with_fix(FixSpec::hint(
                        "Trim mediaOffset forward past the sentence tail.",
                    )),
                );
                break;
            }
        }
    }
    out
}

/// `mute_word`: short <=0.5s duck ramp hiding a word to <=35% must finish 0.03s before the word.
pub fn check_mute_word(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for entry in &ctx.speech {
        let Some(tr) = entry.transcript.as_ref() else {
            continue;
        };
        let Some(layer) = layer_by_id(view, &entry.layer_id) else {
            continue;
        };
        if is_layer_muted(layer) {
            continue;
        }
        let spoken = speech_words(&view.scene, &[layer], tr);
        if spoken.is_empty() {
            continue;
        }
        let (_, l_end) = layer_span(layer, view.duration);
        for anim in &layer.animations {
            let (start, dur, to_v) = match anim {
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                    match t.to.get("volume").and_then(|v| v.as_f64()) {
                        Some(v) => (t.start, t.duration, v),
                        None => continue,
                    }
                }
                _ => continue,
            };
            let end = start + dur;
            if dur > 0.5 || to_v > 0.35 || end >= l_end - 0.15 {
                continue;
            }
            if let Some(w) = spoken.iter().find(|w| end > w.start - 0.03 && end < w.end) {
                out.push(
                    Finding::new(
                        "mute_word",
                        Severity::Warn,
                        format!(
                            "Mute ramp on {} finishes too late for \"{}\" at {:.2}s.",
                            layer_name(layer),
                            w.text,
                            end
                        ),
                    )
                    .with_item(layer.id.clone())
                    .with_time(end)
                    .with_fix(FixSpec::hint(
                        "End the mute ramp at least 0.03s before the word starts.",
                    )),
                );
                break;
            }
        }
    }
    out
}

/// `music_stall`: loud music runs >=2.5s with no cut and no clip at full strength over 40% of frame.
/// A moving picture a program draws there is such a clip.
pub fn check_music_stall(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let has_music = view
        .audio_layers
        .iter()
        .any(|l| l.visible && l.volume >= 0.3 && plays_music(view, ctx, l));
    if !has_music || view.duration < 2.5 {
        return Vec::new();
    }
    let cut_times = view.cuts();
    let run_list = runs(view.times.len(), |i| {
        let t = view.times[i];
        let music_playing = view.audio_layers.iter().any(|l| {
            let (s, e) = layer_span(l, view.duration);
            l.visible && l.volume >= 0.3 && plays_music(view, ctx, l) && t >= s && t <= e
        });
        if !music_playing {
            return false;
        }
        let near_cut = cut_times.iter().any(|&c| (c - t).abs() <= 0.1);
        let full_clip = view.items.iter().any(|it| {
            it.kind == "video"
                && it.samples.opacity[i] >= 0.9
                && view.frame_share(box_at(it, i)) >= 0.40
        });
        !near_cut
            && !full_clip
            && !crate::programs::fills_at(view, i, 0.40)
            && !crate::programs::plays_at(view, i, 0.40)
    });
    if let Some(r) = longest_run(&run_list) {
        let (start, end, dur) = run_times(view, r);
        if dur >= 2.5 {
            return vec![
                Finding::new(
                    "music_stall",
                    Severity::Warn,
                    format!(
                        "Loud music runs {:.2}s from {:.2}s with no cut or full-strength clip.",
                        dur, start
                    ),
                )
                .with_span(start, end)
                .with_fix(FixSpec::hint(
                    "Cut or bring in footage over the music stretch.",
                )),
            ];
        }
    }
    Vec::new()
}

fn finite_or_zero(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

/// Picture change per frame from the sampled model.
fn model_motion(view: &CheckView) -> Vec<f64> {
    let frame_area = (view.width * view.height).max(1.0);
    let mut motion = vec![0.0_f64; view.times.len()];
    for item in &view.items {
        if item.is_mask || item.kind == "group" || item.kind == "component" {
            continue;
        }
        let s = &item.samples;
        for i in 1..view.times.len() {
            let alpha = f64::from(s.opacity[i]).max(f64::from(s.opacity[i - 1]));
            if alpha < 0.02 {
                continue;
            }
            let seen_w =
                (view.width.min(f64::from(s.x1[i])) - 0.0_f64.max(f64::from(s.x0[i]))).max(0.0);
            let seen_h =
                (view.height.min(f64::from(s.y1[i])) - 0.0_f64.max(f64::from(s.y0[i]))).max(0.0);
            let share = ((seen_w * seen_h) / frame_area).min(1.0);
            if share <= 0.0 {
                continue;
            }
            let cx0 = f64::from(s.x0[i - 1] + s.x1[i - 1]) * 0.5;
            let cy0 = f64::from(s.y0[i - 1] + s.y1[i - 1]) * 0.5;
            let cx1 = f64::from(s.x0[i] + s.x1[i]) * 0.5;
            let cy1 = f64::from(s.y0[i] + s.y1[i]) * 0.5;
            let move_dist = (cx1 - cx0).hypot(cy1 - cy0) / view.width.max(1.0);
            let s0 = finite_or_zero(f64::from(s.scale[i - 1])).max(1e-3);
            let s1 = finite_or_zero(f64::from(s.scale[i])).max(1e-3);
            let grow = (s1 / s0).ln().abs();
            let mut turn = (finite_or_zero(f64::from(s.turn[i]))
                - finite_or_zero(f64::from(s.turn[i - 1])))
            .abs();
            if turn > std::f64::consts::PI {
                turn = 2.0 * std::f64::consts::PI - turn;
            }
            let blur = (finite_or_zero(f64::from(s.blur[i]))
                - finite_or_zero(f64::from(s.blur[i - 1])))
            .abs()
                / 50.0;
            let fade = (f64::from(s.opacity[i]) - f64::from(s.opacity[i - 1])).abs();
            motion[i] += share * (alpha * (move_dist + grow + turn + blur) + fade);
        }
    }
    motion
}

/// Replace cut spikes (>4x local 17-frame median and >cut_floor) with the median (`withoutCuts`).
fn without_cuts(motion: &[f64], cut_floor: f64) -> Vec<f64> {
    motion
        .iter()
        .enumerate()
        .map(|(index, &value)| {
            let from = index.saturating_sub(8);
            let to = (index + 9).min(motion.len());
            let mut near: Vec<f64> = motion[from..to].to_vec();
            near.sort_by(f64::total_cmp);
            let median = near.get(near.len() / 2).copied().unwrap_or(0.0);
            if value > 4.0 * median + 1e-9 && value > cut_floor {
                median
            } else {
                value
            }
        })
        .collect()
}

fn z_scores(list: &[f64]) -> Vec<f64> {
    if list.is_empty() {
        return Vec::new();
    }
    let avg = list.iter().sum::<f64>() / list.len() as f64;
    let var = list.iter().map(|v| (v - avg).powi(2)).sum::<f64>() / list.len() as f64;
    let spread = var.sqrt();
    if spread > 0.0 {
        list.iter().map(|v| (v - avg) / spread).collect()
    } else {
        vec![0.0; list.len()]
    }
}

/// Best lag in `-lags..=lags` frames between motion and band onsets.
fn best_lag(motion: &[f64], hits: &[f64], lags: i32) -> (i32, f64) {
    let mut best_corr = f64::NEG_INFINITY;
    let mut best = 0_i32;
    let len = motion.len().min(hits.len());
    for lag in -lags..=lags {
        let abs = lag.unsigned_abs() as usize;
        if len < abs + 8 {
            continue;
        }
        let count = len - abs;
        let m_off = lag.max(0) as usize;
        let h_off = (-lag).max(0) as usize;
        let a = z_scores(&motion[m_off..m_off + count]);
        let b = z_scores(&hits[h_off..h_off + count]);
        let corr = a.iter().zip(&b).map(|(x, y)| x * y).sum::<f64>() / count as f64;
        if corr > best_corr + 1e-9 || ((corr - best_corr).abs() <= 1e-9 && lag.abs() < best.abs()) {
            best_corr = corr;
            best = lag;
        }
    }
    if best_corr.is_finite() {
        (best, (best_corr * 1000.0).round() / 1000.0)
    } else {
        (0, 0.0)
    }
}

struct BandFollow {
    band: &'static str,
    lift: f64,
    lag: i32,
}

fn music_follow_band(band: &'static str, motion: &[f64], hits: &[f64]) -> Option<BandFollow> {
    const STRONG_SHARE: f64 = 0.85;
    const STRONG_FLOOR: f64 = 0.25;
    const AFTER: usize = 4;
    const FOLLOW_LAGS: i32 = 4;

    let count = motion.len().min(hits.len());
    if count < 16 {
        return None;
    }
    let values = &hits[..count];
    let moving = &motion[..count];
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let idx = (STRONG_SHARE * (count - 1) as f64).floor() as usize;
    let bar = STRONG_FLOOR.max(sorted[idx.min(sorted.len() - 1)]);
    let mut after = vec![false; count];
    let mut strong = 0usize;
    for i in 0..count {
        if values[i] < bar {
            continue;
        }
        strong += 1;
        for flag in &mut after[i..(i + AFTER).min(count)] {
            *flag = true;
        }
    }
    if strong < 3 || after.iter().all(|&b| b) {
        return None;
    }
    let mut inside_sum = 0.0;
    let mut inside_n = 0usize;
    let mut outside_sum = 0.0;
    let mut outside_n = 0usize;
    for i in 0..count {
        if after[i] {
            inside_sum += moving[i];
            inside_n += 1;
        } else {
            outside_sum += moving[i];
            outside_n += 1;
        }
    }
    let inside = if inside_n > 0 {
        inside_sum / inside_n as f64
    } else {
        0.0
    };
    let outside = if outside_n > 0 {
        outside_sum / outside_n as f64
    } else {
        0.0
    };
    let lift = if outside > 0.0 {
        inside / outside
    } else if inside > 0.0 {
        99.0
    } else {
        1.0
    };
    let (lag, _) = best_lag(moving, values, FOLLOW_LAGS);
    Some(BandFollow {
        band,
        lift: (lift.min(99.0) * 100.0).round() / 100.0,
        lag,
    })
}

fn has_band_curves(bands: &SongBandHits) -> bool {
    bands.rate > 0.0 && (!bands.low.is_empty() || !bands.mid.is_empty() || !bands.high.is_empty())
}

/// `music_follow`: advice checking whether motion lifts >=1.15x on strong song band hits.
pub fn check_music_follow(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    const FOLLOW_LIFT: f64 = 1.15;
    const CUT_FLOOR: f64 = 0.5;
    const MIN_SECONDS: f64 = 4.0;

    if ctx.song_bands.is_empty() || view.times.len() < 10 {
        return Vec::new();
    }

    // Per-band onset curve path for music follow and drive scoring.
    let mut totals: HashMap<&str, f64> = HashMap::new();
    let mut best: Option<(&Layer, &SongBandHits, f64)> = None;
    for layer in &view.scene.layers {
        let Some(bands) = ctx.song_bands.get(&layer.id).filter(|b| has_band_curves(b)) else {
            continue;
        };
        let Some(range) = media_playback_range(layer, view.duration) else {
            continue;
        };
        let dur = (range.end - range.start).max(0.0);
        *totals.entry(layer.src.as_str()).or_default() += dur;
        if best.is_none_or(|(_, _, best_dur)| dur > best_dur) {
            best = Some((layer, bands, dur));
        }
    }

    if let Some((best_layer, _, _)) = best {
        if totals.get(best_layer.src.as_str()).copied().unwrap_or(0.0) < MIN_SECONDS {
            return Vec::new();
        }
        let mut pieces: Vec<(&Layer, &SongBandHits, f64, f64)> = Vec::new();
        for layer in &view.scene.layers {
            if layer.src != best_layer.src || !layer_enabled(layer) {
                continue;
            }
            let Some(bands) = ctx.song_bands.get(&layer.id).filter(|b| has_band_curves(b)) else {
                continue;
            };
            if let Some(range) = media_playback_range(layer, view.duration) {
                pieces.push((layer, bands, range.start, range.end));
            }
        }
        if pieces.is_empty() {
            return Vec::new();
        }
        let motion = without_cuts(&model_motion(view), CUT_FLOOR);
        let mut sample_motion = Vec::new();
        let mut low_hits = Vec::new();
        let mut mid_hits = Vec::new();
        let mut high_hits = Vec::new();
        let mut has_low = false;
        let mut has_mid = false;
        let mut has_high = false;
        for (index, &t) in view.times.iter().enumerate() {
            let Some(&(piece, bands, _, _)) = pieces
                .iter()
                .find(|&&(_, _, start, end)| t >= start && t <= end)
            else {
                continue;
            };
            let at = (media_sound_time(piece, t).max(0.0) * bands.rate).round() as usize;
            sample_motion.push(motion[index]);
            if !bands.low.is_empty() {
                has_low = true;
            }
            if !bands.mid.is_empty() {
                has_mid = true;
            }
            if !bands.high.is_empty() {
                has_high = true;
            }
            low_hits.push(finite_or_zero(bands.low.get(at).copied().unwrap_or(0.0)));
            mid_hits.push(finite_or_zero(bands.mid.get(at).copied().unwrap_or(0.0)));
            high_hits.push(finite_or_zero(bands.high.get(at).copied().unwrap_or(0.0)));
        }
        let mut results = Vec::new();
        if has_low && let Some(r) = music_follow_band("low", &sample_motion, &low_hits) {
            results.push(r);
        }
        if has_mid && let Some(r) = music_follow_band("mid", &sample_motion, &mid_hits) {
            results.push(r);
        }
        if has_high && let Some(r) = music_follow_band("high", &sample_motion, &high_hits) {
            results.push(r);
        }
        if results.is_empty() {
            return Vec::new();
        }
        let driver = results
            .iter()
            .max_by(|a, b| a.lift.total_cmp(&b.lift))
            .expect("non-empty results");
        let ignores = driver.lift < FOLLOW_LIFT;
        let trails = !ignores && driver.lag > 1;
        if !ignores && !trails {
            return Vec::new();
        }
        let from = pieces.iter().map(|p| p.2).fold(f64::INFINITY, f64::min);
        let to = pieces.iter().map(|p| p.3).fold(f64::NEG_INFINITY, f64::max);
        let words = results
            .iter()
            .map(|b| {
                format!(
                    "{} lift {:.2} lag {}{}",
                    b.band,
                    b.lift,
                    if b.lag > 0 { "+" } else { "" },
                    b.lag
                )
            })
            .collect::<Vec<_>>()
            .join(" · ");
        let message = if ignores {
            format!(
                "Motion ignores the music (best lift {:.2}, {}): the layers move on their own clock while {} hits.",
                driver.lift,
                driver.band,
                layer_name(best_layer)
            )
        } else {
            format!(
                "Motion trails the music by {} frames ({} lift {:.2}): it lands after the hits instead of building into them.",
                driver.lag, driver.band, driver.lift
            )
        };
        let fix = if trails {
            "put each move on its hit at \"cue:<hit>\" with align:\"land\" (the default at a cue: its peak or cut on the hit, not its start)"
        } else {
            "land a few designed moves on the strongest hits: a push, whip or punch at \"cue:<hit>\" (its peak lands on the hit: library moves), or cut on them; a pulse on every hit repeats one motion and reads mechanical"
        };
        return vec![
            Finding::new("music_follow", Severity::Info, message)
                .with_span((from * 100.0).round() / 100.0, (to * 100.0).round() / 100.0)
                .with_measured(
                    format!("{words} (motion of the layers, from the model; lift: motion in the 4 frames after a strong hit over the rest; lag: frames the motion trails the hit)"),
                    format!("one band lifts the motion {FOLLOW_LIFT}x or more and it lands on or before the hit (bar edits: lift 1.2 to 1.9, lag -4 to -1)"),
                )
                .with_fix(FixSpec::hint(fix)),
        ];
    }

    // Legacy timestamp-list path (direct unit tests passing `SongBandHits { hits: vec![...] }`).
    let hits: Vec<f64> = ctx
        .song_bands
        .values()
        .flat_map(|b| b.hits.iter().copied())
        .filter(|&h| h >= 0.0 && h <= view.duration)
        .collect();
    if hits.len() < 4 {
        return Vec::new();
    }
    let mut hit_sum = 0.0_f64;
    let mut hit_n = 0usize;
    let mut rest_sum = 0.0_f64;
    let mut rest_n = 0usize;
    let window = 4.0 / view.fps;

    for (i, &t) in view.times.iter().enumerate() {
        let energy: f64 = view
            .items
            .iter()
            .filter(|it| it.samples.opacity[i] >= 0.3)
            .map(|it| view.speed_at(it, i))
            .sum();
        let on_hit = hits.iter().any(|&h| t >= h && t <= h + window);
        if on_hit {
            hit_sum += energy;
            hit_n += 1;
        } else {
            rest_sum += energy;
            rest_n += 1;
        }
    }
    if hit_n == 0 || rest_n == 0 {
        return Vec::new();
    }
    let hit_avg = hit_sum / hit_n as f64;
    let rest_avg = rest_sum / rest_n as f64;
    let lift = if rest_avg > 0.0 {
        hit_avg / rest_avg
    } else if hit_avg > 0.0 {
        99.0
    } else {
        1.0
    };
    if lift < FOLLOW_LIFT {
        return vec![
            Finding::new(
                "music_follow",
                Severity::Info,
                format!(
                    "Motion on strong song hits is {:.2}x the baseline (target 1.15x).",
                    lift
                ),
            )
            .with_measured(format!("{:.2}x", lift), ">= 1.15x")
            .with_fix(FixSpec::hint(
                "Land designed moves on the strongest song hits.",
            )),
        ];
    }
    Vec::new()
}

/// `music_turn`: at a spine turn (payoff/climax/turn beat), music changes (cue within 0.5s or >=4 dB turn).
pub fn check_music_turn(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let Some(style) = ctx.style.as_ref() else {
        return Vec::new();
    };
    let music_layers: Vec<&Layer> = view
        .audio_layers
        .iter()
        .filter(|l| l.visible && plays_music(view, ctx, l))
        .collect();
    if music_layers.is_empty() || style.spine.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for beat in &style.spine {
        let r = beat.role.to_ascii_lowercase();
        if !matches!(r.as_str(), "turn" | "payoff" | "climax" | "shift") {
            continue;
        }
        let t = beat.from;
        let has_section_cue = view.cues.iter().any(|c| {
            matches!(c.kind, CueKind::Marker | CueKind::Accent) && (c.time - t).abs() <= 0.5
        });
        let has_vol_change = music_layers.iter().any(|l| {
            let turns = volume_turns(l, 0.0, view.duration, &[]);
            turns.windows(2).any(|w| {
                let db = 20.0 * (w[1].volume.max(1e-4) / w[0].volume.max(1e-4)).log10();
                (w[1].time - t).abs() <= 0.6 && db.abs() >= 4.0
            })
        });
        if !has_section_cue && !has_vol_change {
            out.push(
                Finding::new(
                    "music_turn",
                    Severity::Warn,
                    format!(
                        "No music section change or level turn at spine \"{}\" beat ({:.2}s).",
                        beat.role, t
                    ),
                )
                .with_time(t)
                .with_fix(FixSpec::hint(
                    "Align a song section change or a 4 dB dip/lift with the story turn.",
                )),
            );
        }
    }
    out
}

/// The scene's ending when it is a song stop, a silence and one last hit: when the silence
/// starts and when the hit does.
fn stop_and_hit(view: &CheckView, ctx: &CheckContext<'_>) -> Option<(f64, f64)> {
    let songs: Vec<&Layer> = view
        .audio_layers
        .iter()
        .filter(|layer| layer.visible && plays_music(view, ctx, layer))
        .collect();
    hit_after_silence(&view.scene, &songs)
}

/// `music_hard_stop`: song stops while loud with no fade, unless on a cue/beat or into the
/// silence before a last hit.
pub fn check_music_hard_stop(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for layer in &view.audio_layers {
        if !layer.visible || layer.volume < 0.08 || !plays_music(view, ctx, layer) {
            continue;
        }
        let (_, end) = layer_span(layer, view.duration);
        if end <= 0.3 {
            continue;
        }
        // A fade, or an earlier volume move, left it silent there.
        if has_volume_fade_out(layer, end) || volume_at(layer, (end - 0.02).max(0.0)) <= 0.05 {
            continue;
        }
        let on_cue = view.cues.iter().any(|c| (c.time - end).abs() <= 0.08);
        if on_cue {
            continue;
        }
        if let Some(entry) = find_speech_entry(ctx, &layer.id)
            && let Some(loud) = entry.loudness.as_ref()
        {
            let med = median_f64(loud.db.clone()).unwrap_or(-20.0);
            let tail_t = media_sound_time(layer, (end - 0.06).max(0.0));
            let tail = peak_db_in_span(entry, (tail_t - 0.12).max(0.0), tail_t).unwrap_or(-90.0);
            if tail < med - 10.0 {
                continue;
            }
        }
        if stop_and_hit(view, ctx).is_some_and(|(stop, _)| (stop - end).abs() <= 0.1) {
            continue;
        }
        out.push(
            Finding::new(
                "music_hard_stop",
                Severity::Warn,
                format!(
                    "{} stops abruptly at {:.2}s without a fade or beat landing.",
                    layer_name(layer),
                    end
                ),
            )
            .with_item(layer.id.clone())
            .with_time(end)
            .with_fix(FixSpec::Fades {
                changes: vec![FadeChange {
                    item_id: layer.id.clone(),
                    tween_id: None,
                    mode: "out".to_string(),
                    start: (end - 0.25).max(0.0),
                    end,
                    unblur: false,
                }],
                auto: true,
            }),
        );
    }
    out
}

/// `bed_jump`: beds rise >8 LU suddenly at an in-point or volume step without a 0.2s fade-in.
pub fn check_bed_jump(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for layer in &view.audio_layers {
        if !layer.visible || layer.volume <= 0.05 {
            continue;
        }
        let turns = volume_turns(layer, 0.0, view.duration, &[]);
        for w in turns.windows(2) {
            let db = 20.0 * (w[1].volume.max(1e-4) / w[0].volume.max(1e-4)).log10();
            if db > 8.0 {
                out.push(
                    Finding::new(
                        "bed_jump",
                        Severity::Warn,
                        format!(
                            "{} jumps +{:.1} dB at {:.2}s (limit 8 LU).",
                            layer_name(layer),
                            db,
                            w[1].time
                        ),
                    )
                    .with_item(layer.id.clone())
                    .with_time(w[1].time)
                    .with_measured(format!("+{:.1} dB", db), "<= 8.0 dB")
                    .with_fix(FixSpec::hint(
                        "Add a 0.2s fade-in or smooth the volume ramp.",
                    )),
                );
                break;
            }
        }
    }
    out
}

/// `volume_churn`: song or bed turns volume direction (>=1.5 dB) 3+ times in any 10s.
pub fn check_volume_churn(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for layer in &view.audio_layers {
        if !layer.visible {
            continue;
        }
        if let Some(run) = churn_run(layer, &view.scene) {
            let start = run.first().map(|t| t.time).unwrap_or(0.0);
            let end = run.last().map(|t| t.time).unwrap_or(start);
            let count = run.len();
            out.push(
                Finding::new(
                    "volume_churn",
                    Severity::Warn,
                    format!(
                        "{} reverses volume direction {} times in 10s around {:.2}s.",
                        layer_name(layer),
                        count,
                        start
                    ),
                )
                .with_item(layer.id.clone())
                .with_span(start, end)
                .with_measured(format!("{} turns", count), "< 3 turns / 10s")
                .with_fix(FixSpec::hint(
                    "Hold a steady ducked bed level across neighboring lines.",
                )),
            );
        }
    }
    out
}

/// `voice_level_spread`: spoken lines are heard within 3 dB of each other.
pub fn check_voice_level_spread(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut levels: Vec<(&Layer, f64)> = Vec::new();
    for entry in &ctx.speech {
        let Some(tr) = entry.transcript.as_ref() else {
            continue;
        };
        if !tr.has_speech() {
            continue;
        }
        let Some(layer) = layer_by_id(view, &entry.layer_id) else {
            continue;
        };
        if is_layer_muted(layer) {
            continue;
        }
        let (s, e) = layer_span(layer, view.duration);
        if let Some(raw) = lufs_in_span(entry, s, e) {
            let eff = raw + 20.0 * layer.volume.max(0.001).log10();
            levels.push((layer, eff));
        }
    }
    if levels.len() < 2 {
        return Vec::new();
    }
    let min_l = levels.iter().map(|(_, v)| *v).fold(f64::INFINITY, f64::min);
    let max_l = levels
        .iter()
        .map(|(_, v)| *v)
        .fold(f64::NEG_INFINITY, f64::max);
    let spread = max_l - min_l;
    if spread > 3.0 {
        let quietest = levels
            .iter()
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(l, _)| l.id.clone());
        let mut f = Finding::new(
            "voice_level_spread",
            Severity::Warn,
            format!(
                "Spoken voice levels vary by {:.1} dB across the scene (limit 3 dB).",
                spread
            ),
        )
        .with_measured(format!("{:.1} dB", spread), "<= 3.0 dB")
        .with_fix(FixSpec::hint(
            "Match voice layer volumes so all spoken lines sit within 3 dB.",
        ));
        if let Some(id) = quietest {
            f = f.with_item(id);
        }
        return vec![f];
    }
    Vec::new()
}

/// `end_on_fade`: video ends on a music fade mid-phrase (>1s before file end, not on a section
/// cue, not an ending kino's own ops made and not one last hit after a silence).
pub fn check_end_on_fade(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for layer in &view.audio_layers {
        if !layer.visible || !plays_music(view, ctx, layer) {
            continue;
        }
        let (_, end) = layer_span(layer, view.duration);
        if (end - view.duration).abs() > 0.5
            || !has_volume_fade_out(layer, end)
            || planned_ending(layer, end)
        {
            continue;
        }
        let on_marker = view
            .cues
            .iter()
            .any(|c| matches!(c.kind, CueKind::Marker) && (c.time - view.duration).abs() <= 0.5);
        if on_marker {
            continue;
        }
        let file_dur = find_speech_entry(ctx, &layer.id)
            .and_then(|e| e.loudness.as_ref().map(|l| l.duration))
            .unwrap_or(layer.media_source_duration);
        let play_end = media_sound_time(layer, end);
        if file_dur > 0.0 && file_dur - play_end > 1.0 && stop_and_hit(view, ctx).is_none() {
            out.push(
                Finding::new(
                    "end_on_fade",
                    Severity::Warn,
                    format!(
                        "{} fades out mid-phrase ({:.1}s before song end).",
                        layer_name(layer),
                        file_dur - play_end
                    ),
                )
                .with_item(layer.id.clone())
                .with_time(end)
                .with_fix(FixSpec::hint(
                    "Use fit_music to land the ending on a natural song phrase or ending.",
                )),
            );
        }
    }
    out
}

/// `no_music`: video >=10s needs a music layer (beat-tracked or playing >=30% of video, non-voice).
pub fn check_no_music(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.duration < 10.0 {
        return Vec::new();
    }
    let has_music = view.audio_layers.iter().any(|l| {
        if is_layer_muted(l) {
            return false;
        }
        let is_voice = find_speech_entry(ctx, &l.id)
            .and_then(|e| e.transcript.as_ref())
            .map(|t| t.has_speech())
            .unwrap_or(false);
        if plays_music(view, ctx, l) {
            return true;
        }
        if is_voice {
            return false;
        }
        let ranges = audible_ranges(&view.scene.layers, l, view.duration);
        let dur: f64 = ranges.iter().map(|r| (r.end - r.start).max(0.0)).sum();
        dur / view.duration >= 0.30
    });
    if !has_music {
        let hint = if ctx.sound_search {
            "Add a soundtrack with search_sounds / fit_music."
        } else {
            "Ask the user for a music track or waive_check for a no-music edit."
        };
        return vec![
            Finding::new(
                "no_music",
                Severity::Warn,
                format!("Video is {:.1}s long with no music track.", view.duration),
            )
            .with_measured("no music", "music >= 30% of runtime")
            .with_fix(FixSpec::hint(hint)),
        ];
    }
    Vec::new()
}

/// `sfx_restraint`: short sound effects (<3s) play <=4 in any 16s and one file <3 times.
pub fn check_sfx_restraint(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut sfx: Vec<&Layer> = view
        .audio_layers
        .iter()
        .filter(|l| {
            if is_layer_muted(l) || l.layer_type != LayerType::Audio {
                return false;
            }
            let is_voice = find_speech_entry(ctx, &l.id)
                .and_then(|e| e.transcript.as_ref())
                .map(|t| t.has_speech())
                .unwrap_or(false);
            if is_voice || plays_music(view, ctx, l) {
                return false;
            }
            let (s, e) = layer_span(l, view.duration);
            let dur = e - s;
            dur > 0.0 && dur < 3.0
        })
        .collect();
    if sfx.is_empty() {
        return Vec::new();
    }
    sfx.sort_by(|a, b| a.media_start.total_cmp(&b.media_start));

    let mut out = Vec::new();
    for i in 0..sfx.len() {
        let t0 = sfx[i].media_start;
        let count = sfx[i..]
            .iter()
            .take_while(|l| l.media_start - t0 <= 16.0)
            .count();
        if count > 4 {
            out.push(
                Finding::new(
                    "sfx_restraint",
                    Severity::Warn,
                    format!(
                        "{} sound effects fire within 16s starting at {:.2}s (limit 4).",
                        count, t0
                    ),
                )
                .with_item(sfx[i].id.clone())
                .with_time(t0)
                .with_measured(format!("{} in 16s", count), "<= 4 in 16s")
                .with_fix(FixSpec::hint(
                    "Keep sound effects only on key visible hits and remove repeats.",
                )),
            );
            break;
        }
    }
    let mut by_src: HashMap<&str, Vec<&Layer>> = HashMap::new();
    for l in &sfx {
        if !l.src.is_empty() {
            by_src.entry(l.src.as_str()).or_default().push(l);
        }
    }
    for (src, list) in by_src {
        if list.len() >= 3 {
            out.push(
                Finding::new(
                    "sfx_restraint",
                    Severity::Warn,
                    format!(
                        "Sound effect \"{}\" repeats {} times (limit 2).",
                        src,
                        list.len()
                    ),
                )
                .with_item(list[2].id.clone())
                .with_time(list[2].media_start)
                .with_measured(format!("{}x", list.len()), "< 3x")
                .with_fix(FixSpec::hint(
                    "Remove decorative repeats or vary the sound asset.",
                )),
            );
        }
    }
    out
}

/// `silent_edit`: advice when video >=8s has music and >=4 visible actions but zero sound effects.
pub fn check_silent_edit(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if view.duration < 8.0 {
        return Vec::new();
    }
    let has_music = view
        .audio_layers
        .iter()
        .any(|l| !is_layer_muted(l) && plays_music(view, ctx, l));
    if !has_music {
        return Vec::new();
    }
    let has_sfx = view.audio_layers.iter().any(|l| {
        if is_layer_muted(l) || l.layer_type != LayerType::Audio {
            return false;
        }
        let is_voice = find_speech_entry(ctx, &l.id)
            .and_then(|e| e.transcript.as_ref())
            .map(|t| t.has_speech())
            .unwrap_or(false);
        if is_voice || plays_music(view, ctx, l) {
            return false;
        }
        let (s, e) = layer_span(l, view.duration);
        (e - s) < 3.0
    });
    if has_sfx {
        return Vec::new();
    }
    let actions = view.cuts().len() + view.moves.len();
    if actions >= 4 {
        return vec![Finding::new(
            "silent_edit",
            Severity::Info,
            format!(
                "Video has {} visible cuts/moves and music, but no sound effects.",
                actions
            ),
        )
        .with_measured("0 SFX", ">= 1 SFX")
        .with_fix(FixSpec::hint(
            "Use place_sounds on designed moves or key cuts, or check library topic:\"inspire\" kind:\"sounds\".",
        ))];
    }
    Vec::new()
}
