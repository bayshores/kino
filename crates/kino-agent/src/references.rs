//! Reference edits saved to a project with contact-sheet strips:
//! `library {topic:"inspire", name:"save <ref> [as <key>]", take}` and `unsave`,
//! `look {mode:"reference"}`, `look {mode:"versus"}` and the final render's `reference_needed`
//! gate.
//!
//! A reference saved from a video file on this Mac gets frame strips: 6 frames 1/12 s apart from
//! 0.25 s before each cut or picture change, 240 px wide, one ffmpeg run at a time. A YouTube
//! reference is downloaded once with yt-dlp (`crate::ref_fetch`) and studied the same way; offline
//! (no_outside) or when the download fails it is not saved. Records and strips live under
//! `<data_dir>/inspire/`; at most `KEPT_RECORDS` references keep them, the oldest deleted first.
//! A project's saved list is in its agent state.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use kino_render_gpu::FfmpegPipeConfig;
use kino_render_gpu::ffmpeg_pipe::{RgbaFrameBuffer, probe_media};
use kino_render_gpu::look::{CropRect, LookCanvas};
use kino_render_gpu::shot_detect::{ShotDetectionOptions, StreamingShotDetector};
use kino_schema::{Document, Scene};
use kino_store::AgentState;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::AgentService;
use crate::inspire::{extract_ref_id, list_cached_refs};
use crate::ref_purpose::{Purpose, has_footage};
use crate::stage_media::StageMedia;
use crate::types::{AgentError, CallerContext, ToolResponse};

/// Where a project's saved references are kept in its agent state.
const STATE_KEY: &str = "references";
/// A final render of a scene this long or longer needs saved references.
pub(crate) const REFERENCE_SKIP_UNDER: f64 = 5.0;
pub(crate) const REFERENCES_WANTED: usize = 2;
pub(crate) const REFERENCE_WAIVER: &str = "reference";
const VIEWER_RECENT: u64 = 10;
const DEFAULT_SEARCH: &str = "<an edit like yours>";
const MAX_STRIPS: usize = 24;
const CUT_SPREAD: usize = 14;
const JOIN: f64 = 0.6;
const STRIP_FRAMES: u32 = 6;
const STRIP_WIDTH: u32 = 240;
const STRIP_LEAD: f64 = 0.25;
const SHEET_ROWS: usize = 6;
const LABEL_HEIGHT: u32 = 22;
const SHEET_BG: [u8; 4] = [0x11, 0x12, 0x14, 255];
const TAKE_LIMIT: usize = 160;
/// References whose records and strips stay on disk; the oldest are deleted first.
const KEPT_RECORDS: usize = 32;
/// Never decode a picture larger than 1080p (4K stays out).
const MAX_EDGE: u32 = 1920;
/// How much of a reference is scanned for cuts, and how often.
const SCAN_SECONDS: f64 = 600.0;
const SCAN_FPS: f64 = 12.0;
/// A frame with a mean luma under this is dark.
const DARK_LUMA: f64 = 0.15;
const VERSUS_ROWS: usize = 6;
const VERSUS_EDGE: u32 = 320;
const KEY_HINT: &str = "letters, digits, - and _ (up to 48), such as phone-film or teaser-2026";
const REFERENCE_LOOKUP: &str = "to make what you see (kinds: type, overlay, composite, color, made, frame, spoken, plain): library {topic:\"search\", search:\"<your words: font, glow, cut-out, split screen, duotone, outline>\"}";

/// A project's saved references: ids in save order, keys, takes, and what was studied.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SavedRefs {
    pub saved: Vec<String>,
    pub keys: BTreeMap<String, String>,
    pub takes: BTreeMap<String, String>,
    pub studied: Vec<String>,
    pub shown: BTreeMap<String, Vec<f64>>,
    /// What the agent saw on screen at a reference's moments (`library inspire seen`), as the
    /// original keeps it beside the saved list: `{at, kinds, words}` per reference, sorted by time.
    pub seen: BTreeMap<String, Vec<SeenLabel>>,
    /// Counts every change to the saved list or the labels (the original's `labelsRev`).
    #[serde(rename = "labelsRev", skip_serializing_if = "is_zero")]
    pub labels_rev: u64,
    /// Each saved reference's moments to label ([`onscreen_moments`] of its record), kept when it
    /// is saved or looked at so the order step reads no record file.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub moments: BTreeMap<String, Vec<f64>>,
    /// Provenance of auto-derived labels (`(at, words)`). A label is considered auto only while
    /// its timestamp and exact words match an entry here; manual `seen` notes are never overwritten.
    #[serde(
        rename = "autoSeen",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub auto_seen: BTreeMap<String, Vec<(f64, String)>>,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// One labeled moment of a reference: its time, the on-screen kinds and the agent's words.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct SeenLabel {
    pub at: f64,
    pub kinds: Vec<String>,
    pub words: String,
}

/// Labels kept per reference; the oldest by time go first past it.
pub(crate) const SEEN_KEPT: usize = 60;

/// The moments an agent labels in a reference (the original's `onscreenMoments`): for each sixth
/// of its length, the strip nearest that sixth's middle. Sorted; fewer than 6 when strips are
/// shared; none without strips or a length.
pub(crate) fn onscreen_moments(record: &RefRecord) -> Vec<f64> {
    let strips: Vec<f64> = record
        .strips
        .iter()
        .map(|strip| strip.at)
        .filter(|at| at.is_finite())
        .collect();
    if strips.is_empty() || record.duration.is_nan() || record.duration <= 0.0 {
        return Vec::new();
    }
    let mut picked: Vec<f64> = Vec::new();
    for sixth in 0..6 {
        let middle = record.duration * (2 * sixth + 1) as f64 / 12.0;
        let nearest = strips.iter().copied().reduce(|best, at| {
            if (at - middle).abs() < (best - middle).abs() {
                at
            } else {
                best
            }
        });
        if let Some(at) = nearest
            && !picked.contains(&at)
        {
            picked.push(at);
        }
    }
    picked.sort_by(f64::total_cmp);
    picked
}

/// A reference's moments not labeled yet, in order (the original's seenStatus `left`).
pub(crate) fn moments_left(saved: &SavedRefs, id: &str) -> Vec<f64> {
    let labels = saved.seen.get(id).map(Vec::as_slice).unwrap_or_default();
    saved
        .moments
        .get(id)
        .into_iter()
        .flatten()
        .copied()
        .filter(|at| !labels.iter().any(|label| (label.at - at).abs() < 0.001))
        .collect()
}

/// Keeps a saved reference's moments for the order step (none: forgotten).
pub(crate) fn keep_moments(saved: &mut SavedRefs, id: &str, record: &RefRecord) {
    let moments = onscreen_moments(record);
    if moments.is_empty() {
        saved.moments.remove(id);
    } else {
        saved.moments.insert(id.to_string(), moments);
    }
}

pub(crate) fn saved_refs(state: &AgentState) -> SavedRefs {
    state
        .extra
        .get(STATE_KEY)
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

/// Saved references' measured loudness in save order (used by render `"auto"` loudness):
/// reads `heard.lufs`, `None` for one measured without
/// it; one not measured yet (no record) is left out. Reads one small record file per reference.
/// One saved for another part, or after the film was built, is listed with why it does not count.
pub(crate) fn saved_loudness(
    data_dir: &Path,
    state: &AgentState,
) -> Vec<crate::loudness::RefLoudness> {
    let late = built_before_references(state).is_some();
    saved_refs(state)
        .saved
        .into_iter()
        .filter_map(|id| {
            let record = read_record(data_dir, &id)?;
            let lufs = record
                .heard
                .as_ref()
                .and_then(|heard| heard.get("lufs"))
                .and_then(serde_json::Value::as_f64)
                .filter(|lufs| lufs.is_finite());
            let left = if late {
                Some("saved after the film was built")
            } else if !Purpose::saved(state, &id, true).sound {
                Some("saved for another part, not its sound")
            } else {
                None
            };
            Some(crate::loudness::RefLoudness { id, lufs, left })
        })
        .collect()
}

/// One saved reference as the app shows it: its name, the take, and a frame strip if it has one.
#[derive(Debug, Clone, PartialEq)]
pub struct StudiedRef {
    pub id: String,
    pub title: String,
    pub maker: String,
    pub take: Option<String>,
    /// One strip picture (6 frames side by side) on this Mac, when the reference has strips.
    pub strip: Option<PathBuf>,
    /// The agent looked at it (`look {mode:"reference"}`) in this project.
    pub studied: bool,
}

/// A project's saved references, newest saved first, at most `limit`. Reads one small record
/// file per reference shown.
pub fn studied_refs(data_dir: &Path, state: &AgentState, limit: usize) -> Vec<StudiedRef> {
    let saved = saved_refs(state);
    saved
        .saved
        .iter()
        .rev()
        .take(limit)
        .map(|id| {
            let record = read_record(data_dir, id);
            let strip = record.as_ref().and_then(|r| {
                r.strips
                    .iter()
                    .map(|s| PathBuf::from(&s.file))
                    .find(|path| path.is_file())
            });
            let key = saved.keys.iter().find(|(_, v)| *v == id).map(|(k, _)| k);
            let title = record
                .as_ref()
                .filter(|r| !r.title.trim().is_empty())
                .map(|r| crate::ref_names::short_name(&r.title, &r.channel))
                .or_else(|| key.cloned())
                .unwrap_or_else(|| id.clone());
            StudiedRef {
                id: id.clone(),
                title,
                maker: record.map(|r| r.channel).unwrap_or_default(),
                take: saved.takes.get(id).cloned().filter(|t| !t.is_empty()),
                strip,
                studied: saved.studied.contains(id),
            }
        })
        .collect()
}

pub(crate) fn put_saved(state: &mut AgentState, saved: &SavedRefs) {
    if let Ok(value) = serde_json::to_value(saved) {
        state.extra.insert(STATE_KEY.to_string(), value);
    }
}

/// Saves references in the project's list (borrow_rhythm saves the one it lends from).
pub(crate) fn save_ids(state: &mut AgentState, ids: &[String]) {
    let mut saved = saved_refs(state);
    let before = saved.saved.len();
    for id in ids {
        if !saved.saved.contains(id) {
            saved.saved.push(id.clone());
        }
    }
    if saved.saved.len() != before {
        put_saved(state, &saved);
    }
}

/// One reference: where it came from, its measured cuts and its frame strips.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RefRecord {
    pub id: String,
    pub title: String,
    pub channel: String,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub shots: usize,
    #[serde(default)]
    pub strips: Vec<Strip>,
    /// Why it has no strips, when it has none.
    #[serde(default)]
    pub no_strips: Option<String>,
    /// Its measured cut times in seconds (records saved before kept only the shot count).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cuts: Option<Vec<f64>>,
    /// When its picture became a really different one, in seconds (`picture_pace`); a record
    /// saved before gets it from its file when versus asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pictures: Option<Vec<f64>>,
    /// Its frame rate, when the file says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    /// Its brightness and contrast, read on its strip frames (records saved before get it from
    /// their strips when match_references asks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<RefLook>,
    /// What its sound measure heard, as the original keeps it (`heard`: voice spans, the loudest
    /// change of its music): reference_range's voice row reads it. Kept whole when the record is
    /// written again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heard: Option<serde_json::Value>,
    /// The text part of its fingerprint, as the original keeps it (`fingerprint`: version,
    /// seconds, vision, text), read once by Apple Vision when it is measured (`ref_text`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<crate::ref_text::RefFingerprint>,
    /// File `(size, mtime_epoch_s)` stamp matching the cached `RefDna` under `inspire/dna/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dna_stamp: Option<(u64, i64)>,
}

/// Reference visual look summary stored in its fingerprint: the
/// median frame brightness (mean display luma) and contrast (2 x the spread of its 16 x 9 cell
/// lumas), 0 to 1, 2 decimals. Read on the strip frames, so a saved reference costs no other
/// decode. Its dark share (`darkShare`: the share of all its frames, 12 a second, with a mean
/// luma under 0.15, 2 decimals) is read on the scan's frames when it is measured.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct RefLook {
    pub brightness: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contrast: Option<f64>,
    #[serde(default, rename = "darkShare", skip_serializing_if = "Option::is_none")]
    pub dark_share: Option<f64>,
}

/// The middle value, the mean of the two middle ones for an even count.
fn middle_of(values: &mut [f64]) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let half = values.len() / 2;
    match values.len() {
        0 => None,
        n if n % 2 == 1 => Some(values[half]),
        _ => Some((values[half - 1] + values[half]) / 2.0),
    }
}

/// The look of a reference from its strips: each strip is STRIP_FRAMES frames side by side.
pub(crate) fn measure_look(strips: &[Strip]) -> Option<RefLook> {
    let (mut lumas, mut contrasts) = (Vec::new(), Vec::new());
    for strip in strips {
        let Ok(sheet) = decode_jpeg(&strip.file) else {
            continue;
        };
        let width = sheet.width / STRIP_FRAMES;
        if width == 0 || sheet.height == 0 {
            continue;
        }
        for index in 0..STRIP_FRAMES {
            let mut pixels = Vec::with_capacity((width * sheet.height * 4) as usize);
            for y in 0..sheet.height {
                let at = ((y * sheet.width + index * width) * 4) as usize;
                pixels.extend_from_slice(&sheet.data[at..at + (width * 4) as usize]);
            }
            let frame = kino_quality::pixels::RgbaFrame {
                width,
                height: sheet.height,
                pixels,
                cover: None,
                script_issues: Vec::new(),
            };
            lumas.push(kino_quality::pixels::brightness(&frame, None) / 255.0);
            contrasts.push(kino_quality::pixels::frame_contrast(&frame));
        }
    }
    Some(RefLook {
        brightness: round2(middle_of(&mut lumas)?),
        contrast: middle_of(&mut contrasts).map(round2),
        dark_share: None,
    })
}

