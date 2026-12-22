//! Puts edited videos before raw clips in an inspire search.
//!
//! A search asks for more rows than it lists ([`ASKED`]) and lists the best of them. What a row
//! says is little: title, maker, length and views (never how many follow the channel). So the
//! order comes from the words people put on edits and on raw recordings, the search's own words,
//! the views, and the cuts of the videos kino has measured before.

use std::path::Path;

use serde_json::{Value, json};

/// Rows asked of the search (one page of its results).
pub(crate) const ASKED: usize = 20;

/// Words people put on an edited video.
const EDIT_WORDS: [&str; 26] = [
    "edit",
    "edits",
    "amv",
    "amvs",
    "mmv",
    "gmv",
    "mep",
    "montage",
    "mashup",
    "supercut",
    "trailer",
    "teaser",
    "promo",
    "showreel",
    "reel",
    "commercial",
    "ad",
    "spot",
    "launch film",
    "launch video",
    "brand film",
    "title sequence",
    "motion design",
    "motion graphics",
    "cinematic",
    "music video",
];
/// Words people put on one long recording.
const RAW_WORDS: [&str; 25] = [
    "live",
    "raw",
    "uncut",
    "unedited",
    "full set",
    "full show",
    "full concert",
    "livestream",
    "stream",
    "fancam",
    "front row",
    "performance",
    "opening ceremony",
    "wide view",
    "gameplay",
    "no commentary",
    "dashcam",
    "gopro",
    "pov",
    "vlog",
    "no music",
    "pure sound",
    "sound effect",
    "sound effects",
    "to sleep",
];
/// Words on a video about editing, which is not an edit to match.
const LESSON_WORDS: [&str; 26] = [
    "how to",
    "how i",
    "tutorial",
    "you need to",
    "you must",
    "must know",
    "need to know",
    "you need",
    "why your",
    "for your",
    "make your",
    "secrets",
    "easiest way",
    "tips",
    "preset",
    "presets",
    "template",
    "sfx",
    "plugin",
    "in premiere",
    "in davinci",
    "in capcut",
    "guide",
    "course",
    "prize pool",
    "editing contest",
];
/// Words that say nothing about which video fits a search.
const FILLER: [&str; 12] = [
    "a", "an", "the", "of", "and", "with", "for", "in", "on", "to", "video", "videos",
];

/// Lowercase words between single spaces, with a space at both ends, for whole word looks.
fn spaced(text: &str) -> String {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    format!(" {} ", words.join(" "))
}

