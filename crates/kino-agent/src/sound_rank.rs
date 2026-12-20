//! Found sound effects ranked by how they sound, and the person's sound taste, as the original's
//! `sfx-rank.mjs` (rankSounds), `inspire.mjs` (soundRanks) and `songTaste.mjs` (createSongTaste,
//! kept for sounds in `<data>/sound-taste.json`).
//!
//! Each measured sound effect carries CLAP's vector of its sounding stretch (inspire_sounds.rs,
//! when the model is installed). A search's words become a CLAP text prompt ("door knock" becomes
//! "the sound of a door knock") and every sound is ranked by:
//! - match: how close the sound is to the words (CLAP text-to-audio cosine, 0 to 100);
//! - taste: the person's `use` and `no` on sounds: the closest used sound minus half the closest
//!   rejected one, by centered cosine; with taste, score is 70% match and 30% taste, and a sound
//!   the person said no to is last;
//! - near-duplicates (centered cosine above 0.95) fold into the best one, which lists the others;
//! - when the words ask for a hit (whoosh, tap, click, knock, ...), clips past 2 s lose up to 40
//!   points by length and clips of several hits up to 36; "short" asks for the length alone.
//!
//! The words' vectors are kept in `<data>/models/clap-words.json` (the newest 100), so the text
//! model loads only for new words, and a search's ranks are kept in memory by its words and the
//! size and modified time of each sound's record and of the taste file (the newest 32).

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::UNIX_EPOCH;

use kino_ml::embeddings::{
    CLAP_MODEL, centered_cosine, decode_vector, dot, encode_vector, l2_normalize, mean_vector,
};
use regex::Regex;
use serde_json::{Map, Value, json};

/// Sounds closer than this (centered cosine) fold into the best of them (`SFX_DUPLICATE`).
const SFX_DUPLICATE: f32 = 0.95;
/// Liked and rejected sounds kept, each (`TASTE_LIMITS.kept`).
const TASTE_KEPT: usize = 60;
/// Word prompts whose CLAP vectors are kept on disk, the oldest dropped first.
const WORDS_KEPT: usize = 100;
/// Searches whose ranks are kept in memory, the oldest dropped first.
const RANKS_KEPT: usize = 32;

static HIT_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:whoosh|swoosh|swish|tap|taps|click|clicks|swipe|pop|hit|impact|ding|thud|snap|knock|beep|tick)\b").expect("hit words")
});
static PROMPT_AS_IS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:a|an|the)\s|\bsound\b").expect("prompt pattern"));
static SHORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bshort\b").expect("short"));

/// Ranks by search key, oldest first.
static RANKS: Mutex<VecDeque<(String, Value)>> = Mutex::new(VecDeque::new());
/// One taste or word-cache write at a time.
static WRITES: Mutex<()> = Mutex::new(());

/// JavaScript's `Math.round`.
fn js_round(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

fn clamp01(value: f64) -> f64 {
    value.clamp(0.0, 1.0)
}

/// The CLAP text prompt for a search's words: "the sound of a <words>" (words already a sentence
/// stay as they are) (`sfxPrompt`).
pub(crate) fn sfx_prompt(words: &str) -> String {
    let text = words
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if text.is_empty() || PROMPT_AS_IS.is_match(&text) {
        text
    } else {
        format!("the sound of a {text}")
    }
}

/// What the words ask of a sound's shape: one clean hit, a short sound (`askedShape`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Asked {
    hit: bool,
    short: bool,
}

fn asked_shape(words: &str) -> Asked {
    let hit = HIT_WORDS.is_match(words) && !crate::inspire_sounds::LONG.is_match(words);
    Asked {
        hit,
        short: hit || SHORT.is_match(words),
    }
}

