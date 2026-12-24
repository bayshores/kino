//! A whole song as text, for an agent that cannot hear it: the music map's parts, then the energy
//! every 4 bars, the drops, the loudest hits, the quiet parts, the stops, and the bar lines where
//! two pieces of the song join best.

use std::fmt::Write as _;

use crate::beats::{BeatAnalysis, CONFIDENT, bar_index_at};
use crate::music::{MusicMap, SongShape, music_map_text};

const HITS: usize = 8;
const HITS_APART: f64 = 4.0;
const DROPS: usize = 6;
const QUIET: usize = 6;
const QUIET_BARS: usize = 2;
/// A quiet bar is this much under the song's loud bars (energy 0-100).
const QUIET_UNDER: u8 = 25;
const JOINS: usize = 6;
/// A join skips at least this many bars.
const JOIN_BARS: usize = 8;
const JOIN_ENERGY: u8 = 12;
const JOIN_CHORDS: f64 = 0.8;
const ENERGY_BARS: usize = 4;
const ENERGY_NUMBERS: usize = 64;

/// Leave the song at bar line `leave` and enter it again at `enter`, in song seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SongJoinPlace {
    pub leave: f64,
    pub enter: f64,
    /// How alike the chords on both sides are, 0 to 1.
    pub chords: f64,
}

/// How alike two chords are, 0 to 1; none for silence.
pub(crate) fn alike(a: &[f64; 12], b: &[f64; 12]) -> Option<f64> {
    let dot = |x: &[f64; 12], y: &[f64; 12]| x.iter().zip(y).map(|(x, y)| x * y).sum::<f64>();
    let size = (dot(a, a) * dot(b, b)).sqrt();
    (size > 0.0).then(|| dot(a, b) / size)
}