/// A saved reference's look: kept on its record, or read from its strips once and kept.
pub(crate) fn ref_look(data_dir: &Path, id: &str) -> Option<RefLook> {
    let mut record = read_record(data_dir, id)?;
    if record.look.is_none() && strips_ready(&record) {
        record.look = measure_look(&record.strips);
        if record.look.is_some() {
            let _ = write_record(data_dir, &record);
        }
    }
    record.look
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Strip {
    pub at: f64,
    pub kinds: Vec<String>,
    pub file: String,
}

fn safe_name(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

fn records_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("inspire").join("records")
}

fn strips_dir(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("inspire").join("strips").join(safe_name(id))
}

pub(crate) fn read_record(data_dir: &Path, id: &str) -> Option<RefRecord> {
    let path = records_dir(data_dir).join(format!("{}.json", safe_name(id)));
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

pub(crate) fn write_record(data_dir: &Path, record: &RefRecord) -> Result<(), AgentError> {
    let path = records_dir(data_dir).join(format!("{}.json", safe_name(&record.id)));
    let bytes = serde_json::to_vec_pretty(record)
        .map_err(|e| AgentError::Internal(format!("reference record: {e}")))?;
    kino_store::atomic::write_atomic_fast(&path, &bytes, kino_store::atomic::FILE_MODE)?;
    prune_records(data_dir, KEPT_RECORDS);
    Ok(())
}

/// Keeps the newest `keep` records with their strips; deletes the oldest first.
fn prune_records(data_dir: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(records_dir(data_dir)) else {
        return;
    };
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .filter_map(|path| Some((fs::metadata(&path).ok()?.modified().ok()?, path)))
        .collect();
    if found.len() <= keep {
        return;
    }
    found.sort();
    for (_, path) in found.iter().take(found.len() - keep) {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            let _ = fs::remove_dir_all(data_dir.join("inspire").join("strips").join(stem));
        }
        let _ = fs::remove_file(path);
    }
}

pub(crate) fn strips_ready(record: &RefRecord) -> bool {
    !record.strips.is_empty()
        && record
            .strips
            .iter()
            .all(|strip| Path::new(&strip.file).is_file())
}

/// Local reference ID: `file:` plus 16 hex chars hashed from its size and its
/// first and last MiB, so the same file has the same id wherever it is.
pub(crate) fn file_ref_id(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut hash = Sha256::new();
    hash.update(size.to_string().as_bytes());
    let edge = size.min(1 << 20) as usize;
    let mut buf = vec![0u8; edge];
    let starts = if size > edge as u64 * 2 {
        vec![0, size - edge as u64]
    } else {
        vec![0]
    };
    for at in starts {
        file.seek(SeekFrom::Start(at))?;
        let mut read = 0;
        while read < edge {
            let n = file.read(&mut buf[read..])?;
            if n == 0 {
                break;
            }
            read += n;
        }
        hash.update(&buf[..read]);
    }
    let hex = format!("{:x}", hash.finalize());
    Ok(format!("file:{}", &hex[..16]))
}

pub(crate) fn local_path(raw: &str) -> Option<PathBuf> {
    let expanded = match raw.strip_prefix("~/") {
        Some(rest) => dirs_home()?.join(rest),
        None => PathBuf::from(raw),
    };
    (expanded.is_absolute() && expanded.is_file()).then_some(expanded)
}

pub(crate) fn dirs_home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn is_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && key.len() <= 48
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The take on one line, without trailing punctuation, at most 160 letters.
fn clean_take(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = if flat.chars().count() <= TAKE_LIMIT {
        flat
    } else {
        let head: String = flat.chars().take(TAKE_LIMIT + 1).collect();
        match head.rfind(' ') {
            Some(space) if space > 0 => head[..space].to_string(),
            _ => flat.chars().take(TAKE_LIMIT).collect(),
        }
    };
    cut.trim_end_matches(|c: char| c.is_whitespace() || ".,;:!?".contains(c))
        .to_string()
}

/// A take with the part of the edit it is about in front (structure, pacing, type, color,
/// transitions or sound): kept as it is when it names one, else sorted by its words, structure when none tells.
fn sorted_take(take: &str) -> String {
    const PARTS: [(&str, &[&str]); 5] = [
        (
            "transitions",
            &[
                "transition",
                "wipe",
                "wipes",
                "dissolve",
                "dissolves",
                "morph",
                "morphs",
                "whip",
            ],
        ),
        (
            "type",
            &[
                "typography",
                "font",
                "fonts",
                "typeface",
                "lettering",
                "text",
                "title",
                "titles",
                "caption",
                "captions",
                "words",
            ],
        ),
        (
            "pacing",
            &[
                "pace", "cut", "cuts", "cutting", "rhythm", "beat", "beats", "tempo", "fast",
                "slow", "speed", "hold", "holds",
            ],
        ),
        (
            "sound",
            &[
                "music", "song", "audio", "sfx", "sounds", "voice", "foley", "silence", "mix",
            ],
        ),
        (
            "color",
            &[
                "color", "colors", "palette", "grade", "grading", "light", "lighting", "bright",
                "contrast",
            ],
        ),
    ];
    let words: Vec<String> = take
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_lowercase)
        .collect();
    let says = |word: &str| words.iter().any(|one| one == word);
    if says("structure") || PARTS.iter().any(|(part, _)| says(part)) {
        return take.to_string();
    }
    let part = PARTS
        .iter()
        .find(|(_, known)| known.iter().any(|word| says(word)))
        .map_or("structure", |(part, _)| *part);
    format!("{part}: {take}")
}

/// The input of the one call that saves these references.
pub(crate) fn save_input(ids: &[String]) -> Value {
    json!({
        "topic": "inspire",
        "name": format!("save {}", ids.join(" ")),
        "take": "<what this edit takes from them: structure, pacing, type, color, transitions or sound>",
    })
}

