//! Wikimedia Commons footage and sound recordings.
//!
//! - `search(words, audio)`: freely licensed files as `commons:<page id>` lines (title, length,
//!   size, license, author). Files Commons categories mark as AI-made are left out.
//! - `import(svc, "commons:<id>" | a Commons file page or file link)`: reads the file's record
//!   again, downloads it (never more than 1080p, nor more than the import limit: Commons offers
//!   smaller transcodes) and adds it to the media library with its author and license as its credit.
//! - A refused request (HTTP 429 or 5xx, a web page instead of data, an API error) is said
//!   plainly. A busy file is asked for again after a growing wait ([`WAITS`]), or after the wait
//!   Commons asks for when that is at most [`SHORT_WAIT_SECONDS`].
//! - A busy search (`cirrussearch-too-busy-error` in an HTTP 200 answer, or HTTP 429 with a
//!   Retry-After) is asked again inside the call ([`SEARCH_WAITS`]) while the Internet Archive
//!   (`open_films.rs`) is searched. A wait too long for the call is remembered, so the next search
//!   does not ask before it is over. A full answer is kept for a day.
//! - `songs(words)`: music for `library {topic:"soundtrack"}`, which needs no Settings switch.
//! - No personal details: the requests carry kino's own agent name and the search words only.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::types::{AgentError, ToolResponse};

const API: &str = "https://commons.wikimedia.org/w/api.php";
const FILE_HOST: &str = "upload.wikimedia.org";
const USER_AGENT: &str = "kino (https://github.com/bayshores/kino)";
const SHORT_WAIT_SECONDS: u64 = 10;
/// The seconds waited before each new try of a busy request.
const WAITS: [u64; 4] = [1, 2, 4, 6];
/// The most one request waits in all.
const WAIT_IN_ALL: u64 = 20;
/// The seconds waited before each new try of a busy search, when Commons names no wait.
const SEARCH_WAITS: [u64; 6] = [1, 1, 1, 2, 2, 3];
/// Clips asked for (the most a search lists, and some more, as some are left out).
const CLIPS_ASKED: usize = 21;
/// A test waits no real seconds.
const SECOND: Duration = Duration::from_millis(if cfg!(test) { 1 } else { 1000 });
/// The width of a clip's small picture (one of the sizes Commons keeps ready).
const THUMB_WIDTH: &str = "330";
/// Sounds asked for, so that the best fits can be picked.
const SOUNDS_ASKED: usize = 30;
/// The words an import or search needs from each file's record.
const PROPS: [(&str, &str); 5] = [
    ("action", "query"),
    ("format", "json"),
    ("prop", "videoinfo"),
    ("viprop", "url|size|mime|extmetadata|derivatives"),
    (
        "viextmetadatafilter",
        "LicenseShortName|LicenseUrl|Artist|Categories|ImageDescription",
    ),
];

/// A test's local stub in place of Commons (`KINO_COMMONS_API` too); its files are allowed.
static API_STUB: Mutex<Option<String>> = Mutex::new(None);

#[cfg(test)]
pub(crate) fn stub_api(url: Option<String>) {
    *API_STUB.lock().unwrap_or_else(|e| e.into_inner()) = url;
}

