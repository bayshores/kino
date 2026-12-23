//! How open the mouth in a clip is, frame by frame, for `lip_sync`.
//!
//! Where the mouth is comes from one of two places:
//! - Apple Vision's face landmarks (the kino-measure helper's lips job), where it finds a face.
//!   Vision sometimes puts the lips on the nose or an eye for a few frames, so a place far from
//!   the ones around it is dropped and filled from its neighbors.
//! - a box the agent gives, followed by the same tracker `track` uses (kino-cutout). Drawn faces
//!   often need this: Vision does not see them as faces.
//!
//! How open it is comes from the picture there: the height of the dark opening on a found face
//! (with Vision's own lip gap), or the size of the dark or red patch in a followed box. Both are
//! shares of the clip's own closed to widest, never a number to compare between clips.
//!
//! When the agent names a second with the mouth shut and one with it wide open, every frame is
//! read by how far it lies from the first picture to the second instead: that holds for beards,
//! dark shading and drawings no rule about dark patches fits.
//!
//! A finished curve is kept in `cache/mouths` by the file's size and modified time, the helper and
//! the request; the 60 newest stay.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use kino_audio_plan::lip_sync::{ClipFrames, open_shares};
use kino_platform::helpers::{CutoutEnginesInfo, MeasureHelper, MeasureJobs};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::footage_measure::{error_tail, read_frame};
use crate::track_op::{
    LOW_CONFIDENCE, cache_key, decode_command, file_box_at, file_stamp, make_track, prune,
    track_size,
};

const FORMAT: u32 = 3;
const MOST_KEPT: usize = 60;
pub(crate) const MAX_FPS: f64 = 30.0;
/// The longest stretch of a file one curve reads.
pub(crate) const MAX_SECONDS: f64 = 60.0;
/// Frames sent to the measure helper in one run.
const HELPER_RUN: usize = 24;
/// The small gray copy of the picture used to compare frames.
const LOOK: (usize, usize) = (32, 18);
/// The side of the square read around a found mouth, in face heights.
const MOUTH_SIDE: f64 = 0.42;
/// A found mouth further than this (in face heights) from the ones around it is a mistake.
const FAR: f64 = 0.18;
/// Places missing for up to this many seconds are filled from both sides.
const FILL: f64 = 0.8;
/// A patch at its smallest above this share of its largest never went away.
const NEVER_SHUT: f64 = 0.55;
/// An opening that changes less than this (a share of the face's or the box's height) is little.
const LITTLE: f64 = 0.05;
/// The side of the small color copy of the mouth that is compared with the two named frames.
const THUMB: usize = 20;
/// Two named frames closer than this (0 to 1, root mean square) look the same.
const ALIKE: f64 = 0.03;
/// Fewer found frames than this share and the face is not usable.
const LEAST_FOUND: f64 = 0.4;

/// Where to look for the mouth.
pub(crate) enum MouthPlace {
    /// The largest face Apple Vision finds.
    Face(PathBuf),
    /// A box ([x, y, w, h] as fractions of the picture) around the mouth at file second `at`.
    Box {
        rect: [f64; 4],
        at: f64,
        helper: PathBuf,
        info: Box<CutoutEnginesInfo>,
        tracks: PathBuf,
    },
}

/// File seconds the agent saw the mouth shut and wide open.
pub(crate) type Ends = Option<(f64, f64)>;

/// The stretch of a file to read: frames `first` to `first + count` at `fps`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Stretch {
    pub fps: f64,
    pub first: usize,
    pub count: usize,
}

impl Stretch {
    pub(crate) fn new(clip_fps: f64, from: f64, to: f64) -> Self {
        // A 60 fps clip is read every second frame, so its frames still land on its own.
        let mut fps = if clip_fps > 0.0 { clip_fps } else { MAX_FPS };
        while fps > MAX_FPS + 0.01 {
            fps /= 2.0;
        }
        let first = (from.max(0.0) * fps + 0.01).floor() as usize;
        let last = (to.min(from.max(0.0) + MAX_SECONDS) * fps + 0.01).floor() as usize;
        Self {
            fps,
            first,
            count: last.saturating_sub(first).max(1),
        }
    }

    pub(crate) fn second(&self, index: usize) -> f64 {
        (self.first + index) as f64 / self.fps
    }

    /// The frame shown at a file second, when it is in the stretch.
    pub(crate) fn index_at(&self, second: f64) -> Option<usize> {
        let frame = (second * self.fps + 0.05).floor();
        let index = frame - self.first as f64;
        (index >= 0.0 && (index as usize) < self.count).then_some(index as usize)
    }
}

