//! `look {mode:"sound"}` and `look {mode:"motion", ref:"sound"}`: summarizes the scene's
//! sound as numbers and a graph,
//! for an agent that cannot hear. Everything is measured, nothing is played: the scene's mix as
//! export hears it (`scene_sound`, master limiter off) through EBU R128 meters every 0.1 s, three
//! ways (all, the music alone, the rest alone) and each spoken line's own layer alone, one after
//! the other on one blocking thread, with the story beats, the spoken lines from saved transcripts,
//! the songs' saved sections, ducking dips, the shot changes and the mix check.

use std::collections::HashMap;

use kino_anim::{media_playback_range, volume_at};
use kino_audio::{DecodedClipCache, analyze_loudness};
use kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer;
use kino_render_gpu::look::LookCanvas;
use kino_schema::{Document, Layer, LayerType, Scene};
use kino_store::{AgentCodes, AgentState, MediaLibrary};
use serde_json::json;

use crate::AgentService;
use crate::refs::ref_name;
use crate::stage_media::{StageMedia, scene_sound};
use crate::types::{AgentError, ToolResponse};

/// A dip: the volume under this share of the layer's loudest volume.
const DIP_SHARE: f64 = 0.7;
/// A spoken line wants the voice this many LU over the music.
pub(crate) const VOICE_OVER_MUSIC: f64 = 6.0;
/// A transcript word counts as heard when its layer's volume there is over this.
const HEARD_VOLUME: f64 = 0.01;
/// Words this close (s) are one line.
const LINE_JOIN: f64 = 0.6;
/// Each line's own layer is measured alone for at most this many layers (`SOUND_LINE_LAYERS`).
const SOUND_LINE_LAYERS: usize = 6;
/// Songs a scene's music block reads at most (`musicMapsFor`).
const MOST_SONGS: usize = 4;
/// The graph's width in pixels.
const WIDTH: u32 = 1200;

/// The mix check's limits (`MIX`): true peak over `CLIP_DBTP` before the limiter; momentary
/// loudness `JUMP_LU` apart across a clip edge; silence under `SILENT_LUFS` for `GAP_SECONDS`;
/// a loudness range over `PHONE_LRA`.
const CLIP_DBTP: f64 = 0.0;
const JUMP_LU: f64 = 10.0;
const SILENT_LUFS: f64 = -50.0;
const GAP_SECONDS: f64 = 1.0;
const PHONE_LRA: f64 = 8.0;

/// One 0.1 s reading: momentary and short-term loudness (LUFS, -70 floor) and the block's true
/// peak (dBTP) when there is sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Level {
    pub t: f64,
    pub m: f64,
    pub s: f64,
    pub tp: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Beat {
    pub from: f64,
    pub to: f64,
    pub name: String,
}

