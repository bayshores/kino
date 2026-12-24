//! How cleanly each found song can be cut to the video (`library {topic:"soundtrack"}`): the same
//! question `fit_music {plan:"phrases"}` answers once a song is imported, asked before that.
//!
//! A song's bars are kept in `<data_dir>/soundtrack/bars/<key>.json` (the newest 240 stay). The
//! answer for the picture as it is now goes into the song's measurements as `cut`.

use std::path::{Path, PathBuf};

use kino_audio_plan::music::SongShape;
use kino_audio_plan::phrase_cut::{NoCut, Picture, song_cuts};
use serde_json::{Value, json};

use crate::soundtrack_finder::song_key;

const BARS_MAX: usize = 240;
/// What a cut costs (`PhraseCut::cost`) from the best tenth to worse than nearly all: of 212 openly
/// licensed songs and three video lengths, a tenth of the cuts cost 1.1 or less and a tenth over 3.
const CHEAP: f64 = 1.0;
const DEAR: f64 = 4.0;
/// The score of the dearest cut, and of a song whose cut is not known: over no clean cut, which
/// scores 0.
const LEAST: f64 = 0.4;

fn bars_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("soundtrack").join("bars")
}

/// Keeps what cutting a found song needs of its `song_shape`.
pub(crate) fn keep_bars(data_dir: &Path, id: &str, shape: &Value) {
    let Some(key) = song_key(id) else {
        return;
    };
    let kept = ["version", "seconds", "whole", "sections", "bars", "chroma"]
        .map(|field| (field.to_string(), shape[field].clone()));
    let kept = Value::Object(kept.into_iter().collect());
    let dir = bars_dir(data_dir);
    if std::fs::create_dir_all(&dir).is_ok()
        && kino_store::atomic::write_atomic(
            &dir.join(format!("{key}.json")),
            kept.to_string().as_bytes(),
        )
        .is_ok()
    {
        crate::file_cache::prune(&dir, BARS_MAX);
    }
}

fn bars_of(data_dir: &Path, id: &str) -> Option<SongShape> {
    let file = bars_dir(data_dir).join(format!("{}.json", song_key(id)?));
    let kept: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    let version = u64::from(kino_audio_plan::song_shape::SONG_SHAPE_VERSION);
    (kept["version"].as_u64() == Some(version))
        .then(|| serde_json::from_value(kept).ok())
        .flatten()
}

/// Writes how `song`, a measured candidate, can be cut to `picture` into its measurements. A video
/// that cannot follow a song says nothing.
pub(crate) fn mark(data_dir: &Path, picture: Option<&Picture>, song: &mut Value) {
    let cut = picture.map(|picture| {
        let shape = song["id"].as_str().and_then(|id| bars_of(data_dir, id));
        let again = || not_known("measured before its bars were kept, measure it again");
        shape.map_or_else(again, |shape| cut_of(&shape, *picture))
    });
    let Some(measure) = song.get_mut("measure").and_then(Value::as_object_mut) else {
        return;
    };
    match cut {
        Some(cut) => measure.insert("cut".into(), cut),
        None => measure.remove("cut"),
    };
}

fn not_known(why: &str) -> Value {
    json!({ "score": LEAST, "text": format!("not known: {why}") })
}

fn cut_of(shape: &SongShape, picture: Picture) -> Value {
    let (_, _, cuts) = match song_cuts(shape, picture, None) {
        Ok(found) => found,
        Err(why @ NoCut::EndingUnheard) => return not_known(&why.to_string()),
        Err(why) => {
            return json!({ "score": 0.0, "clean": false, "text": format!("no clean one: {why}") });
        }
    };
    let cut = &cuts[0];
    let near = ((DEAR - cut.cost) / (DEAR - CHEAP)).clamp(0.0, 1.0);
    json!({
        "score": ((LEAST + (1.0 - LEAST) * near) * 100.0).round() / 100.0,
        "clean": true,
        "text": format!(
            "from {:.1}s, {} whole bars to its own last chord, {}; the picture gets {:.1}s long, at {:.0}% speed and {:.0}% after the payoff",
            cut.from,
            cut.bars,
            cut.joins(),
            cut.seconds(),
            cut.speed[0] * 100.0,
            cut.speed[1] * 100.0
        ),
    })
}

