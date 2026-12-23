//! How often a film shows a really different picture, measured the same way in the edit and in its
//! references, and `look {mode:"versus", from, to}`: a stretch of the edit running beside a
//! stretch of a reference, 6 tiles a second.
//!
//! A new picture is a small gray frame (32x18, 12 a second) far from every picture of the last
//! 2 s, so a cut, a big new layer, a flash of light on everything or a fast move across a scene
//! count, and a strobe that goes back to the same picture does not.

use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use kino_render_gpu::FfmpegPipeConfig;
use kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer;
use kino_render_gpu::look::LookCanvas;
use kino_schema::{Document, Scene};
use serde_json::{Value, json};

use crate::ref_purpose::{Purpose, has_footage};
use crate::references::{RefRecord, read_record, resolve_saved_id, saved_refs, scene_at};
use crate::stage_media::StageMedia;
use crate::types::{AgentError, ToolResponse};

/// Frames read each second, of the edit and of a reference.
pub(crate) const PER_SECOND: f64 = 12.0;
pub(crate) const SMALL: (usize, usize) = (32, 18);
/// How far a frame's gray values are on average (of 255) from another picture.
const FAR: u32 = 24;
/// Pictures seen this many frames ago or less are not new when they come back.
const REMEMBERED: usize = 24;
/// The edit is read up to here (s).
const MOST_SECONDS: f64 = 180.0;
/// Seconds of each stretch the answer counts on its own.
const STRETCH: f64 = 6.0;
/// The running view: its longest stretch, its tiles a second and their size.
const MOST_RUNNING: f64 = 8.0;
const TILES_A_SECOND: f64 = 6.0;
const TILES_A_ROW: usize = 12;
const TILE: (u32, u32) = (160, 90);
const LABEL: u32 = 20;
/// Edits whose pace is kept, by project and revision.
const KEPT: usize = 16;

/// Finds the new pictures among small gray frames pushed in order.
#[derive(Default)]
pub(crate) struct Pictures {
    count: usize,
    seen: VecDeque<(usize, Vec<u8>)>,
    times: Vec<f64>,
}

impl Pictures {
    pub(crate) fn push(&mut self, gray: &[u8]) {
        let now = self.count;
        self.count += 1;
        while self.seen.len() > 1 && self.seen[0].0 + REMEMBERED < now {
            self.seen.pop_front();
        }
        let far = |kept: &[u8]| -> u32 {
            let sum: u32 = (kept.iter().zip(gray))
                .map(|(a, b)| u32::from(a.abs_diff(*b)))
                .sum();
            sum / gray.len().max(1) as u32
        };
        let near = (self.seen.iter().enumerate())
            .map(|(i, (_, kept))| (far(kept), i))
            .min();
        match near {
            Some((off, i)) if off < FAR => {
                // Still on screen, or back: it stays known, and the newest is kept last.
                if let Some((_, kept)) = self.seen.remove(i) {
                    self.seen.push_back((now, kept));
                }
            }
            near => {
                if near.is_some() {
                    self.times.push(now as f64 / PER_SECOND);
                }
                self.seen.push_back((now, gray.to_vec()));
            }
        }
    }

    pub(crate) fn times(self) -> Vec<f64> {
        (self.times.iter())
            .map(|t| (t * 100.0).round() / 100.0)
            .collect()
    }
}

/// The stretch to see beside a reference next: from, to, and `ref` with its time.
pub(crate) type Next = (f64, f64, String);

/// One film's new pictures.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Pace {
    pub name: String,
    pub times: Vec<f64>,
    pub seconds: f64,
}

impl Pace {
    fn between(&self, from: f64, to: f64) -> f64 {
        let inside = self.times.iter().filter(|t| **t >= from && **t < to);
        inside.count() as f64 / (to - from).max(0.1)
    }

    /// The start of its stretch of `long` seconds with the most new pictures.
    fn busiest(&self, long: f64) -> f64 {
        let last = (self.seconds - long).max(0.0);
        (0..=(last * 2.0) as usize)
            .map(|i| i as f64 / 2.0)
            .max_by(|a, b| {
                let count = |from: f64| self.between(from, from + long);
                // The first of equal ones.
                count(*a).total_cmp(&count(*b)).then(b.total_cmp(a))
            })
            .unwrap_or(0.0)
    }

