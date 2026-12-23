//! `look {mode:"audio", from?, to?, layer?}`: the sound as a picture, for an agent that cannot
//! hear it. The scene's frames along the top, under them every pitch of the mix over the same
//! seconds (low at the bottom, louder is brighter), then one row for each layer that sounds.
//! What the picture shows is also said in words: sharp starts, the cuts nothing starts on, the
//! weight of lows, middle and highs, and the quiet stretches.

use kino_audio::DecodedClipCache;
use kino_audio_plan::beats::fft;
use kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer;
use kino_render_gpu::look::LookCanvas;
use kino_schema::{Document, Scene};
use kino_store::{AgentCodes, MediaLibrary};
use serde_json::{Value, json};

use crate::refs::{RefKind, RefResolver, ref_name};
use crate::sound_map::only;
use crate::stage_media::{StageMedia, scene_sound};
use crate::types::ToolResponse;
use crate::{AgentError, AgentService};

const WIDTH: u32 = 1600;
/// Names stand left of the pictures.
const LEFT: u32 = 200;
const RIGHT: u32 = 16;
const TILES: usize = 10;
const PITCH_ROWS: u32 = 260;
const LANE: u32 = 34;
/// Layers on one page.
const MOST_LANES: usize = 16;
const LOWEST: f64 = 30.0;
const HIGHEST: f64 = 16_000.0;
/// A sound this near a cut (s) is heard as on it.
const ON_THE_CUT: f64 = 0.08;
const INK: [u8; 4] = [0xf2, 0xf2, 0xf2, 0xff];
const LINE: [u8; 4] = [0xff, 0xff, 0xff, 0x55];
const LEVEL: [u8; 4] = [0x5a, 0xb4, 0xdc, 0xff];

/// The samples of a stretch as a render mixes them, both sides together.
fn heard(
    library: &MediaLibrary,
    scene: &Scene,
    cache: &DecodedClipCache,
    (from, to): (f64, f64),
) -> Result<Vec<f32>, String> {
    let mut made = scene_sound(library, scene, cache);
    if let Some(problem) = made.problems.first() {
        return Err(format!("{problem:?}"));
    }
    if made.mixer.tracks().is_empty() {
        return Ok(Vec::new());
    }
    let sound = made.mixer.render_range(from, to - from);
    let both = sound.left.iter().zip(&sound.right);
    Ok(both.map(|(l, r)| (l + r) * 0.5).collect())
}

/// How strong each pitch is around sample `at`, in dB, from `size` samples.
fn pitches(samples: &[f32], at: usize, size: usize) -> Vec<f64> {
    let mut re = vec![0.0; size];
    let mut im = vec![0.0; size];
    let first = at as isize - size as isize / 2;
    for (i, slot) in re.iter_mut().enumerate() {
        let turn = std::f64::consts::TAU * i as f64 / size as f64;
        let index = first + i as isize;
        let sample = usize::try_from(index).ok().and_then(|n| samples.get(n));
        *slot = f64::from(sample.copied().unwrap_or(0.0)) * (0.5 - 0.5 * turn.cos());
    }
    fft(&mut re, &mut im);
    (re.iter().zip(&im).take(size / 2))
        .map(|(re, im)| 20.0 * (re.hypot(*im) * 4.0 / size as f64).max(1e-6).log10())
        .collect()
}

/// The pitch at a row of the picture, 0 at the top.
fn row_pitch(row: f64, rows: u32) -> f64 {
    LOWEST * (HIGHEST / LOWEST).powf(1.0 - row / f64::from(rows))
}

/// The mix as `columns` x `rows` levels in dB, row by row from the highest pitch. Long windows
/// tell low notes apart and short ones keep a click narrow, so lows and highs use their own.
fn pitch_map(samples: &[f32], rate: f64, columns: usize, rows: u32) -> Vec<f64> {
    let mut map = vec![-120.0; columns * rows as usize];
    for column in 0..columns {
        let at = (column as f64 + 0.5) / columns as f64 * samples.len() as f64;
        let long = pitches(samples, at as usize, 8192);
        let short = pitches(samples, at as usize, 1024);
        for row in 0..rows {
            let (high, low) = (
                row_pitch(f64::from(row), rows),
                row_pitch(f64::from(row) + 1.0, rows),
            );
            let bins = if high < 500.0 { &long } else { &short };
            let bin = rate / (bins.len() * 2) as f64;
            let first = ((low / bin).round() as usize).min(bins.len() - 1);
            let last = ((high / bin).round() as usize).clamp(first, bins.len() - 1);
            let level = bins[first..=last].iter().copied().fold(-120.0, f64::max);
            // Highs carry less power than lows that sound as loud: 3 dB an octave evens them.
            let evened = level + 3.0 * (high / 1000.0).log2().clamp(-3.0, 4.0);
            map[row as usize * columns + column] = evened;
        }
    }
    map
}