/// A measured mouth, one entry a frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct MouthCurve {
    pub fps: f64,
    pub first: usize,
    /// 0 closed to 1 the widest this clip shows; null where the mouth was not seen.
    pub open: Vec<Option<f64>>,
    /// What was measured before it became a share: see `Read::size`.
    raw: Vec<Option<f64>>,
    /// Read by likeness to the two frames the agent named.
    named: bool,
    /// The picture part read as the mouth, [x, y, w, h] in fractions.
    pub mouths: Vec<Option<[f64; 4]>>,
    /// The small gray copies, two hex digits a cell, "zz" for a cell inside the mouth.
    looks: Vec<String>,
}

impl MouthCurve {
    pub(crate) fn stretch(&self) -> Stretch {
        Stretch {
            fps: self.fps,
            first: self.first,
            count: self.open.len(),
        }
    }

    pub(crate) fn seen(&self) -> usize {
        self.open.iter().flatten().count()
    }

    /// Why the reading of frames `first..end` may be wrong, for the receipt: the patch never goes
    /// away (a beard, a shadow), or it hardly changes (light passing over a still face).
    pub(crate) fn doubt(&self, first: usize, end: usize) -> Option<String> {
        if self.named {
            return None;
        }
        let mut seen: Vec<f64> = self.raw[first..end].iter().flatten().copied().collect();
        seen.sort_by(f64::total_cmp);
        let at = |share: f64| seen.get(((seen.len().max(1) - 1) as f64 * share).round() as usize);
        let (low, high) = (*at(0.05)?, *at(0.95)?);
        let why = if low > high * NEVER_SHUT {
            "the dark or red patch read as the mouth never goes away (a beard, a shadow and teeth do that), so open and shut may be swapped"
        } else if high - low < LITTLE {
            "the opening hardly changes in size, so light on the face may have been read as talking"
        } else {
            return None;
        };
        Some(format!(
            "UNSURE: {why}. Look at the page; if a SHUT frame is open, name one second of each kind with mouth:{{shut:<file second>, open:<file second>}}"
        ))
    }

    pub(crate) fn frames(&self) -> ClipFrames {
        let looks = self
            .looks
            .iter()
            .map(|text| {
                text.as_bytes()
                    .chunks(2)
                    .map(|cell| {
                        std::str::from_utf8(cell)
                            .ok()
                            .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                            .map_or(-1.0, |v| f32::from(v) / 255.0)
                    })
                    .collect()
            })
            .collect();
        ClipFrames {
            open: self.open.clone(),
            looks,
        }
    }
}