    /// New pictures a second in each stretch: (start, end, how many).
    fn stretches(&self) -> Vec<(f64, f64, f64)> {
        let count = (self.seconds / STRETCH).round().max(1.0) as usize;
        let long = self.seconds / count as f64;
        (0..count)
            .map(|i| (i as f64 * long, (i + 1) as f64 * long))
            .map(|(from, to)| (from, to, self.between(from, to)))
            .collect()
    }
}

/// The lines plain `look versus` says: every film's new pictures a second, stretch by stretch,
/// and the edit's stretch that is furthest under the references at the same place.
pub(crate) fn pace_lines(mine: &Pace, theirs: &[Pace]) -> (Vec<String>, Option<Next>) {
    if theirs.is_empty() || mine.seconds < 1.0 {
        return (Vec::new(), None);
    }
    let said = |one: &Pace| {
        let row: Vec<String> = (one.stretches().iter())
            .map(|(_, _, rate)| format!("{rate:.1}"))
            .collect();
        format!(
            "{} {:.1} ({})",
            one.name,
            one.between(0.0, one.seconds),
            row.join(" ")
        )
    };
    let all: Vec<String> = std::iter::once(mine).chain(theirs).map(said).collect();
    let mut lines = vec![format!(
        "new pictures a second, whole film (each {STRETCH} s or so): {}. A picture is new when the whole frame looks different from the last 2 s: a cut, a new place, a big layer, a change of light, a jump in size.",
        all.join(" · ")
    )];
    // The reference with the most new pictures at the same share of its length.
    let there = |from: f64, to: f64| {
        (theirs.iter())
            .map(|one| {
                let scale = one.seconds / mine.seconds;
                (
                    one.between(from * scale, to * scale),
                    from * scale,
                    &one.name,
                )
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))
    };
    let gap = (mine.stretches().into_iter())
        .filter_map(|(from, to, rate)| Some((from, to, rate, there(from, to)?)))
        .filter(|(_, _, rate, there)| there.0 >= 1.0 && *rate * 2.0 <= there.0)
        .max_by(|a, b| (a.3.0 - a.2).total_cmp(&(b.3.0 - b.2)));
    let next = gap.map(|(from, to, rate, (fast, at, name))| {
        let one = format!("{name}@{at:.0}");
        lines.push(format!(
            "furthest apart: yours from {from:.0} to {to:.0} s has {rate:.1} a second, {name} at that place {fast:.1}. See both run: look {{mode:\"versus\", from:{from:.0}, to:{to:.0}, ref:\"{one}\"}}. A slow stretch the story wants is fine."
        ));
        (from.round(), to.round(), one)
    });
    (lines, next)
}

/// A reference's new pictures: kept with its record, or read once from its file.
fn of_reference(data_dir: &Path, id: &str, name: &str) -> Option<Pace> {
    let mut record = read_record(data_dir, id)?;
    let seconds = record.duration;
    if seconds < 1.0 {
        return None;
    }
    if record.pictures.is_none() {
        let file = record.file.clone().filter(|f| Path::new(f).is_file())?;
        let mut pictures = Pictures::default();
        let (w, h) = SMALL;
        let filter = format!("fps={PER_SECOND},scale={w}:{h}:flags=area,format=gray");
        read_frames(&file, (0.0, seconds), &filter, "gray", w * h, |frame| {
            pictures.push(frame);
        });
        record.pictures = Some(pictures.times());
        let _ = crate::references::write_record(data_dir, &record);
    }
    Some(Pace {
        name: name.to_string(),
        times: record.pictures?,
        seconds,
    })
}