/// Up to `count` items spread evenly over a list.
fn spread(list: &[f64], count: usize) -> Vec<f64> {
    if list.len() <= count {
        return list.to_vec();
    }
    (0..count)
        .map(|i| {
            let at = (i * (list.len() - 1)) as f64 / count.saturating_sub(1).max(1) as f64;
            list[at.round() as usize]
        })
        .collect()
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// The moments that get a strip: cuts (spread to 14) and picture changes, joined within 0.6 s;
/// past 24, every moment that is not only a cut, then cuts spread out (the original's rule).
pub(crate) fn strip_moments(cuts: &[f64], changes: &[f64]) -> Vec<(f64, Vec<String>)> {
    let mut wanted: Vec<(f64, &str)> = spread(cuts, CUT_SPREAD)
        .into_iter()
        .map(|at| (at, "cut"))
        .chain(changes.iter().map(|&at| (at, "motion")))
        .filter(|(at, _)| at.is_finite())
        .collect();
    wanted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut moments: Vec<(f64, Vec<String>)> = Vec::new();
    for (at, kind) in wanted {
        if let Some(last) = moments.last_mut()
            && at - last.0 < JOIN
        {
            if !last.1.iter().any(|k| k == kind) {
                last.1.push(kind.to_string());
            }
            continue;
        }
        moments.push((round2(at), vec![kind.to_string()]));
    }
    if moments.len() <= MAX_STRIPS {
        return moments;
    }
    let only_cut = |m: &(f64, Vec<String>)| m.1.iter().all(|k| k == "cut");
    let mut kept: Vec<(f64, Vec<String>)> = moments
        .iter()
        .filter(|m| !only_cut(m))
        .take(MAX_STRIPS)
        .cloned()
        .collect();
    let cuts_only: Vec<f64> = moments
        .iter()
        .filter(|m| only_cut(m))
        .map(|m| m.0)
        .collect();
    let room = MAX_STRIPS.saturating_sub(kept.len());
    kept.extend(
        spread(&cuts_only, room)
            .into_iter()
            .map(|at| (at, vec!["cut".to_string()])),
    );
    kept.sort_by(|a, b| a.0.total_cmp(&b.0));
    kept
}

struct Scan {
    duration: f64,
    shots: usize,
    cuts: Vec<f64>,
    changes: Vec<f64>,
    pictures: Vec<f64>,
    fps: Option<f64>,
    /// The share of its frames that are dark, 2 decimals.
    dark_share: f64,
    /// Its picture size and the frames read (12 a second).
    size: (f64, f64),
    frames: usize,
}

/// Cuts and picture changes of a local video, from 32x18 gray frames at 12 a second.
fn scan_reference(path: &Path) -> Result<Scan, String> {
    let cfg = FfmpegPipeConfig::default();
    let probe = probe_media(&cfg, path).map_err(|e| format!("it could not be read: {e}"))?;
    let (Some(width), Some(height)) = (probe.width, probe.height) else {
        return Err("it has no picture".into());
    };
    if width.max(height) > MAX_EDGE {
        return Err(format!(
            "it is {width}x{height}, and kino never decodes pictures over {MAX_EDGE} px; save a 1080p copy"
        ));
    }
    let duration = probe.duration_secs.unwrap_or(0.0).min(SCAN_SECONDS);
    if duration <= 0.0 {
        return Err("it has no length".into());
    }
    let mut scan = Command::new(&cfg.ffmpeg_path);
    scan.args(["-hide_banner", "-nostdin", "-v", "error", "-t"])
        .arg(format!("{duration:.3}"))
        .arg("-i")
        .arg(path)
        .args(["-map", "0:V:0", "-an", "-sn", "-dn", "-vf"])
        .arg(format!("fps={SCAN_FPS},scale=32:18:flags=area,format=gray"))
        .args(["-f", "rawvideo", "-pix_fmt", "gray", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::audio_peaks::lower_priority(&mut scan);
    let mut child = scan
        .spawn()
        .map_err(|e| format!("ffmpeg could not start: {e}"))?;
    let mut detector = StreamingShotDetector::new((duration * SCAN_FPS).ceil() as usize + 8);
    let mut frame = [0u8; 32 * 18];
    let mut count = 0usize;
    let mut dark = 0usize;
    let mut pictures = crate::picture_pace::Pictures::default();
    if let Some(mut out) = child.stdout.take() {
        while out.read_exact(&mut frame).is_ok() {
            if detector
                .push_gray_frame(count as f64 / SCAN_FPS, &frame, 32, 18)
                .is_err()
            {
                break;
            }
            count += 1;
            pictures.push(&frame);
            if is_dark_frame(&frame) {
                dark += 1;
            }
        }
    }
    let _ = child.wait();
    if count < 2 {
        return Err("no frames could be read from it".into());
    }
    let found = detector
        .finish(ShotDetectionOptions {
            duration: Some(duration),
            ..ShotDetectionOptions::default()
        })
        .map_err(|e| format!("its cuts could not be measured: {e}"))?;
    Ok(Scan {
        duration,
        shots: found.shots.len(),
        cuts: found.shots.iter().skip(1).map(|shot| shot.start).collect(),
        changes: found
            .shots
            .iter()
            .flat_map(|shot| shot.picture_changes.iter().copied())
            .collect(),
        pictures: pictures.times(),
        fps: probe.fps.filter(|fps| *fps > 0.0),
        dark_share: round2(dark as f64 / count as f64),
        size: (f64::from(width), f64::from(height)),
        frames: count,
    })
}

/// A frame whose mean luma is under 0.15. The scan's gray frames
/// are full-range luma, so their mean stands for the mean display luma the original reads.
fn is_dark_frame(gray: &[u8]) -> bool {
    let sum: u64 = gray.iter().map(|&v| u64::from(v)).sum();
    (sum as f64 / gray.len().max(1) as f64 / 255.0) < DARK_LUMA
}

/// The ffmpeg arguments for one strip: 6 frames at 12 a second from 0.25 s before `at`.
fn strip_command(file: &Path, at: f64, out: &Path) -> Command {
    let start = round2((at - STRIP_LEAD).max(0.0));
    let mut cmd = Command::new(FfmpegPipeConfig::default().ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", "-v", "error", "-y", "-ss"])
        .arg(start.to_string())
        .arg("-t")
        .arg((f64::from(STRIP_FRAMES) / 12.0 + 0.05).to_string())
        .arg("-i")
        .arg(file)
        .args(["-an", "-sn", "-dn", "-vf"])
        .arg(format!(
            "fps=12,scale={STRIP_WIDTH}:-2:flags=area,tile={STRIP_FRAMES}x1"
        ))
        .args(["-frames:v", "1", "-q:v", "6"])
        .arg(out)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::audio_peaks::lower_priority(&mut cmd);
    cmd
}

/// Bounded handoff stash transferring the just-extracted single-pass 7-flag `VisionExtract`
/// from `measure_file` (called directly or via `ref_fetch::study_youtube`) to `study_reference`
/// without decoding the video twice.
fn vision_stash() -> &'static Mutex<HashMap<String, crate::ref_text::VisionExtract>> {
    static STASH: OnceLock<Mutex<HashMap<String, crate::ref_text::VisionExtract>>> =
        OnceLock::new();
    STASH.get_or_init(Mutex::default)
}

fn stash_vision_extract(id: &str, extract: crate::ref_text::VisionExtract) {
    if let Ok(mut map) = vision_stash().lock() {
        if map.len() >= 4 {
            map.clear();
        }
        map.insert(id.to_string(), extract);
    }
}

fn take_vision_extract(id: &str) -> crate::ref_text::VisionExtract {
    vision_stash()
        .lock()
        .ok()
        .and_then(|mut map| map.remove(id))
        .unwrap_or_default()
}

/// Measures a local video and makes its strips, one ffmpeg run after another, then reads its
/// 7-flag Vision stream with `helper` (`ref_text::text_helper`, or why there is none). Blocking.
pub(crate) fn measure_file(
    data_dir: &Path,
    id: &str,
    path: &Path,
    helper: Result<PathBuf, String>,
) -> RefRecord {
    let title = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| id.to_string());
    let mut record = RefRecord {
        id: id.to_string(),
        title,
        channel: "local file".to_string(),
        file: Some(path.to_string_lossy().into_owned()),
        duration: 0.0,
        shots: 0,
        strips: Vec::new(),
        pictures: None,
        no_strips: None,
        cuts: None,
        fps: None,
        look: None,
        heard: None,
        fingerprint: None,
        dna_stamp: None,
    };
    let scan = match scan_reference(path) {
        Ok(scan) => scan,
        Err(why) => {
            record.no_strips = Some(why);
            return record;
        }
    };
    record.duration = round2(scan.duration);
    record.shots = scan.shots;
    record.cuts = Some(
        scan.cuts
            .iter()
            .map(|cut| (cut * 1000.0).round() / 1000.0)
            .collect(),
    );
    record.pictures = Some(scan.pictures);
    record.fps = scan.fps;
    let mut moments = strip_moments(&scan.cuts, &scan.changes);
    if moments.is_empty() {
        // One steady shot: its opening, middle and end, said as such.
        moments = [0.1, 0.5, 0.9]
            .iter()
            .map(|f| (round2(scan.duration * f), vec!["steady".to_string()]))
            .collect();
    }
    let dir = strips_dir(data_dir, id);
    let partial = dir.with_extension("partial");
    let _ = fs::remove_dir_all(&partial);
    if let Err(e) = fs::create_dir_all(&partial) {
        record.no_strips = Some(format!("its strip folder could not be made: {e}"));
        return record;
    }
    let mut strips = Vec::new();
    for (index, (at, kinds)) in moments.into_iter().enumerate() {
        let name = format!("{:02}.jpg", index + 1);
        let out = partial.join(&name);
        let made = strip_command(path, at, &out)
            .status()
            .is_ok_and(|status| status.success())
            && out.is_file();
        if made {
            strips.push(Strip {
                at,
                kinds,
                file: dir.join(&name).to_string_lossy().into_owned(),
            });
        }
    }
    if strips.is_empty() {
        let _ = fs::remove_dir_all(&partial);
        let _ = fs::remove_dir_all(&dir);
        record.no_strips = Some("ffmpeg made no strip from it".into());
        return record;
    }
    // When this fails the strips made before are back in their place.
    if let Err(e) = kino_store::atomic::replace_folder(&partial, &dir) {
        record.no_strips = Some(format!("its new strips could not be saved: {e}"));
        return record;
    }
    record.look = measure_look(&strips).map(|look| RefLook {
        dark_share: Some(scan.dark_share),
        ..look
    });
    record.strips = strips;
    let (fp, vision_extract) = crate::ref_text::measure_text_and_vision(
        path,
        scan.size,
        scan.duration.min(crate::ref_text::MEASURE_SECONDS),
        (scan.frames, &scan.cuts),
        helper,
    );
    record.fingerprint = Some(fp);
    stash_vision_extract(id, vision_extract);
    record
}

/// True when `label` still matches the exact `(at, words)` pair that auto-labeling wrote.
fn is_auto_label(saved: &SavedRefs, id: &str, label: &SeenLabel) -> bool {
    saved.auto_seen.get(id).is_some_and(|entries| {
        entries
            .iter()
            .any(|(at, words)| (at - label.at).abs() < 0.001 && words == &label.words)
    })
}

/// Automatically derive local `SavedRefs.seen` entries for every unlabeled (or still-auto)
/// moment of a studied reference using local OCR, audio/sound classification, strip frame
/// luma/contrast/edge/color measurements, optional macOS Vision foreground/saliency, and
/// optional local SigLIP hero prompt scoring. Never overwrites manual user/agent `seen` notes.
/// Returns `true` if `saved` was modified.
pub(crate) fn auto_label_reference(
    record: &RefRecord,
    saved: &mut SavedRefs,
    id: &str,
    repo_root: Option<&Path>,
) -> bool {
    let moments = onscreen_moments(record);
    if moments.is_empty() {
        return false;
    }
    let mut changed = false;
    for moment in moments {
        let existing_idx = saved.seen.get(id).and_then(|list| {
            list.iter()
                .position(|entry| (entry.at - moment).abs() < 0.001)
        });
        if let Some(idx) = existing_idx {
            let entry = &saved.seen[id][idx];
            if !is_auto_label(saved, id, entry) {
                continue;
            }
        }
        let derived = derive_moment_label(record, moment, repo_root);
        let needs_write = match existing_idx {
            Some(idx) => {
                let current = &saved.seen[id][idx];
                current.kinds != derived.kinds || current.words != derived.words
            }
            None => true,
        };
        if !needs_write {
            continue;
        }
        let list = saved.seen.entry(id.to_string()).or_default();
        list.retain(|entry| (entry.at - moment).abs() >= 0.001);
        list.push(derived.clone());
        list.sort_by(|a, b| a.at.total_cmp(&b.at));
        if list.len() > SEEN_KEPT {
            // Drop oldest auto labels first so manual user notes survive pruning.
            let auto_snapshot = saved.auto_seen.get(id).cloned().unwrap_or_default();
            let mut dropped_auto: Vec<(f64, String)> = Vec::new();
            while list.len() > SEEN_KEPT {
                let drop_at = list.iter().position(|entry| {
                    auto_snapshot
                        .iter()
                        .any(|(at, words)| (at - entry.at).abs() < 0.001 && words == &entry.words)
                });
                if let Some(pos) = drop_at {
                    let removed = list.remove(pos);
                    dropped_auto.push((removed.at, removed.words));
                } else {
                    break;
                }
            }
            if !dropped_auto.is_empty()
                && let Some(auto) = saved.auto_seen.get_mut(id)
            {
                auto.retain(|(at, words)| {
                    !dropped_auto
                        .iter()
                        .any(|(da, dw)| (at - da).abs() < 0.001 && words == dw)
                });
            }
        }
        let auto = saved.auto_seen.entry(id.to_string()).or_default();
        auto.retain(|(at, _)| (at - moment).abs() >= 0.001);
        auto.push((derived.at, derived.words));
        changed = true;
    }
    changed
}

fn ocr_cue_at(record: &RefRecord, moment: f64) -> Option<String> {
    let fp = record.fingerprint.as_ref()?;
    let hits = crate::ref_text::clear_text(&fp.text_hits);
    let best_hit = hits
        .iter()
        .filter(|h| !h.text.trim().is_empty() && (h.t - moment).abs() <= 1.2)
        .min_by(|a, b| (a.t - moment).abs().total_cmp(&(b.t - moment).abs()));
    if let Some(hit) = best_hit {
        let snippet: String = hit.text.trim().chars().take(42).collect();
        return Some(format!("text \"{snippet}\""));
    }
    let text = fp.text.as_ref()?;
    let near_example = [
        &text.examples.whole,
        &text.examples.words,
        &text.examples.letters,
        &text.examples.slides,
        &text.examples.grows,
    ]
    .into_iter()
    .flatten()
    .any(|t| (*t - moment).abs() <= 1.2);
    near_example.then(|| "on-screen text".to_string())
}

fn spoken_cue_at(record: &RefRecord, moment: f64) -> Option<String> {
    let heard = record.heard.as_ref()?;
    if let Some(spans) = heard.get("voice").and_then(Value::as_array) {
        let has_voice = spans.iter().any(|span| {
            let arr = span.as_array();
            let (Some(start), Some(end)) = (
                arr.and_then(|a| a.first()).and_then(Value::as_f64),
                arr.and_then(|a| a.get(1)).and_then(Value::as_f64),
            ) else {
                return false;
            };
            moment >= start - 0.5 && moment <= end + 0.5
        });
        if has_voice {
            return Some("spoken voice".to_string());
        }
    }
    if let Some(sounds) = heard.get("sounds").and_then(Value::as_array) {
        for win in sounds {
            let t = win.get("t").and_then(Value::as_f64).unwrap_or(-1.0);
            let d = win.get("d").and_then(Value::as_f64).unwrap_or(1.5).max(0.5);
            if moment < t - 0.5 || moment > t + d + 0.5 {
                continue;
            }
            if let Some(tops) = win.get("top").and_then(Value::as_array) {
                for item in tops {
                    let label = item
                        .get(0)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    let conf = item.get(1).and_then(Value::as_f64).unwrap_or(0.0);
                    if conf >= 0.35
                        && (label.contains("speech")
                            || label.contains("talk")
                            || label.contains("voice")
                            || label.contains("sing")
                            || label.contains("chatter")
                            || label.contains("narrat"))
                    {
                        return Some(format!("sound {label}"));
                    }
                }
            }
        }
    }
    None
}

struct StripFrameStats {
    rgba: kino_quality::pixels::RgbaFrame,
    luma: f64,
    contrast: f64,
    spread: f64,
    edge_share: f64,
    sat: f64,
}

fn measure_strip_frame(strip: &Strip) -> Option<StripFrameStats> {
    let sheet = decode_jpeg(&strip.file).ok()?;
    let frame_w = sheet.width / STRIP_FRAMES;
    if frame_w == 0 || sheet.height == 0 {
        return None;
    }
    let idx = (STRIP_FRAMES / 2).min(STRIP_FRAMES.saturating_sub(1));
    let mut pixels = Vec::with_capacity((frame_w * sheet.height * 4) as usize);
    for y in 0..sheet.height {
        let at = ((y * sheet.width + idx * frame_w) * 4) as usize;
        let end = at + (frame_w * 4) as usize;
        if end > sheet.data.len() {
            return None;
        }
        pixels.extend_from_slice(&sheet.data[at..end]);
    }
    let mut sat_sum = 0.0_f64;
    let mut px_count = 0usize;
    for chunk in pixels.as_chunks::<4>().0.iter().step_by(4) {
        let r = chunk[0] as f64 / 255.0;
        let g = chunk[1] as f64 / 255.0;
        let b = chunk[2] as f64 / 255.0;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        sat_sum += if max > 0.01 { (max - min) / max } else { 0.0 };
        px_count += 1;
    }
    let sat = if px_count > 0 {
        sat_sum / px_count as f64
    } else {
        0.0
    };
    let rgba = kino_quality::pixels::RgbaFrame {
        width: frame_w,
        height: sheet.height,
        pixels,
        cover: None,
        script_issues: Vec::new(),
    };
    let mean_255 = kino_quality::pixels::brightness(&rgba, None);
    let luma = mean_255 / 255.0;
    let contrast = kino_quality::pixels::frame_contrast(&rgba);
    let spread = kino_quality::pixels::luma_spread(&rgba, None, mean_255) / 255.0;
    let full_rect = kino_quality::Rect {
        x0: 0.0,
        y0: 0.0,
        x1: rgba.width as f64,
        y1: rgba.height as f64,
    };
    let edge_share = kino_quality::pixels::edge_share(&rgba, full_rect, rgba.width as f64);
    Some(StripFrameStats {
        rgba,
        luma,
        contrast,
        spread,
        edge_share,
        sat,
    })
}

/// Optional local SigLIP prompt hint for a reference strip frame. Returns `None` cleanly whenever
/// local weights, ONNX runtime, or bundled hero prompt catalog are unavailable.
fn optional_siglip_moment_cue(
    rgba: &kino_quality::pixels::RgbaFrame,
    repo_root: Option<&Path>,
) -> Option<String> {
    let paths = kino_ml::SiglipModelPaths::discover_local()?;
    let root = repo_root?;
    let catalogs = kino_ml::AssetCatalogs::load_from_repo_root(root).ok()?;
    let buf = image::RgbaImage::from_raw(rgba.width, rgba.height, rgba.pixels.clone())?;
    let img = image::DynamicImage::ImageRgba8(buf);
    let mut embedder = kino_ml::SiglipEmbedder::new(kino_ml::OnnxRuntimeManager::new(), paths);
    if !embedder.is_vision_ready() {
        return None;
    }
    let vec = embedder.embed_image(&img).ok()?;
    let hits = catalogs.search_hero_prompts(&vec, 1);
    let top = hits.first()?;
    if top.score >= 0.12 {
        top.label.clone()
    } else {
        None
    }
}

fn push_unique_kind(kinds: &mut Vec<String>, k: &str) {
    if !kinds.iter().any(|existing| existing == k) {
        kinds.push(k.to_string());
    }
}

fn derive_moment_label(record: &RefRecord, moment: f64, repo_root: Option<&Path>) -> SeenLabel {
    let mut kinds: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    if let Some(ocr) = ocr_cue_at(record, moment) {
        push_unique_kind(&mut kinds, "type");
        notes.push(ocr);
    }
    if let Some(spoken) = spoken_cue_at(record, moment) {
        push_unique_kind(&mut kinds, "spoken");
        notes.push(spoken);
    }

    let nearest_strip = record
        .strips
        .iter()
        .min_by(|a, b| (a.at - moment).abs().total_cmp(&(b.at - moment).abs()));
    if let Some(strip) = nearest_strip {
        if let Some(stats) = measure_strip_frame(strip) {
            let is_plain = stats.spread < 0.04 && stats.edge_share < 0.03;
            if is_plain && !kinds.iter().any(|k| k == "type") {
                push_unique_kind(&mut kinds, "plain");
                notes.push("plain flat frame".to_string());
            } else {
                if stats.luma < 0.22 {
                    push_unique_kind(&mut kinds, "color");
                    notes.push("dark low-key look".to_string());
                } else if stats.luma > 0.78 {
                    push_unique_kind(&mut kinds, "color");
                    notes.push("bright high-key look".to_string());
                } else if stats.contrast > 0.55 {
                    push_unique_kind(&mut kinds, "color");
                    notes.push("high-contrast grade".to_string());
                } else if stats.sat > 0.30 {
                    push_unique_kind(&mut kinds, "color");
                    notes.push("saturated color grade".to_string());
                }

                if stats.edge_share >= 0.22 && stats.spread >= 0.20 {
                    push_unique_kind(&mut kinds, "composite");
                    notes.push("layered graphic/composite edges".to_string());
                } else if stats.edge_share >= 0.14 && kinds.iter().any(|k| k == "type") {
                    push_unique_kind(&mut kinds, "overlay");
                    notes.push("overlay over footage".to_string());
                }

                if let Some(hero) = optional_siglip_moment_cue(&stats.rgba, repo_root) {
                    notes.push(hero);
                }
            }
        } else if let Some(look) = record.look {
            if look.brightness < 0.22 {
                push_unique_kind(&mut kinds, "color");
                notes.push("dark look".to_string());
            } else if look.brightness > 0.78 {
                push_unique_kind(&mut kinds, "color");
                notes.push("bright look".to_string());
            } else if look.contrast.is_some_and(|c| c > 0.55) {
                push_unique_kind(&mut kinds, "color");
                notes.push("high-contrast look".to_string());
            }
        }
    }

    if kinds.is_empty() {
        push_unique_kind(&mut kinds, "frame");
        notes.push("clean footage frame".to_string());
    }

    let raw_words = notes.join(", ");
    let words: String = raw_words.chars().take(120).collect();
    SeenLabel {
        at: moment,
        kinds,
        words,
    }
}

/// Studies a reference as the one reference job at a time, on a blocking thread: a video on this
/// Mac, else a YouTube reference's copy (downloaded once; `force`, the agent's measure, downloads
/// even in the pause after YouTube's bot check). The error says why it has no strips.
pub(crate) async fn study_reference(
    svc: &AgentService,
    id: &str,
    local: Option<PathBuf>,
    force: bool,
) -> Result<RefRecord, String> {
    let data_dir = svc.config().data_dir.clone();
    let rid = id.to_string();
    if local.is_none() {
        if !id.starts_with("yt:") {
            return Err("its video file is no longer on this Mac".into());
        }
        if crate::inspire::is_offline(svc) {
            return Err("kino is offline (no_outside), so it downloads no reference videos".into());
        }
    }
    let command = crate::ref_fetch::ytdlp_command(svc.config().ytdlp.as_deref());
    let found = list_cached_refs(&data_dir)
        .into_iter()
        .find(|one| one["id"].as_str() == Some(id));
    let text = |key: &str| {
        found
            .as_ref()
            .and_then(|one| one[key].as_str())
            .map(str::to_string)
    };
    let (title, maker) = (
        text("title").or_else(|| read_record(&data_dir, id).map(|r| r.title)),
        text("maker"),
    );
    let repo_root = svc.config().repo_root.clone();
    let audio_data_dir = data_dir.clone();
    let audio_repo_root = repo_root.clone();
    let _job = crate::ref_fetch::job_lock().lock().await;
    let mut record = tokio::task::spawn_blocking(move || {
        let helper = crate::ref_text::text_helper(repo_root);
        match local {
            Some(file) => Ok(measure_file(&data_dir, &rid, &file, helper)),
            None => crate::ref_fetch::study_youtube(
                &data_dir,
                &rid,
                &command,
                (title, maker),
                force,
                helper,
            ),
        }
    })
    .await
    .map_err(|e| format!("its measure stopped: {e}"))??;

    // Immediately run serialized audio/CLAP/J-L extraction and assemble + cache full RefDna
    // while still holding job_lock (strictly serialized, never parallel ffmpeg/Whisper).
    let vision = take_vision_extract(&record.id);
    if record.duration > 0.0
        && let Some(clip_path) = record
            .file
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_file())
    {
        let cuts = record.cuts.clone().unwrap_or_default();
        let (sound_dna, music_sections) = match crate::ref_heard::measure_heard_and_sound_dna(
            &clip_path,
            record.duration,
            &cuts,
            &audio_data_dir,
            audio_repo_root,
        )
        .await
        {
            Ok((heard, sound_dna, sections)) => {
                record.heard = Some(heard);
                (sound_dna, sections)
            }
            Err(_) => (kino_schema::SoundDna::default(), Vec::new()),
        };

        let (source_size, source_mtime) = crate::ref_dna::file_stamp(&clip_path);
        record.dna_stamp = Some((source_size, source_mtime));
        let strips = record.strips.clone();
        let ref_id = record.id.clone();
        let duration_s = record.duration;
        let fps = record.fps.unwrap_or(24.0);
        let ref_text = record.fingerprint.as_ref().and_then(|f| f.text.clone());
        let dna_dir = audio_data_dir.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let strip_frames = crate::ref_dna::decode_strip_midframes(&strips);
            let static_loop = crate::inspire::check_frames_static_loop(&strip_frames);
            let mut dna = crate::ref_dna::build_ref_dna(crate::ref_dna::RefDnaBuildInput {
                ref_id: &ref_id,
                source_size,
                source_mtime,
                duration_s,
                fps,
                cuts: &cuts,
                vision: &vision,
                ref_text: ref_text.as_ref(),
                strip_frames: &strip_frames,
                sound: sound_dna,
                music_sections: &music_sections,
            });
            if static_loop {
                dna.richness_score = dna.richness_score.min(0.15);
            }
            let _ = crate::ref_dna::save_ref_dna_cached(&dna_dir, &dna);
        })
        .await;
    }

    Ok(record)
}

/// The JSON call text the original prints in its refusals (`library {...}`).
fn call_text(tool: &str, input: Value) -> String {
    format!("{tool} {input}")
}

/// The references of `save yt:<a> yt:<b>`, or None for one reference (a path may hold spaces, and
/// a key belongs to one).
fn several_refs(name: &str) -> Option<Vec<String>> {
    let rest = name.strip_prefix("save ")?.trim();
    if rest.contains(" as ") || local_path(rest).is_some() {
        return None;
    }
    let mut refs: Vec<String> = Vec::new();
    for one in rest
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|one| !one.is_empty() && *one != "and")
    {
        extract_ref_id(one)?;
        if !refs.iter().any(|have| have == one) {
            refs.push(one.to_string());
        }
    }
    (refs.len() > 1).then_some(refs)
}