/// Black through blue to white.
fn ink(level: f64) -> [u8; 4] {
    const STOPS: [[f64; 3]; 4] = [
        [13.0, 14.0, 18.0],
        [28.0, 48.0, 120.0],
        [66.0, 168.0, 208.0],
        [255.0, 255.0, 255.0],
    ];
    let share = ((level + 78.0) / 66.0).clamp(0.0, 1.0) * 3.0;
    let stop = (share as usize).min(2);
    let part = share - stop as f64;
    let mix = |i: usize| (STOPS[stop][i] + (STOPS[stop + 1][i] - STOPS[stop][i]) * part) as u8;
    [mix(0), mix(1), mix(2), 0xff]
}

fn db(samples: &[f32]) -> f64 {
    let power = samples
        .iter()
        .map(|v| f64::from(*v) * f64::from(*v))
        .sum::<f64>()
        / samples.len().max(1) as f64;
    10.0 * power.max(1e-9).log10()
}

fn seconds(times: &[f64]) -> String {
    let words: Vec<String> = (times.iter().take(16))
        .map(|t| format!("{}", (t * 100.0).round() / 100.0))
        .collect();
    let more = times.len().saturating_sub(16);
    let more = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    format!("{} s{more}", words.join(", "))
}

/// The start nearest each cut: the cuts nothing starts on.
fn silent_cuts(cuts: &[f64], starts: &[f64]) -> Vec<f64> {
    (cuts.iter().copied())
        .filter(|cut| !starts.iter().any(|s| (s - cut).abs() <= ON_THE_CUT))
        .collect()
}

/// Stretches of 0.4 s or more under -50 dB.
fn quiet(samples: &[f32], rate: f64, from: f64) -> Vec<String> {
    let step = (rate / 20.0) as usize;
    let mut out = Vec::new();
    let mut began: Option<usize> = None;
    let count = samples.len().div_ceil(step.max(1));
    for i in 0..=count {
        let still = i < count && db(&samples[i * step..samples.len().min((i + 1) * step)]) < -50.0;
        match (still, began) {
            (true, None) => began = Some(i),
            (false, Some(first)) => {
                if i - first >= 8 {
                    let at = |i: usize| ((from + i as f64 / 20.0) * 100.0).round() / 100.0;
                    out.push(format!("{}-{} s", at(first), at(i)));
                }
                began = None;
            }
            _ => {}
        }
    }
    out.truncate(6);
    out
}

/// How loud the lows, the middle and the highs are (dB), by the power in each.
fn weight(samples: &[f32], rate: f64) -> [f64; 3] {
    let mut power = [0.0_f64; 3];
    let mut windows = 0.0_f64;
    for at in (2048..samples.len().max(2049)).step_by(4096) {
        windows += 1.0;
        for (i, level) in pitches(samples, at, 4096).iter().enumerate().skip(1) {
            let hz = i as f64 * rate / 4096.0;
            let part = usize::from(hz >= 150.0) + usize::from(hz >= 4000.0);
            power[part] += 10f64.powf(level / 10.0);
        }
    }
    // A sine's power is half its height squared; the window spreads it over 1.5 bins.
    power.map(|p| 10.0 * (p / windows.max(1.0) / 3.0).max(1e-9).log10())
}

struct Lane {
    name: String,
    samples: Vec<f32>,
}

struct Sheet {
    span: (f64, f64),
    rate: f64,
    mix: Vec<f32>,
    lanes: Vec<Lane>,
    starts: Vec<(f64, f32)>,
    cuts: Vec<f64>,
    frames: Vec<RgbaFrameBuffer>,
}

