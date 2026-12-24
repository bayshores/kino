//! Whether footage is drawn. A drawn clip's subject is cut out another way (`cutout_drawn`), and
//! its edge stays crisp.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;

use serde_json::json;

use crate::AgentService;
use crate::cutout_drawn::Models;
use crate::cutout_op::ffmpeg;
use crate::drawn_finder::Finder;
use crate::file_cache::{cache_key, file_stamp};
use crate::local_models::NotYet;
use crate::track_op::{cutout_helper, decode_command, finished, track_size};

/// Frames looked at, spread over the part.
const LOOKS: usize = 5;
/// How much macOS takes the middle one of the looks for an illustration. Of 57 drawn frames every
/// one was over this, and 13 of 400 photos.
const ILLUSTRATED: f32 = 0.03;
/// How sure the model for drawn figures is of one in its best look.
const FIGURE: f32 = 0.2;
/// Answers kept while kino runs.
const KEPT_MOST: usize = 64;

/// What a part of a clip is, for `cut_out`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Footage {
    /// Filmed, or drawn without a figure.
    Filmed,
    /// Drawn, with a figure in it.
    Drawn,
    /// It may be drawn, but kino could not look closer: why.
    Unknown(String),
}

/// What the part of a file between two of its seconds is (a picture: both 0). An error means that
/// the models are being fetched.
pub(crate) async fn kind_of(
    svc: &AgentService,
    file: &Path,
    size: (usize, usize),
    span: [f64; 2],
) -> Result<Footage, String> {
    static KEPT: Mutex<Vec<(String, bool)>> = Mutex::new(Vec::new());
    let (bytes, modified) = file_stamp(file);
    let key = cache_key(&json!([file, bytes, modified.to_string(), span]));
    let known = |kept: &Vec<(String, bool)>| kept.iter().find(|(k, _)| *k == key).map(|k| k.1);
    let named = |drawn| match drawn {
        true => Footage::Drawn,
        false => Footage::Filmed,
    };
    if let Some(drawn) = KEPT.lock().ok().and_then(|kept| known(&kept)) {
        return Ok(named(drawn));
    }
    // A helper or macOS without this way of cutting out: nothing to decide.
    let helper = {
        let svc = svc.clone();
        blocking(move || cutout_helper(&svc, "cut_out", "redraw")).await
    };
    let Ok((helper, _)) = helper else {
        return Ok(Footage::Filmed);
    };
    let looks = {
        let (file, helper) = (file.to_path_buf(), helper.clone());
        blocking(move || {
            let looks = Looks::of(&file, size, span)?;
            let illustrated = looks.illustrated(&helper)? >= ILLUSTRATED;
            Ok(illustrated.then_some(looks))
        })
        .await
    };
    let drawn = match looks {
        Err(why) => return Ok(Footage::Unknown(why)),
        Ok(None) => false,
        Ok(Some(looks)) => match Models::ready(svc.config(), &helper).await {
            Err(fetching @ NotYet::Fetching(_)) => {
                return Err(fetching.words("its model for drawn figures"));
            }
            Err(why) => return Ok(Footage::Unknown(why.words(""))),
            Ok(models) => match blocking(move || looks.figure(&models)).await {
                Err(why) => return Ok(Footage::Unknown(why)),
                Ok(sure) => sure >= FIGURE,
            },
        },
    };
    if let Ok(mut kept) = KEPT.lock()
        && known(&kept).is_none()
    {
        kept.push((key, drawn));
        if kept.len() > KEPT_MOST {
            kept.remove(0);
        }
    }
    Ok(named(drawn))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// A few frames of a part (blue, green, red and alpha).
struct Looks {
    size: (u32, u32),
    frames: Vec<Vec<u8>>,
}

impl Looks {
    fn of(file: &Path, size: (usize, usize), [from, to]: [f64; 2]) -> Result<Self, String> {
        let size = track_size(size.0 as u32, size.1 as u32);
        let whole = size.0 as usize * size.1 as usize * 4;
        let count = if to > from { LOOKS } else { 1 };
        let mut frames = Vec::new();
        for look in 0..count {
            let at = from + (to - from) * (look as f64 + 0.5) / count as f64;
            let read = decode_command(file, at, 1, 30.0, size)
                .arg("pipe:1")
                .output()
                .map_err(|e| format!("FFmpeg did not start: {e}"))?;
            frames.push(finished(read, "FFmpeg")?);
        }
        frames.retain(|frame| frame.len() == whole);
        match frames.is_empty() {
            true => Err("no frame of the clip could be read".into()),
            false => Ok(Self { size, frames }),
        }
    }

    /// How much macOS takes the middle one of them for an illustration, 0 to 1.
    fn illustrated(&self, helper: &Path) -> Result<f32, String> {
        let mut child = Command::new(helper)
            .args(["--drawn", "--width"])
            .arg(self.size.0.to_string())
            .arg("--height")
            .arg(self.size.1.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("The kino-cutout helper did not start: {e}"))?;
        if let Some(mut to) = child.stdin.take() {
            // A helper that stops early says why itself.
            let _ = (self.frames.iter()).try_for_each(|frame| to.write_all(frame));
        }
        let ended = child.wait_with_output().map_err(|e| e.to_string())?;
        let said = finished(ended, "kino-cutout --drawn")?;
        let mut scores: Vec<f32> = (String::from_utf8_lossy(&said).lines())
            .filter_map(|line| line.trim().parse().ok())
            .collect();
        scores.sort_by(f32::total_cmp);
        (scores.get(scores.len() / 2).copied())
            .ok_or_else(|| "kino-cutout --drawn gave no answer".into())
    }

    /// How sure the model is of a drawn figure in the best of them, 0 to 1.
    fn figure(&self, models: &Models) -> Result<f32, String> {
        let mut finder = Finder::open(&models.helper, &models.finder)?;
        let full = (self.size.0 as usize, self.size.1 as usize);
        let mut best: f32 = 0.0;
        for frame in &self.frames {
            best = best.max(finder.sure(frame, full)?);
            if best >= FIGURE {
                break;
            }
        }
        Ok(best)
    }
}

/// Whether a clip holds each drawing for a few frames (its first 48, seen at 96x54 gray), so that
/// its edge is crisp. A failed read counts as no: the edge stays soft.
pub(crate) async fn holds_drawings(source: &Path) -> bool {
    let mut cmd = ffmpeg();
    cmd.arg("-i").arg(source).args([
        "-map",
        "0:V:0",
        "-an",
        "-sn",
        "-dn",
        "-frames:v",
        "48",
        "-vf",
        "scale=96:54:flags=area",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "gray",
        "pipe:1",
    ]);
    let read = tokio::task::spawn_blocking(move || cmd.stderr(Stdio::null()).output()).await;
    match read {
        Ok(Ok(out)) if out.status.success() => {
            crate::cutout_matte::held_share(&out.stdout, 96 * 54) >= crate::cutout_matte::DRAWN_HELD
        }
        _ => false,
    }
}