/// Reads the curve, or gives the kept one. Blocking: one FFmpeg at a time.
pub(crate) fn measure(
    file: &Path,
    video: (u32, u32, f64),
    stretch: Stretch,
    place: &MouthPlace,
    ends: Ends,
    cache: &Path,
    handle: &tokio::runtime::Handle,
) -> Result<MouthCurve, String> {
    let (bytes, modified) = file_stamp(file);
    let asked = match place {
        MouthPlace::Face(helper) => json!({ "face": file_stamp(helper).0 }),
        MouthPlace::Box { rect, at, info, .. } => {
            json!({ "box": rect, "at": at, "helper": info.version })
        }
    };
    let key = cache_key(&json!({
        "format": FORMAT, "file": [bytes, modified.to_string()], "asked": asked,
        "ends": ends, "fps": stretch.fps, "first": stretch.first, "count": stretch.count,
    }));
    let kept = cache.join(format!("{key}.json"));
    if let Ok(text) = std::fs::read(&kept)
        && let Ok(curve) = serde_json::from_slice::<MouthCurve>(&text)
    {
        return Ok(curve);
    }
    let size = track_size(video.0, video.1);
    let places = match place {
        MouthPlace::Face(helper) => {
            let found = faces(file, size, stretch, &MeasureHelper::new(helper), handle)?;
            let places = steady_places(&found, stretch.fps);
            let good = found.iter().flatten().count();
            if (good as f64) < LEAST_FOUND * found.len() as f64
                || places.iter().flatten().count() < 6
            {
                return Err(format!(
                    "Apple Vision found a face in {good} of {} frames read, too few to follow the mouth. Point at it: mouth:{{box:[x, y, w, h], at:<file second>}} in % of the source frame, from under the nose to the chin (look {{mode:\"source\"}} shows the frame). Drawn faces often need this.",
                    found.len()
                ));
            }
            places
        }
        MouthPlace::Box {
            rect,
            at,
            helper,
            info,
            tracks,
        } => {
            let ends = (
                stretch.second(0),
                stretch.second(stretch.count.saturating_sub(1)),
            );
            let made = make_track(
                helper,
                info,
                file,
                tracks,
                video,
                at.clamp(ends.0, ends.1),
                ends.0,
                ends.1.max(ends.0 + 0.05),
                *rect,
            )?;
            (0..stretch.count)
                .map(|i| {
                    let [_, x, y, w, h, c] = file_box_at(&made.frames, stretch.second(i));
                    (c >= LOW_CONFIDENCE).then_some(Place {
                        rect: [x, y, w, h],
                        face: None,
                    })
                })
                .collect()
        }
    };
    let named = match ends {
        Some((shut, open)) => {
            let index = |second: f64| {
                stretch.index_at(second).ok_or_else(|| {
                    format!(
                        "mouth.shut and mouth.open are file seconds inside the part that is read, {:.2} to {:.2}; {second} is not.",
                        stretch.second(0),
                        stretch.second(stretch.count)
                    )
                })
            };
            Some((index(shut)?, index(open)?))
        }
        None => None,
    };
    let (raw, looks) = read_mouths(file, size, stretch, &places, named)?;
    let open = opening(&raw).ok_or_else(|| {
        format!(
            "The mouth hardly moves in file seconds {:.2} to {:.2} ({} of {} frames seen), so there are no open and closed frames to choose from. Use a stretch where the character talks, or point at the mouth with mouth:{{box:[x, y, w, h]}}.",
            stretch.second(0),
            stretch.second(raw.len()),
            raw.iter().flatten().count(),
            raw.len()
        )
    })?;
    let round = |v: f64| (v * 1e4).round() / 1e4;
    let curve = MouthCurve {
        fps: stretch.fps,
        first: stretch.first,
        raw: raw.iter().map(|r| r.map(|r| round(r.size))).collect(),
        named: named.is_some(),
        mouths: places
            .iter()
            .take(open.len())
            .map(|p| p.as_ref().map(|p| p.rect.map(round)))
            .collect(),
        open: open.into_iter().map(|v| v.map(round)).collect(),
        looks,
    };
    if std::fs::create_dir_all(cache).is_ok()
        && let Ok(text) = serde_json::to_vec(&curve)
    {
        let temp = cache.join(format!(".{key}.tmp"));
        if std::fs::write(&temp, text).is_ok() {
            let _ = std::fs::rename(&temp, &kept);
        }
        prune(cache, MOST_KEPT);
    }
    Ok(curve)
}

/// Decodes the stretch and hands each frame (BGRA) to `each`.
fn decode(
    file: &Path,
    size: (u32, u32),
    stretch: Stretch,
    mut each: impl FnMut(usize, &[u8]) -> Result<(), String>,
) -> Result<usize, String> {
    // A quarter frame early, so rounding the seek never drops the first frame.
    let from = ((stretch.first as f64 - 0.25) / stretch.fps).max(0.0);
    let mut child = decode_command(file, from, stretch.count, stretch.fps, size)
        .arg("pipe:1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFmpeg did not start: {e}"))?;
    let tail = error_tail(&mut child);
    let mut stdout = child.stdout.take().ok_or("FFmpeg gave no picture.")?;
    let mut frame = vec![0u8; size.0 as usize * size.1 as usize * 4];
    let mut count = 0;
    let mut result = Ok(());
    while result.is_ok() && read_frame(&mut stdout, &mut frame) {
        result = each(count, &frame);
        count += 1;
    }
    drop(stdout);
    let _ = child.wait();
    let problem = tail.join().unwrap_or_default();
    result?;
    if count == 0 {
        return Err(format!("The clip could not be read there. {problem}"));
    }
    Ok(count)
}

/// Where the mouth is in one frame.
#[derive(Debug, Clone, PartialEq)]
struct Place {
    rect: [f64; 4],
    /// On a found face: the face's height as a share of `rect`'s height, and Vision's lip gap
    /// where Vision's own place was trusted.
    face: Option<(f64, Option<f64>)>,
}

/// One face as Vision gave it, in pixels: the mouth's center, the face's size and the lip gap.
#[derive(Debug, Clone, Copy)]
struct Found {
    mouth: (f64, f64),
    face: (f64, f64),
    gap: f64,
    size: (f64, f64),
}

fn numbers(value: &Value) -> Vec<f64> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_f64)
        .collect()
}