/// Text-to-audio cosines as 0 to 100 matches, half absolute (0.6 is full marks) and half against
/// the pool (how many spreads above or below its mean) (`matchScores`).
fn match_scores(cosines: &[f64]) -> Vec<i64> {
    let count = cosines.len().max(1) as f64;
    let mean = cosines.iter().sum::<f64>() / count;
    let spread = (cosines.iter().map(|c| (c - mean).powi(2)).sum::<f64>() / count).sqrt();
    cosines
        .iter()
        .map(|cosine| {
            let against = if spread > 1e-6 {
                (cosine - mean) / spread
            } else {
                0.0
            };
            js_round(100.0 * (0.5 * clamp01(cosine / 0.6) + 0.5 * clamp01(0.5 + against / 4.0)))
        })
        .collect()
}

/// Points off for a sound's shape when the words ask for a hit or a short sound (0 to 76), and
/// why (`shapePenalty`).
fn shape_penalty(seconds: f64, onsets: u32, asked: Asked) -> (i64, Vec<String>) {
    let (mut off, mut why) = (0, Vec::new());
    if asked.short && seconds > 2.0 {
        off += js_round(40.0 * clamp01((seconds - 2.0) / 6.0));
        why.push(format!("{} s long", js_round(seconds)));
    }
    if asked.hit && onsets > 1 {
        off += 12 * i64::from(3.min(onsets - 1));
        why.push(format!("{onsets} hits"));
    }
    (off, why)
}

/// A title in at most 24 characters (`short`).
fn short(title: &str) -> String {
    if title.chars().count() > 24 {
        format!("{}…", title.chars().take(23).collect::<String>())
    } else {
        title.to_string()
    }
}

/// A sound to rank: its CLAP vector (none: unranked) and measured length and hits.
pub(crate) struct Entry {
    pub id: String,
    pub vector: Option<Vec<f32>>,
    pub seconds: f64,
    pub onsets: u32,
}

/// The person's sound taste: liked and rejected entries, newest first.
#[derive(Debug, Default)]
pub(crate) struct Taste {
    pub liked: Vec<Value>,
    pub rejected: Vec<Value>,
}

/// One ranked sound (`rankSounds` row).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Ranked {
    pub id: String,
    pub matched: Option<i64>,
    pub taste: Option<i64>,
    pub score: i64,
    pub alike: Vec<String>,
    pub why: String,
}

/// A stored `{model, vector}` as numbers, or none (none, or another model's) (`songVector`).
fn stored_vector(embedding: &Value) -> Option<Vec<f32>> {
    if embedding.get("model").and_then(Value::as_str) != Some(CLAP_MODEL) {
        return None;
    }
    decode_vector(embedding.get("vector")?.as_str()?).ok()
}

/// The closest other sound of `list` by centered cosine (0 and none when none is closer).
fn nearest<'a>(
    id: &str,
    vector: &[f32],
    list: &'a [(String, String, Vec<f32>)],
    center: Option<&[f32]>,
) -> (f32, Option<&'a str>) {
    let mut best = (0.0, None);
    for (other_id, title, other) in list {
        if other_id == id {
            continue;
        }
        let near = centered_cosine(vector, other, center);
        if near > best.0 {
            best = (near, Some(title.as_str()));
        }
    }
    best
}