fn draw(sheet: &Sheet) -> Result<RgbaFrameBuffer, AgentError> {
    let (from, to) = sheet.span;
    let plot = WIDTH - LEFT - RIGHT;
    let slot = plot / TILES as u32;
    let frame = sheet
        .frames
        .first()
        .map_or((16, 9), |f| (f.width, f.height));
    let tile_h = (slot * frame.1 / frame.0.max(1)).clamp(20, 150);
    let tile_w = (tile_h * frame.0 / frame.1.max(1)).min(slot);
    let top = tile_h + 26;
    let lanes_top = top + PITCH_ROWS + 10;
    let height = lanes_top + LANE * sheet.lanes.len() as u32 + 26;
    let mut canvas = LookCanvas::dark(WIDTH, height)?;
    let x = |t: f64| LEFT as f32 + ((t - from) / (to - from)) as f32 * plot as f32;

    for (i, frame) in sheet.frames.iter().enumerate() {
        let left = LEFT + slot * i as u32 + (slot - tile_w) / 2;
        canvas.draw_rgba(frame, None, left as i32, 4, tile_w - 2, tile_h)?;
    }
    let map = pitch_map(&sheet.mix, sheet.rate, plot as usize, PITCH_ROWS);
    let pixels = map.iter().flat_map(|level| ink(*level)).collect();
    let picture = RgbaFrameBuffer::new(plot, PITCH_ROWS, pixels)?;
    canvas.draw_rgba(&picture, None, LEFT as i32, top as i32, plot, PITCH_ROWS)?;
    for (hz, name) in [(100.0, "100 Hz"), (1000.0, "1 kHz"), (8000.0, "8 kHz")] {
        let share = 1.0 - f64::ln(hz / LOWEST) / f64::ln(HIGHEST / LOWEST);
        let y = top as f32 + (share * f64::from(PITCH_ROWS)) as f32;
        canvas.stroke_line(LEFT as f32 - 8.0, y, LEFT as f32, y, 2.0, INK, None);
        let wide = LookCanvas::measure_text(name, 2);
        canvas.draw_text(name, (LEFT - 14 - wide) as i32, y as i32 - 7, 2, INK);
    }
    for (at, strength) in &sheet.starts {
        let (x, tall) = (x(*at), 4.0 + 12.0 * strength.clamp(0.0, 1.0));
        let foot = top as f32 - 2.0;
        canvas.stroke_line(x, foot - tall, x, foot, 2.0, INK, None);
    }
    for (i, lane) in sheet.lanes.iter().enumerate() {
        let middle = (lanes_top + LANE * i as u32 + LANE / 2) as f32;
        let name: String = lane.name.chars().take(15).collect();
        canvas.draw_text(&name, 8, middle as i32 - 7, 2, INK);
        for column in 0..plot as usize {
            let at = |c: usize| c * lane.samples.len() / plot as usize;
            let part = &lane.samples[at(column)..at(column + 1)];
            let half =
                ((db(part) + 45.0) / 45.0).clamp(0.0, 1.0) as f32 * (LANE as f32 / 2.0 - 2.0);
            if half > 0.0 {
                let left = (LEFT as usize + column) as f32;
                canvas.fill_rect(left, middle - half, 1.0, half * 2.0, LEVEL);
            }
        }
    }
    let foot = (height - 24) as f32;
    for cut in &sheet.cuts {
        canvas.stroke_line(x(*cut), top as f32, x(*cut), foot, 1.0, LINE, None);
    }
    let step = [0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0]
        .into_iter()
        .find(|step| (to - from) / step <= 16.0)
        .unwrap_or(60.0);
    let mut tick = (from / step).ceil();
    while tick * step <= to {
        let at = tick * step;
        let word = format!("{}", (at * 10.0).round() / 10.0);
        let most = (WIDTH - LookCanvas::measure_text(&word, 2) - 2) as f32;
        canvas.stroke_line(x(at), foot, x(at), foot + 4.0, 2.0, INK, None);
        canvas.draw_text(&word, x(at).min(most) as i32, foot as i32 + 7, 2, INK);
        tick += 1.0;
    }
    Ok(canvas.into_rgba())
}