/// The face the clip is about in each frame: the one nearest the last, or the largest.
fn faces(
    file: &Path,
    size: (u32, u32),
    stretch: Stretch,
    helper: &MeasureHelper,
    handle: &tokio::runtime::Handle,
) -> Result<Vec<Option<Found>>, String> {
    let (w, h) = (f64::from(size.0), f64::from(size.1));
    let mut waiting: Vec<Vec<u8>> = Vec::new();
    let mut found: Vec<Option<Found>> = Vec::new();
    let mut send = |waiting: &mut Vec<Vec<u8>>| -> Result<(), String> {
        let frames: Vec<(MeasureJobs, &[u8])> = waiting
            .iter()
            .map(|frame| (MeasureJobs::new(MeasureJobs::LIPS), frame.as_slice()))
            .collect();
        let answers = handle
            .block_on(helper.measure_frames(size.0, size.1, &frames, None))
            .map_err(|e| format!("The face helper failed: {e}"))?;
        for index in 0..frames.len() {
            let seen: Vec<Found> = answers
                .iter()
                .find(|a| a.i == index)
                .and_then(|a| a.lips.as_ref())
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|face| {
                    let (b, m) = (numbers(&face["box"]), numbers(&face["mouth"]));
                    (b.len() == 4 && m.len() == 4 && b[3] > 0.0).then(|| Found {
                        mouth: ((m[0] + m[2] / 2.0) * w, (m[1] + m[3] / 2.0) * h),
                        face: ((b[0] + b[2] / 2.0) * w, (b[1] + b[3] / 2.0) * h),
                        gap: face["open"].as_f64().unwrap_or(0.0),
                        size: (b[2] * w, b[3] * h),
                    })
                })
                .collect();
            let last = found.iter().rev().take(12).flatten().next().copied();
            let area = |f: &Found| f.size.0 * f.size.1;
            let near = last.and_then(|last| {
                seen.iter()
                    .filter(|f| {
                        let away = (f.face.0 - last.face.0).hypot(f.face.1 - last.face.1);
                        away < last.size.1 && area(f) > area(&last) * 0.4
                    })
                    .max_by(|a, b| area(a).total_cmp(&area(b)))
                    .copied()
            });
            let largest = || {
                seen.iter()
                    .max_by(|a, b| area(a).total_cmp(&area(b)))
                    .copied()
            };
            found.push(near.or_else(largest));
        }
        waiting.clear();
        Ok(())
    };
    decode(file, size, stretch, |_, frame| {
        waiting.push(frame.to_vec());
        if waiting.len() == HELPER_RUN {
            send(&mut waiting)?;
        }
        Ok(())
    })?;
    if !waiting.is_empty() {
        send(&mut waiting)?;
    }
    // In fractions from here on, so the second pass can use any size.
    Ok(found
        .into_iter()
        .map(|f| {
            f.map(|f| Found {
                mouth: (f.mouth.0 / w, f.mouth.1 / h),
                face: (f.face.0 / w, f.face.1 / h),
                gap: f.gap,
                size: (f.size.1 / w, f.size.1 / h),
            })
        })
        .collect())
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied().unwrap_or(0.0)
}

/// The mouth's square in every frame: places far from their neighbors are dropped, and short gaps
/// filled straight between the good ones. `size` is the face height across and down.
fn steady_places(found: &[Option<Found>], fps: f64) -> Vec<Option<Place>> {
    let reach = (fps * 0.5).round() as usize;
    let good: Vec<(usize, Found)> = found
        .iter()
        .enumerate()
        .filter_map(|(i, f)| f.map(|f| (i, f)))
        .filter(|(i, f)| {
            let near = &found[i.saturating_sub(reach)..(i + reach + 1).min(found.len())];
            let middle =
                |of: fn(&Found) -> f64| median(near.iter().flatten().map(of).collect::<Vec<_>>());
            let (x, y) = (middle(|f| f.mouth.0), middle(|f| f.mouth.1));
            let across = (f.mouth.0 - x) / middle(|f| f.size.0).max(1e-6);
            let down = (f.mouth.1 - y) / middle(|f| f.size.1).max(1e-6);
            across.hypot(down) < FAR
        })
        .collect();
    (0..found.len())
        .map(|i| {
            let after = good.partition_point(|(k, _)| *k < i);
            let (b, next) = good.get(after)?;
            let (a, last) = if *b == i {
                (b, next)
            } else {
                let (a, last) = good.get(after.checked_sub(1)?)?;
                (a, last)
            };
            if (*b - *a) as f64 > fps * FILL {
                return None;
            }
            let share = if b > a {
                (i - a) as f64 / (b - a) as f64
            } else {
                0.0
            };
            let mix = |a: f64, b: f64| a + (b - a) * share;
            let (x, y) = (
                mix(last.mouth.0, next.mouth.0),
                mix(last.mouth.1, next.mouth.1),
            );
            let (w, h) = (
                mix(last.size.0, next.size.0) * MOUTH_SIDE,
                mix(last.size.1, next.size.1) * MOUTH_SIDE,
            );
            Some(Place {
                rect: [x - w / 2.0, y - h / 2.0, w, h],
                face: Some((1.0 / MOUTH_SIDE, (*b == i).then_some(next.gap))),
            })
        })
        .collect()
}