/// `library {topic:"inspire", name:"save <ref> [as <key>]" | "save <ref> <ref>" | "unsave <ref>",
/// take}`. Several references share the take, or each has its own, split by "|".
pub(crate) async fn handle_save(
    svc: &AgentService,
    caller: &CallerContext,
    input: &Value,
    name: &str,
) -> Result<ToolResponse, AgentError> {
    let Some(refs) = several_refs(name) else {
        return save_one(svc, caller, input, name, &[]).await;
    };
    let take = input["take"].as_str().unwrap_or("");
    let own: Vec<&str> = take.split('|').map(str::trim).collect();
    let mut answers = Vec::new();
    for (at, one) in refs.iter().enumerate() {
        let mut input = input.clone();
        if own.len() == refs.len() {
            input["take"] = json!(own[at]);
        }
        let others: Vec<String> = refs.iter().filter_map(|one| extract_ref_id(one)).collect();
        answers.push(save_one(svc, caller, &input, &format!("save {one}"), &others).await?);
    }
    let text = answers
        .iter()
        .map(|answer| answer.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    // A reference that could not be saved names the call that saves another: that comes first.
    let next = (answers.iter().find(|answer| !answer.ok))
        .or(answers.first())
        .and_then(|answer| answer.next.clone());
    let mut both = match answers.iter().rposition(|answer| answer.ok) {
        Some(at) => answers.swap_remove(at),
        None => answers.swap_remove(0),
    };
    both.text = text;
    both.next = next;
    Ok(both)
}

/// The refusal of a save whose video could not be downloaded: nothing was saved, and the next
/// result of the project's searches that was not tried yet, with the same take.
fn not_downloaded(
    data_dir: &Path,
    state: &AgentState,
    id: &str,
    why: &str,
    take: Option<&str>,
    others: &[String],
) -> ToolResponse {
    if why == crate::ref_fetch::BOT_CHECK {
        return youtube_waits(id);
    }
    let saved = saved_refs(state).saved;
    let failed = |id: &str| {
        let why = read_record(data_dir, id).and_then(|record| record.no_strips);
        why.is_some_and(|why| why != crate::ref_fetch::BOT_CHECK)
    };
    let another = (state.extra.get("refSearches").and_then(Value::as_array))
        .into_iter()
        .flatten()
        .rev()
        .filter(|search| search["kind"] != "sounds")
        .flat_map(|search| search["ids"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .find(|one| {
            *one != id
                && !others.iter().any(|other| other == one)
                && !saved.iter().any(|have| have == one)
                && !failed(one)
        });
    let input = match another {
        Some(one) => json!({ "topic": "inspire", "name": format!("save {one}"), "take": take }),
        None => json!({ "topic": "inspire", "search": DEFAULT_SEARCH }),
    };
    let or = if another.is_some() {
        "Another result of your search is next."
    } else {
        "Search again and save another one."
    };
    ToolResponse::error(
        "reference_unavailable",
        format!(
            "{id} was not saved, kino has no frame of it ({}). {or}",
            why.trim_end_matches('.')
        ),
    )
    .with_next(call_text("library", input))
}

/// The refusal of a save while YouTube asks for its bot check: every download waits, so another
/// result of the search would be refused too.
fn youtube_waits(id: &str) -> ToolResponse {
    ToolResponse::error(
        "bot_check",
        format!(
            "{id} was not saved: YouTube asked for a bot check, so kino pauses YouTube downloads for 15 minutes (no cookies are ever sent), and another result would be refused too. A video file on this computer works now: library {{topic:\"inspire\", name:\"save /full/path.mp4\", take}}. Without one, save this again in 15 minutes, or go on without references and say so in your last message."
        ),
    )
    .with_next(call_text(
        "edit",
        json!({ "ops": [{ "op": "waive_check", "code": REFERENCE_WAIVER, "target": "*",
            "reason": "YouTube refuses the reference downloads for now" }] }),
    ))
}

/// One save or unsave. `others` are the references the same call saves too: choosing several of a
/// search's results is comparing them.
async fn save_one(
    svc: &AgentService,
    caller: &CallerContext,
    input: &Value,
    name: &str,
    others: &[String],
) -> Result<ToolResponse, AgentError> {
    let (unsave, rest) = match name.strip_prefix("unsave ") {
        Some(rest) => (true, rest.trim()),
        None => (false, name.strip_prefix("save ").unwrap_or(name).trim()),
    };
    let (raw_ref, key) = match rest.rsplit_once(" as ") {
        Some((raw, key)) if !unsave => (raw.trim(), Some(key.trim().to_string())),
        _ => (rest, None),
    };
    if let Some(key) = key.as_deref()
        && !is_key(key)
    {
        return Err(AgentError::InvalidInput(format!(
            "\"{key}\" is not a reference key: {KEY_HINT}."
        )));
    }
    let project_id = crate::call_target::need_project(svc, input, caller)?;
    let entry = svc
        .store()
        .get_project_readonly(&project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let data_dir = svc.config().data_dir.clone();
    let state = svc.agent_state().read(&project_id).await?;
    let mut saved = saved_refs(&state);
    let local = local_path(raw_ref);
    let id = match &local {
        Some(path) => file_ref_id(path)?,
        None => saved
            .keys
            .get(raw_ref)
            .cloned()
            .or_else(|| saved.saved.iter().find(|id| *id == raw_ref).cloned())
            .or_else(|| extract_ref_id(raw_ref))
            .ok_or_else(|| {
                AgentError::InvalidInput(format!(
                    "\"{raw_ref}\" is not a reference: name a YouTube link or id (yt:<id>) from library {{topic:\"inspire\", search:\"{DEFAULT_SEARCH}\"}}, or a video file on this Mac by its full path."
                ))
            })?,
    };

    if unsave {
        saved.saved.retain(|one| *one != id);
        saved.takes.remove(&id);
        saved.keys.retain(|_, one| *one != id);
        saved.moments.remove(&id);
        saved.auto_seen.remove(&id);
        saved.labels_rev += 1;
        let count = saved.saved.len();
        svc.agent_state()
            .update(&project_id, |draft| put_saved(draft, &saved))
            .await?;
        return Ok(ToolResponse::ok(
            json!({ "topic": "inspire", "id": id, "saved": count }),
            format!("Unsaved {id} in {project_id} ({count} saved)."),
        ));
    }

    let take = input
        .get("take")
        .and_then(Value::as_str)
        .map(clean_take)
        .filter(|take| !take.is_empty())
        .map(|take| sorted_take(&take));
    if !saved.saved.contains(&id) && caller.channel != "desktop" && !caller.person_approved() {
        // An agent's new save comes after comparing (the original's saveGate), then its take.
        if others.is_empty()
            && let Some((message, call)) =
                crate::order::compare_refusal(&state, &entry.document, &id)
        {
            let mut refused = ToolResponse::error("bad_input", message);
            refused.data["nextCall"] = call;
            return Ok(refused);
        }
        take_gate(&id, key.as_deref(), take.as_deref())?;
    }

    let youtube = local.is_none() && id.starts_with("yt:");
    let mut record = match read_record(&data_dir, &id) {
        // A record saved before cut times were kept is measured again.
        Some(record)
            if (local.is_some() || youtube) && strips_ready(&record) && record.cuts.is_some() =>
        {
            record
        }
        Some(record) if local.is_none() && !youtube => record,
        before => {
            let record = match study_reference(svc, &id, local.clone(), false).await {
                Ok(record) => record,
                Err(why) => {
                    let title = list_cached_refs(&data_dir)
                        .into_iter()
                        .find(|one| one["id"].as_str() == Some(id.as_str()))
                        .and_then(|one| one["title"].as_str().map(str::to_string))
                        .or_else(|| before.map(|r| r.title))
                        .unwrap_or_else(|| id.clone());
                    RefRecord {
                        id: id.clone(),
                        title,
                        channel: if youtube { "YouTube" } else { "local file" }.to_string(),
                        file: None,
                        duration: 0.0,
                        shots: 0,
                        strips: Vec::new(),
                        no_strips: Some(why),
                        pictures: None,
                        cuts: None,
                        fps: None,
                        look: None,
                        heard: None,
                        fingerprint: None,
                        dna_stamp: None,
                    }
                }
            };
            write_record(&data_dir, &record)?;
            if let Some(why) = record.no_strips.as_deref()
                && !strips_ready(&record)
                && !saved.saved.contains(&id)
            {
                return Ok(not_downloaded(
                    &data_dir,
                    &state,
                    &id,
                    why,
                    take.as_deref(),
                    others,
                ));
            }
            record
        }
    };

    // Never silently omit RefDna when a cached record already has strips and cuts.
    let mut cached_dna = crate::ref_dna::load_cached_ref_dna_for_record(&data_dir, &record);
    if cached_dna.is_none() && strips_ready(&record) && record.cuts.is_some() {
        let clip_available = local.is_some()
            || record
                .file
                .as_deref()
                .map(Path::new)
                .is_some_and(Path::is_file);
        if clip_available && let Ok(rebuilt) = study_reference(svc, &id, local.clone(), false).await
        {
            record = rebuilt;
            let _ = write_record(&data_dir, &record);
            cached_dna = crate::ref_dna::load_cached_ref_dna_for_record(&data_dir, &record);
        }
        if cached_dna.is_none() {
            cached_dna = crate::ref_dna::rebuild_ref_dna_from_record(&data_dir, &record);
        }
    }

    if !saved.saved.contains(&id) {
        saved.saved.push(id.clone());
    }
    if let Some(take) = &take {
        saved.takes.insert(id.clone(), take.clone());
    }
    if let Some(key) = &key {
        saved.keys.insert(key.clone(), id.clone());
    }
    keep_moments(&mut saved, &id, &record);
    auto_label_reference(&record, &mut saved, &id, svc.config().repo_root.as_deref());
    saved.labels_rev += 1;
    let count = saved.saved.len();
    svc.agent_state()
        .update(&project_id, |draft| put_saved(draft, &saved))
        .await?;

    let as_key = key
        .as_deref()
        .map(|k| format!(" as {k}"))
        .unwrap_or_default();
    let takes = take
        .as_deref()
        .map(|t| format!(" Takes: {t}."))
        .unwrap_or_default();
    let frames = if strips_ready(&record) {
        format!(
            "\n{} frame strips: look {{mode:\"reference\", ref:\"{id}\"}} shows them.",
            record.strips.len()
        )
    } else {
        format!("\n{}", no_strips_line(&record))
    };
    let mut resp_data = json!({
        "topic": "inspire",
        "id": id,
        "saved": count,
        "strips": record.strips.len(),
        "take": take,
        "key": key,
    });
    let mut text = format!("Saved {id}{as_key} in {project_id} ({count} saved).{takes}{frames}");
    if let Some(dna) = cached_dna.as_ref() {
        let (dna_text, dna_json) =
            crate::ref_dna::format_compact_dna_summary_with_record(dna, Some(&record));
        text.push('\n');
        text.push_str(&dna_text);
        resp_data["dna"] = dna_json;
    }
    let mut answer = ToolResponse::ok(resp_data, text);
    if strips_ready(&record) {
        answer = answer.with_next(format!("look {{mode:\"reference\", ref:\"{id}\"}}"));
    }
    Ok(answer)
}

pub(crate) fn no_strips_line(record: &RefRecord) -> String {
    let why = record
        .no_strips
        .as_deref()
        .unwrap_or("its strips were deleted to keep the disk small");
    let id = &record.id;
    let again = if id.starts_with("yt:") {
        format!(
            "library {{topic:\"inspire\", name:\"measure {id}\"}} downloads and measures it again, or library {{topic:\"inspire\", name:\"save <full path to a copy on this Mac>\", take:\"<what this edit takes>\"}} saves a local copy with its frames."
        )
    } else {
        "library {topic:\"inspire\", name:\"save <full path to a copy on this Mac>\", take:\"<what this edit takes>\"} saves a local copy with its frames.".to_string()
    };
    format!("{id} has no frame strips ({why}). {again}")
}

/// The original's save gate for a take: said, filled in and naming what the edit takes.
fn take_gate(id: &str, key: Option<&str>, take: Option<&str>) -> Result<(), AgentError> {
    let mut faults = Vec::new();
    let placeholder = take.is_some_and(|t| t.contains('<') || t.contains('>'));
    match take {
        None => faults.push("a save says what this edit takes from it (one line; status, the study and look versus show it back)"),
        Some(_) if placeholder => faults.push("the take still has a <...> to fill in with your own words"),
        Some(_) => {}
    }
    if faults.is_empty() {
        return Ok(());
    }
    let name = format!(
        "save {id}{}",
        key.map(|k| format!(" as {k}")).unwrap_or_default()
    );
    let words = match take {
        Some(t) if placeholder => t
            .replace(['<', '>'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        _ => "<structure, pacing, type, color, transitions or sound: what this edit takes>"
            .to_string(),
    };
    let call = call_text(
        "library",
        json!({ "topic": "inspire", "name": name, "take": words }),
    );
    Err(AgentError::InvalidInput(format!(
        "{call}: {}.",
        faults.join("; and ")
    )))
}

pub(crate) fn ref_name(record: Option<&RefRecord>, saved: &SavedRefs, id: &str) -> String {
    let key = saved
        .keys
        .iter()
        .find(|(_, one)| *one == id)
        .map(|(key, _)| key.clone());
    key.or_else(|| record.map(|r| r.channel.clone()))
        .unwrap_or_else(|| id.to_string())
        .chars()
        .take(16)
        .collect()
}

pub(crate) fn numbers_line(record: Option<&RefRecord>) -> String {
    match record {
        Some(r) if r.duration > 0.0 => {
            let cuts = r.shots.saturating_sub(1) as f64;
            format!(
                "{} cuts/s · {} shots in {} s · {} frame strips",
                round2(cuts / r.duration),
                r.shots,
                r.duration.round(),
                r.strips.len()
            )
        }
        _ => "not measured".to_string(),
    }
}

fn decode_jpeg(path: &str) -> Result<RgbaFrameBuffer, AgentError> {
    let img = image::open(path)
        .map_err(|e| AgentError::Internal(format!("strip {path} could not be read: {e}")))?;
    Ok(RgbaFrameBuffer::from_rgba_image(img.to_rgba8()))
}

/// The strips as one picture: each row its label above it, on the original's dark ground.
fn reference_sheet(strips: &[&Strip]) -> Result<RgbaFrameBuffer, AgentError> {
    let images = strips
        .iter()
        .map(|strip| decode_jpeg(&strip.file))
        .collect::<Result<Vec<_>, _>>()?;
    let width = images.iter().map(|i| i.width).max().unwrap_or(1).max(1);
    let height: u32 = images
        .iter()
        .map(|i| i.height + LABEL_HEIGHT)
        .sum::<u32>()
        .max(1);
    let mut canvas = LookCanvas::new(width, height, SHEET_BG)?;
    let mut y = 0u32;
    for (strip, image) in strips.iter().zip(&images) {
        let start = round2((strip.at - STRIP_LEAD).max(0.0));
        let end = round2(start + 5.0 / 12.0);
        let label = format!(
            "{:.2} s: {}   (frames {start} s to {end} s, 1/12 s apart)",
            strip.at,
            strip.kinds.join(", ")
        );
        canvas.draw_text(&label, 6, y as i32 + 4, 2, [230, 230, 230, 255]);
        canvas.draw_rgba(
            image,
            None,
            0,
            (y + LABEL_HEIGHT) as i32,
            image.width,
            image.height,
        )?;
        y += image.height + LABEL_HEIGHT;
    }
    Ok(canvas.into_rgba())
}

pub(crate) fn resolve_saved_id(saved: &SavedRefs, raw: &str) -> String {
    if let Some(id) = saved.keys.get(raw) {
        return id.clone();
    }
    if let Some(path) = local_path(raw)
        && let Ok(id) = file_ref_id(&path)
    {
        return id;
    }
    extract_ref_id(raw).unwrap_or_else(|| raw.to_string())
}

/// `look {mode:"reference", ref?, t?, page?}`: the saved list, or one reference's strips.
pub(crate) async fn look_reference(
    svc: &AgentService,
    caller: &CallerContext,
    project_id: &str,
    rev: u64,
    state: &AgentState,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let data_dir = svc.config().data_dir.clone();
    let mut saved = saved_refs(state);
    let asked = input
        .get("ref")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(raw) = asked else {
        if saved.saved.is_empty() {
            return Ok(ToolResponse::ok(
                json!({ "mode": "reference", "saved": [] }),
                format!(
                    "saved references: none in this project. library {{topic:\"inspire\", search:\"{DEFAULT_SEARCH}\"}} finds some; name:\"save yt:<id>\", take:\"<what this edit takes>\" saves one, or name:\"save <full path>\" saves a video file on this Mac with its frames."
                ),
            ));
        }
        let lines: Vec<String> = saved
            .saved
            .iter()
            .map(|id| {
                let record = read_record(&data_dir, id);
                let title = record.as_ref().map_or(format!("\"{id}\""), |r| {
                    crate::ref_names::name_by(&r.title, &r.channel)
                });
                let take = saved
                    .takes
                    .get(id)
                    .map(|t| format!(" · takes: {t}"))
                    .unwrap_or_default();
                format!("{id} {title} · {}{take}", numbers_line(record.as_ref()))
            })
            .collect();
        return Ok(ToolResponse::ok(
            json!({ "mode": "reference", "saved": saved.saved }),
            format!(
                "saved references {} (look {{mode:\"reference\", ref:\"<id>\", t?}} shows one's frame strips):\n{}",
                saved.saved.len(),
                lines.join("\n")
            ),
        ));
    };
    let id = resolve_saved_id(&saved, raw);
    let Some(record) = read_record(&data_dir, &id) else {
        return Err(AgentError::NotFound(format!(
            "{id} is not in kino's references: library {{topic:\"inspire\", name:\"save {id}\", take:\"<what this edit takes>\"}} adds it."
        )));
    };
    if !strips_ready(&record) {
        return Err(AgentError::InvalidInput(no_strips_line(&record)));
    }
    let t = input.get("t").and_then(Value::as_f64);
    let (shown, where_words): (Vec<&Strip>, String) = match t {
        Some(t) => {
            let nearest = record
                .strips
                .iter()
                .enumerate()
                .min_by(|a, b| (a.1.at - t).abs().total_cmp(&(b.1.at - t).abs()))
                .map_or(0, |(i, _)| i);
            let from = nearest.saturating_sub(1);
            let to = (nearest + 2).min(record.strips.len());
            let at = record.strips[nearest].at;
            (
                record.strips[from..to].iter().collect(),
                format!("nearest {at}s"),
            )
        }
        None => {
            let pages = record.strips.len().div_ceil(SHEET_ROWS).max(1);
            let page = input
                .get("page")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .clamp(1, pages as u64) as usize;
            let rows = record
                .strips
                .iter()
                .skip((page - 1) * SHEET_ROWS)
                .take(SHEET_ROWS)
                .collect();
            (rows, format!("page {page} of {pages}"))
        }
    };
    let owned: Vec<Strip> = shown.iter().map(|s| (*s).clone()).collect();
    let (dir, pid) = (data_dir.clone(), project_id.to_string());
    let path = tokio::task::spawn_blocking(move || {
        let refs: Vec<&Strip> = owned.iter().collect();
        let sheet = reference_sheet(&refs)?;
        crate::look::cache_picture(&dir, &pid, "reference", rev, &sheet)
    })
    .await
    .map_err(|e| AgentError::Internal(format!("reference sheet failed: {e}")))??;
    let rows: Vec<String> = shown
        .iter()
        .map(|s| format!("{}s {}", s.at, s.kinds.join("+")))
        .collect();
    let times: Vec<f64> = shown.iter().map(|s| s.at).collect();
    let take = saved
        .takes
        .get(&id)
        .map(|t| format!("\nyour take: {t}"))
        .unwrap_or_default();
    saved.studied.retain(|one| *one != id);
    saved.studied.push(id.clone());
    if saved.studied.len() > 20 {
        saved.studied.remove(0);
    }
    let seen = saved.shown.entry(id.clone()).or_default();
    seen.extend(times.iter().copied());
    if seen.len() > 60 {
        let drop = seen.len() - 60;
        seen.drain(0..drop);
    }
    if saved.saved.contains(&id) {
        keep_moments(&mut saved, &id, &record);
        if auto_label_reference(&record, &mut saved, &id, svc.config().repo_root.as_deref()) {
            saved.labels_rev += 1;
        }
    }
    svc.agent_state()
        .update(project_id, |draft| put_saved(draft, &saved))
        .await?;
    // The next label: the first open moment, labeled now when this look showed it, else looked at.
    let label_call = moments_left(&saved, &id).first().map(|&open| {
        if times.iter().any(|at| (at - open).abs() < 0.01) {
            json!({ "tool": "library", "input": { "topic": "inspire", "name": format!("seen {id} @{open} <kinds>: <what you see>") } })
        } else {
            json!({ "tool": "look", "input": { "mode": "reference", "ref": id, "t": open } })
        }
    });
    // seen:"<kinds>: <words>" looks and labels that moment in one call (the same label as library
    // inspire "seen <ref> @<moment> <kinds>: <words>", saved after the look).
    let asked = input
        .get("seen")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|words| !words.is_empty());
    let (labeled, labeled_next) = match asked {
        Some(words) => {
            let moments = if saved.saved.contains(&id) {
                onscreen_moments(&record)
            } else {
                Vec::new()
            };
            let place = (caller, project_id);
            Box::pin(seen_in_look(
                svc,
                place,
                (&id, t),
                (&moments, &times),
                words,
            ))
            .await
        }
        None => (String::new(), None),
    };
    let mut data =
        json!({ "mode": "reference", "rev": rev, "ref": id, "strips": times, "path": path });
    let mut text = format!(
        "reference {id} strips ({where_words}): {}. Each row: 6 frames 1/12 s apart from 0.25 s before the moment, 240 px wide.{take}\n{REFERENCE_LOOKUP}{labeled}",
        rows.join(" · ")
    );
    if let Some(dna) = crate::ref_dna::load_cached_ref_dna_for_record(&data_dir, &record) {
        let (dna_text, dna_json) =
            crate::ref_dna::format_compact_dna_summary_with_record(&dna, Some(&record));
        text.push('\n');
        text.push_str(&dna_text);
        data["dna"] = dna_json;
    }
    let answer = ToolResponse::ok(data, text);
    Ok(match labeled_next.or(label_call) {
        Some(call) => with_call(answer, call),
        None => answer,
    })
}

/// look {mode:"reference", seen}: the label saved at the moment this look showed nearest `t`, as
/// the answer's extra line and its next call (the original's referenceLook `seen`).
async fn seen_in_look(
    svc: &AgentService,
    (caller, project_id): (&CallerContext, &str),
    (id, t): (&str, Option<f64>),
    (moments, shown): (&[f64], &[f64]),
    words: &str,
) -> (String, Option<Value>) {
    let mut targets: Vec<f64> = moments
        .iter()
        .copied()
        .filter(|moment| shown.iter().any(|at| (at - moment).abs() < 0.01))
        .collect();
    targets.sort_by(|a, b| {
        let near = |moment: f64| (moment - t.unwrap_or(moment)).abs();
        near(*a).total_cmp(&near(*b))
    });
    let Some(target) = targets.first() else {
        let how = if moments.is_empty() {
            String::new()
        } else {
            let list: Vec<String> = moments.iter().map(f64::to_string).collect();
            format!(
                " ({}): look {{mode:\"reference\", ref:\"{id}\", t:<one of them>, seen:\"<kinds>: <what you see>\"}}",
                list.join(", ")
            )
        };
        return (
            format!("\nseen not saved: this look shows no one of its moments{how}."),
            None,
        );
    };
    let line = format!("{id} @{target} {words}");
    match Box::pin(crate::inspire_verbs::label_seen(
        svc, caller, project_id, &line,
    ))
    .await
    {
        Ok(saved) => {
            let next = saved
                .data
                .get("nextCall")
                .filter(|call| !call.is_null())
                .cloned();
            (format!("\n{}", saved.text), next)
        }
        Err(error) => {
            let message = match error {
                AgentError::InvalidInput(message) | AgentError::NotFound(message) => message,
                other => other.to_string(),
            };
            (format!("\nseen not saved: {message}"), None)
        }
    }
}

/// An answer's next call, as text and as `data.nextCall`.
pub(crate) fn with_call(mut answer: ToolResponse, call: Value) -> ToolResponse {
    let text = call_text(call["tool"].as_str().unwrap_or(""), call["input"].clone());
    answer.data["nextCall"] = call;
    answer.with_next(text)
}

/// What `look versus` needs to draw one revision beside the saved references.
pub(crate) struct VersusLook<'a> {
    pub svc: &'a AgentService,
    pub project_id: &'a str,
    pub rev: u64,
    pub doc: Arc<Document>,
    pub state: &'a AgentState,
}

/// A label this close to a reference moment (s) describes it (the original's SEEN_NEAR).
const SEEN_NEAR: f64 = 1.0;
/// The most characters of a label's words a versus row prints (SEEN_WORDS).
const SEEN_WORDS: usize = 40;

/// What the reference shows on screen near `at`, from its saved labels: `type, overlay "WORDS"`,
/// or `None` without a label within a second.
fn seen_at(labels: &[SeenLabel], at: f64) -> Option<String> {
    if !at.is_finite() {
        return None;
    }
    let mut best: Option<&SeenLabel> = None;
    for entry in labels {
        if !entry.at.is_finite() || (entry.at - at).abs() > SEEN_NEAR {
            continue;
        }
        if best.is_none_or(|b| (entry.at - at).abs() < (b.at - at).abs()) {
            best = Some(entry);
        }
    }
    let best = best?;
    let kinds: Vec<&str> = best
        .kinds
        .iter()
        .filter(|kind| !kind.is_empty())
        .map(|kind| {
            if kind == "plain" {
                "plain footage"
            } else {
                kind.as_str()
            }
        })
        .collect();
    let words = best
        .words
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('"', "'");
    let said = if words.is_empty() {
        String::new()
    } else if words.chars().count() > SEEN_WORDS {
        let cut: String = words.chars().take(SEEN_WORDS - 3).collect();
        format!("\"{cut}...\"")
    } else {
        format!("\"{words}\"")
    };
    let line = [kinds.join(", "), said]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!line.is_empty()).then_some(line)
}

/// `look {mode:"versus"}`: rows of yours (left) beside a saved reference's moment (right) at the
/// same place: the opening, the loudest change and the
/// ending beside theirs, the rest by position, the same kind of shot first, a board shot's pinned
/// moment (`move.ref "key@3.13"`) on its own row. Same-kind and pinned rows say the hero-fill and
/// contrast gaps; the softness and accent lines read every row. Records `versus {rev}`.
pub(crate) async fn look_versus(look: VersusLook<'_>) -> Result<ToolResponse, AgentError> {
    use crate::versus_pairs::{
        Moment, Slot, VersusRef, board_shot_kind, edit_loudest, edit_pixel_kind, frame_stats,
        gap_words, mark_end_card, pair_rows, pick_rows, pinned_pairs, pixel_kind, soft_accent,
        soft_accent_lines, strip_moment_stats, why_words,
    };
    let VersusLook {
        svc,
        project_id,
        rev,
        doc,
        state,
    } = look;
    // The whole video: its scenes one after another (components are not played on their own).
    let scenes: Vec<Scene> = doc
        .scenes
        .iter()
        .filter(|s| !s.is_component)
        .cloned()
        .collect();
    let played: f64 = scenes.iter().map(|s| s.duration).sum();
    if scenes.is_empty() || played.is_nan() || played <= 0.0 {
        return Err(AgentError::InvalidInput(
            "versus needs a video longer than 0 s.".to_string(),
        ));
    }
    let saved = saved_refs(state);
    if saved.saved.is_empty() {
        return Err(AgentError::InvalidInput(format!(
            "versus needs a saved reference: library {{topic:\"inspire\", search:\"{DEFAULT_SEARCH}\"}}, then library {{topic:\"inspire\", name:\"save yt:<id>\", take:\"<what this edit takes from it>\"}}; or a video file on this Mac: name:\"save <full path>\"."
        )));
    }
    let data_dir = svc.config().data_dir.clone();
    let records: Vec<(String, Option<RefRecord>)> = saved
        .saved
        .iter()
        .map(|id| (id.clone(), read_record(&data_dir, id)))
        .collect();
    let name = |id: &str| {
        let record = records
            .iter()
            .find(|(one, _)| one == id)
            .and_then(|(_, r)| r.as_ref());
        ref_name(record, &saved, id)
    };
    // Every saved reference as the pins and pairs read it; a reference with strips has a moment
    // at each strip, read off the call's thread.
    let refs: Vec<(VersusRef, Vec<(f64, String)>)> = records
        .iter()
        .map(|(id, record)| {
            let ready = record
                .as_ref()
                .filter(|r| strips_ready(r) && r.duration > 0.0);
            let one = VersusRef {
                id: id.clone(),
                keys: saved
                    .keys
                    .iter()
                    .filter(|(_, of)| *of == id)
                    .map(|(key, _)| key.to_lowercase())
                    .collect(),
                title: record.as_ref().map(|r| r.title.clone()).unwrap_or_default(),
                channel: record
                    .as_ref()
                    .map(|r| r.channel.clone())
                    .unwrap_or_default(),
                length: ready.map_or(1.0, |r| r.duration),
                loudest: record
                    .as_ref()
                    .and_then(|r| r.heard.as_ref())
                    .and_then(|heard| heard["change"]["at"].as_f64()),
                moments: Vec::new(),
            };
            let strips = ready.map_or_else(Vec::new, |r| {
                r.strips.iter().map(|s| (s.at, s.file.clone())).collect()
            });
            (one, strips)
        })
        .collect();
    let names: HashMap<String, String> = saved
        .saved
        .iter()
        .map(|id| (id.clone(), name(id)))
        .collect();
    let total = played.max(0.1);
    let count = VERSUS_ROWS.min(((total / 2.0).round() as usize).max(3));
    // The board's shot times are the video's, drawn on its first scene (as the original).
    let board = doc.board.clone().filter(|board| !board.shots.is_empty());
    // fit_music's cues first, else the music's saved song shape, so a hand-cut edit has one too.
    let peak = doc.cues.as_deref().and_then(edit_loudest).or_else(|| {
        let refs: Vec<&Scene> = scenes.iter().collect();
        shape_loudest(svc, &refs)
    });
    let mut files: HashMap<String, Option<String>> = HashMap::new();
    for shot in board.iter().flat_map(|board| &board.shots) {
        if shot.media == "none" || files.contains_key(&shot.media) {
            continue;
        }
        let file = kino_store::parse_media_source(&shot.media)
            .and_then(|src| svc.media().read_record(&src.id).ok().flatten())
            .and_then(|record| record.name);
        files.insert(shot.media.clone(), file);
    }
    // The drift, range and skeleton gap lines, read before the rows' frames.
    let first = doc.scenes.iter().find(|scene| !scene.is_component);
    let cuts = match first {
        Some(scene) => crate::check::drawn_cuts_for(svc, &doc, scene).await,
        None => Vec::new(),
    };
    let above = reference_lines(svc, project_id, rev, &doc, &cuts, state, &records).await?;
    let paced: Vec<(String, String)> = (saved.saved.iter())
        .filter(|id| Purpose::saved(state, id, has_footage(&doc)).pacing)
        .map(|id| (id.clone(), name(id)))
        .collect();
    let seen_labels = saved.seen.clone();
    // Softness and accent are light: read only beside references saved for it.
    let footage = has_footage(&doc);
    let for_light: Vec<bool> = (saved.saved.iter())
        .map(|id| Purpose::saved(state, id, footage).color)
        .collect();
    let media = StageMedia::new(svc.media());
    let pid = project_id.to_string();
    let dir = data_dir.clone();
    let versus_doc = Arc::clone(&doc);
    let drawn_cuts = cuts.clone();
    let programs = first.is_some_and(|scene| kino_quality::has_program(&doc, scene));
    let plan = tokio::task::spawn_blocking(move || -> Result<VersusPlan, AgentError> {
        let (pace, slowest) =
            crate::picture_pace::versus_pace(&media, &dir, &versus_doc, (&pid, rev), &paced)?;
        let scene_refs: Vec<&Scene> = scenes.iter().collect();
        let refs: Vec<VersusRef> = refs
            .into_iter()
            .map(|(mut one, strips)| {
                one.moments = strips
                    .into_iter()
                    .map(|(at, file)| {
                        let stats = strip_moment_stats(Path::new(&file), STRIP_FRAMES);
                        crate::versus_pairs::RefMoment {
                            at,
                            kind: stats.as_ref().map_or("footage", pixel_kind),
                            file,
                            stats,
                        }
                    })
                    .collect();
                mark_end_card(&mut one.moments);
                one
            })
            .collect();
        let (pins, missing, waiting) = board
            .as_ref()
            .map_or_else(Default::default, |board| pinned_pairs(board, &refs));
        // The rows: (row, frame time, board kind, pin).
        let mut rows = Vec::new();
        let mut not_shown = Vec::new();
        if let Some(board) = &board {
            let file_of = |src: &str| files.get(src).cloned().flatten();
            let mut moments = Vec::new();
            let mut kinds = HashMap::new();
            for (index, shot) in board.shots.iter().enumerate() {
                if !shot.cue.is_finite() || shot.dur.is_nan() || shot.dur <= 0.0 {
                    continue;
                }
                // One moment for each picture its programs draw.
                for (start, end) in
                    crate::skeleton::cut_at(shot.cue, shot.cue + shot.dur, &drawn_cuts)
                {
                    moments.push(Moment {
                        start,
                        end,
                        at: round2((start + end) / 2.0),
                        shot: Some(index + 1),
                    });
                }
                // A shot without media is type on a card, unless a program draws it: then its
                // pixels say.
                if shot.media != "none" || !programs {
                    kinds.insert(index + 1, board_shot_kind(board, index, &file_of));
                }
            }
            let pin_of = |shot: Option<usize>| pins.iter().find(|pin| Some(pin.shot) == shot);
            // One row for each pinned moment (the first shot that pins it).
            let mut first_pins: Vec<(String, usize)> = Vec::new();
            for (index, moment) in moments.iter().enumerate() {
                if let Some(pin) = pin_of(moment.shot) {
                    let key = format!("{}@{}", pin.ref_id, pin.ref_at);
                    if !first_pins.iter().any(|(one, _)| *one == key) {
                        first_pins.push((key, index));
                    }
                }
            }
            let keep: Vec<usize> = first_pins.iter().map(|(_, index)| *index).collect();
            let picked = pick_rows(&moments, count, peak, &keep);
            for (_, index) in &first_pins {
                let shot = moments[*index].shot;
                if !picked.iter().any(|row| row.moment.shot == shot)
                    && let Some(pin) = pin_of(shot)
                {
                    not_shown.push(format!("shot {} {}", shot.unwrap_or(0), pin.pinned));
                }
            }
            for row in picked {
                // The loudest change's row shows the frame just after it.
                let t = match peak {
                    Some(peak) if row.role == "peak" => round2(
                        (peak + 0.1)
                            .max(row.moment.start)
                            .min(row.moment.end - 0.05),
                    ),
                    _ => row.moment.at,
                };
                let kind = row.moment.shot.and_then(|shot| kinds.get(&shot).copied());
                // A pin is on the first picture of its shot.
                let first = moments.iter().find(|m| m.shot == row.moment.shot);
                let pin = if row.extra || first.is_none_or(|m| m.start < row.moment.start) {
                    None
                } else {
                    pin_of(row.moment.shot).cloned()
                };
                rows.push((row, t, t, kind, pin, 0));
            }
        } else {
            let points: Vec<Moment> = (0..count)
                .map(|i| Moment {
                    start: i as f64 / count as f64 * total,
                    end: (i + 1) as f64 / count as f64 * total,
                    at: (i as f64 + 0.5) / count as f64 * total,
                    shot: None,
                })
                .collect();
            for row in pick_rows(&points, count, peak, &[]) {
                let at = match peak {
                    Some(peak) if row.role == "peak" => (peak + 0.1).min(total - 0.05),
                    _ => row.moment.at,
                };
                // The scene this moment of the video plays in, and its time there.
                let (index, t) = scene_at(&scene_refs, at);
                rows.push((row, t, round2(at), None, None, index));
            }
        }
        // Each row drawn at the tile size (its kind and gaps read it) and at SOFT_EDGE, one
        // renderer for each scene the rows fall in.
        let mut tiles: Vec<Option<RgbaFrameBuffer>> = vec![None; rows.len()];
        let mut large: Vec<Option<RgbaFrameBuffer>> = vec![None; rows.len()];
        for (index, scene) in scenes.iter().enumerate() {
            let mine: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].5 == index).collect();
            if mine.is_empty() {
                continue;
            }
            let times: Vec<f64> = mine
                .iter()
                .map(|&i| rows[i].1.min(scene.duration - 0.01).max(0.0))
                .collect();
            let wanted: Vec<(f64, u32)> = times
                .iter()
                .map(|t| (*t, VERSUS_EDGE))
                .chain(times.iter().map(|t| (*t, crate::versus_pairs::SOFT_EDGE)))
                .collect();
            let frames = crate::look::render_sized(&media, &versus_doc, scene, &wanted)?;
            let (small, big) = frames.split_at(mine.len());
            for (k, &i) in mine.iter().enumerate() {
                tiles[i] = small.get(k).cloned();
                large[i] = big.get(k).cloned();
            }
        }
        let tiles: Vec<RgbaFrameBuffer> = tiles.into_iter().flatten().collect();
        let large: Vec<RgbaFrameBuffer> = large.into_iter().flatten().collect();
        if tiles.len() != rows.len() || large.len() != rows.len() {
            return Err(AgentError::Internal(
                "versus drew fewer frames than rows".to_string(),
            ));
        }
        let stats: Vec<_> = tiles
            .iter()
            .map(|f| frame_stats(&f.data, f.width as usize, f.height as usize))
            .collect();
        let slots: Vec<Slot> = rows
            .into_iter()
            .zip(&stats)
            .map(|((row, _, at, kind, pin, _), one)| Slot {
                kind: kind.unwrap_or_else(|| edit_pixel_kind(one, at / total)),
                row,
                at,
                pin,
            })
            .collect();
        let mut pairs = pair_rows(&slots, &refs, total);
        // The craft gaps of each pair of the same kind and each pinned pair; none across kinds.
        for pair in &mut pairs {
            if pair.still.is_some()
                && (pair.same || pair.matched == "pinned")
                && let Some(theirs) = &pair.theirs
            {
                pair.gaps = gap_words(&stats[pair.slot], theirs);
            }
        }
        let mine: Vec<_> = large
            .iter()
            .map(|f| soft_accent(&f.data, f.width as usize, f.height as usize))
            .collect();
        let theirs: Vec<Vec<_>> = (refs.iter().zip(&for_light))
            .filter(|(_, light)| **light)
            .map(|(one, _)| {
                one.moments
                    .iter()
                    .filter_map(|m| m.stats.map(|s| s.soft))
                    .collect()
            })
            .collect();
        let glows = (versus_doc.scenes.iter())
            .flat_map(|scene| &scene.layers)
            .flat_map(|layer| kino_anim::animation_tree_entries(&layer.animations, true, false))
            .flatten()
            .any(|entry| {
                matches!(&entry.animation, kino_schema::Animation::Effect(e) if e.effect == "glow")
            });
        let soft = soft_accent_lines(&mine, &theirs, glows);
        let seen: Vec<Option<String>> = pairs
            .iter()
            .map(|pair| {
                let labels = pair.ref_id.as_ref().and_then(|id| seen_labels.get(id));
                seen_at(labels.map_or(&[][..], Vec::as_slice), pair.ref_at?)
            })
            .collect();
        let labels: Vec<(String, String)> = pairs
            .iter()
            .zip(&seen)
            .map(|(pair, seen)| {
                let slot = &slots[pair.slot];
                let short = match slot.row.role {
                    "opening" => "opening ",
                    "peak" => "loudest ",
                    "ending" => "ending ",
                    _ => "",
                };
                let shot = slot
                    .row
                    .moment
                    .shot
                    .map_or_else(String::new, |s| format!("shot {s} "));
                // The picture's font has no "@": its labels say "at".
                // With a label there, its first kind (the original's `pair.seen` cut at `"` and `,`).
                let kind = seen
                    .as_deref()
                    .map(|seen| {
                        let first = seen.split(" \"").next().unwrap_or_default();
                        format!(" {}", first.split(',').next().unwrap_or_default())
                    })
                    .unwrap_or_default();
                let theirs = match (&pair.ref_id, pair.ref_at, &pair.still) {
                    (Some(id), Some(ref_at), Some(_)) => {
                        let who = match &pair.pinned {
                            Some(pinned) => {
                                format!("pin {}", pinned.split('@').next().unwrap_or_default())
                            }
                            None => names.get(id).cloned().unwrap_or_else(|| id.clone()),
                        };
                        format!("{} {who} at {ref_at}s{kind}", pair.n)
                    }
                    _ => format!("{} no reference still", pair.n),
                };
                (
                    format!("{} {short}{shot}at {}s", pair.n, slot.at),
                    theirs.chars().take(34).collect(),
                )
            })
            .collect();
        let shown: Vec<RgbaFrameBuffer> =
            pairs.iter().map(|pair| tiles[pair.slot].clone()).collect();
        let edit_tiles_rgba: Vec<kino_quality::pixels::RgbaFrame> = shown
            .iter()
            .map(|f| kino_quality::pixels::RgbaFrame {
                width: f.width,
                height: f.height,
                pixels: f.data.clone(),
                cover: None,
                script_issues: Vec::new(),
            })
            .collect();
        let stills: Vec<Option<String>> = pairs.iter().map(|pair| pair.still.clone()).collect();
        let (w, h) = tiles.first().map_or((1, 1), |f| (f.width, f.height));
        let image = versus_image(&shown, w, h, &stills, &labels)?;
        let path = crate::look::cache_picture(&dir, &pid, "versus", rev, &image)?;
        Ok(VersusPlan {
            slots,
            pairs,
            seen,
            not_shown,
            missing,
            waiting,
            soft,
            pace,
            slowest,
            path,
            pool: refs.iter().any(|one| !one.moments.is_empty()),
            edit_tiles: edit_tiles_rgba,
        })
    })
    .await
    .map_err(|e| AgentError::Internal(format!("versus worker failed: {e}")))??;

    let VersusPlan {
        slots,
        pairs,
        seen,
        not_shown,
        missing,
        waiting,
        soft,
        pace,
        slowest,
        path,
        pool,
        edit_tiles,
    } = plan;
    let same = pairs.iter().filter(|p| p.still.is_some() && p.same).count();
    let other = pairs
        .iter()
        .filter(|p| p.still.is_some() && !p.same)
        .count();
    let without = pairs.len() - same - other;
    let mut lines = vec![format!(
        "versus rev {rev}: {} rows, yours (left) beside a saved reference (right) at the same place ({}, the rest by position): {same} of the same kind of shot{}{}. Compare craft (hero size, type, overlays, graphics, motion, holds, contrast), not content or footage colors.",
        pairs.len(),
        if peak.is_none() {
            "opening, ending"
        } else {
            "opening, loudest change, ending"
        },
        if other > 0 {
            format!(", {other} of another kind")
        } else {
            String::new()
        },
        if without > 0 {
            format!(", {without} with no reference still")
        } else {
            String::new()
        }
    )];
    lines.extend(above);
    lines.extend(soft);
    lines.extend(pace);
    if !missing.is_empty() {
        lines.push(format!(
            "not pinned, no saved reference by that key: {} (library inspire name:\"save yt:<id> as <key>\", take:\"<what this edit takes>\").",
            missing.join(", ")
        ));
    }
    if !waiting.is_empty() {
        lines.push(format!(
            "not pinned yet, that reference is saved but not measured yet: {} (look {{mode:\"versus\"}} again in a minute).",
            waiting.join(", ")
        ));
    }
    for id in &saved.saved {
        if let Some(take) = saved.takes.get(id) {
            lines.push(format!(
                "you take from {id} ({}): {take}. Is it on screen?",
                name(id)
            ));
        }
    }
    for (pair, seen) in pairs.iter().zip(&seen) {
        let slot = &slots[pair.slot];
        let shot = slot
            .row
            .moment
            .shot
            .map_or_else(String::new, |s| format!("shot {s} "));
        let mut line = format!(
            "row {} {shot}@{}s: {}",
            pair.n,
            slot.at,
            why_words(pair, slot)
        );
        if let (Some(id), Some(ref_at), Some(_)) = (&pair.ref_id, pair.ref_at, &pair.still) {
            line.push_str(&format!(" ({} @{ref_at}s)", name(id)));
        }
        for extra in pair.gaps.iter().chain(&pair.far).chain(&pair.full) {
            line.push_str("; ");
            line.push_str(extra);
        }
        line.push('.');
        lines.push(line);
        if let (Some(seen), Some(ref_at)) = (seen, pair.ref_at) {
            lines.push(format!("  theirs on screen @{ref_at}s: {seen}"));
        }
    }
    if !not_shown.is_empty() {
        lines.push(format!(
            "not shown (rows full, pin fewer shots to compare each): {}.",
            not_shown.join(", ")
        ));
    }
    if !pool {
        let first = records.first().and_then(|(_, r)| r.as_ref());
        if let Some(record) = first {
            lines.push(no_strips_line(record));
        }
    }
    lines.push(format!("image {}", path.display()));
    let data_rows: Vec<Value> = pairs
        .iter()
        .zip(&seen)
        .map(|(pair, seen)| {
            let slot = &slots[pair.slot];
            let mut one = json!({ "n": pair.n, "at": slot.at, "ref": pair.ref_id, "refAt": pair.ref_at, "match": pair.matched, "role": slot.row.role, "kind": slot.kind });
            if let Some(seen) = seen {
                one["seen"] = json!(seen);
            }
            if let Some(shot) = slot.row.moment.shot {
                one["shot"] = json!(shot);
            }
            if let Some(pinned) = &pair.pinned {
                one["pinned"] = json!(pinned);
            }
            if !pair.gaps.is_empty() {
                one["gaps"] = json!(pair.gaps);
            }
            if let Some(far) = &pair.far {
                one["far"] = json!(far);
            }
            one
        })
        .collect();

    // Structural DNA deltas paired with ready 1-call transfer ops when cached RefDna exists.
    let ref_dnas: Vec<kino_schema::RefDna> = records
        .iter()
        .filter_map(|(_, rec)| {
            rec.as_ref()
                .and_then(|r| crate::ref_dna::load_cached_ref_dna_for_record(&data_dir, r))
        })
        .collect();
    let (dna_lines, dna_deltas) = crate::ref_dna::format_versus_dna_deltas(
        &doc,
        &cuts,
        &edit_tiles,
        &ref_dnas,
        ref_dnas.first().map_or(Purpose::ALL, |dna| {
            Purpose::saved(state, &dna.ref_id, has_footage(&doc))
        }),
    );
    if !dna_lines.is_empty() {
        lines.extend(dna_lines);
    }

    let mut payload = json!({ "mode": "versus", "rev": rev, "path": path, "rows": data_rows });
    if !dna_deltas.is_null() {
        payload["dnaDeltas"] = dna_deltas;
    }
    let answer = ToolResponse::ok(payload, lines.join("\n"));
    Ok(match slowest {
        Some((from, to, one)) => with_call(
            answer,
            json!({ "tool": "look", "input": { "mode": "versus", "from": from as u32, "to": to as u32, "ref": one } }),
        ),
        None => answer,
    })
}

/// The craft rows of a reference_drift finding versus reads.
const CRAFT_ROWS: [&str; 6] = [
    "big type on screen ",
    "text entrances word by word ",
    "camera still ",
    "camera moving ",
    "cuts in motion ",
    "longest still hold ",
];

/// How many saved references the skeleton gap reads (the original's `known.slice(0, 4)`).
const SKELETON_REFS: usize = 4;

/// versusLook's lines above the rows: each scene's reference_drift craft rows from the full check
/// kept for this revision, its reference_range findings when 2 or more references are measured,
/// and the skeleton gap to each of the first saved references.
async fn reference_lines(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: &Arc<Document>,
    drawn_cuts: &[f64],
    state: &AgentState,
    records: &[(String, Option<RefRecord>)],
) -> Result<Vec<String>, AgentError> {
    // The saved references with a measure of what they were saved for (check_facts.rs keeps only
    // those), from the records this call already read.
    let footage = has_footage(doc);
    let purposes: Vec<Purpose> = records
        .iter()
        .filter(|(_, record)| {
            record
                .as_ref()
                .is_some_and(|r| r.duration > 0.0 && r.look.is_some())
        })
        .map(|(id, _)| Purpose::saved(state, id, footage))
        .filter(|purpose| purpose.color || purpose.words || purpose.pacing)
        .collect();
    let measured = purposes.len();
    let (job_svc, pid, job_doc, job_state) = (
        svc.clone(),
        project_id.to_string(),
        Arc::clone(doc),
        state.clone(),
    );
    let scenes = tokio::task::spawn_blocking(move || {
        let scenes: Vec<&Scene> = job_doc.scenes.iter().filter(|s| !s.is_component).collect();
        crate::check::versus_findings(&job_svc, &pid, rev, &job_doc, &job_state, &scenes, measured)
    })
    .await
    .map_err(|e| AgentError::Internal(format!("versus check worker failed: {e}")))??;
    let codes = crate::refs::assign_codes(&state.codes, doc, &Default::default());
    let where_of = |scene_id: &str| {
        if scenes.len() > 1 {
            format!("{} ", crate::refs::ref_name(scene_id, &codes))
        } else {
            String::new()
        }
    };
    let mut drift = Vec::new();
    for scene in &scenes {
        let at = where_of(&scene.scene_id);
        match &scene.drift {
            Some(findings) => {
                for finding in findings {
                    let measured = finding.measured.as_deref().unwrap_or("");
                    for row in measured
                        .split("; ")
                        .filter(|row| CRAFT_ROWS.iter().any(|craft| row.starts_with(craft)))
                    {
                        drift.push(format!("{at}reference_drift off: {row}"));
                    }
                }
            }
            None => drift.push(format!(
                "{at}reference_drift not measured on this revision: check measures it."
            )),
        }
    }
    if drift.is_empty() {
        drift.push("reference_drift: near the references in the craft measured.".to_string());
    }
    let mut range = Vec::new();
    let mut range_measured = false;
    for scene in &scenes {
        let Some(findings) = &scene.range else {
            continue;
        };
        range_measured = true;
        let at = where_of(&scene.scene_id);
        for finding in findings {
            let required = finding.required.as_deref().unwrap_or("");
            let theirs = strip_inside_prefix(required);
            range.push(format!(
                "{at}outside your {measured} references: {} (theirs: {theirs}). check lists each fix.",
                finding.measured.as_deref().unwrap_or("")
            ));
        }
    }
    if measured >= 2 && range_measured && range.is_empty() {
        let compared: Vec<&str> = [
            (
                purposes.iter().filter(|p| p.color).count() >= 2,
                "brightness, contrast, dark share",
            ),
            (purposes.iter().any(|p| p.words), "text per 10 s"),
            (purposes.iter().any(|p| p.sound), "voice"),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, what)| what)
        .collect();
        if !compared.is_empty() {
            range.push(format!(
                "inside your {measured} references in {}.",
                compared.join(", ")
            ));
        }
    }
    let ours = crate::skeleton::edit_shots(doc, drawn_cuts);
    for (id, record) in records.iter().take(SKELETON_REFS) {
        let Some(record) = record else {
            continue;
        };
        let Some(skeleton) = record.cuts.as_deref().and_then(|cuts| {
            crate::skeleton::reference_skeleton(
                Some(&record.title),
                record.duration,
                cuts,
                record.fps,
            )
        }) else {
            continue;
        };
        let text = record
            .fingerprint
            .as_ref()
            .and_then(|f| f.text.as_ref())
            .map(|text| {
                let e = &text.examples;
                let reveals: Vec<f64> = [&e.whole, &e.words, &e.letters, &e.slides, &e.grows]
                    .into_iter()
                    .flatten()
                    .copied()
                    .collect();
                crate::skeleton::skeleton_text(&skeleton, &reveals, Some(text.share))
            });
        if !(Purpose::saved(state, id, footage)).cutting() {
            continue;
        }
        if let Some(line) = crate::skeleton::skeleton_gap(id, &skeleton, text.as_ref(), &ours) {
            range.push(line);
        }
    }
    drift.extend(range);
    Ok(drift)
}

