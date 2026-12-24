//! Following what an agent pointed at (`cut_out {points}`). Each spot means the whole thing under it,
//! or with `part` only that piece, and may have its own second: a spot at another second corrects
//! the selection there, forward and back. EdgeTAM (Apache-2.0) follows it in the kino-cutout helper
//! (`--follow`). Its four Core ML models, 55 MB, are fetched once; without them Apple Vision's own
//! objects are followed as they are found (`cutout_pick`).

use std::path::PathBuf;

use kino_ml::transcribe::WhisperModelSpec;
use serde_json::{Value, json};

use crate::AgentService;

/// Where the models come from: one commit of the community's Core ML build.
const MODELS: &str = "https://huggingface.co/AhmadYarAI/EdgeTAM-CoreML-Video/resolve/6bfdd4765e42508c7707566fff52e65add8b8e3a/models";
/// What each model's folder holds.
const PARTS: [(&str, &str); 3] = [
    ("Data/com.apple.CoreML/weights", "weight.bin"),
    ("Data/com.apple.CoreML", "model.mlmodel"),
    ("", "Manifest.json"),
];
/// Each model, with the bytes and SHA-256 of its `PARTS`.
const FILES: [(&str, [(u64, &str); 3]); 4] = [
    (
        "EdgeTAMVideoImageEncoder.mlpackage",
        [
            (
                9_818_944,
                "f7ada643c1a6e6620c0aeb4721c7b9359f2bee46c3ef9b96aebae91e86c15d23",
            ),
            (
                206_807,
                "3f2ae60d50317272cddcd2f0332822d41feafa675f2ff8b785000248ca05c571",
            ),
            (
                617,
                "cdddef0d344d201c580392f3721c606c7a777267d281c7a6775bacffcfc9d680",
            ),
        ],
    ),
    (
        "EdgeTAMVideoInitializer.mlpackage",
        [
            (
                12_983_104,
                "43a41f814b013eef963ecc20db7f42015496ad4cf8ebeb13986c4a2e53350345",
            ),
            (
                118_000,
                "9f3d8a15689bb26aa66f1df60f945e64c405dea8c50fc178ebfe8a6fd062119d",
            ),
            (
                617,
                "fb5bab877951c4adf5c231edae0b62d8be5d75ba7219555db45aa071cb4c91f7",
            ),
        ],
    ),
    (
        "EdgeTAMVideoMemoryEncoder.mlpackage",
        [
            (
                3_890_432,
                "c8a7cda81c1cd0c4fafc94fd14d755d306fa50750dd8d022f974239601dc6f1d",
            ),
            (
                99_581,
                "b563553e5148ba8eb75012ea807a18ea809e1399108efd7834fe57f2fb0130dd",
            ),
            (
                617,
                "c61f3a11f60fedc7d40b843b9993fbec23458073e398401240fc7612b5c555e5",
            ),
        ],
    ),
    (
        "EdgeTAMVideoPropagator.mlpackage",
        [
            (
                27_328_768,
                "02d87590e86910e597a8e26713dc32fc4e3a063bbb054f85b2220600f9d38a71",
            ),
            (
                281_206,
                "2818760b9a5e08a9a551dfd077384001d50311f59c09b199d49045e613491671",
            ),
            (
                617,
                "1d6038954a84dceaa571a4a7444ab3aa85a58dfbd66dd2e841c910105977b23e",
            ),
        ],
    ),
];
/// The most spots `points` or `exclude` takes.
const MAX_SPOTS: usize = 24;

/// One place an agent pointed at, in % of the clip's own picture.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Spot {
    pub place: [f64; 2],
    /// Seconds of the clip's file it was pointed at (None: the op's `time`).
    pub at: Option<f64>,
    /// Only the piece under it, not the whole thing.
    pub part: bool,
}

/// The things an agent pointed at, and the file second of the spots that give none themselves.
pub(crate) struct Pick {
    pub points: Vec<Spot>,
    pub exclude: Vec<Spot>,
    pub time: f64,
    /// The folder of the model that follows them; None: Vision's objects are followed.
    pub follow: Option<PathBuf>,
}

impl Pick {
    /// The op's points, exclude and time (a picture has no seconds).
    pub fn asked(op: &Value, video: bool) -> Result<Option<Self>, String> {
        let Some(points) = op.get("points") else {
            return Ok(None);
        };
        let exclude = (op.get("exclude")).map(|spots| read_spots("exclude", spots));
        Ok(Some(Self {
            points: read_spots("points", points)?,
            exclude: exclude.transpose()?.unwrap_or_default(),
            time: (op.get("time").and_then(Value::as_f64))
                .filter(|_| video)
                .unwrap_or(0.0),
            follow: None,
        }))
    }

    /// As settings keep it, for `read`.
    pub fn kept(&self) -> Value {
        let [points, exclude] = [&self.points, &self.exclude].map(|spots| kept_spots(spots));
        json!([points, exclude, self.time, self.follow.is_some()])
    }

    pub fn read(kept: &Value, follow: Option<PathBuf>) -> Option<Self> {
        kept.is_array().then(|| Self {
            points: read_spots("points", &kept[0]).unwrap_or_default(),
            exclude: read_spots("exclude", &kept[1]).unwrap_or_default(),
            time: kept[2].as_f64().unwrap_or(0.0),
            follow,
        })
    }

    pub fn frame(&self, spot: &Spot, fps: f64) -> usize {
        (spot.at.unwrap_or(self.time) * fps).round() as usize
    }