/// What one frame's mouth picture gave.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Read {
    /// The size of the dark opening.
    size: f64,
    /// Vision's lip gap, on a found face where it was trusted.
    gap: Option<f64>,
}

/// The second pass: the mouth's opening and a small gray copy of every frame.
fn read_mouths(
    file: &Path,
    size: (u32, u32),
    stretch: Stretch,
    places: &[Option<Place>],
    named: Option<(usize, usize)>,
) -> Result<(Vec<Option<Read>>, Vec<String>), String> {
    let (w, h) = (size.0 as usize, size.1 as usize);
    let (mut reads, mut looks, mut thumbs) = (Vec::new(), Vec::new(), Vec::new());
    decode(file, size, stretch, |index, frame| {
        let place = places.get(index).and_then(Option::as_ref);
        looks.push(small_look(frame, (w, h), place.map(|p| p.rect)));
        reads.push(place.and_then(|place| {
            let crop = Crop::of(frame, (w, h), place.rect)?;
            if named.is_some() {
                thumbs.resize(index + 1, None);
                thumbs[index] = Some(crop.thumb());
                return None;
            }
            Some(match place.face {
                Some((face, gap)) => Read {
                    size: crop.dark_span() / face,
                    gap,
                },
                None => Read {
                    size: crop.mouth_patch().sqrt(),
                    gap: None,
                },
            })
        }));
        Ok(())
    })?;
    if let Some((shut, open)) = named {
        thumbs.resize(reads.len(), None);
        reads = likeness(&thumbs, shut, open)?;
    }
    Ok((reads, looks))
}

/// How far each mouth lies on the way from the shut one to the open one, 0 to 1.
fn likeness(
    thumbs: &[Option<Vec<f32>>],
    shut: usize,
    open: usize,
) -> Result<Vec<Option<Read>>, String> {
    let seen = |index: usize, name: &str| {
        thumbs.get(index).and_then(Option::as_ref).ok_or_else(|| {
            format!("The mouth was not found at the second mouth.{name} names; name another one.")
        })
    };
    let (from, to) = (seen(shut, "shut")?, seen(open, "open")?);
    let way: Vec<f32> = to.iter().zip(from).map(|(b, a)| b - a).collect();
    let length: f32 = way.iter().map(|v| v * v).sum();
    if f64::from(length / way.len() as f32).sqrt() < ALIKE {
        return Err("The mouth looks the same at the two seconds mouth.shut and mouth.open name; name one where it is plainly shut and one where it is wide open.".into());
    }
    Ok(thumbs
        .iter()
        .map(|thumb| {
            let on_the_way: f32 = thumb
                .as_ref()?
                .iter()
                .zip(from)
                .zip(&way)
                .map(|((v, a), w)| (v - a) * w)
                .sum();
            Some(Read {
                size: f64::from(on_the_way / length).clamp(0.0, 1.0),
                gap: None,
            })
        })
        .collect())
}

/// The curve from the raw reads: the picture's own size of the opening, helped by Vision's gap
/// where there is one. None when neither moves.
fn opening(reads: &[Option<Read>]) -> Option<Vec<Option<f64>>> {
    let sizes: Vec<Option<f64>> = reads.iter().map(|r| r.map(|r| r.size)).collect();
    let gaps: Vec<Option<f64>> = reads.iter().map(|r| r.and_then(|r| r.gap)).collect();
    let size = open_shares(&sizes, 0.02);
    let gap = open_shares(&gaps, 0.012);
    match (size, gap) {
        (Some(size), Some(gap)) => Some(
            size.into_iter()
                .zip(gap)
                .map(|(size, gap)| match (size, gap) {
                    (Some(size), Some(gap)) => Some(size * 0.65 + gap * 0.35),
                    (size, gap) => size.or(gap),
                })
                .collect(),
        ),
        (size, gap) => size.or(gap),
    }
}

fn luma(pixel: &[u8]) -> f64 {
    0.114 * f64::from(pixel[0]) + 0.587 * f64::from(pixel[1]) + 0.299 * f64::from(pixel[2])
}