/// A reference_range finding's required words without "inside your N saved references: ".
fn strip_inside_prefix(required: &str) -> &str {
    let Some(rest) = required.strip_prefix("inside your ") else {
        return required;
    };
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return required;
    }
    rest[digits..]
        .strip_prefix(" saved references: ")
        .unwrap_or(required)
}

/// What one versus worked out off the call's thread.
struct VersusPlan {
    slots: Vec<crate::versus_pairs::Slot>,
    pairs: Vec<crate::versus_pairs::Pair>,
    seen: Vec<Option<String>>,
    not_shown: Vec<String>,
    missing: Vec<String>,
    waiting: Vec<String>,
    soft: Vec<String>,
    /// How often the picture is a new one, beside the references, and the stretch furthest apart.
    pace: Vec<String>,
    slowest: Option<crate::picture_pace::Next>,
    path: PathBuf,
    /// Some saved reference has moments.
    pool: bool,
    /// Rendered tiles of the edit for structural Oklab DNA delta comparison.
    edit_tiles: Vec<kino_quality::pixels::RgbaFrame>,
}

/// The loudest change of an edit cut without fit_music, in seconds: each heard music layer's saved
/// song shape has its played section with the most weight (not the intro or outro), the earliest
/// of those, in the video's time over its scenes one after another.
fn shape_loudest(svc: &AgentService, scenes: &[&Scene]) -> Option<f64> {
    let mut best: Option<f64> = None;
    let mut offset = 0.0;
    for scene in scenes {
        for layer in scene
            .layers
            .iter()
            .filter(|layer| crate::heard_speech::heard(layer))
        {
            let Some(file) = crate::audio_measure::library_file(svc, layer) else {
                continue;
            };
            let sections: Option<Vec<kino_audio_plan::beats::SongSection>> =
                crate::timeline_ops::saved_song_shape(&file)
                    .and_then(|shape| serde_json::from_value(shape["sections"].clone()).ok());
            let change = sections.and_then(|sections| {
                kino_audio_plan::music::loudest_played(scene, &layer.src, &sections)
            });
            if let Some((time, _)) = change {
                let time = offset + time;
                best = Some(best.map_or(time, |b: f64| b.min(time)));
            }
        }
        offset += scene.duration;
    }
    best.map(round2)
}

