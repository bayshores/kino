//! Timed lyrics lookup for found songs via LRCLIB (lrclib.net: free, no key).
//! Whisper on a mixed song mishears and loops the words, so a song
//! kino took from a search (credit music:<id> or yt:<id>) gets its sung lines from there first.
//! Only the public artist, title and length leave this computer. The answer is kept beside the
//! file (`<file>.lyrics-lrclib`, at most 400 lines of 200 characters), so a song is looked up
//! once; a song with no lyrics is asked again after a week. With no outside connections
//! (`no_outside`, KINO_NO_OUTSIDE=1) or KINO_LRCLIB=0 nothing is asked (a kept answer still
//! counts); KINO_LRCLIB_URL points it at another server.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use regex_lite::Regex;
use serde_json::{Value, json};

use crate::AgentService;

const VERSION: u64 = 1;
const BASE: &str = "https://lrclib.net";
const TIMEOUT: Duration = Duration::from_millis(8000);
/// Characters of one answer.
const MAX_BODY: usize = 1_000_000;
const NOT_FOUND_MS: f64 = 7.0 * 24.0 * 3_600_000.0;
/// Seconds a found track may differ from the file.
const LENGTH_SLACK: f64 = 8.0;
const USER_AGENT: &str = "kino (https://github.com/bayshores/kino)";

/// One lookup at a time, so two calls for the same song ask once (`pending`).
static PENDING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

// "Harbor (Official Video)" is looked up as "Harbor"; "Artist - Topic" and "ArtistVEVO" as the artist.
static TITLE_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\s*[(\[][^)\]]*(official|video|audio|lyric|visuali[sz]er|remaster|hd|4k)[^)\]]*[)\]]",
    )
    .expect("title tag pattern")
});
static TOPIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s*-\s*Topic$").expect("topic pattern"));
static VEVO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)VEVO$").expect("vevo pattern"));

/// The lyrics sidecar of a media file (`lyricsSidecar`).
pub(crate) fn sidecar(file: &Path) -> PathBuf {
    PathBuf::from(format!("{}.lyrics-lrclib", file.display()))
}

fn clean_title(title: &str) -> String {
    TITLE_TAG.replace_all(title, "").trim().to_string()
}

fn clean_artist(name: &str) -> String {
    let name = TOPIC.replace(name, "");
    VEVO.replace(&name, "").trim().to_string()
}

/// One answer: Ok(None) for a 404 or an answer over the size limit, Err for any other failure.
async fn ask<F, Fut>(
    get: &F,
    base: &str,
    path: &str,
    query: &[(&str, &str)],
) -> Result<Option<Value>, String>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<(u16, String), String>>,
{
    let mut url = url::Url::parse(&format!("{base}{path}")).map_err(|e| e.to_string())?;
    url.query_pairs_mut().extend_pairs(query);
    let (status, body) = get(url.to_string()).await?;
    if status == 404 {
        return Ok(None);
    }
    if !(200..300).contains(&status) {
        return Err(format!("LRCLIB answered {status}"));
    }
    if body.chars().count() > MAX_BODY {
        return Ok(None);
    }
    serde_json::from_str(&body)
        .map(Some)
        .map_err(|e| e.to_string())
}