    /// The clip's frame following starts from.
    pub fn start(&self, fps: f64) -> usize {
        self.points.first().map_or(0, |spot| self.frame(spot, fps))
    }

    pub fn places(spots: &[Spot]) -> Vec<[f64; 2]> {
        spots.iter().map(|spot| spot.place).collect()
    }
}

/// points and exclude: spots, each [x, y] or {point:[x, y], at?, part?}.
pub(crate) fn read_spots(name: &str, value: &Value) -> Result<Vec<Spot>, String> {
    let read = |item: &Value| -> Option<Spot> {
        let place = item.get("point").unwrap_or(item).as_array()?;
        let share = |v: &Value| v.as_f64().filter(|n| (0.0..=100.0).contains(n));
        let [x, y] = &place[..] else { return None };
        let place = [share(x)?, share(y)?];
        let mut spot = Spot {
            place,
            at: None,
            part: false,
        };
        for (key, value) in item.as_object().into_iter().flatten() {
            match key.as_str() {
                "point" => {}
                "at" => spot.at = Some(value.as_f64().filter(|n| (0.0..=86400.0).contains(n))?),
                "part" => spot.part = value.as_bool()?,
                _ => return None,
            }
        }
        Some(spot)
    };
    (value.as_array())
        .filter(|items| (1..=MAX_SPOTS).contains(&items.len()))
        .and_then(|items| items.iter().map(read).collect())
        .ok_or_else(|| {
            format!(
                "{name} must be 1 to {MAX_SPOTS} spots in % of the clip's own picture (0 to 100, from its top left; look mode:\"source\" shows the grid): [x, y], or {{\"point\": [x, y], \"at\": 2.4, \"part\": true}} (at: seconds of the clip's file; part: only the piece there), not {value}."
            )
        })
}

/// The spots as settings keep them; `read_spots` reads them again.
fn kept_spots(spots: &[Spot]) -> Value {
    let kept = |spot: &Spot| match (spot.at, spot.part) {
        (None, false) => json!(spot.place),
        (None, true) => json!({ "point": spot.place, "part": true }),
        (Some(at), part) => json!({ "point": spot.place, "at": at, "part": part }),
    };
    spots.iter().map(kept).collect()
}

/// The helper's `--spots`: the frame (from `first`), the pixel, add or drop, whole or part. The
/// first is where following starts, so one that adds comes first.
pub(crate) fn helper_spots(
    points: &[Spot],
    exclude: &[Spot],
    size: (usize, usize),
    frame: impl Fn(&Spot) -> usize,
) -> String {
    let pixel = |share: f64, side: usize| ((share / 100.0 * side as f64) as usize).min(side - 1);
    let one = |spot: &Spot, does: &str| {
        let [x, y] = spot.place;
        format!(
            "{},{},{},{does},{}",
            frame(spot),
            pixel(x, size.0),
            pixel(y, size.1),
            if spot.part { "part" } else { "whole" }
        )
    };
    (points.iter().map(|spot| one(spot, "add")))
        .chain(exclude.iter().map(|spot| one(spot, "drop")))
        .collect::<Vec<_>>()
        .join(";")
}

/// Where the models are kept.
pub(crate) fn folder(svc: &AgentService) -> PathBuf {
    svc.config().data_dir.join("models/edgetam")
}

/// Makes the models ready, fetching them on first use, or says why they are not.
pub(crate) async fn ready(svc: &AgentService) -> Result<(), String> {
    /// One fetch at a time: a second call finds the files there.
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let folder = folder(svc);
    let _one = ONE.lock().await;
    for (model, parts) in &FILES {
        for ((inside, file), (bytes, sha256)) in PARTS.iter().zip(parts) {
            let at = folder.join(model).join(inside);
            if at.join(file).is_file() {
                continue;
            }
            let off = std::env::var("KINO_FOLLOW_DOWNLOAD").is_ok_and(|v| v == "0");
            if off || svc.config().no_outside || crate::transcripts::fetch_refused().is_some() {
                return Err(format!(
                    "the model that follows a selection (EdgeTAM, 55 MB, fetched once) is not here and kino may not fetch it; its files go in {}",
                    folder.display()
                ));
            }
            let slash = if inside.is_empty() { "" } else { "/" };
            let url = format!("{MODELS}/{model}/{inside}{slash}{file}");
            let spec = WhisperModelSpec {
                file,
                url: &url,
                bytes: *bytes,
                sha256,
            };
            crate::transcripts::fetch_model(&at, spec)
                .await
                .map_err(|why| {
                    format!("the model that follows a selection could not be fetched: {why}")
                })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_are_read_kept_and_handed_to_the_helper() {
        let points = json!([[50, 25], { "point": [100, 100], "at": 2, "part": true }]);
        let spots = read_spots("points", &points).unwrap();
        assert_eq!(read_spots("points", &kept_spots(&spots)).unwrap(), spots);
        let exclude = read_spots("exclude", &json!([[0, 0]])).unwrap();
        let frame = |spot: &Spot| (spot.at.unwrap_or(1.0) * 30.0) as usize;
        assert_eq!(
            helper_spots(&spots, &exclude, (200, 100), frame),
            "30,100,25,add,whole;60,199,99,add,part;30,0,0,drop,whole"
        );
        for wrong in [
            json!([]),
            json!([[1, 101]]),
            json!([{ "point": [1, 2], "from": 3 }]),
        ] {
            assert!(read_spots("points", &wrong).is_err(), "{wrong}");
        }
    }
}