/// Where a moment `at` of the whole video falls: the index of the scene it plays in (of `scenes`,
/// one after another) and its time there (the original's versus walk over the scenes).
pub(crate) fn scene_at(scenes: &[&Scene], at: f64) -> (usize, f64) {
    let mut local = at;
    let mut index = 0;
    for (i, scene) in scenes.iter().enumerate() {
        index = i;
        if local < scene.duration {
            break;
        }
        if i + 1 < scenes.len() {
            local -= scene.duration;
        }
    }
    (index, round2(local.min(scenes[index].duration)))
}

/// Records that this revision was seen beside the references.
pub(crate) async fn record_versus(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
) -> Result<(), AgentError> {
    svc.agent_state()
        .update(project_id, |draft| {
            draft
                .extra
                .insert("versus".to_string(), json!({ "rev": rev }));
        })
        .await?;
    Ok(())
}

fn versus_image(
    frames: &[RgbaFrameBuffer],
    w: u32,
    h: u32,
    stills: &[Option<String>],
    labels: &[(String, String)],
) -> Result<RgbaFrameBuffer, AgentError> {
    const GAP: u32 = 8;
    let theirs: Vec<Option<RgbaFrameBuffer>> = stills
        .iter()
        .map(|file| {
            let strip = decode_jpeg(file.as_deref()?).ok()?;
            Some(strip)
        })
        .collect();
    let row_h = |i: usize| -> u32 {
        let their_h = theirs[i].as_ref().map_or(0, |strip| {
            let frame_w = (strip.width / STRIP_FRAMES).max(1);
            strip.height * w / frame_w
        });
        h.max(their_h) + LABEL_HEIGHT
    };
    let height: u32 = (0..frames.len()).map(row_h).sum::<u32>().max(1);
    let mut canvas = LookCanvas::new(w * 2 + GAP, height, SHEET_BG)?;
    let mut y = 0u32;
    for (i, frame) in frames.iter().enumerate() {
        let (mine, other) = &labels[i];
        canvas.draw_text(mine, 4, y as i32 + 4, 2, [230, 230, 230, 255]);
        canvas.draw_text(
            other,
            (w + GAP + 4) as i32,
            y as i32 + 4,
            2,
            [230, 230, 230, 255],
        );
        let top = (y + LABEL_HEIGHT) as i32;
        canvas.draw_rgba(frame, None, 0, top, w, h)?;
        if let Some(strip) = &theirs[i] {
            // The moment itself: the 4th of 6 frames (0.25 s after the strip starts).
            let frame_w = (strip.width / STRIP_FRAMES).max(1);
            let crop = CropRect {
                x: frame_w * 3,
                y: 0,
                width: frame_w,
                height: strip.height,
            };
            let dst_h = strip.height * w / frame_w;
            canvas.draw_rgba(strip, Some(crop), (w + GAP) as i32, top, w, dst_h)?;
        }
        y += row_h(i);
    }
    Ok(canvas.into_rgba())
}