/// The picture as 32x18 gray cells, the ones over the mouth marked.
fn small_look(frame: &[u8], (w, h): (usize, usize), mouth: Option<[f64; 4]>) -> String {
    let mut text = String::with_capacity(LOOK.0 * LOOK.1 * 2);
    for row in 0..LOOK.1 {
        for column in 0..LOOK.0 {
            let (x, y) = (column as f64 / LOOK.0 as f64, row as f64 / LOOK.1 as f64);
            if mouth.is_some_and(|[mx, my, mw, mh]| {
                x + 1.0 / LOOK.0 as f64 > mx
                    && x < mx + mw
                    && y + 1.0 / LOOK.1 as f64 > my
                    && y < my + mh
            }) {
                text.push_str("zz");
                continue;
            }
            let (from_x, to_x) = (column * w / LOOK.0, (column + 1) * w / LOOK.0);
            let (from_y, to_y) = (row * h / LOOK.1, (row + 1) * h / LOOK.1);
            let (mut sum, mut count) = (0.0, 0.0f64);
            for y in (from_y..to_y).step_by(2) {
                for x in (from_x..to_x).step_by(2) {
                    let at = (y * w + x) * 4;
                    sum += luma(&frame[at..at + 4]);
                    count += 1.0;
                }
            }
            text.push_str(&format!("{:02x}", (sum / count.max(1.0)).round() as u8));
        }
    }
    text
}

/// The part of a frame the mouth is in.
struct Crop {
    width: usize,
    height: usize,
    /// B, G, R of each pixel.
    pixels: Vec<[u8; 3]>,
}

impl Crop {
    /// None when less than half of the box is inside the picture.
    fn of(frame: &[u8], (w, h): (usize, usize), [x, y, bw, bh]: [f64; 4]) -> Option<Self> {
        let clamp = |v: f64, most: usize| (v.max(0.0) * most as f64).round().min(most as f64);
        let (x0, x1) = (clamp(x, w) as usize, clamp(x + bw, w) as usize);
        let (y0, y1) = (clamp(y, h) as usize, clamp(y + bh, h) as usize);
        let whole = bw * w as f64 * bh * h as f64;
        if x1 < x0 + 8 || y1 < y0 + 8 || (((x1 - x0) * (y1 - y0)) as f64) < whole * 0.5 {
            return None;
        }
        let mut pixels = Vec::with_capacity((x1 - x0) * (y1 - y0));
        for row in y0..y1 {
            for column in x0..x1 {
                let at = (row * w + column) * 4;
                pixels.push([frame[at], frame[at + 1], frame[at + 2]]);
            }
        }
        Some(Self {
            width: x1 - x0,
            height: y1 - y0,
            pixels,
        })
    }

    /// A small color copy, as light as the skin around the mouth in every frame.
    fn thumb(&self) -> Vec<f32> {
        let mut cells = vec![0f32; THUMB * THUMB * 3];
        let mut counts = vec![0f32; THUMB * THUMB];
        for y in 0..self.height {
            for x in 0..self.width {
                let cell = (y * THUMB / self.height) * THUMB + x * THUMB / self.width;
                counts[cell] += 1.0;
                for (channel, value) in self.pixels[y * self.width + x].iter().enumerate() {
                    cells[cell * 3 + channel] += f32::from(*value);
                }
            }
        }
        for (cell, count) in cells.chunks_mut(3).zip(&counts) {
            cell.iter_mut().for_each(|v| *v /= count.max(1.0));
        }
        let mut light: Vec<f32> = cells.clone();
        light.sort_by(f32::total_cmp);
        let skin = light[light.len() * 9 / 10].max(16.0);
        cells.iter_mut().for_each(|v| *v = (*v / skin).min(1.2));
        cells
    }

    /// On a found face: how tall the dark opening nearest the middle is, as a share of the crop's
    /// height (the middle value over the central columns). Teeth inside it count as open.
    fn dark_span(&self) -> f64 {
        let (w, h) = (self.width, self.height);
        let luma: Vec<f64> = self.pixels.iter().map(|p| luma(p)).collect();
        let mut middle = Vec::new();
        for y in h / 5..h * 4 / 5 {
            middle.extend_from_slice(&luma[y * w + w / 5..y * w + w * 4 / 5]);
        }
        middle.sort_by(f64::total_cmp);
        let skin = middle
            .get(middle.len() * 7 / 10)
            .copied()
            .unwrap_or_default();
        let join = (h as f64 * 0.12).max(2.0) as usize;
        let spans: Vec<f64> = (w * 3 / 10..w * 7 / 10)
            .map(|x| {
                // Dark rows with a gap (teeth) under an eighth of the crop are one opening.
                let mut groups: Vec<(usize, usize)> = Vec::new();
                for y in h * 15 / 100..h {
                    if luma[y * w + x] >= skin * 0.5 {
                        continue;
                    }
                    match groups.last_mut() {
                        Some(group) if y - group.1 <= join => group.1 = y,
                        _ => groups.push((y, y)),
                    }
                }
                let away = |g: &(usize, usize)| {
                    let (top, bottom) = (g.0 as f64, g.1 as f64);
                    ((top + bottom) / 2.0 - h as f64 / 2.0).abs() - (bottom - top) / 2.0
                };
                groups
                    .iter()
                    .min_by(|a, b| away(a).total_cmp(&away(b)))
                    .map_or(0.0, |g| (g.1 - g.0 + 1) as f64 / h as f64)
            })
            .collect();
        median(spans)
    }