fn api() -> String {
    API_STUB
        .lock()
        .ok()
        .and_then(|stub| stub.clone())
        .or_else(|| {
            std::env::var("KINO_COMMONS_API")
                .ok()
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| API.to_string())
}

/// Why Commons gave nothing: an error code and one plain sentence.
#[derive(Debug)]
struct Refused(&'static str, String);

/// One file as kino lists and imports it.
#[derive(Debug, Clone)]
struct CommonsFile {
    page_id: u64,
    title: String,
    seconds: f64,
    /// Zero for a sound.
    width: u64,
    height: u64,
    /// About how much the download is.
    bytes: u64,
    license: String,
    license_url: String,
    author: String,
    page: String,
    url: String,
    ending: &'static str,
    /// Its other copies, for when this one turns out larger than Commons said.
    smaller: Vec<Download>,
    /// Its description, in plain words.
    about: String,
    /// One word said for a dictionary, not a recording of the thing.
    spoken_word: bool,
    /// Its small picture, when asked for.
    thumb: Option<String>,
}

/// An HTML field (`Artist`) as plain words.
pub(crate) fn plain(html: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for c in html.chars() {
        match c {
            '<' => tag = true,
            '>' => tag = false,
            _ if !tag => out.push(c),
            _ => {}
        }
    }
    let out = out
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether one of the file's Commons categories says a generator made it.
pub(crate) fn ai_made(categories: &str) -> bool {
    categories.split('|').any(|category| {
        let lower = category.to_ascii_lowercase();
        let words: Vec<&str> = lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let has = |word: &str| words.contains(&word);
        let made = has("generated") || has("created") || has("made");
        let tool = has("ai") || has("sora") || has("midjourney") || has("veo") || has("runway");
        (made && tool) || lower.contains("artificial intelligence-generated")
    })
}

fn ending_of(url: &str) -> Option<&'static str> {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let ending = path.rsplit('.').next()?.to_ascii_lowercase();
    ["webm", "mp4", "ogv", "ogg", "wav", "mp3", "flac"]
        .into_iter()
        .find(|known| *known == ending)
}

/// Fits a 1920x1080 frame, upright or on its side.
fn within_1080p(width: u64, height: u64) -> bool {
    width.max(height) <= 1920 && width.min(height) <= 1080
}

/// One file Commons offers: (url, ending, width, height, bytes).
type Download = (String, &'static str, u64, u64, u64);

/// The downloads that fit, the one to take first: for a clip the largest picture of at most 1080p
/// (webm or mp4 before ogv), for a sound the original when kino reads it, else Commons's MP3 of it.
fn downloads(info: &Value, audio: bool, limit: u64) -> Vec<Download> {
    let number = |v: &Value, key: &str| v.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let seconds = number(info, "duration");
    let Some(original) = info.get("url").and_then(Value::as_str) else {
        return Vec::new();
    };
    let original = original.split('?').next().unwrap_or(original);
    let mut found: Vec<((u64, bool, bool), Download)> = Vec::new();
    let derived = info.get("derivatives").and_then(Value::as_array);
    let all = std::iter::once((info, original, true)).chain(
        derived.into_iter().flatten().filter_map(|d| {
            d.get("src")
                .and_then(Value::as_str)
                .map(|src| (d, src, false))
        }),
    );
    for (entry, url, is_original) in all {
        let Some(ending) = ending_of(url) else {
            continue;
        };
        let (w, h) = (
            number(entry, "width") as u64,
            number(entry, "height") as u64,
        );
        let fits = if audio {
            matches!(ending, "ogg" | "wav" | "mp3" | "flac")
        } else {
            matches!(ending, "webm" | "mp4" | "ogv") && w > 0 && within_1080p(w, h)
        };
        if !fits {
            continue;
        }
        let bytes = if is_original {
            number(info, "size") as u64
        } else {
            (number(entry, "bandwidth") * seconds / 8.0) as u64
        };
        if bytes > limit {
            continue;
        }
        let rank = (if audio { 0 } else { w * h }, ending != "ogv", is_original);
        found.push((rank, (url.to_string(), ending, w, h, bytes)));
    }
    found.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
    found.into_iter().map(|(_, file)| file).collect()
}

/// The most bytes one import takes: the person's setting, within what kino keeps.
pub(crate) fn import_limit(svc: &AgentService) -> u64 {
    let megabytes = svc.dashboard_state().settings().limits.import_megabytes;
    (megabytes * 1024 * 1024).min(crate::media_import::MAX_CLIP_BYTES)
}

/// The record's file, or why kino leaves it out.
fn file_of(page: &Value, audio: bool, limit: u64) -> Result<CommonsFile, &'static str> {
    let info = page
        .pointer("/videoinfo/0")
        .ok_or("Commons has no such file")?;
    let meta = |key: &str| {
        info.pointer(&format!("/extmetadata/{key}/value"))
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    if ai_made(meta("Categories")) {
        return Err("AI-made");
    }
    let license = plain(meta("LicenseShortName"));
    if !crate::inspire::vet_license(&license).allowed {
        return Err("its license does not allow this use");
    }
    let mut offered = downloads(info, audio, limit).into_iter();
    let (url, ending, width, height, bytes) = offered.next().ok_or(
        "Commons has no copy of it, 1080p or less, that kino reads and that is under the import limit",
    )?;
    let title = page.get("title").and_then(Value::as_str).unwrap_or("");
    let title = title.strip_prefix("File:").unwrap_or(title);
    let title = title.rsplit_once('.').map_or(title, |(stem, _)| stem);
    let author = plain(meta("Artist"));
    Ok(CommonsFile {
        page_id: page.get("pageid").and_then(Value::as_u64).unwrap_or(0),
        title: title.to_string(),
        seconds: info.get("duration").and_then(Value::as_f64).unwrap_or(0.0),
        width: if audio { 0 } else { width },
        height: if audio { 0 } else { height },
        bytes,
        license,
        license_url: meta("LicenseUrl").to_string(),
        author: if author.is_empty() {
            "unknown author".to_string()
        } else {
            author.chars().take(120).collect()
        },
        page: info
            .get("descriptionurl")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        url,
        ending,
        smaller: offered.collect(),
        about: plain(meta("ImageDescription")),
        spoken_word: title.starts_with("LL-Q")
            || meta("Categories").to_lowercase().contains("pronunciation"),
        thumb: info
            .get("thumburl")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn pages_of(body: &Value) -> Vec<&Value> {
    let mut pages: Vec<&Value> = body
        .pointer("/query/pages")
        .and_then(Value::as_object)
        .map(|p| p.values().collect())
        .unwrap_or_default();
    // The search's own order.
    pages.sort_by_key(|p| p.get("index").and_then(Value::as_u64));
    pages
}

/// What one request came to when it gave nothing.
enum Trouble {
    /// Commons is busy for now: what to say when it stays so, and the wait it asked for.
    Busy(Refused, Option<u64>),
    No(Refused),
}

/// Makes a request again while Commons is busy, after a growing wait (or the wait it asked
/// for), until [`WAITS`] is used up.
async fn patiently<T, F>(request: impl Fn() -> F) -> Result<T, Refused>
where
    F: Future<Output = Result<T, Trouble>>,
{
    let mut waits = WAITS.iter();
    let mut waited = 0;
    loop {
        let (why, after) = match request().await {
            Ok(answer) => return Ok(answer),
            Err(Trouble::No(why)) => return Err(why),
            Err(Trouble::Busy(why, after)) => (why, after),
        };
        let Some(&wait) = waits.next() else {
            return Err(why);
        };
        let wait = match after {
            Some(asked) if asked > SHORT_WAIT_SECONDS => return Err(why),
            Some(asked) => asked.max(wait),
            None => wait,
        };
        waited += wait;
        if waited > WAIT_IN_ALL {
            return Err(why);
        }
        tokio::time::sleep(SECOND * wait as u32).await;
    }
}

/// One GET with kino's agent name.
async fn get_once(url: &str, longest: Duration) -> Result<reqwest::Response, Trouble> {
    let unreachable = |e: reqwest::Error| {
        Trouble::No(Refused(
            "failed",
            format!("Wikimedia Commons could not be reached ({e})."),
        ))
    };
    // A test asks its own stub only.
    if cfg!(test) && !url.starts_with("http://127.0.0.1") {
        return Err(Trouble::No(Refused(
            "failed",
            "Wikimedia Commons is not asked in tests.".to_string(),
        )));
    }
    let client = reqwest::Client::builder()
        .timeout(longest)
        .user_agent(USER_AGENT)
        .build()
        .map_err(unreachable)?;
    let response = client.get(url).send().await.map_err(unreachable)?;
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status().as_u16();
    let after = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    let why = match after {
        Some(wait) => Refused(
            "rate_limited",
            format!(
                "Wikimedia Commons asked kino to wait {wait} s (HTTP {status}). Make the same call after that."
            ),
        ),
        None if status == 429 => Refused(
            "rate_limited",
            "Wikimedia Commons got too many requests (HTTP 429) and gave no wait time. Make the same call in a minute.".to_string(),
        ),
        None => Refused(
            "site_error",
            format!("Wikimedia Commons answered HTTP {status}. Try again later."),
        ),
    };
    Err(if after.is_some() || status == 429 || status >= 500 {
        Trouble::Busy(why, after)
    } else {
        Trouble::No(why)
    })
}

async fn get(url: &str, longest: Duration) -> Result<reqwest::Response, Refused> {
    patiently(|| get_once(url, longest)).await
}

fn question(pairs: &[(&str, &str)]) -> Result<url::Url, Refused> {
    let mut url = url::Url::parse(&api())
        .map_err(|e| Refused("failed", format!("Bad Commons address ({e}).")))?;
    url.query_pairs_mut()
        .extend_pairs(PROPS.iter().chain(pairs));
    Ok(url)
}

/// One API question's answer as data.
async fn ask(pairs: &[(&str, &str)]) -> Result<Value, Refused> {
    let url = question(pairs)?;
    patiently(|| ask_once(url.as_str())).await
}

/// One try of a search for at most `count` files.
async fn search_once(words: &str, audio: bool, count: usize) -> Result<Value, Trouble> {
    let asked = format!("filetype:{} {words}", if audio { "audio" } else { "video" });
    let count = count.to_string();
    let mut pairs = vec![
        ("generator", "search"),
        ("gsrnamespace", "6"),
        ("gsrlimit", count.as_str()),
        ("gsrsearch", asked.as_str()),
    ];
    if !audio {
        pairs.push(("viurlwidth", THUMB_WIDTH));
    }
    ask_once(question(&pairs).map_err(Trouble::No)?.as_str()).await
}

/// When the wait Commons last named is over: no search is sent before it.
static NOT_BEFORE: Mutex<Option<Instant>> = Mutex::new(None);

/// How long Commons still wants no search.
fn still_waiting() -> Option<Duration> {
    let until = (*NOT_BEFORE.lock().unwrap_or_else(|e| e.into_inner()))?;
    until.checked_duration_since(Instant::now())
}

fn named_wait(seconds: u64) {
    *NOT_BEFORE.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(Instant::now() + SECOND * seconds.min(600) as u32);
}

/// A search's answer. When Commons is busy it is asked again, while `meanwhile` (another source)
/// already runs; that one is not run when Commons answers at once.
async fn searched<T: Default>(
    svc: &AgentService,
    words: &str,
    audio: bool,
    meanwhile: impl Future<Output = T>,
) -> (Result<Value, Refused>, T) {
    let kind = if audio { "audio" } else { "video" };
    let key = format!("commons\n{kind}\n{}", words.to_lowercase());
    let file = crate::footage_finder::search_cache_file(&svc.config().data_dir, &key);
    if let Some(kept) = crate::footage_finder::kept_answer(&file) {
        return (Ok(kept), T::default());
    }
    let (answer, other) = asked_again(words, audio, &file, meanwhile).await;
    // An older answer is better than none: files on Commons stay.
    let older = |why| crate::footage_finder::older_answer(&file).ok_or(why);
    (answer.or_else(older), other)
}

/// [`searched`] without the kept answers; a good one is kept in `file`.
async fn asked_again<T: Default>(
    words: &str,
    audio: bool,
    file: &std::path::Path,
    meanwhile: impl Future<Output = T>,
) -> (Result<Value, Refused>, T) {
    let most = if audio { SOUNDS_ASKED } else { CLIPS_ASKED };
    if let Some(left) = still_waiting() {
        if left > SECOND * SHORT_WAIT_SECONDS as u32 {
            let seconds = left.as_nanos().div_ceil(SECOND.as_nanos());
            let why = Refused(
                "rate_limited",
                format!(
                    "Wikimedia Commons asked kino to wait (HTTP 429): {seconds} s left, so it was not asked. Make the same call after that."
                ),
            );
            return (Err(why), meanwhile.await);
        }
        tokio::time::sleep(left).await;
    }
    let (mut why, mut after) = match search_once(words, audio, most).await {
        Ok(body) => {
            crate::footage_finder::keep_answer(file, &body);
            return (Ok(body), T::default());
        }
        Err(Trouble::No(why)) => return (Err(why), meanwhile.await),
        Err(Trouble::Busy(why, after)) => (why, after),
    };
    let again = async {
        for backoff in SEARCH_WAITS {
            let wait = after.unwrap_or(backoff).max(backoff);
            if wait > SHORT_WAIT_SECONDS {
                break;
            }
            tokio::time::sleep(SECOND * wait as u32).await;
            match search_once(words, audio, most).await {
                Ok(body) => {
                    crate::footage_finder::keep_answer(file, &body);
                    return Ok(body);
                }
                Err(Trouble::No(why)) => return Err(why),
                Err(Trouble::Busy(said, asked)) => (why, after) = (said, asked),
            }
        }
        if let Some(seconds) = after {
            named_wait(seconds);
        }
        Err(why)
    };
    tokio::join!(again, meanwhile)
}

async fn ask_once(url: &str) -> Result<Value, Trouble> {
    let response = get_once(url, Duration::from_secs(20)).await?;
    let status = response.status().as_u16();
    let text = response.text().await.map_err(|e| {
        Trouble::No(Refused(
            "failed",
            format!("Wikimedia Commons stopped answering ({e})."),
        ))
    })?;
    let body: Value = serde_json::from_str(&text).map_err(|_| {
        Trouble::No(Refused(
            "site_error",
            format!(
                "Wikimedia Commons sent a web page instead of data (HTTP {status}). Try again later."
            ),
        ))
    })?;
    let Some(error) = body.get("error") else {
        return Ok(body);
    };
    let word = |key: &str| error.get(key).and_then(Value::as_str);
    let code = word("code").unwrap_or_default();
    // Its search says "too busy" in an answer that is otherwise fine (HTTP 200).
    if code.contains("busy") || ["maxlag", "ratelimited", "readonly"].contains(&code) {
        return Err(Trouble::Busy(
            Refused(
                "rate_limited",
                format!(
                    "Wikimedia Commons search is too busy (HTTP 200, {code}; kino asked again with growing waits). Make the same call in a minute."
                ),
            ),
            None,
        ));
    }
    Err(Trouble::No(Refused(
        "site_error",
        format!(
            "Wikimedia Commons answered: {}",
            word("info").unwrap_or("an error")
        ),
    )))
}

/// How well a sound fits the search: the share of its words in the title (counted twice) and in
/// the description, then how far its length is from what is wanted. Higher is better. One spoken
/// word, which Commons has by the thousand, comes after recordings of the thing itself.
fn sound_fit(file: &CommonsFile, words: &[String], wanted: Option<f64>) -> (bool, u32, i64) {
    let tokens = |text: &str| -> Vec<String> {
        text.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect()
    };
    let hits = |text: &str| {
        let said = tokens(text);
        let one = |word: &&String| {
            // "waves" finds "wave", and "rain" finds "rainfall".
            let stem = word.strip_suffix('s').filter(|s| s.len() > 2);
            let stem = stem.unwrap_or(word.as_str());
            said.iter().any(|w| w.starts_with(stem))
        };
        words.iter().filter(one).count() as u32
    };
    // Without a wanted length, anything a scene can use whole fits; a long take fits less.
    let off = match wanted {
        Some(wanted) => (file.seconds.max(0.05) / wanted.max(0.05)).ln().abs(),
        None => (file.seconds / 30.0).max(1.0).ln(),
    };
    (
        !file.spoken_word,
        hits(&file.title) * 2 + hits(&file.about),
        -(off * 100.0) as i64,
    )
}

pub(crate) fn clock(seconds: f64) -> String {
    let whole = seconds.round().max(1.0) as u64;
    format!("{}:{:02}", whole / 60, whole % 60)
}

fn line_of(file: &CommonsFile) -> String {
    let title: String = file.title.chars().take(60).collect();
    let author: String = file.author.chars().take(40).collect();
    let picture = match file.width {
        0 => String::new(),
        width => format!(" {width}x{}", file.height),
    };
    let megabytes = (file.bytes as f64 / (1024.0 * 1024.0)).ceil().max(1.0);
    format!(
        "commons:{} \"{title}\" {}{picture} {megabytes} MB, {}, {author}",
        file.page_id,
        clock(file.seconds),
        file.license
    )
}

fn import_call(code: &str) -> String {
    crate::footage_finder::call_text(
        "project",
        &[("action", json!("import")), ("file", json!(code))],
    )
}

/// Whether a Commons sound is a song kino can use as one: long enough, not read aloud, not one
/// instrument's sample.
fn is_song(file: &CommonsFile, categories: &str) -> bool {
    const SPOKEN: [&str; 8] = [
        "spoken",
        "pronunciation",
        "speech",
        "interview",
        "podcast",
        "audiobook",
        "voice recording",
        "librivox",
    ];
    let said = format!("{} {categories}", file.title).to_lowercase();
    (30.0..=900.0).contains(&file.seconds)
        && !file.spoken_word
        && !SPOKEN.iter().any(|word| said.contains(word))
}

/// Songs for `library {topic:"soundtrack"}`, in Commons's own order, as its candidates.
pub(crate) async fn songs(
    svc: &AgentService,
    words: &str,
    limit: u64,
    most: usize,
) -> Result<Vec<Value>, String> {
    if crate::inspire::is_offline(svc) && api() == API {
        return Err("kino is offline.".to_string());
    }
    let (body, ()) = searched(svc, words, true, async {}).await;
    let body = body.map_err(|Refused(_, why)| why)?;
    let mut found = Vec::new();
    for page in pages_of(&body) {
        let categories = page
            .pointer("/videoinfo/0/extmetadata/Categories/value")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let Ok(file) = file_of(page, true, limit) else {
            continue;
        };
        if !is_song(&file, categories) {
            continue;
        }
        found.push(json!({
            "id": format!("commons:{}", file.page_id), "source": "commons", "use": "licensed",
            "title": file.title, "creator": file.author, "seconds": file.seconds.round(),
            "provider": "Wikimedia Commons", "page": file.page, "url": file.url,
            "filetype": file.ending, "license": file.license, "licenseUrl": file.license_url,
            "credit": format!("\"{}\" by {}, {} ({})", file.title, file.author, file.license, file.page),
        }));
        if found.len() == most {
            break;
        }
    }
    Ok(found)
}

/// Whether kino may download this address as a Commons file (a test's stub too).
pub(crate) fn is_stub(url: &str) -> bool {
    api() != API
        && match (url::Url::parse(url), url::Url::parse(&api())) {
            (Ok(a), Ok(b)) => a.host() == b.host() && a.port() == b.port(),
            _ => false,
        }
}

/// `library {topic:"footage", search}` (clips) and `library {topic:"sounds", name:"commons",
/// search}` (recordings).
pub(crate) async fn search(
    svc: &AgentService,
    input: &Value,
    words: &str,
    audio: bool,
) -> Result<ToolResponse, AgentError> {
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let topic = if audio { "sfx" } else { "footage" };
    let what = if audio { "recording" } else { "clip" };
    if words.is_empty() {
        return Err(AgentError::InvalidInput(format!(
            "A Commons search needs words, such as search:\"ocean waves\" ({what}s)."
        )));
    }
    if crate::inspire::is_offline(svc) && api() == API {
        return Ok(ToolResponse::error(
            "offline",
            "kino is offline, so it does not search Wikimedia Commons. Use the person's own files.",
        ));
    }
    let limit = crate::footage_finder::number(input.get("limit").or_else(|| input.get("count")))
        .map_or(6, |n| n.clamp(1.0, 15.0) as usize);
    // A search for an animated character asks for open films as well; any search takes the
    // Internet Archive's films while Commons is busy.
    let animated = !audio && crate::open_films::wants_animation(&words);
    let other = async {
        match audio || animated {
            true => Vec::new(),
            false => crate::open_films::search(svc, &words, false).await,
        }
    };
    let open = async {
        match animated {
            true => crate::open_films::search(svc, &words, true).await,
            false => Vec::new(),
        }
    };
    let ((body, instead), open) = tokio::join!(searched(svc, &words, audio, other), open);
    let films = if animated { open } else { instead };
    let (body, trouble) = match body {
        Ok(body) => (body, None),
        Err(Refused(code, message)) if films.is_empty() => {
            return Ok(ToolResponse::error(code, message));
        }
        Err(Refused(_, message)) => (Value::Null, Some(message)),
    };
    let import_limit = import_limit(svc);
    let mut ai = 0;
    let mut files = Vec::new();
    for page in pages_of(&body) {
        match file_of(page, audio, import_limit) {
            Ok(file) => files.push(file),
            Err("AI-made") => ai += 1,
            _ => {}
        }
    }
    if audio {
        let number = |key: &str| crate::footage_finder::number(input.get(key));
        let length = number("seconds").or_else(|| number("max_seconds"));
        let words: Vec<String> = words
            .to_lowercase()
            .split(' ')
            .map(str::to_string)
            .collect();
        files.sort_by_key(|file| std::cmp::Reverse(sound_fit(file, &words, length)));
    }
    files.truncate(limit);
    let left_out = match ai {
        0 => String::new(),
        n => format!(" {n} AI-made left out."),
    };
    if files.is_empty() && films.is_empty() {
        let text = format!(
            "No usable Commons {what} for \"{words}\".{left_out} Commons matches file names and descriptions: try one or two plain English words."
        );
        return Ok(ToolResponse::ok(
            json!({ "topic": topic, "query": words, "results": [] }),
            text,
        ));
    }
    let mut lines = Vec::new();
    let mut results = Vec::new();
    let mut pictures = Vec::new();
    if !films.is_empty() {
        lines.push(crate::open_films::heading(films.len(), animated));
        for film in &films {
            lines.push(film.line());
            results.push(film.data());
            pictures.push(film.picture());
        }
    }
    match trouble {
        Some(why) => lines.push(why),
        None if files.is_empty() => lines.push(format!(
            "No usable Wikimedia Commons {what} for \"{words}\".{left_out}"
        )),
        None => lines.push(format!(
            "{} Wikimedia Commons {what}(s) for \"{words}\".{left_out} Import one by its code (at most 1080p; author and license are kept as its credit):",
            files.len()
        )),
    }
    for file in files {
        let code = format!("commons:{}", file.page_id);
        lines.push(line_of(&file));
        results.push(json!({ "id": code, "title": file.title,
            "seconds": file.seconds, "width": file.width, "height": file.height,
            "license": file.license, "author": file.author, "page": file.page }));
        pictures.extend(file.thumb.map(|thumb| crate::found_sheet::Found {
            code,
            pictures: vec![thumb],
        }));
    }
    let first = results[0]["id"].as_str().unwrap_or_default().to_string();
    let mut answer = ToolResponse::ok(
        json!({ "topic": topic, "query": words, "results": results }),
        lines.join("\n"),
    )
    .with_next(import_call(&first));
    if !pictures.is_empty() {
        crate::found_sheet::attach(svc, input, &mut answer, pictures).await;
    }
    Ok(answer)
}

pub(crate) fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .filter(|_| bytes[i] == b'%')
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The API question for `commons:<id>`, a Commons file page or a Commons file link.
fn asked_file(value: &str) -> Option<(&'static str, String)> {
    let value = value.trim();
    if let Some((kind, id)) = value.split_once(':')
        && kind.eq_ignore_ascii_case("commons")
    {
        return (!id.is_empty() && id.len() <= 12 && id.bytes().all(|b| b.is_ascii_digit()))
            .then(|| ("pageids", id.to_string()));
    }
    let url = url::Url::parse(value).ok()?;
    let parts: Vec<&str> = url.path_segments()?.collect();
    let title = match (url.host_str()?, parts.as_slice()) {
        ("commons.wikimedia.org", ["wiki", name @ ..]) => percent_decoded(&name.join("/"))
            .strip_prefix("File:")?
            .to_string(),
        (FILE_HOST, ["wikipedia", "commons", "transcoded", _, _, name, ..])
        | (FILE_HOST, ["wikipedia", "commons", _, _, name]) => percent_decoded(name),
        _ => return None,
    };
    Some(("titles", format!("File:{title}")))
}

/// Whether `project import` should ask Commons for this file.
pub(crate) fn is_file(value: &str) -> bool {
    asked_file(value).is_some()
}

/// A download that ran past the import limit.
const OVER: &str = "over_limit";

/// The call that looks for another file like this one, by the words of its title.
fn another_like(title: &str, audio: bool) -> String {
    let title = title.strip_prefix("File:").unwrap_or(title);
    let title = title.rsplit_once('.').map_or(title, |(stem, _)| stem);
    let words: Vec<&str> = title
        .split(|c: char| !c.is_alphabetic())
        .filter(|word| word.chars().count() > 2)
        .take(3)
        .collect();
    let search = match words.is_empty() {
        true => json!(title.trim()),
        false => json!(words.join(" ")),
    };
    let mut fields = vec![("topic", json!(if audio { "sounds" } else { "footage" }))];
    if audio {
        fields.push(("name", json!("commons")));
    }
    fields.push(("search", search));
    crate::footage_finder::call_text("library", &fields)
}

/// The downloaded file, inside its own temp folder.
async fn download(file: &CommonsFile, limit: u64) -> Result<std::path::PathBuf, Refused> {
    let host = |text: &str| {
        url::Url::parse(text).ok().and_then(|u| {
            Some(format!(
                "{}://{}:{}",
                u.scheme(),
                u.host_str()?,
                u.port_or_known_default()?
            ))
        })
    };
    let allowed = |text: &str| {
        host(text) == host(&format!("https://{FILE_HOST}/"))
            || (api() != API && host(text) == host(&api()))
    };
    if !allowed(&file.url) {
        return Err(Refused(
            "refused",
            format!("commons:{} has its file outside {FILE_HOST}.", file.page_id),
        ));
    }
    let mut response = get(&file.url, Duration::from_secs(600)).await?;
    let over = || {
        Refused(
            OVER,
            format!(
                "commons:{} is over the {} MB import limit, in its smallest copy too.",
                file.page_id,
                limit / (1024 * 1024)
            ),
        )
    };
    if !allowed(response.url().as_str()) {
        return Err(Refused(
            "refused",
            format!("commons:{}'s file moved off {FILE_HOST}.", file.page_id),
        ));
    }
    if response.content_length().is_some_and(|n| n > limit) {
        return Err(over());
    }
    let folder = crate::import_jobs::download_folder("commons");
    let whole = response.content_length().unwrap_or(file.bytes);
    let target = folder.join(format!("file.{}", file.ending));
    let written = async {
        let failed = |e: &dyn std::fmt::Display| {
            Refused(
                "failed",
                format!("commons:{} could not be downloaded ({e}).", file.page_id),
            )
        };
        std::fs::create_dir_all(&folder).map_err(|e| failed(&e))?;
        let mut out = std::fs::File::create(&target).map_err(|e| failed(&e))?;
        let mut size = 0;
        while let Some(chunk) = response.chunk().await.map_err(|e| failed(&e))? {
            size += chunk.len() as u64;
            if size > limit {
                return Err(over());
            }
            std::io::Write::write_all(&mut out, &chunk).map_err(|e| failed(&e))?;
            crate::import_jobs::tell("downloading", size, whole);
        }
        Ok(())
    }
    .await;
    if let Err(refused) = written {
        let _ = std::fs::remove_dir_all(&folder);
        return Err(refused);
    }
    Ok(target)
}

/// `project {action:"import", file:"commons:<id>"}`.
pub(crate) async fn import(
    svc: &AgentService,
    value: &str,
    project_id: Option<String>,
) -> Result<ToolResponse, AgentError> {
    let again = crate::footage_finder::call_text(
        "project",
        &[("action", json!("import")), ("file", json!(value))],
    );
    let refused = |Refused(code, message): Refused| {
        Ok(ToolResponse::error(code, message).with_next(again.clone()))
    };
    let Some((key, wanted)) = asked_file(value) else {
        return refused(Refused(
            "bad_input",
            "A Commons file is commons:<id>, as library footage lists it.".to_string(),
        ));
    };
    if crate::inspire::is_offline(svc) && api() == API {
        return refused(Refused(
            "offline",
            "kino is offline, so it downloads nothing from Wikimedia Commons.".to_string(),
        ));
    }
    let body = match ask(&[(key, &wanted)]).await {
        Ok(body) => body,
        Err(why) => return refused(why),
    };
    let Some(page) = pages_of(&body).into_iter().next() else {
        return refused(Refused(
            "not_found",
            format!("Wikimedia Commons has no file {value}."),
        ));
    };
    // A 3D model has a Commons code too; model_finder.rs brings it in.
    let title = page.get("title").and_then(Value::as_str).unwrap_or("");
    if title.to_ascii_lowercase().ends_with(".stl")
        && let Some(page_id) = page.get("pageid").and_then(Value::as_u64)
    {
        return crate::model_finder::import_commons(svc, page_id, project_id).await;
    }
    let audio = page
        .pointer("/videoinfo/0/mime")
        .and_then(Value::as_str)
        .is_some_and(|mime| {
            mime.starts_with("audio/")
                || (mime == "application/ogg"
                    && page.pointer("/videoinfo/0/width").and_then(Value::as_u64) == Some(0))
        });
    let limit = import_limit(svc);
    let mut file = match file_of(page, audio, limit) {
        Ok(file) => file,
        Err(why) => {
            let title = page.get("title").and_then(Value::as_str).unwrap_or("");
            return Ok(ToolResponse::error(
                "refused",
                format!("kino does not import {value}: {why}."),
            )
            .with_next(another_like(title, audio)));
        }
    };
    // Commons gives a rate, not a size: a copy that runs over the limit gives way to the next.
    let path = loop {
        match download(&file, limit).await {
            Ok(path) => break path,
            Err(Refused(OVER, _)) if !file.smaller.is_empty() => {
                (file.url, file.ending, file.width, file.height, file.bytes) =
                    file.smaller.remove(0);
            }
            Err(Refused(OVER, message)) => {
                return Ok(ToolResponse::error("refused", message)
                    .with_next(another_like(&file.title, audio)));
            }
            Err(why) => return refused(why),
        }
    };
    let id = format!("commons:{}", file.page_id);
    let line = format!(
        "\"{}\" by {}, {} ({})",
        file.title, file.author, file.license, file.page
    );
    let kept = match file.width {
        0 => format!("{} from Wikimedia Commons", file.ending),
        w => format!("{w}x{} {} from Wikimedia Commons", file.height, file.ending),
    };
    let mut fields = Map::new();
    fields.insert(
        "credit".into(),
        json!({ "source": "commons", "id": id, "title": file.title, "creator": file.author,
            "page": file.page, "license": file.license, "licenseUrl": file.license_url,
            "line": line, "file": kept }),
    );
    let name: String = format!("{}.{}", file.title, file.ending)
        .chars()
        .take(200)
        .collect();
    let made = Box::pin(crate::media_import::import_media_file_with(
        svc.media(),
        &path,
        Some(&name),
        project_id.clone(),
        fields,
    ))
    .await;
    if let Some(folder) = path.parent() {
        let _ = std::fs::remove_dir_all(folder);
    }
    let made = made?;
    svc.emit_event(
        json!({ "type": "media_imported", "projectId": project_id, "media": &made.record }),
    );
    let text = format!(
        "{}\ncredit kept with the file: {line} ({kept}).",
        crate::media_import::imported_text(&made, None)
    );
    Ok(ToolResponse::ok(json!({ "media": &made.record }), text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(categories: &str, width: u64, height: u64) -> Value {
        json!({ "pageid": 7, "title": "File:Waves at the light.webm", "videoinfo": [{
            "duration": 75.0, "size": 90_000_000, "width": width, "height": height,
            "url": "https://upload.wikimedia.org/wikipedia/commons/a/ab/W.webm?utm=1",
            "descriptionurl": "https://commons.wikimedia.org/wiki/File:W.webm",
            "extmetadata": { "LicenseShortName": { "value": "CC BY-SA 4.0" },
                "Artist": { "value": "<a href=\"x\">Ann &amp; Bo</a>" },
                "Categories": { "value": categories } },
            "derivatives": [
                { "src": "https://upload.wikimedia.org/t/W.webm.480p.vp9.webm",
                  "width": 854, "height": 480, "bandwidth": 100_000 },
                { "src": "https://upload.wikimedia.org/t/W.webm.1080p.vp9.webm",
                  "width": 1920, "height": 1080, "bandwidth": 800_000 }] }] })
    }

    #[test]
    fn a_clip_lists_on_one_line_at_most_1080p_and_ai_made_ones_are_left_out() {
        let mb = 1024 * 1024;
        let of = |page: &Value, limit: u64| file_of(page, false, limit);
        let file = of(&page("Videos of lighthouses", 3840, 2160), 100 * mb).expect("kept");
        assert_eq!(
            line_of(&file),
            "commons:7 \"Waves at the light\" 1:15 1920x1080 8 MB, CC BY-SA 4.0, Ann & Bo"
        );
        assert!(file.url.ends_with(".1080p.vp9.webm"), "{}", file.url);
        // A 720p original is taken whole.
        let small = of(&page("", 1280, 720), 100 * mb).expect("kept");
        assert_eq!(small.url, file.url, "the larger transcode wins");
        // Under a lower limit the largest copy that fits is taken; the rest wait behind it.
        let file = of(&page("", 1280, 720), 5 * mb).expect("a smaller copy");
        assert!(file.url.ends_with(".480p.vp9.webm"), "{}", file.url);
        assert!(file.smaller.is_empty() && !small.smaller.is_empty());
        assert!(of(&page("", 1280, 720), 1000).is_err());
        let like = another_like("File:Waves at the light 2.webm", false);
        assert!(like.contains("footage") && like.contains("Waves the light"));
        let like = another_like("File:A 12.ogg", true);
        assert!(like.contains("sounds") && like.contains("commons") && like.contains("A 12"));
        for ai in ["AI-generated videos", "Videos created with Sora"] {
            assert_eq!(of(&page(ai, 1280, 720), 100 * mb).err(), Some("AI-made"));
        }
        assert!(!ai_made("Videos of Sora|Aircraft made in Italy"));
    }

    #[test]
    fn sounds_rank_by_the_words_they_match_and_then_by_length() {
        let sound = |id: u64, title: &str, about: &str, seconds: f64| {
            let mut page = page("", 1280, 720);
            page["pageid"] = json!(id);
            page["title"] = json!(format!("File:{title}.wav"));
            page["videoinfo"][0]["url"] = json!("https://upload.wikimedia.org/a/ab/s.wav");
            page["videoinfo"][0]["duration"] = json!(seconds);
            page["videoinfo"][0]["extmetadata"]["ImageDescription"] = json!({ "value": about });
            file_of(&page, true, u64::MAX).expect("kept")
        };
        let mut found = [
            sound(1, "LL-Q1860 (eng)-Vealhurl-door slam", "", 1.0),
            sound(2, "Interview", "a door is mentioned", 1800.0),
            sound(3, "Slamming doors", "an old house", 400.0),
            sound(4, "Door slam", "<i>one</i> wooden door", 2.0),
        ];
        let words = ["door".to_string(), "slams".to_string()];
        let mut order = |wanted| -> Vec<u64> {
            found.sort_by_key(|file| std::cmp::Reverse(sound_fit(file, &words, wanted)));
            found.iter().map(|file| file.page_id).collect()
        };
        assert_eq!(order(None), [4, 3, 2, 1]);
        // The same words: the length asked for decides.
        found[0].about.clear();
        let mut order = |wanted| -> u64 {
            found.sort_by_key(|file| std::cmp::Reverse(sound_fit(file, &words, wanted)));
            found[0].page_id
        };
        assert_eq!((order(Some(300.0)), order(Some(3.0))), (3, 4));
    }

    #[test]
    fn a_commons_code_page_or_file_link_names_one_file() {
        assert_eq!(
            asked_file("commons:42"),
            Some(("pageids", "42".to_string()))
        );
        let title = Some(("titles", "File:Big Sea.ogv".to_string()));
        for url in [
            "https://commons.wikimedia.org/wiki/File:Big%20Sea.ogv",
            "https://upload.wikimedia.org/wikipedia/commons/a/ab/Big%20Sea.ogv",
            "https://upload.wikimedia.org/wikipedia/commons/transcoded/a/ab/Big%20Sea.ogv/x.webm",
        ] {
            assert_eq!(asked_file(url), title, "{url}");
        }
        assert!(!is_file("https://example.com/a.webm") && !is_file("commons:x"));
    }
}