/// The references saved, and the ones studied, at a briefed video's first build (`firstBuild`,
/// kept once at revision `rev`): the final render's reference gate counts only these.
pub(crate) fn note_first_build(state: &mut AgentState, building: bool, rev: u64) {
    if !building || state.extra.contains_key("firstBuild") || !crate::viewer::has_brief(state) {
        return;
    }
    let refs = saved_refs(state);
    state.extra.insert(
        "firstBuild".to_string(),
        json!({ "rev": rev, "saved": refs.saved, "studied": refs.studied }),
    );
}

/// Some reference is saved now that was saved or studied before the first build, or the video
/// has no first build kept: else references saved afterwards only to pass the gate.
fn saved_before_build(state: &AgentState, saved: &[String]) -> bool {
    let Some(first) = state.extra.get("firstBuild") else {
        return true;
    };
    let early = |key: &str| {
        first[key]
            .as_array()
            .is_some_and(|ids| saved.iter().any(|id| ids.iter().any(|one| one == id)))
    };
    early("saved") || early("studied")
}

/// The final gate's step when the video was built with no reference saved or studied first, so
/// none saved now can count: the waiver call, whose reason is what happened.
pub(crate) fn built_before_references(state: &AgentState) -> Option<Value> {
    let saved = saved_refs(state).saved;
    let none_early = || {
        let first = &state.extra["firstBuild"];
        ["saved", "studied"]
            .iter()
            .all(|key| first[*key].as_array().is_none_or(Vec::is_empty))
    };
    let late = if saved.is_empty() {
        state.extra.contains_key("firstBuild") && none_early()
    } else {
        !saved_before_build(state, &saved)
    };
    late.then(|| {
        json!({ "tool": "edit", "input": { "ops": [{ "op": "waive_check", "code": REFERENCE_WAIVER, "target": "*", "reason": "built before any reference was saved" }] } })
    })
}

fn versus_seen(state: &AgentState, rev: u64) -> bool {
    state
        .extra
        .get("versus")
        .and_then(|v| v["rev"].as_u64())
        .is_some_and(|seen| rev >= seen && rev - seen <= VIEWER_RECENT)
}

/// What a final render of one scene still waits for about its references.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ReferenceWait {
    /// A scene of 5 s or more, and none is saved.
    NoneSaved,
    /// The video was built before any was saved or studied, and one saved now does not count: the
    /// waiver call.
    BuiltBefore(Value),
}

/// The one answer to what `scene` waits for: the render refuses by it (`reference_refusal`), and
/// `final_gates` lists it. A `reference` waiver on the scene or on everything lets it go.
pub(crate) fn reference_wait(
    state: &AgentState,
    doc: &Document,
    scene: &Scene,
) -> Option<ReferenceWait> {
    let none_saved = saved_refs(state).saved.is_empty();
    if crate::final_gates::waived(doc, REFERENCE_WAIVER, scene)
        || (none_saved && scene.duration < REFERENCE_SKIP_UNDER)
    {
        return None;
    }
    built_before_references(state)
        .map(ReferenceWait::BuiltBefore)
        .or(none_saved.then_some(ReferenceWait::NoneSaved))
}

/// The reference gate's rules the project's own state answers, without a look: no saved
/// references, or references saved after the edit was built. None when they are met or skipped.
pub(crate) fn reference_refusal(
    state: &AgentState,
    caller: &CallerContext,
    doc: &Document,
    scene: &Scene,
    still: bool,
    duration: Option<f64>,
) -> Option<ToolResponse> {
    if references_skipped(caller, doc, scene, still, duration) {
        return None;
    }
    match reference_wait(state, doc, scene)? {
        ReferenceWait::NoneSaved => Some(ToolResponse::error(
            "reference_needed",
            format!(
                "No saved reference edits: a final render needs {REFERENCES_WANTED}+ reference edits like this one, saved and studied, so the video is held to something finished."
            ),
        )
        .with_next(format!(
            "library {{topic:\"inspire\", search:\"{DEFAULT_SEARCH}\"}}, then library {{topic:\"inspire\", name:\"save yt:<id>\", take:\"<what this edit takes from it>\"}}; save {REFERENCES_WANTED}, study their strips, then render final again. {SKIP_REFERENCES}"
        ))),
        // A briefed video: only references saved before its first build, or studied before it,
        // held the edit to something finished. Ones saved afterwards to pass do not count.
        ReferenceWait::BuiltBefore(call) => {
            let first = &state.extra["firstBuild"];
            let mut refused = ToolResponse::error(
                "reference_needed",
                format!(
                    "This edit was built without references: none was saved or studied before the first build (rev {}), and one saved now does not count.",
                    first["rev"]
                ),
            )
            .with_next(format!(
                "{} (say it in your last message too). A draft render is allowed now.",
                crate::brief_save::call_text(&call)
            ));
            refused.data["nextCall"] = call;
            Some(refused)
        }
    }
}