/// Sounds with a vector ranked best first (`rankSounds`): `query` is the words' CLAP vector
/// (none: no match), `taste` the person's use and no.
pub(crate) fn rank_sounds(
    entries: &[Entry],
    query: Option<&[f32]>,
    taste: &Taste,
    words: &str,
) -> Vec<Ranked> {
    let asked = asked_shape(words);
    let vectors = |list: &[Value]| -> Vec<(String, String, Vec<f32>)> {
        list.iter()
            .filter_map(|entry| {
                let vector = stored_vector(entry.get("embedding")?)?;
                let text = |key: &str| entry[key].as_str().unwrap_or("").to_string();
                Some((text("id"), text("title"), vector))
            })
            .collect()
    };
    let (liked, rejected) = (vectors(&taste.liked), vectors(&taste.rejected));
    let mut own: HashMap<&str, &str> = HashMap::new();
    for (list, word) in [(&taste.liked, "used"), (&taste.rejected, "rejected")] {
        for entry in list.iter() {
            if let Some(id) = entry["id"].as_str() {
                own.insert(id, word);
            }
        }
    }
    let with_vector: Vec<(&Entry, &[f32])> = entries
        .iter()
        .filter_map(|entry| Some((entry, entry.vector.as_deref()?)))
        .collect();
    let pool: Vec<&[f32]> = with_vector
        .iter()
        .map(|(_, vector)| *vector)
        .chain(liked.iter().map(|(_, _, v)| v.as_slice()))
        .chain(rejected.iter().map(|(_, _, v)| v.as_slice()))
        .collect();
    let center = if pool.len() >= 3 {
        mean_vector(&pool)
    } else {
        None
    };
    let center = center.as_deref();
    let matches = query.map(|query| {
        let query = l2_normalize(query);
        let cosines: Vec<f64> = with_vector
            .iter()
            .map(|(_, vector)| f64::from(dot(&query, &l2_normalize(vector))))
            .collect();
        match_scores(&cosines)
    });
    let mut rows: Vec<(Ranked, bool, &[f32])> = with_vector
        .iter()
        .enumerate()
        .map(|(index, (entry, vector))| {
            let matched = matches.as_ref().map(|m| m[index]);
            let mut why = Vec::new();
            let mine = own.get(entry.id.as_str()).copied();
            let taste_score = match mine {
                Some("used") => {
                    why.push("you used it".to_string());
                    Some(100)
                }
                Some(_) => {
                    why.push("you said no".to_string());
                    Some(0)
                }
                None if !liked.is_empty() || !rejected.is_empty() => {
                    let (like, like_title) = nearest(&entry.id, vector, &liked, center);
                    let (reject, reject_title) = nearest(&entry.id, vector, &rejected, center);
                    let from = if liked.is_empty() {
                        50.0
                    } else {
                        f64::from(like) * 100.0
                    };
                    let score = js_round((from - f64::from(reject) * 50.0).clamp(0.0, 100.0));
                    if like >= 0.6 {
                        why.push(format!("like {}", short(like_title.unwrap_or(""))));
                    }
                    if reject >= 0.6 {
                        why.push(format!(
                            "near rejected {}",
                            short(reject_title.unwrap_or(""))
                        ));
                    }
                    Some(score)
                }
                None => None,
            };
            let base = matched.unwrap_or(50);
            let (off, shape_why) = shape_penalty(entry.seconds, entry.onsets, asked);
            why.extend(shape_why);
            let score = match taste_score {
                None => base,
                Some(taste) => js_round(0.7 * base as f64 + 0.3 * taste as f64),
            } - off;
            let row = Ranked {
                id: entry.id.clone(),
                matched,
                taste: taste_score,
                score,
                alike: Vec::new(),
                why: why.join(", "),
            };
            (row, mine == Some("rejected"), *vector)
        })
        .collect();
    rows.sort_by(|a, b| a.1.cmp(&b.1).then(b.0.score.cmp(&a.0.score)));
    // Near-duplicates fold into the best of them.
    let mut kept: Vec<(Ranked, &[f32])> = Vec::new();
    for (row, _, vector) in rows {
        match kept
            .iter_mut()
            .find(|(_, other)| centered_cosine(vector, other, center) > SFX_DUPLICATE)
        {
            Some((twin, _)) => twin.alike.push(row.id),
            None => kept.push((row, vector)),
        }
    }
    kept.into_iter().map(|(row, _)| row).collect()
}

