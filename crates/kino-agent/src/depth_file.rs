//! How far away everything in a clip is, frame by frame: the file `depth {layer}` writes and the
//! renderer reads (`StageMedia::depth_map`).
//!
//! One file holds one stretch of one media file: `<data>/cache/clip-depth/<key>-<first>-<last>.depth`
//! (the key is the media file's id, size and modified time; first and last are its frame numbers).
//! Frames come first, each packed on its own so any one can be read alone, then a JSON note about
//! them, its length and MAGIC. All files together stay under DEPTH_BYTES; the oldest go first.

use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use kino_render_gpu::ExternalDepthFrame;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::file_cache::{cache_key, file_stamp};

const FORMAT: u32 = 1;
const MAGIC: &[u8; 4] = b"KDP1";
/// All depth files together: about 80 KB a frame, so some 7 minutes of clips at 30 a second.
const DEPTH_BYTES: u64 = 1024 * 1024 * 1024;
/// Nearness is kept as whole steps between these two (the model's own 0..1, moved a little where
/// one shot was lined up over time).
const LOW: f32 = -1.0;
const HIGH: f32 = 3.0;
const STEPS: f32 = 8191.0;
/// A moment this many seconds outside a stretch still shows its first or last frame.
const SLACK_SECONDS: f64 = 0.5;

/// From frame `start` of the stretch on: the nearness that counts as far (1) and as near (0).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Shot {
    pub start: usize,
    pub far: f32,
    pub near: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Note {
    pub width: usize,
    pub height: usize,
    /// The media file's own frame rate (0 for a picture), its first frame here, and how many of its
    /// frames there are to one of these.
    pub fps: f64,
    pub first: u64,
    pub step: u64,
    /// The media file's width and height.
    pub picture: [u32; 2],
    pub shots: Vec<Shot>,
    /// Where each frame starts, and where the last one ends.
    pub offsets: Vec<u64>,
}

pub struct DepthClip {
    pub note: Note,
    file: File,
}

pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("cache").join("clip-depth")
}

fn key_of(id: &str, media: &Path) -> String {
    let (bytes, modified) = file_stamp(media);
    cache_key(&json!({ "format": FORMAT, "id": id, "file": [bytes, modified.to_string()] }))
}

/// The stretches kept of one media file: first and last frame number, and the path.
pub fn stretches(data_dir: &Path, id: &str, media: &Path) -> Vec<(u64, u64, PathBuf)> {
    let prefix = format!("{}-", key_of(id, media));
    let Ok(entries) = std::fs::read_dir(folder(data_dir)) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            let (first, last) = name
                .strip_prefix(&prefix)?
                .strip_suffix(".depth")?
                .split_once('-')?;
            Some((first.parse().ok()?, last.parse().ok()?, entry.path()))
        })
        .collect()
}

/// One frame as bytes: each value as its difference from what its neighbors say, then deflated.
fn pack(values: &[f32], width: usize) -> std::io::Result<Vec<u8>> {
    let whole: Vec<i32> = values
        .iter()
        .map(|v| {
            let v = if v.is_finite() { *v } else { 0.0 };
            ((v.clamp(LOW, HIGH) - LOW) / (HIGH - LOW) * STEPS).round() as i32
        })
        .collect();
    let (mut low, mut high) = (Vec::new(), Vec::new());
    low.reserve(whole.len());
    high.reserve(whole.len());
    for (at, value) in whole.iter().enumerate() {
        let off = value - guess(&whole, at, width);
        let folded = ((off << 1) ^ (off >> 31)) as u16;
        low.push(folded as u8);
        high.push((folded >> 8) as u8);
    }
    let mut out = ZlibEncoder::new(Vec::new(), Compression::fast());
    out.write_all(&low)?;
    out.write_all(&high)?;
    out.finish()
}

/// What the pixels to the left, above and above left say the value at `at` is.
fn guess(whole: &[i32], at: usize, width: usize) -> i32 {
    let (x, y) = (at % width, at / width);
    match (x, y) {
        (0, 0) => 0,
        (_, 0) => whole[at - 1],
        (0, _) => whole[at - width],
        _ => {
            let (left, up, corner) = (whole[at - 1], whole[at - width], whole[at - width - 1]);
            (left + up - corner).clamp(left.min(up), left.max(up))
        }
    }
}