/// The phrase starts where the song can skip ahead unheard: what plays after the join has the
/// chords and energy of what would have played, and so has the bar before it.
pub fn join_places(map: &MusicMap) -> Vec<SongJoinPlace> {
    let Some(chroma) = &map.chroma else {
        return Vec::new();
    };
    let bars = map.lines.len().min(map.energy.len()).min(chroma.len());
    let starts: Vec<usize> = (1..bars).filter(|bar| bar % 4 == map.phrase.four).collect();
    let mut found: Vec<(f64, usize, usize, f64)> = Vec::new();
    for (index, &leave) in starts.iter().enumerate() {
        for &enter in starts[index + 1..]
            .iter()
            .filter(|&&b| b >= leave + JOIN_BARS)
        {
            let gap = |back: usize| map.energy[leave - back].abs_diff(map.energy[enter - back]);
            let step = gap(0).max(gap(1));
            let (Some(after), Some(before)) = (
                alike(&chroma[leave], &chroma[enter]),
                alike(&chroma[leave - 1], &chroma[enter - 1]),
            ) else {
                continue;
            };
            let chords = after.min(before);
            if step <= JOIN_ENERGY && chords >= JOIN_CHORDS {
                found.push((chords - f64::from(step) / 100.0, leave, enter, chords));
            }
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    let mut kept: Vec<(usize, usize, f64)> = Vec::new();
    for (_, leave, enter, chords) in found {
        // Each place once, and each length once, so the list offers different cuts.
        if kept.len() < JOINS
            && !(kept.iter()).any(|&(l, e, _)| l == leave || e == enter || e - l == enter - leave)
        {
            kept.push((leave, enter, chords));
        }
    }
    kept.sort_by_key(|&(leave, enter, _)| (leave, enter));
    kept.into_iter()
        .map(|(leave, enter, chords)| SongJoinPlace {
            leave: map.lines[leave],
            enter: map.lines[enter],
            chords,
        })
        .collect()
}

/// The loudest hits, in song order, at least [`HITS_APART`] seconds apart.
fn loudest_hits(beats: &BeatAnalysis) -> Vec<f64> {
    let mut hits: Vec<(f64, f64, f64)> = beats
        .onsets
        .iter()
        .map(|hit| (hit.weight.unwrap_or(hit.strength), hit.strength, hit.time))
        .collect();
    hits.sort_by(|a, b| (b.0.total_cmp(&a.0)).then(b.1.total_cmp(&a.1)));
    let mut kept: Vec<f64> = Vec::new();
    for (_, _, at) in hits {
        if kept.len() < HITS && kept.iter().all(|k| (k - at).abs() >= HITS_APART) {
            kept.push(at);
        }
    }
    kept.sort_by(f64::total_cmp);
    kept
}

/// Runs of quiet bars as (from, to) seconds.
fn quiet_parts(map: &MusicMap) -> Vec<(f64, f64)> {
    let bars = map.lines.len().min(map.energy.len());
    let mut sorted = map.energy[..bars].to_vec();
    sorted.sort_unstable();
    let loud = sorted.get(bars * 3 / 4).copied().unwrap_or(0);
    let end_of = |bar: usize| map.lines.get(bar).copied().unwrap_or(map.seconds);
    let mut runs = Vec::new();
    let mut from = None;
    for bar in 0..=bars {
        let quiet = bar < bars && map.energy[bar].saturating_add(QUIET_UNDER) <= loud;
        match (quiet, from) {
            (true, None) => from = Some(bar),
            (false, Some(start)) => {
                if bar - start >= QUIET_BARS {
                    runs.push((map.lines[start], end_of(bar)));
                }
                from = None;
            }
            _ => {}
        }
    }
    runs
}

fn times(list: impl IntoIterator<Item = f64>) -> String {
    let list: Vec<String> = list.into_iter().map(|at| format!("{at:.2}")).collect();
    list.join(", ")
}

/// The whole song in under 1,500 tokens. `map` is none for a song without a steady beat: then the
/// sections and hits are all there is.
pub fn song_map_text(
    name: &str,
    map: Option<&MusicMap>,
    shape: &SongShape,
    beats: &BeatAnalysis,
) -> String {
    let mut text = match map {
        Some(map) => {
            let named = MusicMap {
                name: name.to_string(),
                ..map.clone()
            };
            music_map_text(Some(&named), 0)
        }
        None => format!(
            "music {name}: {:.1} s, no steady beat, so no bars and no joins",
            shape.seconds.unwrap_or(beats.duration)
        ),
    };
    if let (Some(map), Some(first), Some(bpm)) = (map, beats.beats.first(), beats.bpm) {
        let sure = if beats.confidence < CONFIDENT {
            " (unsure: hits are off this grid)"
        } else {
            ""
        };
        let _ = write!(
            text,
            "\ntempo {bpm:.1} BPM{sure}, a beat every {:.3} s from {first:.2} s; 4 beats a bar is \
             assumed, first bar line at {:.2} s",
            60.0 / bpm,
            map.lines.first().copied().unwrap_or(*first).max(0.0)
        );
        let every = (map.energy.len().div_ceil(ENERGY_NUMBERS * ENERGY_BARS)).max(1) * ENERGY_BARS;
        let energy: Vec<String> = (map.energy.chunks(every))
            .map(|bars| {
                let sum: usize = bars.iter().map(|&e| usize::from(e)).sum();
                (sum / bars.len()).to_string()
            })
            .collect();
        let _ = write!(text, "\nenergy every {every} bars: {}", energy.join(" "));
    }
    let mut line = |label: &str, value: String| {
        if !value.is_empty() {
            let _ = write!(text, "\n{label}: {value}");
        }
    };
    let drops = shape.sections.iter().filter(|part| part.kind == "drop");
    line("drops at", times(drops.take(DROPS).map(|part| part.at)));
    line("loudest hits at", times(loudest_hits(beats)));
    if let Some(map) = map {
        let quiet = quiet_parts(map);
        let shown: Vec<String> = (quiet.iter().take(QUIET))
            .map(|(from, to)| format!("{:.1}-{to:.1}", from.max(0.0)))
            .collect();
        line("quiet parts", shown.join(", "));
    }
    let stops = shape.seams.iter().filter(|seam| seam.kind == "dropout");
    line(
        "the sound stops at",
        times(stops.take(QUIET).map(|seam| seam.at)),
    );
    if let Some(map) = map {
        let joins: Vec<String> = join_places(map)
            .iter()
            .map(|join| {
                let bars =
                    bar_index_at(&map.lines, join.enter) - bar_index_at(&map.lines, join.leave);
                format!(
                    "{:.2} > {:.2} (skips {bars} bars, {:.1} s)",
                    join.leave,
                    join.enter,
                    join.enter - join.leave
                )
            })
            .collect();
        line(
            "joins on the beat (play to the first time, go on from the second: same chords and energy)",
            joins.join("; "),
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{analyze_beats, build_music_map, song_shape::song_shape};

    const RATE: f64 = 22_050.0;

    /// Parts of (bars, full band?): kick on every beat, snare on 2 and 4, hats on eighths and a
    /// bass over a pad on a 4-bar chord round; a part without the band is the pad alone.
    fn song(bpm: f64, parts: &[(usize, bool)]) -> Vec<f32> {
        let beat = 60.0 / bpm;
        let bars: Vec<bool> = (parts.iter())
            .flat_map(|&(bars, full)| std::iter::repeat_n(full, bars))
            .collect();
        let count = (bars.len() as f64 * 4.0 * beat * RATE) as usize;
        let mut noise = 7_u64;
        (0..count)
            .map(|i| {
                let t = i as f64 / RATE;
                let step = (t / (beat / 2.0)) as usize;
                let bar = (step / 8).min(bars.len() - 1);
                let root = [110.0, 87.31, 130.81, 98.0][bar % 4];
                let tone = |hz: f64| (std::f64::consts::TAU * hz * t).sin();
                let pad = tone(root * 2.0) + tone(root * 2.5) + tone(root * 3.0);
                if !bars[bar] {
                    return (0.03 * pad) as f32;
                }
                noise = noise
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                let hiss = (noise >> 33) as f64 / f64::from(1_u32 << 31) * 2.0 - 1.0;
                let since = t - step as f64 * beat / 2.0;
                let mut out = 0.05 * pad + 0.12 * tone(root) + 0.08 * hiss * (-since * 90.0).exp();
                if step.is_multiple_of(2) {
                    let hz = 50.0 * since - (-since * 40.0).exp() * 2.5;
                    out += 0.5 * (-since * 18.0).exp() * (std::f64::consts::TAU * hz).sin();
                }
                if step % 4 == 2 {
                    out += 0.3 * hiss * (-since * 25.0).exp();
                }
                out as f32
            })
            .collect()
    }

    #[test]
    fn a_whole_song_is_mapped_at_its_real_tempo() {
        for (bpm, parts) in [
            (90.0, [(4, false), (8, true), (4, false), (8, true)]),
            (128.0, [(8, false), (8, true), (4, false), (12, true)]),
            (174.0, [(8, false), (16, true), (8, false), (16, true)]),
        ] {
            let samples = song(bpm, &parts);
            let beats = analyze_beats(&samples, RATE);
            let found = beats.bpm.expect("a tempo");
            assert!((found - bpm).abs() < 0.5, "{bpm} BPM read as {found}");
            let shape: SongShape =
                serde_json::from_value(song_shape(&samples, RATE, Some(&beats))).expect("a shape");
            let map = build_music_map(&shape, "the song").expect("a map");
            let text = song_map_text("Test", Some(&map), &shape, &beats);
            let bar = 240.0 / bpm;
            let drop = parts[0].0 as f64 * bar;
            assert!(
                shape
                    .sections
                    .iter()
                    .any(|s| s.kind == "drop" && (s.at - drop).abs() < 0.15),
                "{bpm}: the band comes in at {drop}\n{text}"
            );
            let quiet = (parts[0].0 + parts[1].0) as f64 * bar;
            assert!(
                (quiet_parts(&map).iter()).any(|(from, _)| (from - quiet).abs() < bar),
                "{bpm}: quiet from {quiet}\n{text}"
            );
            for join in join_places(&map) {
                // The chord round is 4 bars long, so a clean join skips whole rounds.
                let rounds = (join.enter - join.leave) / (4.0 * bar);
                assert!((rounds - rounds.round()).abs() < 0.02, "{join:?}");
            }
            assert!(!join_places(&map).is_empty(), "{text}");
            assert!(text.len() < 4_500, "{} characters", text.len());
        }
    }
}