/// The cut's part of a song's story score, 0 to 1.
pub(crate) fn score(measure: &Value) -> Option<f64> {
    measure["cut"]["score"].as_f64()
}

/// The line about the cut, and its few words for the fit.
pub(crate) fn line(measure: &Value) -> Option<String> {
    Some(format!("  cut: {}", measure["cut"]["text"].as_str()?))
}

pub(crate) fn why(measure: &Value) -> Option<String> {
    let clean = measure["cut"]["clean"].as_bool()?;
    Some(if clean { "cuts clean" } else { "no clean cut" }.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::soundtrack_finder::{StorySpec, rank_songs};
    use crate::taste_file::Taste;

    /// 41 bars at 120 beats a minute, with a last chord at 81 s when it `rings`.
    fn shape(rings: bool, whole: bool) -> Value {
        let lines: Vec<f64> = (0..41).map(|bar| 1.0 + 2.0 * f64::from(bar)).collect();
        let chord: Vec<f64> = (0..12)
            .map(|n| if [0, 4, 7].contains(&n) { 99.0 } else { 5.0 })
            .collect();
        json!({ "version": kino_audio_plan::song_shape::SONG_SHAPE_VERSION, "seconds": 86.0,
            "whole": whole, "sections": [{ "kind": "drop", "at": 17.0 }], "marks": [],
            "chroma": vec![chord; 41],
            "bars": { "lines": lines, "all": vec![-1.0; 41],
                "last": { "bar": 41, "end": 85.0, "chord": rings.then_some(81.0) } } })
    }

    #[test]
    fn a_song_that_cuts_cleanly_to_the_picture_ranks_over_one_that_fades() {
        let data = std::env::temp_dir().join(format!("kino-song-cut-{}", uuid::Uuid::new_v4()));
        let mut songs = ["commons:1", "commons:2", "commons:3", "commons:4"].map(|id| {
            json!({ "id": id, "title": id,
                "measure": { "seconds": 86.0, "bpm": 120.0, "energy": vec![50; 86], "sections": [] } })
        });
        keep_bars(&data, "commons:1", &shape(false, true));
        keep_bars(&data, "commons:2", &shape(true, true));
        keep_bars(&data, "commons:3", &shape(true, false));
        let picture = Some(Picture {
            seconds: 25.0,
            payoff: 17.0,
            last: 18.0,
        });
        for song in &mut songs {
            mark(&data, picture.as_ref(), song);
        }
        let scores = songs.each_ref().map(|song| score(&song["measure"]));
        assert_eq!(scores[0], Some(0.0));
        assert!(scores[1].is_some_and(|clean| clean > LEAST), "{scores:?}");
        assert_eq!(scores[2..], [Some(LEAST), Some(LEAST)]);
        assert!(line(&songs[2]["measure"]).is_some_and(|line| line.contains("not its ending")));

        let story = StorySpec {
            length: 25.0,
            beats: Vec::new(),
        };
        let ranked = rank_songs(&songs, &Taste::default(), &story, &[], None, None, "m");
        let fit = |song: usize| ranked[song]["fit"]["fit"].as_i64().expect("fit");
        assert!(fit(1) > fit(2) && fit(2) > fit(0), "{ranked:?}");
        let why = ranked[1]["fit"]["why"].as_str().expect("why");
        assert!(why.contains("cuts clean"), "{why}");

        // A video that cannot follow a song takes the answer off again.
        mark(&data, None, &mut songs[1]);
        assert_eq!(score(&songs[1]["measure"]), None);
        std::fs::remove_dir_all(&data).expect("clean up");
    }
}