fn says(text: &str, words: &[&'static str]) -> Option<&'static str> {
    words
        .iter()
        .copied()
        .find(|word| text.contains(&format!(" {word} ")))
}

/// What one row is known for.
struct Row<'a> {
    title: &'a str,
    maker: &'a str,
    seconds: Option<f64>,
    views: Option<f64>,
    /// Measured cuts, when kino studied the video before.
    cuts: Option<usize>,
}

/// How well a row fits (higher is better), and why it is likely no edit.
fn fit(search: &str, row: &Row) -> (f32, Option<String>) {
    let asked = spaced(search);
    let title = spaced(row.title);
    let both = spaced(&format!("{} {}", row.title, row.maker));
    let edit = says(&title, &EDIT_WORDS).is_some();
    // A word the search itself uses is no reason against a video.
    let against = |words: &[&'static str]| -> Option<&'static str> {
        says(&title, words).filter(|word| !asked.contains(&format!(" {word} ")))
    };
    let lesson = against(&LESSON_WORDS);
    let raw = against(&RAW_WORDS);
    let seconds = row.seconds.unwrap_or(0.0);
    let one_take = row
        .cuts
        .is_some_and(|cuts| seconds > 15.0 && (cuts as f64) < seconds / 20.0);

    let wanted: Vec<&str> = asked
        .split_whitespace()
        .filter(|w| !FILLER.contains(w))
        .collect();
    let hits = wanted.iter().filter(|word| {
        let stem = word.strip_suffix('s').filter(|s| s.len() > 2);
        both.contains(&format!(" {}", stem.unwrap_or(word)))
    });
    let mut score = 0.6 * hits.count() as f32 / wanted.len().max(1) as f32;
    // From a hundred views on, each ten times more counts the same.
    let views = row.views.unwrap_or(0.0).max(1.0).log10() as f32;
    score += 0.5 * ((views - 2.0) / 4.0).clamp(0.0, 1.2);
    if edit {
        // A search that says "edit" itself wants nothing else.
        let named = says(&asked, &EDIT_WORDS).is_some();
        score += if named { 0.7 } else { 0.35 };
    }
    // Long enough to have a shape, short enough to be cut with care.
    if (12.0..=240.0).contains(&seconds) {
        score += 0.2;
    }
    if let Some(cuts) = row.cuts
        && !one_take
        && seconds > 0.0
    {
        score += (cuts as f64 / seconds).min(0.5) as f32 * 0.4;
    }
    let why = if one_take {
        Some("one long uncut take (measured)".to_string())
    } else if let Some(word) = lesson {
        Some(format!("about editing, not an edit (\"{word}\")"))
    } else {
        // "6 transitions", "10 effects in 150 seconds": a list of tricks.
        let list = title
            .split_whitespace()
            .next()
            .is_some_and(|w| w.parse::<u32>().is_ok_and(|n| (2..=100).contains(&n)))
            && [" transitions ", " effects ", " tricks ", " ideas "]
                .iter()
                .any(|word| title.contains(word));
        match list {
            true => Some("about editing, not an edit (a list)".to_string()),
            false => raw
                .filter(|_| !edit)
                .map(|word| format!("likely a raw recording (\"{word}\")")),
        }
    };
    if why.is_some() {
        score -= 0.6;
    }
    (score, why)
}

/// Sorts vetted rows (`vet_and_rank_search_results_with_house` first) for a search: rows without
/// a doubt first, then by fit together with the richness and novelty they were given.
pub(crate) fn rank(data_dir: &Path, search: &str, rows: &mut Vec<Value>) {
    let mut scored: Vec<(bool, f32, Value)> = Vec::with_capacity(rows.len());
    for mut row in std::mem::take(rows) {
        let id = row["id"].as_str().unwrap_or_default();
        let record = crate::references::read_record(data_dir, id);
        let cuts = record.as_ref().and_then(|r| r.cuts.as_ref()).map(Vec::len);
        let (score, why) = fit(
            search,
            &Row {
                title: row["title"].as_str().unwrap_or_default(),
                maker: row["maker"].as_str().unwrap_or_default(),
                seconds: row["duration"].as_f64(),
                views: row["views"].as_f64(),
                cuts,
            },
        );
        if let Some(why) = why {
            match row["doubt"].as_array_mut() {
                Some(doubts) => doubts.push(json!(why)),
                None => row["doubt"] = json!([why]),
            }
        }
        let clean = row["doubt"].as_array().is_none_or(Vec::is_empty);
        let rich = row["richnessScore"].as_f64().unwrap_or(0.5)
            * (0.45 + 0.55 * row["noveltyScore"].as_f64().unwrap_or(1.0));
        scored.push((clean, score + 0.4 * rich as f32, row));
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.total_cmp(&a.1)));
    rows.extend(scored.into_iter().map(|(_, _, row)| row));
}

/// A plainer search for when few rows are edits: what the search is about, and "edit".
pub(crate) fn plainer(search: &str) -> Option<String> {
    let asked = spaced(search);
    let about = asked
        .split_whitespace()
        .find(|w| !FILLER.contains(w) && !EDIT_WORDS.contains(w))?;
    let plain = format!("{about} edit");
    (plain != asked.trim()).then_some(plain)
}

/// Whether a row's title says that it is an edit.
pub(crate) fn is_edit(row: &Value) -> bool {
    says(
        &spaced(row["title"].as_str().unwrap_or_default()),
        &EDIT_WORDS,
    )
    .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_with_views_comes_before_raw_clips_and_lessons() {
        let row = |id: &str, title: &str, seconds: f64, views: u64| {
            json!({ "id": format!("yt:{id}"), "title": title, "maker": "M", "duration": seconds,
                "views": views, "richnessScore": 0.8 })
        };
        let mut rows = vec![
            row(
                "aaaaaaaaaaa",
                "Drift car night, RAW, No Music",
                60.0,
                9_000_000,
            ),
            row(
                "bbbbbbbbbbb",
                "How to edit a drift car at night",
                60.0,
                900_000,
            ),
            row("ccccccccccc", "Night Drift Edit", 60.0, 40),
            row("ddddddddddd", "JDM Night Drift Car Edit", 60.0, 4_000_000),
            row("eeeeeeeeeee", "One take drift edit", 60.0, 4_000_000),
            row("fffffffffff", "7 Drift Transitions", 60.0, 9_000_000),
        ];
        let dir = std::env::temp_dir().join(format!("kino-ref-fit-{}", uuid::Uuid::new_v4()));
        let record: crate::references::RefRecord = serde_json::from_value(json!({
            "id": "yt:eeeeeeeeeee", "title": "", "channel": "", "duration": 60.0, "cuts": [] }))
        .expect("record");
        crate::references::write_record(&dir, &record).expect("kept");
        rank(&dir, "drift car night edit", &mut rows);
        let _ = std::fs::remove_dir_all(&dir);
        let order: Vec<&str> = rows
            .iter()
            .map(|r| &r["id"].as_str().unwrap()[3..4])
            .collect();
        assert_eq!(order[..2], ["d", "c"], "{rows:#?}");
        assert!(rows[..2].iter().all(|r| r["doubt"].is_null()));
        assert!(rows[2..].iter().all(|r| r["doubt"].is_array()));
        assert_eq!(
            plainer("concert crowd edit beat sync").as_deref(),
            Some("concert edit")
        );
        assert_eq!(plainer("concert edit"), None);
        // A search for the raw thing gets it.
        rank(&dir, "raw drift no music", &mut rows);
        assert_eq!(rows[0]["id"], "yt:ddddddddddd");
    }
}