    /// In a followed box: the share of it the largest dark or red patch near the middle fills.
    /// Drawn outlines are thin, so one pass of thinning removes them.
    fn mouth_patch(&self) -> f64 {
        let (w, h) = (self.width, self.height);
        // The skin is the brighter part: a mouth wide open fills more than half of the box, and its
        // own color taken as the skin would read it as closed.
        let mut sorted: Vec<[u8; 3]> = self.pixels.clone();
        sorted.sort_by(|a, b| luma(a).total_cmp(&luma(b)));
        let skin = sorted[sorted.len() * 7 / 10].map(f64::from);
        let level = 0.114 * skin[0] + 0.587 * skin[1] + 0.299 * skin[2];
        let redness = |p: [f64; 3]| p[2] / p[1].max(1.0);
        let inside: Vec<bool> = self
            .pixels
            .iter()
            .map(|p| {
                let light = luma(p);
                let color = p.map(f64::from);
                light < level * 0.42
                    || (light < level * 0.8
                        && color[2] > 90.0
                        && color[2] > 1.9 * color[1]
                        && redness(color) > redness(skin) * 1.35)
            })
            .collect();
        let thin = ((w.min(h) as f64 * 0.015).round() as usize).max(1);
        let kept: Vec<bool> = (0..w * h)
            .map(|at| {
                let (x, y) = (at % w, at / w);
                if x < thin || y < thin || x + thin >= w || y + thin >= h {
                    return false;
                }
                (y - thin..=y + thin).all(|row| (x - thin..=x + thin).all(|c| inside[row * w + c]))
            })
            .collect();
        let mut seen = vec![false; w * h];
        let mut largest = 0usize;
        let mut queue = Vec::new();
        for start in 0..w * h {
            if !kept[start] || seen[start] {
                continue;
            }
            seen[start] = true;
            queue.push(start);
            let (mut count, mut sum_x, mut sum_y) = (0usize, 0usize, 0usize);
            while let Some(at) = queue.pop() {
                let (x, y) = (at % w, at / w);
                count += 1;
                sum_x += x;
                sum_y += y;
                // The border is never kept, so all four neighbors exist.
                for next in [at - 1, at + 1, at - w, at + w] {
                    if kept[next] && !seen[next] {
                        seen[next] = true;
                        queue.push(next);
                    }
                }
            }
            let share = |sum: usize, most: usize| sum as f64 / count as f64 / most as f64;
            let central =
                (share(sum_x, w) - 0.5).abs() < 0.36 && (share(sum_y, h) - 0.5).abs() < 0.32;
            if central {
                largest = largest.max(count);
            }
        }
        largest as f64 / (w * h) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 100x100 pink picture with a dark or red block `tall` pixels high at its middle, a thin
    /// outline across it and an eye at the top.
    fn face(tall: usize, color: [u8; 3]) -> Vec<u8> {
        let mut frame = vec![0u8; 100 * 100 * 4];
        for y in 0..100usize {
            for x in 0..100usize {
                let mouth = (30..70).contains(&x) && (50 - tall / 2..50 + tall / 2).contains(&y);
                let line = y == 80;
                let eye = (40..50).contains(&x) && y < 12;
                let pixel = if mouth {
                    color
                } else if line || eye {
                    [10, 10, 10]
                } else {
                    [140, 150, 230]
                };
                frame[(y * 100 + x) * 4..][..3].copy_from_slice(&pixel);
            }
        }
        frame
    }

    #[test]
    fn a_wider_mouth_reads_wider_on_a_found_face_and_in_a_followed_box() {
        let whole = [0.0, 0.0, 1.0, 1.0];
        let read = |tall, color| {
            let crop = Crop::of(&face(tall, color), (100, 100), whole).unwrap();
            (crop.dark_span(), crop.mouth_patch())
        };
        let (dark, red) = ([20, 20, 30], [40, 40, 200]);
        let closed = read(0, dark);
        assert_eq!(closed.1, 0.0, "an outline and an eye are not a mouth");
        assert!(closed.0 < 0.05);
        assert!(read(10, dark).0 < read(30, dark).0 && read(10, dark).1 < read(30, dark).1);
        assert!(read(30, red).1 > 0.08, "a red mouth counts");
        let tight = |tall| {
            let box_ = [0.25, 0.1, 0.5, 0.8];
            let crop = Crop::of(&face(tall, dark), (100, 100), box_).unwrap();
            crop.mouth_patch()
        };
        assert!(tight(64) > tight(30), "a mouth that fills most of the box");
        // A box mostly outside the picture is not read.
        assert!(Crop::of(&face(0, dark), (100, 100), [0.9, 0.0, 0.5, 0.5]).is_none());
    }

    #[test]
    fn two_named_frames_read_a_bearded_mouth_and_a_patch_that_never_goes_away_is_doubted() {
        // A black beard around a red mouth: the dark patch shrinks as the mouth opens.
        let bearded = |tall: usize| {
            let mut frame = face(0, [0; 3]);
            for y in 30..90usize {
                for x in 15..85usize {
                    let mouth = (30..70).contains(&x) && y.abs_diff(60) * 2 < tall;
                    let pixel = if mouth { [60, 50, 170] } else { [20, 15, 25] };
                    frame[(y * 100 + x) * 4..][..3].copy_from_slice(&pixel);
                }
            }
            Crop::of(&frame, (100, 100), [0.0, 0.0, 1.0, 1.0]).unwrap()
        };
        let talls = [0, 40, 20, 40, 10, 0];
        let raw: Vec<Option<f64>> = talls
            .iter()
            .map(|t| Some(bearded(*t).mouth_patch().sqrt()))
            .collect();
        let thumbs: Vec<_> = talls.iter().map(|t| Some(bearded(*t).thumb())).collect();
        let sizes: Vec<f64> = likeness(&thumbs, 0, 1)
            .unwrap()
            .iter()
            .map(|r| r.unwrap().size)
            .collect();
        assert!(sizes[0] < 0.01 && sizes[3] > 0.99 && sizes[5] < 0.01);
        assert!(sizes[4] < sizes[2] && sizes[2] < sizes[3], "{sizes:?}");
        assert!(
            likeness(&thumbs, 0, 5)
                .unwrap_err()
                .contains("looks the same")
        );

        let curve = |raw: Vec<Option<f64>>, named| MouthCurve {
            fps: 24.0,
            first: 0,
            open: raw.clone(),
            mouths: vec![None; raw.len()],
            looks: Vec::new(),
            raw,
            named,
        };
        let doubt =
            |raw: &[f64]| curve(raw.iter().map(|v| Some(*v)).collect(), false).doubt(0, raw.len());
        let never = curve(raw.clone(), false).doubt(0, 6);
        assert!(never.is_some_and(|d| d.contains("never goes away")));
        assert_eq!(curve(raw, true).doubt(0, 6), None);
        assert!(doubt(&[0.01, 0.04, 0.02]).is_some_and(|d| d.contains("hardly changes")));
        assert_eq!(doubt(&[0.0, 0.2, 0.05, 0.15]), None);
    }

    #[test]
    fn a_mouth_found_in_the_wrong_place_is_filled_from_its_neighbors() {
        let at = |x: f64| {
            Some(Found {
                mouth: (x, 0.5),
                face: (0.5, 0.4),
                gap: 0.05,
                size: (0.2, 0.4),
            })
        };
        let mut found = vec![at(0.5); 20];
        found[7] = at(0.8);
        found[8] = None;
        found.extend(vec![None; 30]);
        let places = steady_places(&found, 24.0);
        let filled = places[7].as_ref().unwrap();
        assert!((filled.rect[0] + filled.rect[2] / 2.0 - 0.5).abs() < 1e-9);
        assert_eq!(filled.face.unwrap().1, None, "its lip gap is not trusted");
        assert!(places[8].is_some() && places[25].is_none());
        // 60 fps is read every second frame, and a file second finds its frame.
        let stretch = Stretch::new(60.0, 1.0, 3.0);
        assert_eq!((stretch.fps, stretch.first, stretch.count), (30.0, 30, 60));
        assert_eq!(stretch.index_at(2.0), Some(30));
        assert_eq!(stretch.index_at(0.9), None);
    }
}