fn words(sheet: &Sheet) -> String {
    let starts: Vec<f64> = sheet.starts.iter().map(|(at, _)| *at).collect();
    let mut lines = vec![if starts.is_empty() {
        "no sharp starts".to_string()
    } else {
        format!("{} sharp starts: {}", starts.len(), seconds(&starts))
    }];
    let silent = silent_cuts(&sheet.cuts, &starts);
    if !silent.is_empty() {
        let (count, all) = (silent.len(), sheet.cuts.len());
        lines.push(format!(
            "nothing starts on {count} of {all} cuts: {} (right where the sound should run on)",
            seconds(&silent)
        ));
    }
    let [low, middle, high] = weight(&sheet.mix, sheet.rate).map(f64::round);
    lines.push(format!(
        "under 150 Hz {low} dB, 150 to 4000 Hz {middle} dB, above {high} dB"
    ));
    let quiet = quiet(&sheet.mix, sheet.rate, sheet.span.0);
    if !quiet.is_empty() {
        lines.push(format!("quiet (under -50 dB): {}", quiet.join(", ")));
    }
    lines.join("\n")
}

/// Which page of layers is drawn, and lines that name the layers that are not on it.
fn lane_page(names: &[String], silent: &[String], asked: Option<u64>) -> (usize, Vec<String>) {
    let pages = names.len().div_ceil(MOST_LANES).max(1);
    let page = (asked.unwrap_or(1) as usize).clamp(1, pages);
    let mut lines = Vec::new();
    if pages > 1 {
        let first = (page - 1) * MOST_LANES;
        let last = names.len().min(first + MOST_LANES);
        let next = page % pages + 1;
        let rest = names[..first].iter().chain(&names[last..]);
        lines.push(format!(
            "layers {} to {last} of {} are drawn; look {{mode:\"audio\", page:{next}}} draws more. Not on this page: {}",
            first + 1,
            names.len(),
            rest.map(String::as_str).collect::<Vec<_>>().join(", ")
        ));
    }
    if !silent.is_empty() {
        lines.push(format!("no sound in these seconds: {}", silent.join(", ")));
    }
    (page, lines)
}