fn unpack(bytes: &[u8], width: usize, count: usize) -> std::io::Result<Vec<f32>> {
    let mut planes = vec![0_u8; count * 2];
    ZlibDecoder::new(bytes).read_exact(&mut planes)?;
    let mut whole = vec![0_i32; count];
    for at in 0..count {
        let folded = i32::from(planes[at]) | (i32::from(planes[count + at]) << 8);
        whole[at] = guess(&whole, at, width) + ((folded >> 1) ^ -(folded & 1));
    }
    Ok(whole
        .into_iter()
        .map(|v| LOW + v as f32 / STEPS * (HIGH - LOW))
        .collect())
}

/// Writes one stretch frame by frame; nothing is kept until `finish`.
pub struct Writer {
    partial: PathBuf,
    file: std::io::BufWriter<File>,
    note: Note,
}

impl Writer {
    pub fn new(data_dir: &Path, note: Note) -> std::io::Result<Self> {
        let folder = folder(data_dir);
        std::fs::create_dir_all(&folder)?;
        let partial = folder.join(format!(".{}.part", uuid::Uuid::new_v4()));
        Ok(Self {
            file: std::io::BufWriter::new(File::create(&partial)?),
            note: Note {
                offsets: vec![0],
                ..note
            },
            partial,
        })
    }

    pub fn push(&mut self, nearness: &[f32]) -> std::io::Result<()> {
        let bytes = pack(nearness, self.note.width)?;
        self.file.write_all(&bytes)?;
        let end = self.note.offsets.last().copied().unwrap_or(0) + bytes.len() as u64;
        self.note.offsets.push(end);
        Ok(())
    }

    /// Puts the file in place, takes away the stretches it covers and the oldest past the limit.
    pub fn finish(
        mut self,
        data_dir: &Path,
        (id, media): (&str, &Path),
        shots: Vec<Shot>,
    ) -> std::io::Result<()> {
        self.note.shots = shots;
        let note = serde_json::to_vec(&self.note)?;
        self.file.write_all(&note)?;
        self.file.write_all(&(note.len() as u32).to_le_bytes())?;
        self.file.write_all(MAGIC)?;
        self.file.flush()?;
        let first = self.note.first;
        let last = first + (self.note.offsets.len() as u64 - 2) * self.note.step;
        let covered = stretches(data_dir, id, media);
        let name = format!("{}-{first}-{last}.depth", key_of(id, media));
        let target = folder(data_dir).join(name);
        kino_store::atomic::move_into_place(&self.partial, &target)?;
        for (a, b, path) in covered {
            if a >= first && b <= last && path != target {
                let _ = std::fs::remove_file(path);
            }
        }
        trim(&folder(data_dir), &target);
        Ok(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.partial);
    }
}

fn trim(folder: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let entries: Vec<_> = entries.flatten().collect();
    // What a stopped run left behind: no run takes an hour.
    for entry in &entries {
        let old = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok()?.elapsed().ok())
            .is_some_and(|age| age.as_secs() > 3600);
        if old && entry.path().extension().is_some_and(|x| x == "part") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let mut files: Vec<_> = entries
        .into_iter()
        .filter(|e| e.path().extension().is_some_and(|x| x == "depth"))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some((meta.modified().ok()?, e.path(), meta.len()))
        })
        .collect();
    files.sort();
    let mut total: u64 = files.iter().map(|f| f.2).sum();
    for (_, path, size) in files {
        if total <= DEPTH_BYTES {
            break;
        }
        if path != keep && std::fs::remove_file(&path).is_ok() {
            total -= size;
        }
    }
}