/// Frames of a file as raw pixels, in order.
fn read_frames(
    file: &str,
    (from, seconds): (f64, f64),
    filter: &str,
    format: &str,
    bytes: usize,
    mut take: impl FnMut(&[u8]),
) {
    let mut cmd = Command::new(FfmpegPipeConfig::default().ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", "-v", "error"])
        .args(["-ss", &format!("{from:.3}"), "-t", &format!("{seconds:.3}")])
        .args(["-i", file, "-map", "0:V:0", "-an", "-sn", "-dn"])
        .args(["-vf", filter, "-f", "rawvideo", "-pix_fmt", format, "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::audio_peaks::lower_priority(&mut cmd);
    let Ok(mut child) = cmd.spawn() else {
        return;
    };
    let mut frame = vec![0u8; bytes];
    if let Some(mut out) = child.stdout.take() {
        while out.read_exact(&mut frame).is_ok() {
            take(&frame);
        }
    }
    let _ = child.wait();
}

/// The video's times drawn at one size, each in the scene it falls in.
fn draw_times(
    media: &StageMedia,
    doc: &Document,
    times: &[f64],
    edge: u32,
) -> Result<Vec<RgbaFrameBuffer>, AgentError> {
    let scenes: Vec<&Scene> = doc.scenes.iter().filter(|s| !s.is_component).collect();
    let mut out = Vec::with_capacity(times.len());
    for (index, scene) in scenes.iter().enumerate() {
        let wanted: Vec<(f64, u32)> = (times.iter())
            .map(|at| scene_at(&scenes, *at))
            .filter(|(one, _)| *one == index)
            .map(|(_, t)| (t.min(scene.duration - 0.01).max(0.0), edge))
            .collect();
        if !wanted.is_empty() {
            out.extend(crate::look::render_sized(media, doc, scene, &wanted)?);
        }
    }
    Ok(out)
}

/// The frame as small gray, each cell the average of what it covers.
fn small_gray(frame: &RgbaFrameBuffer) -> Vec<u8> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let (cols, rows) = SMALL;
    let mut out = Vec::with_capacity(cols * rows);
    for row in 0..rows {
        let (top, bottom) = (row * h / rows, ((row + 1) * h).div_ceil(rows).min(h));
        for col in 0..cols {
            let (left, right) = (col * w / cols, ((col + 1) * w).div_ceil(cols).min(w));
            let (mut sum, mut count) = (0u32, 0u32);
            for y in top..bottom {
                for px in frame.data[(y * w + left) * 4..(y * w + right) * 4]
                    .as_chunks::<4>()
                    .0
                {
                    sum += (u32::from(px[0]) * 54 + u32::from(px[1]) * 183 + u32::from(px[2]) * 19)
                        >> 8;
                    count += 1;
                }
            }
            out.push((sum / count.max(1)) as u8);
        }
    }
    out
}

/// The edit's new pictures, drawn small; the last [`KEPT`] revisions are kept.
fn of_edit(media: &StageMedia, doc: &Document, pid: &str, rev: u64) -> Result<Pace, AgentError> {
    static PACES: Mutex<Vec<(String, u64, Pace)>> = Mutex::new(Vec::new());
    if let Ok(kept) = PACES.lock()
        && let Some((.., pace)) = kept.iter().find(|(id, at, _)| id == pid && *at == rev)
    {
        return Ok(pace.clone());
    }
    let seconds = length(doc).min(MOST_SECONDS);
    let times: Vec<f64> = (0..(seconds * PER_SECOND) as usize)
        .map(|i| i as f64 / PER_SECOND)
        .collect();
    let mut pictures = Pictures::default();
    for frame in draw_times(media, doc, &times, 64)? {
        pictures.push(&small_gray(&frame));
    }
    let pace = Pace {
        name: "yours".to_string(),
        times: pictures.times(),
        seconds,
    };
    if let Ok(mut kept) = PACES.lock() {
        if kept.len() >= KEPT {
            kept.remove(0);
        }
        kept.push((pid.to_string(), rev, pace.clone()));
    }
    Ok(pace)
}

fn length(doc: &Document) -> f64 {
    (doc.scenes.iter())
        .filter(|s| !s.is_component)
        .map(|s| s.duration)
        .sum()
}

/// The pace lines of plain `look versus`, and the stretch to look at next.
pub(crate) fn versus_pace(
    media: &StageMedia,
    data_dir: &Path,
    doc: &Document,
    (pid, rev): (&str, u64),
    refs: &[(String, String)],
) -> Result<(Vec<String>, Option<Next>), AgentError> {
    let theirs: Vec<Pace> = (refs.iter())
        .filter_map(|(id, name)| of_reference(data_dir, id, name))
        .collect();
    if theirs.is_empty() {
        return Ok((Vec::new(), None));
    }
    Ok(pace_lines(&of_edit(media, doc, pid, rev)?, &theirs))
}

/// The start of a stretch as long as `long` that stays inside `seconds`.
fn inside(from: f64, long: f64, seconds: f64) -> f64 {
    from.min(seconds - long).max(0.0)
}

/// `look {mode:"versus", from, to, ref?}`: that stretch of the edit running beside the reference,
/// rows of 2 s, yours over theirs. `ref:"<key>@12"` starts theirs at 12 s, else at its busiest
/// stretch.
pub(crate) async fn look_running(
    look: crate::references::VersusLook<'_>,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let saved = saved_refs(look.state);
    let total = length(&look.doc);
    let number = |key: &str| input[key].as_f64().filter(|v| v.is_finite());
    let from = number("from")
        .unwrap_or(0.0)
        .clamp(0.0, (total - 0.5).max(0.0));
    let to = number("to").unwrap_or(from + STRETCH);
    let long = (to - from).clamp(0.5, MOST_RUNNING).min(total - from);
    let asked = input["ref"].as_str().map(str::trim).unwrap_or("");
    let (key, at) = match asked.split_once('@') {
        Some((key, at)) => (key, at.trim_end_matches('s').parse::<f64>().ok()),
        None => (asked, None),
    };
    let data_dir = look.svc.config().data_dir.clone();
    let has_file =
        |record: &RefRecord| (record.file.as_deref()).is_some_and(|file| Path::new(file).is_file());
    let ids: Vec<String> = if key.is_empty() {
        // One saved for its pacing first.
        let footage = has_footage(&look.doc);
        let mut ids = saved.saved.clone();
        ids.sort_by_key(|id| !Purpose::saved(look.state, id, footage).pacing);
        ids
    } else {
        // A key, an id, or the name the answers use.
        let named = |id: &&String| {
            let record = read_record(&data_dir, id);
            crate::references::ref_name(record.as_ref(), &saved, id) == key
        };
        let named = saved.saved.iter().find(named).cloned();
        vec![named.unwrap_or_else(|| resolve_saved_id(&saved, key))]
    };
    let found = (ids.iter()).find_map(|id| read_record(&data_dir, id).filter(has_file));
    let Some(record) = found else {
        return Err(AgentError::InvalidInput(
            "versus from/to runs beside a saved reference whose video kino still has, and there is none: save it again (library {topic:\"inspire\", name:\"save yt:<id>\", take:\"<what this edit takes>\"}), or leave from and to out to compare still moments.".to_string(),
        ));
    };
    let name = crate::references::ref_name(Some(&record), &saved, &record.id);
    let seconds = record.duration;
    let (pid, rev, doc) = (look.project_id.to_string(), look.rev, Arc::clone(&look.doc));
    let media = StageMedia::new(look.svc.media());
    let job_name = name.clone();
    let made = tokio::task::spawn_blocking(move || -> Result<_, AgentError> {
        let other = of_reference(&data_dir, &record.id, &job_name);
        let busiest = || other.as_ref().map_or(0.0, |pace| pace.busiest(long));
        let theirs_from = inside(at.unwrap_or_else(busiest), long, seconds);
        let count = ((long * TILES_A_SECOND).round() as usize).max(1);
        let times: Vec<f64> = (0..count)
            .map(|i| from + i as f64 / TILES_A_SECOND)
            .collect();
        let mine = draw_times(&media, &doc, &times, TILE.0)?;
        let (w, h) = TILE;
        let filter = format!(
            "fps={TILES_A_SECOND},scale={w}:{h}:force_original_aspect_ratio=decrease:flags=area,pad={w}:{h}:-1:-1,format=rgba"
        );
        let mut theirs = Vec::new();
        let file = record.file.clone().unwrap_or_default();
        read_frames(
            &file,
            (theirs_from, long),
            &filter,
            "rgba",
            (w * h * 4) as usize,
            |frame| {
                theirs.push(RgbaFrameBuffer {
                    width: w,
                    height: h,
                    data: frame.to_vec(),
                });
            },
        );
        let image = running_image(&mine, &theirs, (from, theirs_from), &job_name)?;
        let path = crate::look::cache_picture(&data_dir, &pid, "versus-running", rev, &image)?;
        let ours = of_edit(&media, &doc, &pid, rev)?;
        Ok((path, ours, other, theirs_from))
    })
    .await
    .map_err(|e| AgentError::Internal(format!("versus worker failed: {e}")))??;
    let (path, ours, other, theirs_from) = made;
    let said = |pace: &Pace, from: f64| {
        let new: Vec<f64> = (pace.times.iter().copied())
            .filter(|t| *t >= from && *t < from + long)
            .collect();
        let at: Vec<String> = new.iter().map(|t| format!("{t:.2}")).collect();
        format!(
            "{} {from:.1} to {:.1} s: {:.1} new pictures a second{}{}.",
            pace.name,
            from + long,
            new.len() as f64 / long,
            if at.is_empty() { "" } else { ", at " },
            at.join(" ")
        )
    };
    let mut lines = vec![format!(
        "versus rev {rev}, running: rows of 2 s, 6 tiles a second, yours over {name}."
    )];
    lines.push(said(&ours, from));
    lines.extend(other.as_ref().map(|pace| said(pace, theirs_from)));
    lines.push(format!(
        "At each of theirs, name what became new (a cut, another size of the same subject, a layer, the light, the place) and what stays from the picture before. Theirs is {}; ref:\"{name}@<seconds>\" starts it elsewhere.",
        if at.is_some() { "where you asked" } else { "at its busiest" }
    ));
    lines.push(format!("image {}", path.display()));
    Ok(ToolResponse::ok(
        json!({
            "mode": "versus", "rev": rev, "path": path, "from": from, "to": from + long,
            "ref": other.as_ref().map(|_| &name), "refFrom": theirs_from,
            "newPictures": { "yours": ours.between(from, from + long),
                "theirs": other.map(|pace| pace.between(theirs_from, theirs_from + long)) },
        }),
        lines.join("\n"),
    ))
}

fn running_image(
    mine: &[RgbaFrameBuffer],
    theirs: &[RgbaFrameBuffer],
    starts: (f64, f64),
    name: &str,
) -> Result<RgbaFrameBuffer, AgentError> {
    let rows = mine.len().max(theirs.len()).div_ceil(TILES_A_ROW).max(1);
    let row_h = TILE.1 + LABEL;
    let width = TILE.0 * TILES_A_ROW as u32;
    let mut canvas = LookCanvas::new(width, rows as u32 * row_h * 2, [18, 18, 18, 255])?;
    for row in 0..rows {
        let after = row as f64 * TILES_A_ROW as f64 / TILES_A_SECOND;
        for (side, (who, start, frames)) in [("yours", starts.0, mine), (name, starts.1, theirs)]
            .iter()
            .enumerate()
        {
            let y = ((row * 2 + side) as u32 * row_h) as i32;
            let label = format!("{who} {:.1}s", start + after);
            canvas.draw_text(&label, 4, y + 4, 2, [230, 230, 230, 255]);
            let tiles = frames.iter().skip(row * TILES_A_ROW).take(TILES_A_ROW);
            for (col, frame) in tiles.enumerate() {
                // Fitted into the tile: an upright film stays upright.
                let fit = (f64::from(TILE.0) / f64::from(frame.width))
                    .min(f64::from(TILE.1) / f64::from(frame.height));
                let w = (f64::from(frame.width) * fit) as u32;
                let h = (f64::from(frame.height) * fit) as u32;
                let x = col as u32 * TILE.0 + (TILE.0 - w) / 2;
                let top = y + (LABEL + (TILE.1 - h) / 2) as i32;
                canvas.draw_rgba(frame, None, x as i32, top, w, h)?;
            }
        }
    }
    Ok(canvas.into_rgba())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_picture_is_far_from_the_last_two_seconds_and_a_strobe_is_not_new() {
        let gray = |v: u8| vec![v; SMALL.0 * SMALL.1];
        let count = |values: &[u8]| {
            let mut pictures = Pictures::default();
            values.iter().for_each(|v| pictures.push(&gray(*v)));
            pictures.times()
        };
        // Held, a small change, then another picture half a second in.
        assert_eq!(count(&[10, 10, 20, 10, 10, 10, 90, 90]), [0.5]);
        // White flashes on a dark picture: the flash is one new picture, once.
        assert_eq!(count(&[10, 250, 10, 250, 10, 250]).len(), 1);
        // The same picture after more than 2 s of another one is new again.
        let mut long = vec![10];
        long.extend([250; 30]);
        long.push(10);
        assert_eq!(count(&long).len(), 2);
    }

    #[test]
    fn the_stretch_furthest_under_the_reference_is_named() {
        let pace = |name: &str, times: Vec<f64>| Pace {
            name: name.to_string(),
            times,
            seconds: 12.0,
        };
        let busy = pace("push", (0..48).map(|i| f64::from(i) * 0.25).collect());
        let mine = pace("yours", (0..24).map(|i| f64::from(i) * 0.25).collect());
        let (lines, next) = pace_lines(&mine, std::slice::from_ref(&busy));
        assert!(
            lines[0].contains("yours 2.0 (4.0 0.0) · push 4.0 (4.0 4.0)"),
            "{lines:?}"
        );
        assert_eq!(next, Some((6.0, 12.0, "push@6".to_string())));
        assert_eq!(mine.busiest(3.0), 0.0);
        assert_eq!(pace_lines(&busy, &[mine]).1, None);
    }
}