/// Ranked rows as the original's ranks: `{id: {id, match, taste, score, alike?, why?, order}}`.
fn ranks_value(rows: &[Ranked]) -> Value {
    let mut out = Map::new();
    for (index, row) in rows.iter().enumerate() {
        let mut one = json!({ "id": row.id, "match": row.matched, "taste": row.taste,
            "score": row.score, "order": index + 1 });
        if !row.alike.is_empty() {
            one["alike"] = json!(row.alike);
        }
        if !row.why.is_empty() {
            one["why"] = json!(row.why);
        }
        out.insert(row.id.clone(), one);
    }
    Value::Object(out)
}

fn taste_file(data_dir: &Path) -> PathBuf {
    data_dir.join("sound-taste.json")
}

/// The person's sound taste (`createSongTaste.read`): nothing when the file is missing or bad.
pub(crate) fn read_taste(data_dir: &Path) -> Taste {
    let Some(saved) = fs::read(taste_file(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    else {
        return Taste::default();
    };
    let list = |key: &str| saved[key].as_array().cloned().unwrap_or_default();
    Taste {
        liked: list("liked"),
        rejected: list("rejected"),
    }
}

fn write_json(file: &Path, value: &Value) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let temporary = file.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    fs::write(&temporary, serde_json::to_vec(value).unwrap_or_default())?;
    fs::rename(&temporary, file).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}

/// Keeps a measured sound as liked (`use`) or rejected (`no`): it moves to the front of that list
/// and leaves the other, 60 kept in each (`mark` with `tasteEntry`).
pub(crate) fn mark_taste(
    data_dir: &Path,
    liked: bool,
    record: &crate::inspire_sounds::SoundRef,
) -> std::io::Result<()> {
    let _one = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let mut taste = read_taste(data_dir);
    let embedding = record
        .sound
        .as_ref()
        .and_then(|s| s.embedding.as_ref())
        .map_or(Value::Null, |e| json!(e));
    let creator = if record.channel.is_empty() {
        "YouTube"
    } else {
        &record.channel
    };
    let entry = json!({ "id": record.id, "title": record.title, "creator": creator,
        "source": "youtube", "bpm": null, "features": null, "embedding": embedding,
        "energy": null, "at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true) });
    let (list, other) = if liked {
        (&mut taste.liked, &mut taste.rejected)
    } else {
        (&mut taste.rejected, &mut taste.liked)
    };
    other.retain(|item| item["id"].as_str() != Some(record.id.as_str()));
    list.retain(|item| item["id"].as_str() != Some(record.id.as_str()));
    list.insert(0, entry);
    list.truncate(TASTE_KEPT);
    write_json(
        &taste_file(data_dir),
        &json!({ "liked": taste.liked, "rejected": taste.rejected }),
    )
}

fn words_file(data_dir: &Path) -> PathBuf {
    data_dir.join("models").join("clap-words.json")
}

/// The words' CLAP vector: kept, else made by the installed text model and kept (the newest 100).
/// Blocking.
fn words_vector(data_dir: &Path, prompt: &str) -> Option<Vec<f32>> {
    let file = words_file(data_dir);
    let read = || -> Vec<Value> {
        fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .filter(|kept| kept["model"] == CLAP_MODEL)
            .and_then(|kept| kept["prompts"].as_array().cloned())
            .unwrap_or_default()
    };
    let find = |list: &[Value]| {
        list.iter()
            .find(|pair| pair[0].as_str() == Some(prompt))
            .and_then(|pair| decode_vector(pair[1].as_str()?).ok())
    };
    if let Some(found) = find(&read()) {
        return Some(found);
    }
    let vector = crate::sound_heard::clap_text(data_dir, prompt)?;
    let _one = WRITES.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = read();
    list.retain(|pair| pair[0].as_str() != Some(prompt));
    list.push(json!([prompt, encode_vector(&vector)]));
    let over = list.len().saturating_sub(WORDS_KEPT);
    list.drain(..over);
    let _ = write_json(&file, &json!({ "model": CLAP_MODEL, "prompts": list }));
    Some(vector)
}

/// A file's size and modified time, or "-" when it is not there.
fn stamp(file: &Path) -> String {
    fs::metadata(file)
        .ok()
        .and_then(|meta| {
            let at = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
            Some(format!("{}:{}", meta.len(), at.as_nanos()))
        })
        .unwrap_or_else(|| "-".to_string())
}

/// A sounds search's ranks (`soundRanks`): `{id: {id, match, taste, score, alike?, why?, order}}`
/// for its measured sounds with a CLAP vector; empty when none has one. Kept by the words and the
/// size and modified time of each record and of the taste file. Blocking (it may load the model).
pub(crate) fn sound_ranks(data_dir: &Path, query: &str, ids: &[String]) -> Value {
    let mut key = format!(
        "{}|{query}|{}",
        data_dir.display(),
        stamp(&taste_file(data_dir))
    );
    for id in ids {
        let file = crate::inspire_sounds::record_file(data_dir, id);
        key.push_str(&format!(
            "|{id}:{}",
            file.as_deref().map_or("-".into(), stamp)
        ));
    }
    let kept = RANKS.lock().ok().and_then(|list| {
        list.iter()
            .find(|(k, _)| *k == key)
            .map(|(_, ranks)| ranks.clone())
    });
    if let Some(kept) = kept {
        return kept;
    }
    let entries: Vec<Entry> = ids
        .iter()
        .filter_map(|id| crate::inspire_sounds::read_sound(data_dir, id))
        .filter_map(|record| {
            let sound = record.sound?;
            Some(Entry {
                id: record.id,
                vector: sound
                    .embedding
                    .as_ref()
                    .and_then(|e| stored_vector(&json!(e))),
                seconds: sound.length,
                onsets: sound.onsets,
            })
        })
        .collect();
    let (ranks, keep) = if entries.iter().any(|e| e.vector.is_some()) {
        let prompt = sfx_prompt(query);
        let vector = words_vector(data_dir, &prompt);
        let rows = rank_sounds(&entries, vector.as_deref(), &read_taste(data_dir), query);
        // Words the installed model could not embed this time are tried again next call.
        let keep = vector.is_some() || !crate::sound_heard::clap_text_installed(data_dir);
        (ranks_value(&rows), keep)
    } else {
        (json!({}), true)
    };
    if keep && let Ok(mut list) = RANKS.lock() {
        if list.len() >= RANKS_KEPT {
            list.pop_front();
        }
        list.push_back((key, ranks.clone()));
    }
    ranks
}

/// Cosine similarity between two CLAP embedding vectors (returns `0.0` for empty or mismatched
/// dimensions).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn clap_vector_similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    let na = l2_normalize(a);
    let nb = l2_normalize(b);
    dot(&na, &nb).clamp(-1.0, 1.0)
}

/// Rank candidate sounds directly against a 512-d CLAP audio prototype vector from
/// `SoundDna.accents`, preserving user taste (`use`/`no`), near-duplicate folding, and hit-shape
/// penalties.
pub(crate) fn rank_sounds_by_clap_vector(
    entries: &[Entry],
    prototype: &[f32],
    taste: &Taste,
    label_hint: &str,
) -> Vec<Ranked> {
    if prototype.is_empty() {
        return rank_sounds(entries, None, taste, label_hint);
    }
    rank_sounds(entries, Some(prototype), taste, label_hint)
}

/// Read all measured `inspire kind:"sounds"` records cached under `<data_dir>/inspire/sounds/`,
/// decoded with their optional 512-d CLAP embedding vectors.
pub(crate) fn list_inspired_sound_entries(
    data_dir: &Path,
) -> Vec<(crate::inspire_sounds::SoundRef, Option<Vec<f32>>)> {
    let dir = data_dir.join("inspire").join("sounds");
    let Ok(read_dir) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let Ok(record) = serde_json::from_slice::<crate::inspire_sounds::SoundRef>(&bytes) else {
            continue;
        };
        let vector = record
            .sound
            .as_ref()
            .and_then(|s| s.embedding.as_ref())
            .and_then(|emb| stored_vector(&json!(emb)));
        found.push((record, vector));
    }
    found.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, vector: [f32; 3], seconds: f64, onsets: u32) -> Entry {
        Entry {
            id: id.to_string(),
            vector: Some(vector.to_vec()),
            seconds,
            onsets,
        }
    }

    #[test]
    fn sounds_rank_by_the_words_their_shape_and_taste() {
        assert_eq!(sfx_prompt("Door  Knock"), "the sound of a door knock");
        assert_eq!(sfx_prompt("the sound of rain"), "the sound of rain");
        let query = [1.0, 0.0, 0.0];
        let entries = [
            entry("yt:a", [1.0, 0.1, 0.0], 0.5, 1),
            entry("yt:b", [0.9, 0.0, 0.4], 6.0, 3),
            entry("yt:c", [0.0, 1.0, 0.0], 0.4, 1),
        ];
        let rows = rank_sounds(&entries, Some(&query), &Taste::default(), "door knock");
        let order: Vec<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(order, ["yt:a", "yt:b", "yt:c"]);
        // yt:b is 6 s with 3 hits: 27 for its length and 24 for its hits come off its match.
        assert_eq!(rows[1].why, "6 s long, 3 hits");
        assert_eq!(rows[1].score, rows[1].matched.unwrap_or(0) - 51);
        assert_eq!(rows[0].taste, None);
        // The person said no to yt:a: it is last, with taste 0.
        let mut taste = Taste::default();
        taste.rejected.push(json!({ "id": "yt:a", "title": "A",
            "embedding": { "model": CLAP_MODEL, "vector": encode_vector(&[1.0, 0.1, 0.0]) } }));
        let rows = rank_sounds(&entries, Some(&query), &taste, "door knock");
        let last = rows.last().expect("rows");
        assert_eq!(
            (last.id.as_str(), last.taste, last.why.as_str()),
            ("yt:a", Some(0), "you said no")
        );
        // A twin folds into the best of them.
        let twins = [
            entry("yt:a", [1.0, 0.0, 0.0], 0.5, 1),
            entry("yt:d", [1.0, 0.0, 0.001], 0.5, 1),
        ];
        let rows = rank_sounds(&twins, Some(&query), &Taste::default(), "door");
        assert_eq!(
            (rows.len(), rows[0].alike.clone()),
            (1, vec!["yt:d".to_string()])
        );
    }

    #[test]
    fn clap_prototype_vector_ranks_contrasting_sfx_profiles() {
        let mut foley_proto = vec![0.0_f32; 512];
        foley_proto[0] = 1.0;
        foley_proto[1] = 0.25;
        let mut sub_proto = vec![0.0_f32; 512];
        sub_proto[256] = 1.0;
        sub_proto[257] = 0.35;

        let mut foley_cand = vec![0.0_f32; 512];
        foley_cand[0] = 0.96;
        foley_cand[1] = 0.28;
        let mut sub_cand = vec![0.0_f32; 512];
        sub_cand[256] = 0.95;
        sub_cand[257] = 0.31;

        let entries = [
            Entry {
                id: "sfx:paper-click".into(),
                vector: Some(foley_cand),
                seconds: 0.35,
                onsets: 1,
            },
            Entry {
                id: "sfx:sub-impact".into(),
                vector: Some(sub_cand),
                seconds: 0.70,
                onsets: 1,
            },
        ];
        let ranked_a =
            rank_sounds_by_clap_vector(&entries, &foley_proto, &Taste::default(), "foley click");
        let ranked_b =
            rank_sounds_by_clap_vector(&entries, &sub_proto, &Taste::default(), "sub impact");
        assert_eq!(ranked_a[0].id, "sfx:paper-click");
        assert_eq!(ranked_b[0].id, "sfx:sub-impact");
        assert!(clap_vector_similarity(&foley_proto, &sub_proto).abs() < 0.05);
    }
}