const SKIP_REFERENCES: &str = "Nothing fits, or a small job: skip it yourself, no need to ask the person: edit waive_check {code:\"reference\", target:\"*\", reason}. A draft render is allowed now.";

/// The person's own renders, stills, cut-short renders and a waiver skip the reference gate.
fn references_skipped(
    caller: &CallerContext,
    doc: &Document,
    scene: &Scene,
    still: bool,
    duration: Option<f64>,
) -> bool {
    caller.channel == "desktop"
        || still
        || duration.is_some_and(|d| d < scene.duration - 0.01)
        || crate::final_gates::waived(doc, REFERENCE_WAIVER, scene)
}

/// The final render's reference gate, run last as the original does: no saved reference on a
/// scene of 5 s or more refuses `reference_needed`; saved but this revision not yet seen beside
/// them runs look versus inside the call and says where the picture is: what differs is said only
/// when look versus is asked for. The person's own calls, stills, cut-short renders and a
/// `reference` waiver skip it.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn reference_gate(
    svc: &AgentService,
    caller: &CallerContext,
    project_id: &str,
    rev: u64,
    doc: &Arc<Document>,
    scene: &Scene,
    still: bool,
    duration: Option<f64>,
) -> Result<Result<String, ToolResponse>, AgentError> {
    if references_skipped(caller, doc, scene, still, duration) {
        return Ok(Ok(String::new()));
    }
    let state = svc.agent_state().read(project_id).await?;
    if let Some(refused) = reference_refusal(&state, caller, doc, scene, still, duration) {
        return Ok(Err(refused));
    }
    if saved_refs(&state).saved.is_empty() {
        return Ok(Ok(String::new()));
    }
    if versus_seen(&state, rev) {
        return Ok(Ok(String::new()));
    }
    let shown = Box::pin(look_versus(VersusLook {
        svc,
        project_id,
        rev,
        doc: Arc::clone(doc),
        state: &state,
    }))
    .await;
    match shown {
        Ok(answer) => {
            record_versus(svc, project_id, rev).await?;
            Ok(Ok(format!(
                "\nrev {rev} beside your saved references: {}. look {{mode:\"versus\"}} says what differs.",
                answer.data["path"].as_str().unwrap_or_default()
            )))
        }
        Err(error) => Ok(Err(ToolResponse::error(
            "reference_needed",
            format!(
                "rev {rev} was not seen beside the saved references, and kino could not run look versus for it ({error})."
            ),
        )
        .with_next(format!("look {{mode:\"versus\"}}, then render final again. {SKIP_REFERENCES}")))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Another YouTube result is no way on while every YouTube download waits.
    #[test]
    fn a_bot_check_names_a_file_or_going_on_without_references() {
        let state: AgentState = serde_json::from_value(
            json!({ "version": 1, "refSearches": [{ "kind": "videos", "ids": ["yt:sample00002"] }] }),
        )
        .expect("state");
        let dir = std::env::temp_dir();
        let say = |why| not_downloaded(&dir, &state, "yt:sample00001", why, None, &[]);
        let next = |answer: &ToolResponse| answer.next.clone().unwrap_or_default();
        let gone = say("it is private");
        assert!(next(&gone).contains("save yt:sample00002"), "{gone:?}");
        let paused = say(crate::ref_fetch::BOT_CHECK);
        assert!(!paused.ok && paused.text.contains("15 minutes"));
        assert!(
            paused.text.contains("save /full/path.mp4"),
            "{}",
            paused.text
        );
        assert!(next(&paused).contains("waive_check"), "{paused:?}");
        assert!(!format!("{} {}", paused.text, next(&paused)).contains("sample00002"));
    }

    #[test]
    fn strip_moments_join_close_ones_and_keep_kinds() {
        let moments = strip_moments(&[1.0, 4.0], &[1.3, 7.0]);
        assert_eq!(
            moments,
            vec![
                (1.0, vec!["cut".to_string(), "motion".to_string()]),
                (4.0, vec!["cut".to_string()]),
                (7.0, vec!["motion".to_string()]),
            ]
        );
        let cuts: Vec<f64> = (0..40).map(|i| f64::from(i) * 2.0).collect();
        assert_eq!(strip_moments(&cuts, &[]).len(), CUT_SPREAD);
    }

    /// versus's range line says theirs without the "inside your N saved references: " lead.
    #[test]
    fn a_range_line_keeps_only_their_span() {
        assert_eq!(
            strip_inside_prefix("inside your 3 saved references: 40 to 120"),
            "40 to 120"
        );
        assert_eq!(
            strip_inside_prefix("2.1 to 4 per 10 s, as your references"),
            "2.1 to 4 per 10 s, as your references"
        );
    }

    #[test]
    fn a_take_names_what_the_edit_takes() {
        assert!(take_gate("yt:abc", None, Some("pacing: fast cuts on the beat")).is_ok());
        let none = take_gate("yt:abc", Some("teaser"), None)
            .unwrap_err()
            .to_string();
        assert!(
            none.contains("\"name\":\"save yt:abc as teaser\""),
            "{none}"
        );
        assert!(none.contains("a save says what this edit takes"), "{none}");
        // Plain words are sorted by kino, not refused.
        for (said, kept) in [
            ("nice", "structure: nice"),
            ("hard cuts on the snare", "pacing: hard cuts on the snare"),
            ("big serif titles", "type: big serif titles"),
            (
                "the foley under the hands",
                "sound: the foley under the hands",
            ),
            ("pacing: slow holds", "pacing: slow holds"),
            ("its warm light", "color: its warm light"),
        ] {
            assert_eq!(sorted_take(said), kept);
        }
        assert_eq!(
            several_refs("save yt:sample00010, yt:sample00009"),
            Some(vec![
                "yt:sample00010".to_string(),
                "yt:sample00009".to_string()
            ])
        );
        assert_eq!(several_refs("save yt:sample00010 as launch"), None);
        assert_eq!(
            clean_take("  big   type,  hard cuts. "),
            "big type,  hard cuts".replace("  ", " ")
        );
        assert!(!is_key("-bad"));
        assert!(is_key("phone-film"));
    }

    #[test]
    fn the_first_build_of_a_briefed_video_keeps_the_references_saved_then() {
        let mut state = AgentState::default();
        state.extra.insert(
            STATE_KEY.to_string(),
            json!({ "saved": ["r1"], "studied": ["r0"] }),
        );
        // No brief, or no build: nothing kept.
        note_first_build(&mut state, true, 2);
        assert!(!state.extra.contains_key("firstBuild"));
        state.brief = Some(json!({ "goal": "a teaser" }));
        note_first_build(&mut state, false, 2);
        assert!(!state.extra.contains_key("firstBuild"));
        note_first_build(&mut state, true, 3);
        assert_eq!(
            state.extra["firstBuild"],
            json!({ "rev": 3, "saved": ["r1"], "studied": ["r0"] })
        );
        // Kept once: a later build does not move it.
        note_first_build(&mut state, true, 7);
        assert_eq!(state.extra["firstBuild"]["rev"], 3);
        assert!(built_before_references(&state).is_none());
        // Only references saved after it: the gate asks for the waiver.
        state.extra.insert(
            STATE_KEY.to_string(),
            json!({ "saved": ["r2"], "studied": ["r2"] }),
        );
        let call = built_before_references(&state).expect("saved after the build");
        assert_eq!(call["input"]["ops"][0]["code"], REFERENCE_WAIVER);
        // Built with none at all: saving now would not count either, so it is the same step.
        state.extra.insert(
            "firstBuild".to_string(),
            json!({ "rev": 3, "saved": [], "studied": [] }),
        );
        state
            .extra
            .insert(STATE_KEY.to_string(), json!({ "saved": [], "studied": [] }));
        assert_eq!(built_before_references(&state), Some(call));
    }

    #[test]
    fn auto_label_reference_populates_kinds_unlocks_moments_and_preserves_manual_seen() {
        let dir = std::env::temp_dir().join(format!("kino-autolabel-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let strip_path = dir.join("01.jpg");
        // 6-frame strip (6 * 64 x 64) with dark/red alternating bars for overlay/color cues.
        let mut img = image::RgbImage::new(STRIP_FRAMES * 64, 64);
        for (x, y, px) in img.enumerate_pixels_mut() {
            let stripe = ((x / 4) + (y / 4)) % 2 == 0;
            *px = if stripe {
                image::Rgb([240, 40, 40])
            } else {
                image::Rgb([15, 15, 20])
            };
        }
        img.save(&strip_path).unwrap();

        let comp_strip_path = dir.join("02.jpg");
        // High-contrast black/white geometric grid strip for composite edges.
        let mut comp_img = image::RgbImage::new(STRIP_FRAMES * 64, 64);
        for (x, y, px) in comp_img.enumerate_pixels_mut() {
            let stripe = ((x / 3) + (y / 3)) % 2 == 0;
            *px = if stripe {
                image::Rgb([250, 250, 250])
            } else {
                image::Rgb([10, 10, 10])
            };
        }
        comp_img.save(&comp_strip_path).unwrap();

        let record = RefRecord {
            id: "ref:auto".to_string(),
            title: "auto.mp4".to_string(),
            channel: "local file".to_string(),
            file: None,
            duration: 12.0,
            shots: 3,
            strips: vec![
                Strip {
                    at: 1.0,
                    kinds: vec!["cut".into()],
                    file: strip_path.to_string_lossy().into_owned(),
                },
                Strip {
                    at: 6.0,
                    kinds: vec!["motion".into()],
                    file: comp_strip_path.to_string_lossy().into_owned(),
                },
                Strip {
                    at: 11.0,
                    kinds: vec!["steady".into()],
                    file: strip_path.to_string_lossy().into_owned(),
                },
            ],
            no_strips: None,
            pictures: None,
            cuts: Some(vec![1.0, 6.0]),
            fps: Some(30.0),
            look: Some(RefLook {
                brightness: 0.45,
                contrast: Some(0.65),
                dark_share: Some(0.2),
            }),
            heard: Some(json!({
                "voice": [[5.5, 7.0]],
                "sounds": [{ "t": 5.5, "d": 2.0, "top": [["Speech", 0.82]] }]
            })),
            fingerprint: Some(crate::ref_text::RefFingerprint {
                version: 1,
                seconds: 12.0,
                text_hits: [1.0, 1.25]
                    .map(|t| crate::ref_text::TextHit {
                        t,
                        text: "BIG TITLE".to_string(),
                        plain: false,
                    })
                    .to_vec(),
                ..Default::default()
            }),
            dna_stamp: None,
        };

        let mut saved = SavedRefs::default();
        keep_moments(&mut saved, &record.id, &record);
        // Supply one manual label at 11.0s before auto-labeling runs.
        saved.seen.insert(
            record.id.clone(),
            vec![SeenLabel {
                at: 11.0,
                kinds: vec!["made".to_string()],
                words: "manual note kept".to_string(),
            }],
        );
        assert!(auto_label_reference(&record, &mut saved, &record.id, None));
        assert!(moments_left(&saved, &record.id).is_empty());

        let labels = &saved.seen[&record.id];
        let at_1 = labels.iter().find(|l| (l.at - 1.0).abs() < 0.01).unwrap();
        assert!(at_1.kinds.contains(&"type".to_string()), "{at_1:?}");
        assert!(at_1.kinds.contains(&"color".to_string()), "{at_1:?}");
        assert!(
            at_1.kinds.contains(&"overlay".to_string())
                || at_1.kinds.contains(&"composite".to_string()),
            "{at_1:?}"
        );
        assert!(at_1.words.contains("BIG TITLE"), "{at_1:?}");

        let at_6 = labels.iter().find(|l| (l.at - 6.0).abs() < 0.01).unwrap();
        assert!(at_6.kinds.contains(&"spoken".to_string()), "{at_6:?}");
        assert!(at_6.kinds.contains(&"composite".to_string()), "{at_6:?}");

        let at_11 = labels.iter().find(|l| (l.at - 11.0).abs() < 0.01).unwrap();
        assert_eq!(at_11.kinds, vec!["made".to_string()]);
        assert_eq!(at_11.words, "manual note kept");

        // Running again is a no-op and never overwrites the manual label.
        assert!(!auto_label_reference(&record, &mut saved, &record.id, None));

        // Simulate a user replacing auto label words at 1.0s manually: must never be overwritten.
        let pos = saved
            .seen
            .get(&record.id)
            .unwrap()
            .iter()
            .position(|l| (l.at - 1.0).abs() < 0.01)
            .unwrap();
        saved.seen.get_mut(&record.id).unwrap()[pos].words = "user override".to_string();
        assert!(!auto_label_reference(&record, &mut saved, &record.id, None));
        assert_eq!(saved.seen[&record.id][pos].words, "user override");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backfill_ref_dna_from_cached_record_writes_cache_and_enriches_summary() {
        let dir = std::env::temp_dir().join(format!("kino-dna-backfill-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let strip_path = dir.join("01.jpg");
        let mut img = image::RgbImage::new(STRIP_FRAMES * 64, 64);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = if (x + y) % 2 == 0 {
                image::Rgb([220, 210, 195])
            } else {
                image::Rgb([35, 40, 52])
            };
        }
        img.save(&strip_path).unwrap();

        let record = RefRecord {
            id: "yt:backfill001".to_string(),
            title: "Launch Reel".to_string(),
            channel: "Studio".to_string(),
            file: None,
            duration: 12.0,
            shots: 4,
            strips: vec![
                Strip {
                    at: 1.0,
                    kinds: vec!["cut".into()],
                    file: strip_path.to_string_lossy().into_owned(),
                },
                Strip {
                    at: 5.0,
                    kinds: vec!["cut".into()],
                    file: strip_path.to_string_lossy().into_owned(),
                },
            ],
            no_strips: None,
            pictures: None,
            cuts: Some(vec![1.1, 2.4, 7.2]),
            fps: Some(24.0),
            look: None,
            heard: Some(json!({ "bpm": 124.0, "beatLock": 0.78, "lufs": -14.0 })),
            fingerprint: Some(crate::ref_text::RefFingerprint {
                text_hits: [0.7, 0.95]
                    .map(|t| crate::ref_text::TextHit {
                        t,
                        text: "Built to ship".to_string(),
                        plain: true,
                    })
                    .to_vec(),
                ..Default::default()
            }),
            dna_stamp: None,
        };

        assert!(crate::ref_dna::load_cached_ref_dna_for_record(&dir, &record).is_none());
        let rebuilt = crate::ref_dna::rebuild_ref_dna_from_record(&dir, &record)
            .expect("backfill should succeed from strips and cuts");
        assert_eq!(rebuilt.shots.len(), 4);
        assert!(crate::ref_dna::load_cached_ref_dna_for_record(&dir, &record).is_some());

        let (summary, data) =
            crate::ref_dna::format_compact_dna_summary_with_record(&rebuilt, Some(&record));
        assert!(summary.contains("hook(0-3.5s): 2 cuts"), "{summary}");
        assert!(summary.contains("storyboard:"), "{summary}");
        assert!(
            summary.contains("text beats: @0.7s \"Built to ship\""),
            "{summary}"
        );
        assert!(summary.contains("steal:"), "{summary}");
        assert!(data.get("hook").is_some());
        assert!(data.get("pacingCv").is_some());
        assert!(data.get("storyboard").is_some());

        let _ = fs::remove_dir_all(&dir);
    }
}