fn synced(entry: &Value) -> bool {
    entry.is_object()
        && !truthy(&entry["instrumental"])
        && entry["syncedLyrics"]
            .as_str()
            .is_some_and(|lyrics| lyrics.contains('['))
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

async fn find<F, Fut>(
    get: &F,
    base: &str,
    artist: &str,
    title: &str,
    seconds: f64,
) -> Result<Option<Value>, String>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<(u16, String), String>>,
{
    let duration = format!("{}", seconds.round() as i64);
    let mut query = vec![("artist_name", artist), ("track_name", title)];
    if seconds != 0.0 {
        query.push(("duration", duration.as_str()));
    }
    let exact = ask(get, base, "/api/get", &query).await?;
    if let Some(exact) = exact.filter(synced) {
        return Ok(Some(exact));
    }
    let list = ask(get, base, "/api/search", &query[..2]).await?;
    let length = |entry: &Value| entry["duration"].as_f64();
    let mut near: Vec<Value> = list
        .and_then(|list| list.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter(synced)
        .filter(|entry| {
            seconds == 0.0
                || !length(entry).is_some_and(|d| d > 0.0)
                || length(entry).is_some_and(|d| (d - seconds).abs() <= LENGTH_SLACK)
        })
        .collect();
    let off = |entry: &Value| (length(entry).unwrap_or(seconds) - seconds).abs();
    near.sort_by(|a, b| off(a).total_cmp(&off(b)));
    Ok(near.into_iter().next())
}

/// The kept answer, or what `get` finds (`lookup`). `get` is None when nothing may be asked.
async fn lookup<F, Fut>(file: &Path, get: Option<&F>, base: &str, now: f64) -> Option<Value>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<(u16, String), String>>,
{
    let saved: Option<Value> = std::fs::read(sidecar(file))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    if let Some(saved) = &saved
        && saved["version"].as_u64() == Some(VERSION)
    {
        if saved["lines"].is_array() && truthy(&saved["found"]) {
            return Some(saved.clone());
        }
        if saved["found"] == json!(false)
            && now - saved["at"].as_f64().unwrap_or(0.0) < NOT_FOUND_MS
        {
            return None;
        }
    }
    let get = get?;
    let media: Value =
        serde_json::from_slice(&std::fs::read(format!("{}.json", file.display())).ok()?).ok()?;
    let credit = &media["credit"];
    let artist = clean_artist(credit["creator"].as_str().unwrap_or_default());
    let title = clean_title(credit["title"].as_str().unwrap_or_default());
    let id = credit["id"].as_str().unwrap_or_default();
    if !(id.starts_with("music:") || id.starts_with("yt:")) || artist.is_empty() || title.is_empty()
    {
        return None;
    }
    let seconds = media["duration"]
        .as_f64()
        .filter(|s| s.is_finite())
        .unwrap_or(0.0);
    // Offline or a failed answer: whisper now, LRCLIB next time.
    let entry = find(get, base, &artist, &title, seconds).await.ok()?;
    let lines = entry
        .as_ref()
        .and_then(|entry| entry["syncedLyrics"].as_str())
        .map(kino_audio_plan::captions::parse_synced_lyrics)
        .unwrap_or_default();
    if lines.len() < 2 {
        crate::audio_measure::keep(
            file,
            ".lyrics-lrclib",
            &json!({ "version": VERSION, "found": false, "at": now }),
        );
        return None;
    }
    let entry = entry.unwrap_or_default();
    let or = |value: &Value, fallback: &str| {
        if value.is_null() {
            json!(fallback)
        } else {
            value.clone()
        }
    };
    let record = json!({
        "version": VERSION,
        "found": true,
        "source": "lrclib",
        "artist": or(&entry["artistName"], &artist),
        "title": or(&entry["trackName"], &title),
        "lines": lines,
    });
    crate::audio_measure::keep(file, ".lyrics-lrclib", &record);
    Some(record)
}

/// The timed lines of the song `file` ({source:"lrclib", artist, title, lines:[{text, start}]},
/// start in file seconds), or None when it is not a found song, LRCLIB has no synced lyrics for
/// it, or the computer is offline (`lookupLyrics`).
pub(crate) async fn lyrics_of(svc: &AgentService, file: &Path) -> Option<Value> {
    let network =
        !crate::inspire::is_offline(svc) && std::env::var("KINO_LRCLIB").as_deref() != Ok("0");
    let base = std::env::var("KINO_LRCLIB_URL")
        .ok()
        .filter(|base| !base.is_empty())
        .unwrap_or_else(|| BASE.to_string());
    let _one = PENDING.lock().await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0);
    lookup(file, network.then_some(&http_get), &base, now).await
}

/// One GET with kino's own agent name and an 8 s limit; the body is read up to the most a
/// 1,000,000-character answer can take.
async fn http_get(url: String) -> Result<(u16, String), String> {
    let client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .user_agent(USER_AGENT)
        .build()
        .map_err(|e| e.to_string())?;
    let mut response = client.get(url).send().await.map_err(|e| e.to_string())?;
    let status = response.status().as_u16();
    let most = MAX_BODY * 4;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > most {
            // Over the limit in any encoding: answered as too long.
            return Ok((status, "x".repeat(MAX_BODY + 1)));
        }
    }
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const LRC: &str = "[ar: Singer]\n[00:16.50] Boats go out before the sun\n[00:19.90] Paper moon, hold on,\n[00:23.00] ♪\n[01:02.5][01:30.25] Row it home, slow";

    /// A temporary folder, removed when dropped.
    struct Folder(PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn song(credit: Value) -> (Folder, PathBuf) {
        let folder = Folder(std::env::temp_dir().join(format!(
            "kino-lrclib-{}",
            &uuid::Uuid::new_v4().to_string()[..8]
        )));
        std::fs::create_dir_all(&folder.0).expect("temp folder");
        let file = folder.0.join("a.wav");
        std::fs::write(
            format!("{}.json", file.display()),
            serde_json::to_vec(&json!({ "duration": 175.4, "credit": credit })).unwrap(),
        )
        .unwrap();
        (folder, file)
    }

    fn paper_moon() -> Value {
        json!({ "id": "yt:abc", "title": "Harbor (Official Video)", "creator": "Singer - Topic" })
    }

    type Answer = std::future::Ready<Result<(u16, String), String>>;
    type Asked = Arc<Mutex<Vec<String>>>;

    /// A stub server: each URL asked is logged, `answer` says what it gets back.
    fn stub(
        answer: fn(&str) -> Result<(u16, String), String>,
    ) -> (Asked, impl Fn(String) -> Answer) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let get = move |url: String| {
            log.lock().unwrap().push(url.clone());
            std::future::ready(answer(&url))
        };
        (asked, get)
    }

    #[tokio::test]
    async fn sends_only_artist_title_and_length_keeps_the_answer_and_asks_once() {
        let (_folder, file) = song(paper_moon());
        let (asked, get) = stub(|_| {
            Ok((200, json!({ "artistName": "Singer", "trackName": "Harbor", "duration": 175, "syncedLyrics": LRC }).to_string()))
        });
        let found = lookup(&file, Some(&get), "http://stub", 0.0)
            .await
            .expect("found");
        assert_eq!(found["source"], json!("lrclib"));
        assert_eq!(found["lines"].as_array().map(Vec::len), Some(4));
        assert_eq!(
            *asked.lock().unwrap(),
            vec![
                "http://stub/api/get?artist_name=Singer&track_name=Harbor&duration=175".to_string()
            ]
        );
        let kept: Value = serde_json::from_slice(&std::fs::read(sidecar(&file)).unwrap()).unwrap();
        assert_eq!(kept["lines"].as_array().map(Vec::len), Some(4));
        // Offline now: the kept answer is used, nothing is asked again.
        let none: Option<&fn(String) -> Answer> = None;
        let again = lookup(&file, none, "http://stub", 0.0).await.expect("kept");
        assert_eq!(again["lines"].as_array().map(Vec::len), Some(4));
        assert_eq!(asked.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn falls_back_to_search_remembers_a_miss_for_a_week_and_stays_quiet_offline() {
        let (_folder, file) = song(paper_moon());
        let (asked, get) = stub(|url| {
            if url.contains("/api/get") {
                return Ok((404, "{}".into()));
            }
            Ok((200, json!([
                { "duration": 300, "syncedLyrics": LRC },
                { "duration": 176, "artistName": "Singer", "trackName": "Harbor", "syncedLyrics": LRC },
                { "duration": 175, "plainLyrics": "x", "syncedLyrics": null },
            ]).to_string()))
        });
        let clock = 1_000.0;
        let found = lookup(&file, Some(&get), "http://stub", clock).await;
        assert_eq!(found.map(|f| f["title"].clone()), Some(json!("Harbor")));
        assert_eq!(asked.lock().unwrap().len(), 2, "get, then search");
        // A miss is kept and not asked again for a week.
        let (_missing_folder, missing) = song(paper_moon());
        let (_, none) = stub(|_| Ok((200, "[]".into())));
        assert_eq!(
            lookup(&missing, Some(&none), "http://stub", clock).await,
            None
        );
        let (twice, never) = stub(|_| Ok((200, "[]".into())));
        assert_eq!(
            lookup(&missing, Some(&never), "http://stub", clock + 1000.0).await,
            None
        );
        assert!(twice.lock().unwrap().is_empty(), "a miss is remembered");
        let (_, lyrics) = stub(|_| Ok((200, json!({ "syncedLyrics": LRC }).to_string())));
        let later = clock + 8.0 * 24.0 * 3_600_000.0;
        assert!(
            lookup(&missing, Some(&lyrics), "http://stub", later)
                .await
                .is_some(),
            "and asked again after a week"
        );
        // A failed request is not kept; a file that is not a found song is never asked about.
        let (_offline_folder, offline) = song(paper_moon());
        let (_, failing) = stub(|_| Err("offline".into()));
        assert_eq!(
            lookup(&offline, Some(&failing), "http://stub", clock).await,
            None
        );
        assert!(!sidecar(&offline).exists(), "an offline try is not kept");
        let (_sfx_folder, sfx) = song(json!({ "id": "sfx:1", "title": "Zap", "creator": "Pack" }));
        let (not_asked, quiet) = stub(|_| Ok((200, "{}".into())));
        assert_eq!(lookup(&sfx, Some(&quiet), "http://stub", clock).await, None);
        assert!(not_asked.lock().unwrap().is_empty(), "not a song");
    }

    /// Hand-run: KINO_LRCLIB_LIVE="<artist>|<title>" asks lrclib.net once for that song.
    #[tokio::test]
    #[ignore = "hand-run: reaches lrclib.net"]
    async fn live_lrclib_answers_a_known_song() {
        let named = std::env::var("KINO_LRCLIB_LIVE").unwrap_or_default();
        let Some((artist, title)) = named.split_once('|') else {
            return;
        };
        let (_folder, file) =
            song(json!({ "id": "yt:x", "title": title, "creator": format!("{artist} - Topic") }));
        let found = lookup(&file, Some(&http_get), BASE, 0.0)
            .await
            .expect("found");
        assert!(
            found["lines"]
                .as_array()
                .is_some_and(|lines| lines.len() > 10),
            "{found}"
        );
    }
}
