//! Audio, speech, music, loudness, and SFX quality rules (18 rules).
//!
//! Ported from `engine/quality/rules/speech.js`, `sound.js`, and `musicFollow.js`.

use std::collections::HashMap;

use kino_anim::{media_playback_range, media_sound_time};
use kino_audio_plan::common::{audible_ranges, churn_run, is_music_layer, volume_turns};
use kino_audio_plan::speech::{plain_word, speech_words};
use kino_schema::{Animation, CueKind, Layer, LayerType};

use crate::check_view::{CheckView, box_at, longest_run, runs};
use crate::types::{CheckContext, FadeChange, Finding, FixSpec, SampleRun, Severity, SpeechEntry};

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
    !layer.visible || layer.volume <= 0.01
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
        for w in &transcript.words {
            if w.start < r_start - 0.02 && w.end > r_start + 0.02 {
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
                    .with_fix(FixSpec::hint(
                        "Adjust mediaOffset or mediaStart to begin cleanly before the word.",
                    )),
                );
                break;
            }
            if w.start < r_end - 0.02 && w.end > r_end + 0.02 {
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
                    .with_fix(FixSpec::hint(
                        "Extend mediaDuration past the word or trim before it starts.",
                    )),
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
        let spoken = speech_words(&view.scene, &[layer], transcript);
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
        if transcript.words.len() < 3 {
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
                .words
                .iter()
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
    let mut spoken_style = None;
    let mut unspoken_same = None;
    for cap in &caps {
        let Some(txt) = cap.text.as_deref() else {
            continue;
        };
        let words: Vec<String> = txt.split_whitespace().map(plain_word).collect();
        let is_spoken = words
            .iter()
            .any(|w| !w.is_empty() && heard_words.contains(w));
        let key = (
            cap.font_family.clone(),
            cap.font_size.map(|s| s.round() as i32),
            cap.fill.as_ref().map(|p| format!("{p:?}")),
        );
        if is_spoken {
            spoken_style = Some(key);
        } else if spoken_style.as_ref() == Some(&key) {
            unspoken_same = Some(cap);
        }
    }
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
        let words = &tr.words;
        let Some(idx) = words.iter().position(|w| w.start >= r_start - 0.05) else {
            continue;
        };
        if idx == 0 {
            continue;
        }
        let prev = &words[idx - 1];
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
pub fn check_music_stall(view: &CheckView, _ctx: &CheckContext<'_>) -> Vec<Finding> {
    let has_music = view
        .audio_layers
        .iter()
        .any(|l| l.visible && l.volume >= 0.3 && is_music_layer(l, &view.scene, None, false));
    if !has_music || view.duration < 2.5 {
        return Vec::new();
    }
    let cut_times = view.cuts();
    let run_list = runs(view.times.len(), |i| {
        let t = view.times[i];
        let music_playing = view.audio_layers.iter().any(|l| {
            let (s, e) = layer_span(l, view.duration);
            l.visible
                && l.volume >= 0.3
                && is_music_layer(l, &view.scene, None, false)
                && t >= s
                && t <= e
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
        !near_cut && !full_clip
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

/// `music_follow`: advice checking whether motion lifts >=1.15x on strong song band hits.
pub fn check_music_follow(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.song_bands.is_empty() || view.times.len() < 10 {
        return Vec::new();
    }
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
    if rest_avg > 0.0 && hit_avg < rest_avg * 1.15 {
        return vec![
            Finding::new(
                "music_follow",
                Severity::Info,
                format!(
                    "Motion on strong song hits is {:.2}x the baseline (target 1.15x).",
                    hit_avg / rest_avg
                ),
            )
            .with_measured(format!("{:.2}x", hit_avg / rest_avg), ">= 1.15x")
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
        .filter(|l| l.visible && is_music_layer(l, &view.scene, None, false))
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

/// `music_hard_stop`: song stops while loud with no fade, unless on a cue/beat.
pub fn check_music_hard_stop(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for layer in &view.audio_layers {
        if !layer.visible || layer.volume < 0.08 || !is_music_layer(layer, &view.scene, None, false)
        {
            continue;
        }
        let (_, end) = layer_span(layer, view.duration);
        if end <= 0.3 {
            continue;
        }
        if has_volume_fade_out(layer, end) {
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

/// `voice_under_bed`: spoken line must sit >=6 LU above music/bed layers under it.
pub fn check_voice_under_bed(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    if ctx.speech.is_empty() {
        return Vec::new();
    }
    let beds: Vec<(&Layer, &SpeechEntry)> = view
        .audio_layers
        .iter()
        .filter(|l| {
            let (s, e) = layer_span(l, view.duration);
            l.visible && l.volume > 0.02 && (e - s) >= 3.0
        })
        .filter_map(|l| {
            let e = find_speech_entry(ctx, &l.id)?;
            if e.transcript
                .as_ref()
                .map(|t| !t.words.is_empty())
                .unwrap_or(false)
                && !e.music
            {
                return None;
            }
            Some((l, e))
        })
        .collect();
    if beds.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for entry in &ctx.speech {
        let Some(tr) = entry.transcript.as_ref() else {
            continue;
        };
        if tr.words.is_empty() {
            continue;
        }
        let Some(voice) = layer_by_id(view, &entry.layer_id) else {
            continue;
        };
        if is_layer_muted(voice) {
            continue;
        }
        let (v_start, v_end) = layer_span(voice, view.duration);
        let v_lufs = lufs_in_span(entry, v_start, v_end).unwrap_or(-16.0)
            + 20.0 * voice.volume.max(0.001).log10();
        for (bed_layer, bed_entry) in &beds {
            if bed_layer.id == voice.id {
                continue;
            }
            let (bs, be) = layer_span(bed_layer, view.duration);
            let b_start = bs.max(v_start);
            let b_end = be.min(v_end);
            if b_end - b_start < 0.3 {
                continue;
            }
            let Some(b_raw) = lufs_in_span(bed_entry, b_start, b_end) else {
                continue;
            };
            let b_lufs = b_raw + 20.0 * bed_layer.volume.max(0.001).log10();
            let gap = v_lufs - b_lufs;
            if gap < 6.0 {
                out.push(
                    Finding::new(
                        "voice_under_bed",
                        Severity::Warn,
                        format!(
                            "Voice {} is only {:.1} LU above bed {} (need 6 LU).",
                            layer_name(voice),
                            gap,
                            layer_name(bed_layer)
                        ),
                    )
                    .with_item(bed_layer.id.clone())
                    .with_other(voice.id.clone())
                    .with_span(b_start, b_end)
                    .with_measured(format!("{:.1} LU", gap), ">= 6.0 LU")
                    .with_fix(FixSpec::hint(
                        "Duck the music bed under the spoken line with duck_audio.",
                    )),
                );
                break;
            }
        }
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
        if tr.words.is_empty() {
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

/// `end_on_fade`: video ends on a music fade mid-phrase (>1s before file end, not on a section cue).
pub fn check_end_on_fade(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let mut out = Vec::new();
    for layer in &view.audio_layers {
        if !layer.visible || !is_music_layer(layer, &view.scene, None, false) {
            continue;
        }
        let (_, end) = layer_span(layer, view.duration);
        if (end - view.duration).abs() > 0.5 || !has_volume_fade_out(layer, end) {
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
        if file_dur > 0.0 && file_dur - play_end > 1.0 {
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
            .map(|t| !t.words.is_empty())
            .unwrap_or(false);
        if is_music_layer(l, &view.scene, None, is_voice) {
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
                .map(|t| !t.words.is_empty())
                .unwrap_or(false);
            if is_voice || is_music_layer(l, &view.scene, None, is_voice) {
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
        .any(|l| !is_layer_muted(l) && is_music_layer(l, &view.scene, None, false));
    if !has_music {
        return Vec::new();
    }
    let has_sfx = view.audio_layers.iter().any(|l| {
        if is_layer_muted(l) || l.layer_type != LayerType::Audio {
            return false;
        }
        let is_voice = find_speech_entry(ctx, &l.id)
            .and_then(|e| e.transcript.as_ref())
            .map(|t| !t.words.is_empty())
            .unwrap_or(false);
        if is_voice || is_music_layer(l, &view.scene, None, is_voice) {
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