/// A spoken line in scene seconds, on its layer (name and id).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Line {
    pub from: f64,
    pub to: f64,
    pub layer: String,
    pub layer_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Section {
    pub layer: String,
    pub at: f64,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Dip {
    pub layer: String,
    pub from: f64,
    pub to: f64,
    pub db: f64,
}

/// What the text and the graph read.
#[derive(Debug, Clone, Default)]
pub(crate) struct SoundMap {
    pub duration: f64,
    pub mix: Vec<Level>,
    pub music: Option<Vec<Level>>,
    pub rest: Option<Vec<Level>>,
    pub voices: HashMap<String, Vec<Level>>,
    pub beats: Vec<Beat>,
    pub lines: Vec<Line>,
    pub sections: Vec<Section>,
    pub dips: Vec<Dip>,
    pub cuts: Option<Vec<f64>>,
    pub edges: Vec<f64>,
}

/// Rounds to the nearest integer with halves rounded toward +infinity.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

fn round1(value: f64) -> f64 {
    js_round(value * 10.0) / 10.0
}

/// Formats a finite float cleanly without "-0".
fn num(value: f64) -> String {
    format!("{}", value + 0.0)
}

fn level(point: &Level, short: bool) -> f64 {
    if short { point.s } else { point.m }
}

/// Power mean of momentary (or short-term) loudness between `from` and `to` (momentary lags
/// 0.2 s), or `None` when nothing there is over -70 (`spanLevel`).
pub(crate) fn span_level(curve: &[Level], from: f64, to: f64, short: bool) -> Option<f64> {
    let values: Vec<f64> = curve
        .iter()
        .filter(|p| p.t > from + 0.2 && p.t <= to + 0.2 && level(p, short) > -70.0)
        .map(|p| 10f64.powf(level(p, short) / 10.0))
        .collect();
    if values.is_empty() {
        return None;
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    Some(round1(10.0 * mean.log10()))
}

/// Short-term loudness every `step` seconds: (t, LUFS), the reading nearest each step, -70 floor;
/// momentary stands in before 3 s, where the 3 s window has no reading (`shortTermEvery`).
pub(crate) fn short_term_every(curve: &[Level], duration: f64, step: f64) -> Vec<(f64, f64)> {
    let mut points = Vec::new();
    let mut index = 0;
    let mut t = step;
    while t <= duration + 1e-6 && !curve.is_empty() {
        while index + 1 < curve.len()
            && (curve[index + 1].t - t).abs() <= (curve[index].t - t).abs()
        {
            index += 1;
        }
        let p = &curve[index];
        let value = if p.t < 3.0 && p.s <= -70.0 { p.m } else { p.s };
        points.push((round1(t), round1(value).max(-70.0)));
        t += step;
    }
    points
}

/// Where a layer's volume dips under 70% of its loudest, in scene seconds; a fade in from the
/// clip's start, or a fade out that never comes back up, is no dip (`volumeDips`).
pub(crate) fn volume_dips(layer: &Layer, duration: f64) -> Vec<(f64, f64, f64)> {
    let step = 0.05;
    let Some(range) = media_playback_range(layer, duration) else {
        return Vec::new();
    };
    let mut samples = Vec::new();
    let mut t = range.start;
    while t <= range.end + 1e-6 {
        samples.push((t, volume_at(layer, t)));
        t += step;
    }
    let loudest = samples.iter().fold(0.0_f64, |most, (_, v)| most.max(*v));
    if loudest <= 0.0 {
        return Vec::new();
    }
    let mut dips = Vec::new();
    let mut open: Option<(f64, f64)> = None;
    for (t, value) in samples {
        let low = value < loudest * DIP_SHARE;
        match open.as_mut() {
            None if low => open = Some((t, value)),
            Some(dip) if low => dip.1 = dip.1.min(value),
            Some(&mut (from, lowest)) => {
                if from > range.start + step {
                    let db = 20.0 * (lowest / loudest).max(1e-4).log10();
                    dips.push((round1(from), round1(t), round1(db)));
                }
                open = None;
            }
            None => {}
        }
    }
    dips
}

/// A song's sections (file seconds, `(at, kind)`) in video time, inside the stretch the layer
/// plays (`sectionsInVideo`).
pub(crate) fn sections_in_video(
    layer: &Layer,
    sections: &[(f64, String)],
    duration: f64,
) -> Vec<(f64, String)> {
    let Some(range) = media_playback_range(layer, duration) else {
        return Vec::new();
    };
    sections
        .iter()
        .map(|(at, kind)| (round1(range.start + (at - range.offset)), kind.clone()))
        .filter(|(at, _)| *at >= range.start - 0.05 && *at <= range.end + 0.05)
        .collect()
}

/// One line's level and how far it sits over the music (`lineLevels`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LineLevel {
    pub from: f64,
    pub to: f64,
    pub layer: String,
    pub voice: Option<f64>,
    pub music: Option<f64>,
    pub over: Option<f64>,
}

/// Each spoken line measured on its own layer alone when there is a curve for it, else on the
/// rest of the mix, else on the mix (`lineLevels`).
pub(crate) fn line_levels(map: &SoundMap) -> Vec<LineLevel> {
    map.lines
        .iter()
        .map(|line| {
            let curve = map
                .voices
                .get(&line.layer_id)
                .or(map.rest.as_ref())
                .unwrap_or(&map.mix);
            let voice = span_level(curve, line.from, line.to, false);
            let music = map
                .music
                .as_ref()
                .and_then(|music| span_level(music, line.from, line.to, false));
            LineLevel {
                from: round1(line.from),
                to: round1(line.to),
                layer: line.layer.clone(),
                voice,
                music,
                over: voice.zip(music).map(|(v, m)| round1(v - m)),
            }
        })
        .collect()
}

pub(crate) fn is_sound_layer(layer: &Layer) -> bool {
    matches!(layer.layer_type, LayerType::Audio | LayerType::Video)
}

fn layer_label(layer: &Layer) -> String {
    if layer.name.is_empty() {
        layer.id.clone()
    } else {
        layer.name.clone()
    }
}

/// The spoken lines a scene plays, in time order (`heardLines`): every keep_line stretch (a kept
/// sound aside) is a line on its layer, read words or not; other transcript words count only
/// where their layer is heard and outside its kept stretches. `words` maps a layer id to its
/// words in scene seconds.
pub(crate) fn heard_lines(scene: &Scene, words: &HashMap<String, Vec<(f64, f64)>>) -> Vec<Line> {
    let mut lines = Vec::new();
    for layer in &scene.layers {
        if !is_sound_layer(layer) || !kino_audio_plan::common::layer_enabled(layer) {
            continue;
        }
        let Some(play) = media_playback_range(layer, scene.duration) else {
            continue;
        };
        let line = |from: f64, to: f64| Line {
            from,
            to,
            layer: layer_label(layer),
            layer_id: layer.id.clone(),
        };
        let kept: Vec<(f64, f64)> = kino_audio_plan::keep_line::kept_ranges(layer)
            .into_iter()
            .filter(|range| !range.sound)
            .map(|range| (range.start.max(play.start), range.end.min(play.end)))
            .filter(|(start, end)| {
                end - start >= 0.1 && volume_at(layer, (start + end) / 2.0) > HEARD_VOLUME
            })
            .collect();
        lines.extend(kept.iter().map(|(start, end)| line(*start, *end)));
        let mut own = words.get(&layer.id).cloned().unwrap_or_default();
        own.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut spans: Vec<Line> = Vec::new();
        for (start, end) in own {
            let middle = (start + end) / 2.0;
            if kept.iter().any(|(a, b)| middle >= *a && middle <= *b)
                || volume_at(layer, middle) <= HEARD_VOLUME
            {
                continue;
            }
            match spans.last_mut() {
                Some(last) if start - last.to < LINE_JOIN => last.to = last.to.max(end),
                _ => spans.push(line(start, end)),
            }
        }
        lines.extend(spans);
    }
    lines.sort_by(|a, b| a.from.total_cmp(&b.from));
    lines
}

/// EBU R128 loudness range (LU) from the short-term readings: 10th to 95th percentile after its
/// gates, or `None` with under 30 readings (`loudnessRange`).
pub(crate) fn loudness_range(curve: &[Level]) -> Option<f64> {
    let short: Vec<f64> = curve.iter().map(|p| p.s).filter(|v| *v > -70.0).collect();
    if short.len() < 30 {
        return None;
    }
    let mean = 10.0
        * (short.iter().map(|v| 10f64.powf(v / 10.0)).sum::<f64>() / short.len() as f64).log10();
    let mut kept: Vec<f64> = short.into_iter().filter(|v| *v >= mean - 20.0).collect();
    kept.sort_by(f64::total_cmp);
    if kept.is_empty() {
        return None;
    }
    let last = kept.len() - 1;
    let at = |share: f64| kept[(js_round(share * last as f64).max(0.0) as usize).min(last)];
    Some(round1(at(0.95) - at(0.1)))
}

/// What the mix check found (`mixCheck`): (at, text), in time order.
pub(crate) fn mix_check(map: &SoundMap) -> Vec<(f64, String)> {
    let mut found = Vec::new();
    for line in line_levels(map) {
        if let Some(over) = line.over.filter(|over| *over < VOICE_OVER_MUSIC) {
            found.push((
                line.from,
                format!(
                    "voice {} {}-{} s only {} LU over the music (6+): duck_audio the music",
                    line.layer,
                    num(line.from),
                    num(line.to),
                    num(over)
                ),
            ));
        }
    }
    let peak = map
        .mix
        .iter()
        .filter_map(|p| p.tp.filter(|tp| tp.is_finite()).map(|tp| (p.t, tp)))
        .fold(None::<(f64, f64)>, |best, (t, tp)| match best {
            Some((_, most)) if tp <= most => best,
            _ => Some((t, tp)),
        });
    if let Some((t, tp)) = peak.filter(|(_, tp)| *tp > CLIP_DBTP) {
        found.push((
            round1(t),
            format!(
                "clips: true peak +{} dBTP by {} s before the limiter: lower what plays there",
                num(round1(tp)),
                num(round1(t))
            ),
        ));
    }
    for &edge in &map.edges {
        let (Some(before), Some(after)) = (
            span_level(&map.mix, edge - 0.5, edge, false),
            span_level(&map.mix, edge, edge + 0.5, false),
        ) else {
            continue;
        };
        if before < SILENT_LUFS || after < SILENT_LUFS {
            continue;
        }
        if (after - before).abs() >= JUMP_LU {
            found.push((
                round1(edge),
                format!(
                    "level jump {} to {} LUFS at {} s: match the clips' volumes or fade across",
                    num(before),
                    num(after),
                    num(round1(edge))
                ),
            ));
        }
    }
    let mut quiet: Option<f64> = None;
    let mut gaps = Vec::new();
    for p in &map.mix {
        if p.t > 0.4 && p.m < SILENT_LUFS && p.t < map.duration - 0.3 {
            quiet.get_or_insert(p.t);
        } else if let Some(from) = quiet.take()
            && p.t - from >= GAP_SECONDS
        {
            gaps.push((from, p.t));
        }
    }
    for (from, to) in gaps.into_iter().take(3) {
        found.push((
            round1(from),
            format!(
                "silent {}-{} s: fill it (room tone, music) or cut it out",
                num(round1(from)),
                num(round1(to))
            ),
        ));
    }
    if let Some(range) = loudness_range(&map.mix).filter(|range| *range > PHONE_LRA) {
        found.push((
            0.0,
            format!(
                "loudness range {} LU (phone speakers: {} or less): quiet parts get lost, raise them or lower the loud ones",
                num(range),
                num(PHONE_LRA)
            ),
        ));
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found
}

/// The short reply (`soundMapText`): a few lines.
pub(crate) fn sound_map_text(map: &SoundMap, scene: &str) -> String {
    let st = short_term_every(&map.mix, map.duration, 0.5);
    let loudest = st
        .iter()
        .fold((0.0, -70.0), |best, p| if p.1 > best.1 { *p } else { best });
    let mut lines = vec![format!(
        "sound {scene} {} s: short-term loudness every 0.5 s, loudest {} LUFS at {} s{}",
        num(round1(map.duration)),
        num(loudest.1),
        num(loudest.0),
        if map.mix.is_empty() {
            " (nothing is heard)"
        } else {
            ""
        }
    )];
    if !map.beats.is_empty() {
        let beats: Vec<String> = map
            .beats
            .iter()
            .map(|beat| {
                let heard = span_level(&map.mix, beat.from, beat.to, false)
                    .map_or("silent".to_string(), num);
                format!(
                    "{} {}-{} {heard}",
                    beat.name,
                    num(round1(beat.from)),
                    num(round1(beat.to))
                )
            })
            .collect();
        lines.push(format!("beats: {}", beats.join(" \u{b7} ")));
    }
    let levels = line_levels(map);
    if !levels.is_empty() {
        let shown: Vec<String> = levels
            .iter()
            .take(12)
            .map(|line| {
                let value = match line.over {
                    None => format!("{} LUFS", line.voice.map_or("silent".to_string(), num)),
                    Some(over) => format!(
                        "{}{} LU{}",
                        if over > 0.0 { "+" } else { "" },
                        num(over),
                        if over < VOICE_OVER_MUSIC {
                            " (under 6)"
                        } else {
                            ""
                        }
                    ),
                };
                format!("{} {}-{} {value}", line.layer, num(line.from), num(line.to))
            })
            .collect();
        let more = if levels.len() > 12 {
            format!(" \u{b7} and {} more", levels.len() - 12)
        } else {
            String::new()
        };
        lines.push(format!(
            "lines over music: {}{more}",
            shown.join(" \u{b7} ")
        ));
    }
    if !map.sections.is_empty() {
        let parts: Vec<String> = map
            .sections
            .iter()
            .map(|part| format!("{} {}s", part.kind, num(part.at)))
            .collect();
        lines.push(format!("song sections: {}", parts.join(", ")));
    }
    if !map.dips.is_empty() {
        let dips: Vec<String> = map
            .dips
            .iter()
            .map(|dip| {
                format!(
                    "{} {}-{} {} dB",
                    dip.layer,
                    num(dip.from),
                    num(dip.to),
                    num(dip.db)
                )
            })
            .collect();
        lines.push(format!("dips: {}", dips.join(" \u{b7} ")));
    }
    if let Some(cuts) = &map.cuts {
        let shown: Vec<String> = cuts.iter().take(40).map(|at| num(round1(*at))).collect();
        lines.push(format!(
            "cuts ({}): {}{}",
            cuts.len(),
            shown.join(" "),
            if cuts.len() > 40 { " ..." } else { "" }
        ));
    }
    let mix = mix_check(map);
    lines.push(if mix.is_empty() {
        "mix check: passed (voice over music, no clipping, no level jumps at clip edges, no silent gaps, range fits a phone)".to_string()
    } else {
        let shown: Vec<&str> = mix.iter().take(8).map(|(_, text)| text.as_str()).collect();
        let more = if mix.len() > 8 {
            format!(" \u{b7} and {} more", mix.len() - 8)
        } else {
            String::new()
        };
        format!("mix check: {}{more}", shown.join(" \u{b7} "))
    });
    let st_line: Vec<String> = st
        .iter()
        .map(|(_, v)| {
            if *v <= -70.0 {
                "-".to_string()
            } else {
                num(js_round(*v))
            }
        })
        .collect();
    lines.push(format!("st: {}", st_line.join(" ")));
    lines.join("\n")
}

const INK_BACK: [u8; 4] = [0x10, 0x11, 0x14, 255];
const INK_MIX: [u8; 4] = [255, 255, 255, 255];
const INK_MUSIC: [u8; 4] = [0x2e, 0xc4, 0xb6, 255];
const INK_REST: [u8; 4] = [0xff, 0x7a, 0x59, 255];
const INK_LINE: [u8; 4] = [0xff, 0xd2, 0x3f, 255];
const INK_DIP: [u8; 4] = [127, 183, 255, 64];
const INK_SECTION: [u8; 4] = [0x7f, 0xb7, 0xff, 255];
const INK_GRID: [u8; 4] = [0x2a, 0x2d, 0x35, 255];
const INK_TEXT: [u8; 4] = [0xb8, 0xbc, 0xc4, 255];
const INK_BEAT: [[u8; 4]; 2] = [[0x16, 0x18, 0x1d, 255], [0x1d, 0x20, 0x27, 255]];

/// The graph (`soundMapImage`): short-term loudness (-50 to -5 LUFS) of the mix, the music and the
/// rest over the beats, with each spoken line as a bar at its level labeled with its LU over the
/// music, the song sections dashed and the dips shaded.
pub(crate) fn sound_map_image(
    map: &SoundMap,
) -> Result<RgbaFrameBuffer, kino_render_gpu::RenderError> {
    let width = WIDTH as f32;
    let (left, right, top, plot, axis) = (44.0_f32, 12.0_f32, 52.0_f32, 260.0_f32, 34.0_f32);
    let mut canvas = LookCanvas::new(WIDTH, (top + plot + axis) as u32, INK_BACK)?;
    let end = map.duration.max(0.5);
    let x = |time: f64| left + (time.clamp(0.0, end) / end) as f32 * (width - left - right);
    let y = |lufs: f64| top + plot - ((lufs.clamp(-50.0, -5.0) + 50.0) / 45.0) as f32 * plot;
    // Text is drawn from its top: a label sits where the original's baseline would put it.
    let text = |canvas: &mut LookCanvas, label: &str, at_x: f32, baseline: f32| {
        canvas.draw_text(label, at_x as i32, baseline as i32 - 10, 1, INK_TEXT);
    };
    let whole = [Beat {
        from: 0.0,
        to: end,
        name: String::new(),
    }];
    let beats = if map.beats.is_empty() {
        &whole[..]
    } else {
        &map.beats[..]
    };
    for (index, beat) in beats.iter().enumerate() {
        canvas.fill_rect(
            x(beat.from),
            top,
            x(beat.to) - x(beat.from),
            plot,
            INK_BEAT[index % 2],
        );
        if !beat.name.is_empty() {
            text(&mut canvas, &beat.name, x(beat.from) + 4.0, top + 14.0);
        }
    }
    for dip in &map.dips {
        canvas.fill_rect(x(dip.from), top, x(dip.to) - x(dip.from), plot, INK_DIP);
    }
    let mut lufs = -50.0;
    while lufs <= -10.0 {
        canvas.fill_rect(left, y(lufs), width - left - right, 1.0, INK_GRID);
        text(&mut canvas, &num(lufs), 6.0, y(lufs) + 4.0);
        lufs += 10.0;
    }
    let stroke = |canvas: &mut LookCanvas, curve: Option<&Vec<Level>>, ink, line_width| {
        let points: Vec<[f32; 2]> = curve
            .into_iter()
            .flatten()
            .map(|p| {
                let value = if p.t < 3.0 && p.s <= -70.0 { p.m } else { p.s };
                [x(p.t), y(value)]
            })
            .collect();
        for pair in points.windows(2) {
            canvas.stroke_line(
                pair[0][0], pair[0][1], pair[1][0], pair[1][1], line_width, ink, None,
            );
        }
    };
    stroke(&mut canvas, map.music.as_ref(), INK_MUSIC, 1.5);
    stroke(&mut canvas, map.rest.as_ref(), INK_REST, 1.5);
    stroke(&mut canvas, Some(&map.mix), INK_MIX, 2.0);
    for line in line_levels(map) {
        let Some(voice) = line.voice else { continue };
        canvas.fill_rect(
            x(line.from),
            y(voice) - 2.0,
            (x(line.to) - x(line.from)).max(3.0),
            4.0,
            INK_LINE,
        );
        if let Some(over) = line.over {
            let label = format!("{}{}", if over > 0.0 { "+" } else { "" }, num(over));
            canvas.draw_text(
                &label,
                x(line.from) as i32,
                (y(voice) - 6.0) as i32 - 10,
                1,
                INK_LINE,
            );
        }
    }
    for part in &map.sections {
        let at = x(part.at);
        canvas.stroke_line(at, top, at, top + plot, 1.0, INK_SECTION, Some(&[3.0, 3.0]));
        canvas.draw_text(
            &part.kind,
            at as i32 + 3,
            (top + plot - 6.0) as i32 - 10,
            1,
            INK_SECTION,
        );
    }
    let tick = [0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 30.0]
        .into_iter()
        .find(|value| end / value * 100.0 <= f64::from(WIDTH))
        .unwrap_or(60.0);
    let mut time = 0.0;
    while time <= end + 1e-6 {
        canvas.fill_rect(x(time), top + plot + 4.0, 1.0, 5.0, INK_TEXT);
        let label = format!("{}s", num((time * 10.0).round() / 10.0));
        text(&mut canvas, &label, x(time) + 3.0, top + plot + 22.0);
        time += tick;
    }
    text(
        &mut canvas,
        "short-term LUFS \u{b7} white: mix \u{b7} teal: music \u{b7} orange: the rest \u{b7} yellow: lines (LU over music) \u{b7} blue: song sections, dips",
        left,
        22.0,
    );
    Ok(canvas.into_rgba())
}

/// The scene's mix (as export hears it, the master limiter off) measured every 0.1 s, or an empty
/// curve when nothing is heard (no sound layer, or every one silent). `problems` names a missing
/// or unreadable sound file.
fn measure(
    library: &MediaLibrary,
    scene: &Scene,
    cache: &DecodedClipCache,
) -> Result<Vec<Level>, String> {
    let made = scene_sound(library, scene, cache);
    if let Some(problem) = made.problems.first() {
        return Err(problem.clone());
    }
    let mut mixer = made.mixer;
    if mixer.tracks().is_empty() {
        return Ok(Vec::new());
    }
    mixer.set_limiter_enabled(false);
    let report =
        analyze_loudness(&mixer.render_all(scene.duration.max(0.1))).map_err(|e| e.to_string())?;
    let curve: Vec<Level> = report
        .curve
        .iter()
        .map(|p| Level {
            t: p.t,
            m: p.momentary_lufs.unwrap_or(-70.0).max(-70.0),
            s: p.short_term_lufs.unwrap_or(-70.0).max(-70.0),
            tp: p.true_peak_dbtp,
        })
        .collect();
    let heard = curve.iter().any(|p| p.m > -70.0 || p.s > -70.0);
    Ok(if heard { curve } else { Vec::new() })
}

/// A copy of the scene where only the layers `keep` picks are heard: the others at volume 0 with
/// their volume moves taken off.
pub(crate) fn only(scene: &Scene, keep: impl Fn(&Layer) -> bool) -> Scene {
    let mut copy = scene.clone();
    for layer in &mut copy.layers {
        if is_sound_layer(layer) && !keep(layer) {
            layer.volume = 0.0;
            layer
                .animations
                .retain(|a| kino_audio_plan::common::anim_to_volume(a).is_none());
        }
    }
    copy
}

/// What `look sound` reads before it measures: the saved facts of each layer (no decode).
struct Gathered {
    music_ids: Vec<String>,
    words: HashMap<String, Vec<(f64, f64)>>,
    sections: Vec<Section>,
}

fn gather(
    svc: &AgentService,
    doc: &Document,
    scene: &Scene,
    state: &AgentState,
    codes: &AgentCodes,
) -> Gathered {
    let brief = state.brief.as_ref();
    let mut music_ids = Vec::new();
    let mut sections = Vec::new();
    // Which audio layers are songs (a song file) and which have words (`savedSoundKinds`).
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
                .is_some_and(|t| t.has_speech());
        let music =
            kino_audio_plan::common::is_music_layer(layer, scene, song.then_some(true), has_words);
        if !music {
            continue;
        }
        music_ids.push(layer.id.clone());
        // The song's sections from its kept song shape (never a decode).
        let parts: Vec<(f64, String)> = song
            .then(|| crate::timeline_ops::saved_song_shape(&file))
            .flatten()
            .and_then(|shape| shape["sections"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|part| Some((part["at"].as_f64()?, part["kind"].as_str()?.to_string())))
            .collect();
        let name = ref_name(&layer.id, codes);
        sections.extend(
            sections_in_video(layer, &parts, scene.duration)
                .into_iter()
                .map(|(at, kind)| Section {
                    layer: name.clone(),
                    at,
                    kind,
                }),
        );
    }
    // Each speaking layer's saved transcript words in scene seconds (`spokenWordsByLayer`).
    let mut words = HashMap::new();
    for layer in &scene.layers {
        if !is_sound_layer(layer)
            || layer.src.is_empty()
            || !kino_audio_plan::common::layer_enabled(layer)
            || music_ids.contains(&layer.id)
        {
            continue;
        }
        let Some(file) = crate::audio_measure::library_file(svc, layer) else {
            continue;
        };
        if crate::timeline_ops::music_beats(&file).is_some() {
            continue;
        }
        let Some(transcript) = crate::transcripts::saved(&file, doc, brief, &layer.src, false)
        else {
            continue;
        };
        let said: Vec<(f64, f64)> =
            kino_audio_plan::speech::speech_words(scene, &[layer], &transcript)
                .into_iter()
                .filter(|w| !w.unclear)
                .map(|w| (w.start, w.end))
                .collect();
        words.insert(layer.id.clone(), said);
    }
    Gathered {
        music_ids,
        words,
        sections,
    }
}

/// The story beats the graph is banded by: the brief's spine on the video's scene, else the
/// scene's saved intents.
fn beats_of(doc: &Document, scene: &Scene, state: &AgentState) -> Vec<Beat> {
    let spine = state
        .brief
        .as_ref()
        .and_then(|brief| brief["style"]["spine"].as_array())
        .filter(|spine| !spine.is_empty());
    let on_video = crate::check_facts::video_scene(doc).is_some_and(|video| video.id == scene.id);
    let beats: Vec<Beat> = match spine.filter(|_| on_video) {
        Some(spine) => spine
            .iter()
            .enumerate()
            .map(|(index, beat)| Beat {
                from: beat["from"].as_f64().unwrap_or(f64::NAN),
                to: beat["to"].as_f64().unwrap_or(f64::NAN),
                name: beat["role"]
                    .as_str()
                    .map_or(format!("beat {}", index + 1), str::to_string),
            })
            .collect(),
        None => state.extra.get("story").map_or(Vec::new(), |story| {
            story["intents"][&scene.id]["beats"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(index, beat)| Beat {
                    from: beat["from"].as_f64().unwrap_or(f64::NAN),
                    to: beat["to"].as_f64().unwrap_or(f64::NAN),
                    name: format!("beat {}", index + 1),
                })
                .collect()
        }),
    };
    beats
        .into_iter()
        .filter(|beat| beat.from.is_finite() && beat.to.is_finite())
        .collect()
}

/// The music maps of the songs the scene plays, from their saved song shapes, each named by its
/// media record, and the song joins (`musicMapsFor`, `musicMapText`, `songJoins`, `joinsText`).
fn music_block(svc: &AgentService, scene: &Scene) -> String {
    let mut found: Vec<kino_audio_plan::MusicMap> = Vec::new();
    let mut maps: HashMap<String, kino_audio_plan::MusicMap> = HashMap::new();
    let mut seen = 0;
    for layer in &scene.layers {
        if layer.layer_type != LayerType::Audio
            || layer.src.is_empty()
            || maps.contains_key(&layer.src)
            || kino_audio_plan::common::is_effect(layer)
            || seen >= MOST_SONGS
        {
            continue;
        }
        let Some(file) = crate::audio_measure::library_file(svc, layer) else {
            continue;
        };
        seen += 1;
        let Some(map) = crate::music_maps::saved_map(&file) else {
            continue;
        };
        let mut map = (*map).clone();
        map.name = kino_store::parse_media_source(&layer.src)
            .and_then(|src| svc.media().read_record(&src.id).ok().flatten())
            .and_then(|record| record.name)
            .unwrap_or_else(|| "the song".to_string());
        maps.insert(layer.src.clone(), map.clone());
        found.push(map);
    }
    if found.is_empty() {
        return String::new();
    }
    let limit = if found.len() > 1 { 6 } else { 15 };
    let mut block: Vec<String> = found
        .iter()
        .map(|map| kino_audio_plan::music_map_text(Some(map), limit))
        .collect();
    let joins = kino_audio_plan::music::joins_text(&kino_audio_plan::song_joins(scene, &maps), 0);
    if !joins.is_empty() {
        block.push(joins);
    }
    if let Some(src) = maps
        .keys()
        .min()
        .and_then(|src| kino_store::parse_media_source(src))
    {
        block.push(whole_song_call(&src.id));
    }
    format!("\n{}", block.join("\n"))
}

/// The line that says how to map a whole song.
pub(crate) fn whole_song_call(id: &str) -> String {
    format!(
        "Whole song (tempo, parts, hits, joins): look {{mode:\"motion\", ref:\"sound\", layer:\"{id}\"}}"
    )
}

/// `look {mode:"motion", ref:"sound", layer:"<song>"}`: the map of a whole song (`song_map_text`),
/// for an imported sound (its id, src or name) or the file a layer plays, all of it and not only
/// the part the scene plays. Measured once and kept beside the file.
pub(crate) async fn look_song(
    svc: &AgentService,
    rev: u64,
    doc: &Document,
    codes: &AgentCodes,
    song: &str,
) -> Result<ToolResponse, AgentError> {
    let layer = crate::refs::RefResolver::new(doc, codes)
        .resolve(song, crate::refs::RefKind::Layer)
        .ok();
    let src = (doc.scenes.iter().flat_map(|scene| &scene.layers))
        .find(|l| Some(&l.id) == layer.as_ref())
        .map_or(song, |l| l.src.as_str());
    let id = kino_store::parse_media_source(src).map_or_else(|| src.to_string(), |s| s.id);
    let known = kino_store::is_valid_media_id(&id)
        .then(|| svc.media().read_record(&id).ok().flatten())
        .flatten();
    let record = match known {
        Some(record) => record,
        None => (svc
            .media()
            .read_all_records()
            .unwrap_or_default()
            .into_iter())
        .find(|r| {
            let name = r.name.as_deref().unwrap_or_default();
            name.eq_ignore_ascii_case(src)
                || (name.rsplit_once('.')).is_some_and(|(stem, _)| stem.eq_ignore_ascii_case(src))
        })
        .ok_or_else(|| {
            AgentError::NotFound(format!(
                "no imported sound or layer \"{song}\". Import it: project \
                     {{action:\"import\", file:\"/path/to/song.mp3\"}}, then look \
                     {{mode:\"motion\", ref:\"sound\", layer:\"<the id it answers>\"}}"
            ))
        })?,
    };
    let file = svc.media().media_path(&record.id);
    let measured = {
        let file = file.clone();
        tokio::task::spawn_blocking(move || crate::audio_measure::measure(&file, true)).await
    };
    let (beats, shape) = measured
        .map_err(|error| AgentError::Internal(format!("measuring the sound stopped: {error}")))?
        .map_err(AgentError::Internal)?;
    let shape: kino_audio_plan::music::SongShape =
        serde_json::from_value(shape.unwrap_or_default())
            .map_err(|error| AgentError::Internal(error.to_string()))?;
    let map = crate::music_maps::saved_map(&file)
        .or_else(|| kino_audio_plan::build_music_map(&shape, "the song").map(std::sync::Arc::new));
    let name = record.name.as_deref().unwrap_or("the song");
    let text = kino_audio_plan::song_map::song_map_text(name, map.as_deref(), &shape, &beats);
    Ok(ToolResponse::ok(
        json!({ "rev": rev, "media": record.id }),
        text,
    ))
}

/// When the picture changes shot, from the quality model (no render).
pub(crate) fn shot_changes(svc: &AgentService, doc: &Document, scene: &Scene) -> Vec<f64> {
    let media = StageMedia::new(svc.media());
    let mut fonts = kino_text::FontRegistry::with_bundled();
    media.register_fonts(&mut fonts, doc);
    let options = kino_quality::check_view::CheckViewOptions {
        fonts: Some(&fonts),
        fps: None,
        reuse: true,
    };
    kino_quality::check_view::create_check_view(doc, &scene.id, &options)
        .map(|view| {
            kino_quality::techniques::plate_changes(&view)
                .into_iter()
                .map(|change| change.at)
                .collect::<Vec<f64>>()
        })
        .unwrap_or_default()
}

/// `look {mode:"sound"}` and `look {mode:"motion", ref:"sound"}` (`soundLook`): the map's text and
/// graph, then the songs' music maps and joins. Reads the project, never writes it.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn look_sound(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: &Document,
    scene: &Scene,
    codes: &AgentCodes,
    state: &AgentState,
    mode: &str,
) -> Result<ToolResponse, AgentError> {
    let gathered = gather(svc, doc, scene, state, codes);
    let lines = heard_lines(scene, &gathered.words);
    let beats = beats_of(doc, scene, state);
    let dips: Vec<Dip> = scene
        .layers
        .iter()
        .filter(|layer| gathered.music_ids.contains(&layer.id))
        .flat_map(|layer| {
            let name = ref_name(&layer.id, codes);
            volume_dips(layer, scene.duration)
                .into_iter()
                .map(move |(from, to, db)| Dip {
                    layer: name.clone(),
                    from,
                    to,
                    db,
                })
        })
        .collect();
    let cuts = shot_changes(svc, doc, scene);
    let duration = scene.duration;
    let mut edges: Vec<f64> = Vec::new();
    for layer in &scene.layers {
        if !is_sound_layer(layer) || layer.src.is_empty() {
            continue;
        }
        let Some(range) = media_playback_range(layer, duration) else {
            continue;
        };
        for at in [range.start, range.end] {
            let at10 = js_round(at * 10.0) / 10.0;
            if at > 0.2 && at < duration - 0.2 && !edges.contains(&at10) {
                edges.push(at10);
            }
        }
    }
    let library = svc.media().as_ref().clone();
    let scene_owned = scene.clone();
    let music_ids = gathered.music_ids.clone();
    let line_layers: Vec<String> = {
        let mut ids: Vec<String> = Vec::new();
        for line in &lines {
            if !ids.contains(&line.layer_id) {
                ids.push(line.layer_id.clone());
            }
        }
        ids.truncate(SOUND_LINE_LAYERS);
        ids
    };
    let has_lines = !lines.is_empty();
    let measured = tokio::task::spawn_blocking(move || {
        let scene = &scene_owned;
        // One decode of each file for every way the mix is measured.
        let cache = DecodedClipCache::default_budget();
        let mix = measure(&library, scene, &cache)?;
        let has_music = !music_ids.is_empty();
        let music = has_music
            .then(|| {
                measure(
                    &library,
                    &only(scene, |l| music_ids.contains(&l.id)),
                    &cache,
                )
            })
            .transpose()?;
        let rest = (has_music && has_lines)
            .then(|| {
                measure(
                    &library,
                    &only(scene, |l| !music_ids.contains(&l.id)),
                    &cache,
                )
            })
            .transpose()?;
        let mut voices = HashMap::new();
        if has_music {
            for id in line_layers {
                let curve = measure(&library, &only(scene, |l| l.id == id), &cache)?;
                voices.insert(id, curve);
            }
        }
        Ok::<_, String>((mix, music, rest, voices))
    })
    .await
    .map_err(|e| AgentError::Internal(format!("sound worker failed: {e}")))?
    .map_err(|e| {
        let first: String = e
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect();
        AgentError::Internal(format!("The sound could not be measured: {first}"))
    })?;
    let (mix, music, rest, voices) = measured;
    let map = SoundMap {
        duration,
        mix,
        music,
        rest,
        voices,
        beats,
        lines,
        sections: gathered.sections,
        dips,
        cuts: Some(cuts),
        edges,
    };
    let scene_ref = ref_name(&scene.id, codes);
    let img = sound_map_image(&map)?;
    let path = crate::look::cache_picture(&svc.config().data_dir, project_id, mode, rev, &img)?;
    let text = format!(
        "{}{}\nimage {}",
        sound_map_text(&map, &scene_ref),
        music_block(svc, scene),
        path.display()
    );
    Ok(ToolResponse::ok(
        json!({ "rev": rev, "mode": mode, "path": path }),
        text,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(from: f64, to: f64, m: f64) -> Vec<Level> {
        let mut t = from;
        let mut out = Vec::new();
        while t <= to + 1e-9 {
            out.push(Level {
                t: round1(t),
                m,
                s: m,
                tp: None,
            });
            t += 0.1;
        }
        out
    }

    /// A line 3 LU over the music is flagged (with its layer), the text lists it under 6, and the
    /// short-term row reads the mix every 0.5 s.
    #[test]
    fn a_buried_line_is_flagged_and_listed() {
        let mut voices = HashMap::new();
        voices.insert("v".to_string(), flat(0.0, 4.0, -20.0));
        let map = SoundMap {
            duration: 4.0,
            mix: flat(0.0, 4.0, -18.0),
            music: Some(flat(0.0, 4.0, -23.0)),
            voices,
            lines: vec![Line {
                from: 1.0,
                to: 2.0,
                layer: "Voice".into(),
                layer_id: "v".into(),
            }],
            cuts: Some(vec![2.0]),
            ..SoundMap::default()
        };
        let levels = line_levels(&map);
        assert_eq!(levels[0].over, Some(3.0));
        let text = sound_map_text(&map, "s1");
        assert!(
            text.starts_with(
                "sound s1 4 s: short-term loudness every 0.5 s, loudest -18 LUFS at 0.5 s"
            ),
            "{text}"
        );
        assert!(
            text.contains("lines over music: Voice 1-2 +3 LU (under 6)"),
            "{text}"
        );
        assert!(
            text.contains("voice Voice 1-2 s only 3 LU over the music (6+): duck_audio the music"),
            "{text}"
        );
        assert!(text.contains("cuts (1): 2"), "{text}");
        assert!(
            text.ends_with("st: -18 -18 -18 -18 -18 -18 -18 -18"),
            "{text}"
        );
        let image = sound_map_image(&map).expect("graph");
        assert_eq!((image.width, image.height), (WIDTH, 346));
    }

    /// Silence over a second inside the video is a gap; nothing heard says so.
    #[test]
    fn a_silent_stretch_is_a_gap_and_no_sound_is_nothing_heard() {
        let mut mix = flat(0.0, 1.0, -20.0);
        mix.extend(flat(1.1, 2.5, -70.0));
        mix.extend(flat(2.6, 4.0, -20.0));
        let map = SoundMap {
            duration: 4.0,
            mix,
            ..SoundMap::default()
        };
        let found = mix_check(&map);
        assert!(
            found
                .iter()
                .any(|(_, text)| text.starts_with("silent 1.1-2.6 s")),
            "{found:?}"
        );
        let quiet = SoundMap {
            duration: 3.0,
            ..SoundMap::default()
        };
        assert!(sound_map_text(&quiet, "s1").contains("(nothing is heard)"));
    }
}