/// Draws the sheet, and says in words what it shows.
pub(crate) async fn look_audio(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: &Document,
    scene: &Scene,
    codes: &AgentCodes,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let span = crate::review::stretch(input, scene)?.unwrap_or((0.0, scene.duration.max(0.1)));
    let asked = (input["layer"].as_str())
        .map(|name| RefResolver::new(doc, codes).resolve(name, RefKind::Layer))
        .transpose()
        .map_err(|e| AgentError::NotFound(e.message))?;
    let sounding = |id: &str| asked.as_ref().is_none_or(|one| one == id);
    let lanes: Vec<(String, String)> = (scene.layers.iter())
        .filter(|l| l.visible && crate::sound_map::is_sound_layer(l) && sounding(&l.id))
        .map(|l| (l.id.clone(), l.name.clone()))
        .collect();
    let cuts: Vec<f64> = (crate::sound_map::shot_changes(svc, doc, scene).into_iter())
        .filter(|at| *at > span.0 && *at < span.1)
        .collect();
    let media = StageMedia::new(svc.media());
    let library = svc.media().as_ref().clone();
    let (doc, copy) = (doc.clone(), scene.clone());
    let (mut sheet, silent) = tokio::task::spawn_blocking(move || {
        let scene = &copy;
        let cache = DecodedClipCache::default_budget();
        let bad = |e: String| AgentError::Internal(format!("the sound could not be read: {e}"));
        let mix = match &asked {
            Some(id) => heard(&library, &only(scene, |l| l.id == *id), &cache, span),
            None => heard(&library, scene, &cache, span),
        }
        .map_err(bad)?;
        let rate = mix.len() as f64 / (span.1 - span.0);
        let mut rows = Vec::new();
        let mut silent = Vec::new();
        for (id, name) in lanes {
            let samples = heard(&library, &only(scene, |l| l.id == id), &cache, span);
            let samples = samples.map_err(bad)?;
            // A clip with no sound of its own, or none in these seconds, has nothing to draw.
            if samples.iter().any(|v| v.abs() > 0.0005) {
                rows.push(Lane { name, samples });
            } else {
                silent.push(name);
            }
        }
        let half: Vec<f32> = mix
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[a, b]| (a + b) * 0.5)
            .collect();
        let starts = if half.is_empty() {
            Vec::new()
        } else {
            crate::sound_code::sharp_starts(&half, (rate / 2.0).round() as usize)
        };
        let times: Vec<f64> = (0..TILES)
            .map(|i| span.0 + (span.1 - span.0) * (i as f64 + 0.5) / TILES as f64)
            .collect();
        let (frames, ..) = crate::look::render_times(&media, &doc, scene, &times, 240, false)?;
        let sheet = Sheet {
            span,
            rate,
            mix,
            lanes: rows,
            starts: (starts.into_iter())
                .map(|(tick, weight)| (span.0 + tick as f64 / 100.0, weight))
                .collect(),
            cuts,
            frames,
        };
        Ok::<_, AgentError>((sheet, silent))
    })
    .await
    .map_err(|e| AgentError::Internal(format!("the sound worker failed: {e}")))??;
    let head = format!(
        "sound {} {}-{} s rev {rev}: frames, then every pitch of {} (30 Hz to 16 kHz, louder is brighter; marks above are sharp starts, thin lines are cuts), then each layer's level",
        ref_name(&scene.id, codes),
        (span.0 * 100.0).round() / 100.0,
        (span.1 * 100.0).round() / 100.0,
        if input["layer"].is_null() {
            "the mix"
        } else {
            "that layer"
        },
    );
    if sheet.mix.is_empty() {
        return Ok(ToolResponse::ok(
            json!({ "mode": "audio", "rev": rev, "layers": 0 }),
            "nothing sounds here: no layer with sound plays in these seconds",
        ));
    }
    let layers = sheet.lanes.len();
    let names: Vec<String> = sheet.lanes.iter().map(|lane| lane.name.clone()).collect();
    let (page, left_out) = lane_page(&names, &silent, input["page"].as_u64());
    let first = (page - 1) * MOST_LANES;
    sheet.lanes = (sheet.lanes.into_iter())
        .skip(first)
        .take(MOST_LANES)
        .collect();
    let image = draw(&sheet)?;
    let dir = &svc.config().data_dir;
    let path = crate::look::cache_picture(dir, project_id, "audio", rev, &image)?;
    let mut text = format!("{head}\n{}", words(&sheet));
    for line in left_out {
        text.push('\n');
        text.push_str(&line);
    }
    let starts: Vec<f64> = sheet.starts.iter().map(|(at, _)| *at).collect();
    Ok(ToolResponse::ok(
        json!({ "mode": "audio", "rev": rev, "path": path, "layers": layers, "starts": starts, "cuts": sheet.cuts }),
        text,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_shows_at_its_pitch_and_time_and_the_words_say_the_rest() {
        // One second of silence, then one second of 1 kHz.
        let rate = 48_000.0;
        let tone = |i: usize| (std::f64::consts::TAU * 1000.0 * i as f64 / rate).sin() as f32 * 0.5;
        let samples: Vec<f32> = (0..96_000)
            .map(|i| if i < 48_000 { 0.0 } else { tone(i) })
            .collect();
        let map = pitch_map(&samples, rate, 100, 90);
        let loudest = |column: usize| {
            let level = |row: usize| map[row * 100 + column];
            (0..90)
                .max_by(|a, b| level(*a).total_cmp(&level(*b)))
                .unwrap()
        };
        let pitch = row_pitch(loudest(75) as f64 + 0.5, 90);
        assert!((900.0..1100.0).contains(&pitch), "{pitch}");
        assert!(map[loudest(75) * 100 + 25] < -70.0);
        assert_eq!(quiet(&samples, rate, 3.0), ["3-4 s"]);
        let [low, middle, high] = weight(&samples[48_000..], rate);
        assert!((middle + 9.0).abs() < 1.0, "{low} {middle} {high}");
        assert!(low < -50.0 && high < -50.0, "{low} {high}");
        assert_eq!(silent_cuts(&[1.0, 2.0], &[1.05, 2.2]), [2.0]);
    }

    #[test]
    fn every_layer_is_drawn_on_some_page_and_the_others_are_named() {
        let names: Vec<String> = (1..=18).map(|i| format!("hit {i}")).collect();
        assert_eq!(lane_page(&names[..12], &[], None), (1, Vec::new()));
        let (page, lines) = lane_page(&names, &["pad".into()], None);
        assert_eq!(page, 1);
        assert_eq!(
            lines,
            [
                "layers 1 to 16 of 18 are drawn; look {mode:\"audio\", page:2} draws more. Not on this page: hit 17, hit 18",
                "no sound in these seconds: pad"
            ]
        );
        assert!(lane_page(&names, &[], Some(2)).1[0].starts_with("layers 17 to 18 of 18"));
    }
}