impl DepthClip {
    pub fn open(path: &Path) -> Option<Self> {
        let file = File::open(path).ok()?;
        let end = file.metadata().ok()?.len();
        let mut tail = [0_u8; 8];
        file.read_exact_at(&mut tail, end.checked_sub(8)?).ok()?;
        let length = u64::from(u32::from_le_bytes(tail[..4].try_into().ok()?));
        let from = end.checked_sub(8 + length)?;
        if &tail[4..] != MAGIC {
            return None;
        }
        let mut note = vec![0_u8; length as usize];
        file.read_exact_at(&mut note, from).ok()?;
        let note: Note = serde_json::from_slice(&note).ok()?;
        let sound = note.width * note.height > 0
            && note.width.max(note.height) <= 4096
            && note.offsets.len() >= 2
            && note.offsets.is_sorted()
            && note.offsets.last().is_some_and(|last| *last <= from);
        sound.then_some(Self { note, file })
    }

    pub fn frames(&self) -> usize {
        self.note.offsets.len() - 1
    }

    /// Which of its frames shows at source second `time`, or None when the stretch is elsewhere.
    pub fn index_at(&self, time: f64) -> Option<usize> {
        if self.note.fps <= 0.0 {
            return Some(0);
        }
        let wanted = ((time.max(0.0) + 0.001) * self.note.fps).floor();
        let at = (wanted - self.note.first as f64) / self.note.step.max(1) as f64;
        let slack = SLACK_SECONDS * self.note.fps / self.note.step.max(1) as f64;
        let last = (self.frames() - 1) as f64;
        (at >= -slack && at <= last + slack).then(|| at.round().clamp(0.0, last) as usize)
    }

    /// Frame `index` as distance, 0 near to 1 far in its shot.
    pub fn read(&self, index: usize) -> Option<Vec<f32>> {
        let (from, to) = (self.note.offsets[index], self.note.offsets[index + 1]);
        let mut bytes = vec![0_u8; (to - from) as usize];
        self.file.read_exact_at(&mut bytes, from).ok()?;
        let mut values =
            unpack(&bytes, self.note.width, self.note.width * self.note.height).ok()?;
        let shot = self.note.shots.iter().rev().find(|s| s.start <= index)?;
        let reach = (shot.near - shot.far).max(1e-4);
        for value in &mut values {
            *value = 1.0 - ((*value - shot.far) / reach).clamp(0.0, 1.0);
        }
        Some(values)
    }

    /// Frame `index` laid out the way the layer shows its picture: whole and centered in its box
    /// (a clip; what is beside it is far), or filling it with its edges cut (a picture).
    pub fn fitted(
        &self,
        index: usize,
        (w, h): (f64, f64),
        fills: bool,
    ) -> Option<ExternalDepthFrame> {
        let values = self.read(index)?;
        let (mw, mh) = (self.note.width, self.note.height);
        let [pw, ph] = self.note.picture.map(f64::from);
        let across = (w / pw.max(1.0), h / ph.max(1.0));
        let scale = if fills {
            across.0.max(across.1)
        } else {
            across.0.min(across.1)
        };
        // How much of the box the picture takes, from its middle.
        let share = [pw * scale / w, ph * scale / h];
        if share.iter().all(|s| (s - 1.0).abs() < 0.004) {
            return Some(ExternalDepthFrame {
                width: mw as u32,
                height: mh as u32,
                values,
            });
        }
        let mut out = Vec::with_capacity(mw * mh);
        for y in 0..mh {
            let v = ((y as f64 + 0.5) / mh as f64 - 0.5) / share[1] + 0.5;
            for x in 0..mw {
                let u = ((x as f64 + 0.5) / mw as f64 - 0.5) / share[0] + 0.5;
                if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
                    out.push(1.0);
                    continue;
                }
                let at =
                    |n: f64, count: usize| (n * count as f64 - 0.5).clamp(0.0, count as f64 - 1.0);
                let (sx, sy) = (at(u, mw), at(v, mh));
                let (x0, y0) = (sx as usize, sy as usize);
                let (x1, y1) = ((x0 + 1).min(mw - 1), (y0 + 1).min(mh - 1));
                let (fx, fy) = ((sx - x0 as f64) as f32, (sy - y0 as f64) as f32);
                let row = |y: usize| values[y * mw + x0] * (1.0 - fx) + values[y * mw + x1] * fx;
                out.push(row(y0) * (1.0 - fy) + row(y1) * fy);
            }
        }
        Some(ExternalDepthFrame {
            width: mw as u32,
            height: mh as u32,
            values: out,
        })
    }
}
