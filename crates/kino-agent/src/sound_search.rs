//! Sound effects from Openverse (https://api.openverse.org), commercially usable licenses only
//! (`license_type=commercial`: CC0, CC BY and the like, never NC), and from Freesound when the
//! person adds a free Freesound API key in kino Settings. It stays off until
//! the person turns on "Find music and clips online" in Settings (`settings.sounds.search`).
//!
//! - `search(words)`: up to 10 sounds no longer than `max_seconds`, as `openverse:<id>` (and
//!   `freesound:<id>`) lines the agent passes to project import.
//! - `import_sound("openverse:<id>" | "freesound:<id>")`: reads the sound's record again (the
//!   license must still allow commercial use), downloads the file and adds it to the media library
//!   with its credit.
//! - Openverse allows 20 searches a minute without an account; a 429 answer stops every call until
//!   its retry-after time (60 s at least); kino never retries on its own.
//! - No personal details: the requests carry kino's own agent name and the search words only.

use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kino_store::MediaRecord;
use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::types::AgentError;

const API: &str = "https://api.openverse.org/v1/audio/";
const FREESOUND_API: &str = "https://freesound.org/apiv2/";
const USER_AGENT: &str = "kino (https://github.com/bayshores/kino)";
pub(crate) const OPENVERSE_NOTE: &str =
    "Made using Openverse. Not endorsed or certified by Openverse.";
/// `SOUND_LIMITS`: results, query characters, longest and default seconds, megabytes.
const RESULTS: usize = 10;
const WORDS: usize = 120;
pub(crate) const MAX_SECONDS: f64 = 60.0;
const DEFAULT_SECONDS: f64 = 10.0;
const MEGABYTES: u64 = 10;
/// The hosts Openverse's sound files come from; anything else is refused.
const FILE_HOSTS: [&str; 4] = [
    "cdn.freesound.org",
    "freesound.org",
    "upload.wikimedia.org",
    "ccmixter.org",
];

/// When a 429 answer lets calls through again (ms since the epoch).
static BLOCKED_UNTIL: Mutex<u64> = Mutex::new(0);
/// A test's local stub in place of Openverse (`KINO_OPENVERSE_API` too); its files are allowed.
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
            std::env::var("KINO_OPENVERSE_API")
                .ok()
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| API.to_string())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

fn sound_error(code: &str, message: impl Into<String>) -> AgentError {
    let message = message.into();
    match code {
        "bad_input" => AgentError::InvalidInput(message),
        "not_found" => AgentError::NotFound(message),
        _ => AgentError::Internal(message),
    }
}

/// Whether sound search is on in Settings (`soundSearchOn`).
pub(crate) fn search_on(svc: &AgentService) -> bool {
    svc.dashboard_state().settings().sounds.search
}

fn freesound_key(svc: &AgentService) -> Option<String> {
    svc.dashboard_state()
        .settings()
        .sounds
        .freesound_key
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
}

/// `openverse:<uuid>` or `freesound:<digits>` (`isOpenverseId`, `isFreesoundId`).
fn openverse_id(value: &str) -> Option<String> {
    let (kind, id) = value.trim().split_once(':')?;
    let fits = kind.eq_ignore_ascii_case("openverse")
        && id.len() == 36
        && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
    fits.then(|| id.to_ascii_lowercase())
}

fn freesound_id(value: &str) -> Option<String> {
    let (kind, id) = value.trim().split_once(':')?;
    let fits = kind.eq_ignore_ascii_case("freesound")
        && (1..=12).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_digit());
    fits.then(|| id.to_string())
}

pub(crate) fn is_found_id(value: &str) -> bool {
    openverse_id(value).is_some() || freesound_id(value).is_some()
}

/// One sound as kino keeps it.
#[derive(Debug, Clone)]
pub(crate) struct FoundSound {
    pub id: String,
    pub title: String,
    pub creator: String,
    pub seconds: f64,
    pub provider: String,
    pub page: Option<String>,
    pub url: String,
    pub filetype: String,
    pub license: String,
    pub license_url: Option<String>,
    pub line: String,
}

impl FoundSound {
    /// What the search answer's data lists (the record without its url, line and filetype).
    fn listed(&self) -> Value {
        json!({ "id": self.id, "title": self.title, "creator": self.creator,
            "seconds": self.seconds, "provider": self.provider, "page": self.page,
            "license": self.license, "licenseUrl": self.license_url })
    }
}

pub(crate) struct Found {
    pub query: String,
    pub max_seconds: f64,
    pub results: Vec<FoundSound>,
    pub total: u64,
    pub freesound: bool,
}

fn commercial(short: &str) -> Option<&'static str> {
    match short {
        "cc0" => Some("CC0"),
        "pdm" => Some("Public Domain Mark"),
        "by" => Some("CC BY"),
        "by-sa" => Some("CC BY-SA"),
        _ => None,
    }
}

fn mime_of(filetype: &str) -> Option<&'static str> {
    match filetype {
        "mp3" => Some("audio/mpeg"),
        "wav" => Some("audio/wav"),
        "ogg" => Some("audio/ogg"),
        _ => None,
    }
}

/// `String(value ?? fallback)` with its spaces folded, cut to 120 characters, else the fallback.
fn clean(value: Option<&Value>, fallback: &str) -> String {
    let text = match value {
        None | Some(Value::Null) => fallback.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    };
    let folded: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect();
    if folded.is_empty() {
        fallback.to_string()
    } else {
        folded
    }
}

fn string_of(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

/// A Freesound license URL as kino's short name, or none when it is not commercial.
fn freesound_license(url: &str) -> Option<&'static str> {
    let text = url.to_ascii_lowercase();
    if text.contains("publicdomain/zero") {
        return Some("cc0");
    }
    let by = text.find("/licenses/by/").is_some_and(|at| {
        text[at + "/licenses/by/".len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
    });
    by.then_some("by")
}

/// One Openverse record, or none when its license is not commercial or it has no file kino reads.
fn openverse_sound(record: &Value) -> Option<FoundSound> {
    let short = match record.get("license") {
        Some(Value::String(s)) => s.to_ascii_lowercase(),
        _ => return None,
    };
    let name = commercial(&short)?;
    let url = record.get("url").and_then(Value::as_str)?;
    let id = record.get("id").and_then(Value::as_str)?;
    let mut filetype = record
        .get("filetype")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if filetype.is_empty() {
        let path = url::Url::parse(url).ok()?.path().to_string();
        let file = path.rsplit('/').next().unwrap_or_default();
        filetype = match file.rfind('.') {
            Some(dot) if dot > 0 => file[dot + 1..].to_ascii_lowercase(),
            _ => String::new(),
        };
    }
    mime_of(&filetype)?;
    let title = clean(record.get("title"), "untitled sound");
    let creator = clean(record.get("creator"), "unknown");
    let version = record
        .get("license_version")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(|v| format!(" {v}"))
        .unwrap_or_default();
    let page = record.get("foreign_landing_url").and_then(string_of);
    let provider_value = record
        .get("provider")
        .filter(|v| !v.is_null())
        .or_else(|| record.get("source"));
    let line = match record.get("attribution").and_then(Value::as_str) {
        Some(attribution) if short != "cc0" => attribution
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(300)
            .collect(),
        _ => format!(
            "\"{title}\" by {creator}, {name}{version}{}",
            page.as_deref()
                .filter(|p| !p.is_empty())
                .map(|p| format!(" ({p})"))
                .unwrap_or_default()
        ),
    };
    let duration = record
        .get("duration")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    Some(FoundSound {
        id: format!("openverse:{}", id.to_ascii_lowercase()),
        seconds: js_round(duration / 10.0) / 100.0,
        provider: clean(provider_value, "openverse"),
        page,
        url: url.to_string(),
        filetype,
        license: format!("{name}{version}"),
        license_url: record.get("license_url").and_then(string_of),
        line,
        title,
        creator,
    })
}

/// One Freesound record as kino keeps it (its MP3 preview), or none when its license is not
/// commercial.
fn freesound_sound(record: &Value) -> Option<FoundSound> {
    let id = match record.get("id")? {
        Value::Number(n) => n.as_u64().or_else(|| {
            n.as_f64()
                .filter(|f| f.fract() == 0.0 && *f >= 0.0)
                .map(|f| f as u64)
        })?,
        Value::String(s) => s.trim().parse::<u64>().ok()?,
        _ => return None,
    };
    let license_url = match record.get("license") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => "null".to_string(),
        Some(other) => other.to_string(),
    };
    let short = freesound_license(&license_url)?;
    let previews = record.get("previews");
    let url = previews
        .and_then(|p| p.get("preview-hq-mp3"))
        .filter(|v| !v.is_null())
        .or_else(|| previews.and_then(|p| p.get("preview-lq-mp3")))
        .and_then(Value::as_str)?;
    let title = clean(record.get("name"), "untitled sound");
    let creator = clean(record.get("username"), "unknown");
    let page = record
        .get("url")
        .and_then(string_of)
        .unwrap_or_else(|| format!("https://freesound.org/s/{id}/"));
    let license = commercial(short).unwrap_or_default().to_string();
    let duration = record
        .get("duration")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    Some(FoundSound {
        id: format!("freesound:{id}"),
        seconds: js_round(duration * 100.0) / 100.0,
        provider: "freesound".to_string(),
        line: format!("\"{title}\" by {creator}, {license} ({page})"),
        page: Some(page),
        url: url.to_string(),
        filetype: "mp3".to_string(),
        license,
        license_url: Some(license_url),
        title,
        creator,
    })
}

/// Refuses while the Settings switch is off or a 429 answer asks kino to wait (`ready`).
fn ready(svc: &AgentService) -> Result<(), AgentError> {
    if !search_on(svc) {
        return Err(sound_error(
            "sound_search_off",
            "Sound search is off: only the person can turn it on, in kino Settings, \"Find music and clips online\". Without it: library {topic:\"sounds\", name:\"commons\", search} finds recordings, and library {topic:\"inspire\", kind:\"sounds\", search} sound effects.",
        ));
    }
    let until = *BLOCKED_UNTIL.lock().unwrap_or_else(|e| e.into_inner());
    let now = now_ms();
    if until > now {
        let wait = (until - now).div_ceil(1000);
        return Err(sound_error(
            "rate_limited",
            format!(
                "Openverse limits searches (20 a minute, 200 a day without an account). Try again in {wait} s; kino does not retry on its own."
            ),
        ));
    }
    Ok(())
}

/// One GET with kino's own agent name, a 60 s limit and the original's answers to 429, 404 and
/// other failures (`get`). Offline kino never reaches out (a test's local stub still answers).
async fn get(
    svc: &AgentService,
    url: &str,
    authorization: Option<&str>,
) -> Result<reqwest::Response, AgentError> {
    if crate::inspire::is_offline(svc) && api() == API {
        return Err(sound_error(
            "failed",
            "Openverse could not be reached (kino is offline).",
        ));
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .user_agent(USER_AGENT)
        .build()
        .map_err(|e| sound_error("failed", format!("Openverse could not be reached ({e}).")))?;
    let mut request = client.get(url).header("accept", "application/json");
    if let Some(value) = authorization {
        request = request.header("authorization", value);
    }
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) if error.is_timeout() => {
            return Err(sound_error(
                "failed",
                "Openverse did not answer within 60 s; try again later or import a sound file.",
            ));
        }
        Err(error) => {
            return Err(sound_error(
                "failed",
                format!("Openverse could not be reached ({error})."),
            ));
        }
    };
    let status = response.status().as_u16();
    if status == 429 {
        let after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        *BLOCKED_UNTIL.lock().unwrap_or_else(|e| e.into_inner()) =
            now_ms() + (after.max(60.0) * 1000.0) as u64;
        ready(svc)?;
    }
    if status == 404 {
        return Err(sound_error(
            "not_found",
            "Openverse has no sound with that id.",
        ));
    }
    if !response.status().is_success() {
        return Err(sound_error(
            "failed",
            format!("Openverse answered {status}."),
        ));
    }
    Ok(response)
}

async fn get_json(
    svc: &AgentService,
    url: &str,
    authorization: Option<&str>,
) -> Result<Value, AgentError> {
    get(svc, url, authorization)
        .await?
        .json::<Value>()
        .await
        .map_err(|e| sound_error("failed", format!("Openverse could not be reached ({e}).")))
}

fn query_string(pairs: &[(&str, &str)]) -> String {
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in pairs {
        out.append_pair(key, value);
    }
    out.finish()
}

/// Freesound's text search (a free API key; previews need no OAuth). A failure leaves Openverse's
/// results.
async fn freesound(svc: &AgentService, query: &str, longest: f64) -> Vec<FoundSound> {
    let Some(key) = freesound_key(svc) else {
        return Vec::new();
    };
    let filter = format!("duration:[0 TO {longest}]");
    let params = query_string(&[
        ("query", query),
        ("filter", &filter),
        ("fields", "id,name,username,license,duration,previews,url"),
        ("page_size", "15"),
    ]);
    let auth = format!("Token {key}");
    let url = format!("{FREESOUND_API}search/text/?{params}");
    match get_json(svc, &url, Some(&auth)).await {
        Ok(body) => body
            .get("results")
            .and_then(Value::as_array)
            .map(|list| list.iter().filter_map(freesound_sound).collect())
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// Commercially usable sounds for the words (Openverse, plus Freesound with a key), the best
/// matches first.
pub(crate) async fn search(
    svc: &AgentService,
    words: &str,
    max_seconds: Option<f64>,
) -> Result<Found, AgentError> {
    ready(svc)?;
    let query: String = words
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(WORDS)
        .collect();
    if query.is_empty() {
        return Err(sound_error(
            "bad_input",
            "sounds needs search: what the sound is, concretely (\"camera shutter\", \"phone vibrate on a table\").",
        ));
    }
    let asked = max_seconds
        .filter(|s| s.is_finite() && *s != 0.0)
        .unwrap_or(DEFAULT_SECONDS);
    let longest = MAX_SECONDS.min(asked.max(0.1));
    let params = query_string(&[
        ("q", &query),
        ("license_type", "commercial"),
        ("page_size", "20"),
        ("mature", "false"),
    ]);
    let body = get_json(svc, &format!("{}?{params}", api()), None).await?;
    let records = body
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let from_openverse: Vec<Option<FoundSound>> = records.iter().map(openverse_sound).collect();
    let from_freesound = freesound(svc, &query, longest).await;
    // Both lists interleaved, so neither source fills the page alone; one sound found twice is kept once.
    let mut both = Vec::new();
    for i in 0..from_openverse.len().max(from_freesound.len()) {
        both.push(from_freesound.get(i).cloned());
        both.push(from_openverse.get(i).cloned().flatten());
    }
    let mut titles = std::collections::HashSet::new();
    let results: Vec<FoundSound> = both
        .into_iter()
        .flatten()
        .filter(|entry| entry.seconds > 0.0 && entry.seconds <= longest)
        .filter(|entry| titles.insert(format!("{}|{}", entry.title, entry.creator).to_lowercase()))
        .take(RESULTS)
        .collect();
    let counted = body
        .get("result_count")
        .and_then(Value::as_f64)
        .filter(|n| *n != 0.0)
        .map_or(from_openverse.len() as u64, |n| n as u64);
    Ok(Found {
        query,
        max_seconds: longest,
        results,
        total: counted + from_freesound.len() as u64,
        freesound: freesound_key(svc).is_some(),
    })
}

/// The lines `library {topic:"sounds", name:"openverse"}` answers with (`soundsText`).
pub(crate) fn sounds_text(found: &Found) -> String {
    let key_line = (!found.freesound).then_some(
        "Freesound is not searched: no Freesound API key in kino Settings (optional, free).",
    );
    if found.results.is_empty() {
        let mut lines = vec![format!(
            "No commercial-use sound of {} s or less for \"{}\" ({} found in all). Try other words for the same thing, or full:true for sounds up to {MAX_SECONDS} s.",
            found.max_seconds, found.query, found.total
        )];
        lines.extend(key_line.map(str::to_string));
        return lines.join("\n");
    }
    let mut lines = vec![format!(
        "{} commercial-use sounds for \"{}\" ({} s or less; Freesound previews are MP3s):",
        found.results.len(),
        found.query,
        found.max_seconds
    )];
    lines.extend(found.results.iter().map(|e| {
        format!(
            "{} '{}' {}s by {} ({}, {})",
            e.id, e.title, e.seconds, e.creator, e.provider, e.license
        )
    }));
    lines.push("Import one: project {action:\"import\", file:\"<id>\"}; kino keeps its credit (license, creator, page) with the file.".to_string());
    lines.extend(key_line.map(str::to_string));
    lines.push(OPENVERSE_NOTE.to_string());
    lines.join("\n")
}

/// The search answer's data: each sound without its url, line and filetype.
pub(crate) fn sounds_data(found: &Found) -> Value {
    json!({ "sounds": found.results.iter().map(FoundSound::listed).collect::<Vec<_>>() })
}

fn allowed_host(host: &str) -> bool {
    FILE_HOSTS
        .iter()
        .any(|allowed| host == *allowed || host.ends_with(&format!(".{allowed}")))
}

/// Downloads one found sound into the media library with its credit (`importSound`).
pub(crate) async fn import_sound(
    svc: &AgentService,
    value: &str,
) -> Result<MediaRecord, AgentError> {
    ready(svc)?;
    let free = freesound_id(value);
    let open = if free.is_some() {
        None
    } else {
        openverse_id(value)
    };
    let key = freesound_key(svc);
    let (id, entry) = match (&free, &open) {
        (Some(id), _) => {
            let Some(key) = &key else {
                return Err(sound_error(
                    "refused",
                    "freesound sounds need the free Freesound API key in kino Settings (sound search); it is not set.",
                ));
            };
            let url = format!(
                "{FREESOUND_API}sounds/{id}/?fields=id,name,username,license,duration,previews,url"
            );
            let record = get_json(svc, &url, Some(&format!("Token {key}"))).await?;
            (id.clone(), freesound_sound(&record))
        }
        (None, Some(id)) => {
            let record = get_json(svc, &format!("{}{id}/", api()), None).await?;
            (id.clone(), openverse_sound(&record))
        }
        (None, None) => {
            return Err(sound_error(
                "bad_input",
                "A found sound is openverse:<id> or freesound:<id>, as library sounds lists it.",
            ));
        }
    };
    let Some(entry) = entry else {
        let source = if free.is_some() {
            "freesound"
        } else {
            "openverse"
        };
        return Err(sound_error(
            "refused",
            format!(
                "{source}:{id} no longer allows commercial use (or has no file), so kino does not import it."
            ),
        ));
    };
    let file_url = url::Url::parse(&entry.url)
        .map_err(|e| sound_error("failed", format!("Openverse could not be reached ({e}).")))?;
    let stub = (api() != API)
        .then(|| url::Url::parse(&api()).ok())
        .flatten();
    let host_port = |u: &url::Url| {
        format!(
            "{}:{}",
            u.host_str().unwrap_or(""),
            u.port_or_known_default().unwrap_or(0)
        )
    };
    let from_stub = stub
        .as_ref()
        .is_some_and(|s| host_port(s) == host_port(&file_url));
    let hostname = file_url.host_str().unwrap_or_default().to_string();
    if !from_stub && (file_url.scheme() != "https" || !allowed_host(&hostname)) {
        return Err(sound_error(
            "refused",
            format!("openverse:{id}'s file is on {hostname}, which kino does not download from."),
        ));
    }
    let response = get(svc, file_url.as_str(), None).await?;
    // A redirect must stay on an allowed host too.
    let landed = response.url().host_str().unwrap_or_default().to_string();
    if !from_stub && landed != hostname && !allowed_host(&landed) {
        return Err(sound_error(
            "refused",
            format!("openverse:{id}'s file moved to {landed}, which kino does not download from."),
        ));
    }
    let limit = MEGABYTES * 1024 * 1024;
    let over = || sound_error("refused", format!("openverse:{id} is over {MEGABYTES} MB."));
    if response.content_length().is_some_and(|n| n > limit) {
        return Err(over());
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| sound_error("failed", format!("Openverse could not be reached ({e}).")))?;
    if bytes.len() as u64 > limit {
        return Err(over());
    }
    let temp = std::env::temp_dir().join(format!("kino-sound-{}", uuid::Uuid::new_v4()));
    let file = temp.join(format!("sound.{}", entry.filetype));
    let written = std::fs::create_dir_all(&temp).and_then(|()| std::fs::write(&file, &bytes));
    let name: String = format!("{}.{}", entry.title, entry.filetype)
        .chars()
        .take(200)
        .collect();
    let source = if free.is_some() {
        "freesound"
    } else {
        "openverse"
    };
    let shown_file = if entry.provider == "freesound" {
        "Freesound preview (MP3), not the original file".to_string()
    } else {
        format!(
            "{} from {}",
            entry.filetype.to_ascii_uppercase(),
            entry.provider
        )
    };
    let credit = json!({ "source": source, "id": entry.id, "title": entry.title,
        "creator": entry.creator, "page": entry.page, "license": entry.license,
        "licenseUrl": entry.license_url, "line": entry.line, "file": shown_file });
    let mut fields = Map::new();
    fields.insert("credit".into(), credit);
    let made = match written {
        Ok(()) => {
            crate::media_import::import_media_file_with(
                svc.media(),
                &file,
                Some(&name),
                None,
                fields,
            )
            .await
        }
        Err(e) => Err(sound_error(
            "failed",
            format!("kino could not write {name}: {e}"),
        )),
    };
    let _ = std::fs::remove_dir_all(&temp);
    let made = made?;
    svc.emit_event(json!({ "type": "media_imported", "projectId": null, "media": &made.record }));
    Ok(made.record)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_keep_only_commercial_licenses_with_their_credit() {
        let cc0 = json!({ "id": "0E3C2B4A-1111-2222-3333-444455556666", "title": "  Door   slam ",
            "creator": "ann", "license": "cc0", "license_version": "1.0", "duration": 1234,
            "url": "https://cdn.freesound.org/a/door.WAV", "foreign_landing_url": "https://freesound.org/s/1/",
            "provider": "freesound", "attribution": "ignored for cc0" });
        let found = openverse_sound(&cc0).expect("cc0 kept");
        assert_eq!(found.id, "openverse:0e3c2b4a-1111-2222-3333-444455556666");
        assert_eq!(
            (found.title.as_str(), found.seconds, found.filetype.as_str()),
            ("Door slam", 1.23, "wav")
        );
        assert_eq!(found.license, "CC0 1.0");
        assert_eq!(
            found.line,
            "\"Door slam\" by ann, CC0 1.0 (https://freesound.org/s/1/)"
        );
        let nc = json!({ "id": "x", "license": "by-nc", "url": "https://cdn.freesound.org/a.mp3" });
        assert!(openverse_sound(&nc).is_none());
        let fs = json!({ "id": 42, "name": "pop", "username": "bo", "duration": 0.456,
            "license": "https://creativecommons.org/licenses/by/4.0/",
            "previews": { "preview-hq-mp3": "https://cdn.freesound.org/previews/42.mp3" } });
        let found = freesound_sound(&fs).expect("CC BY kept");
        assert_eq!(
            (found.id.as_str(), found.seconds, found.license.as_str()),
            ("freesound:42", 0.46, "CC BY")
        );
        assert_eq!(
            found.line,
            "\"pop\" by bo, CC BY (https://freesound.org/s/42/)"
        );
        let sampling = json!({ "id": 7, "license": "https://creativecommons.org/licenses/sampling+/1.0/",
            "previews": { "preview-hq-mp3": "https://cdn.freesound.org/previews/7.mp3" } });
        assert!(freesound_sound(&sampling).is_none());
        assert!(is_found_id(
            "openverse:0e3c2b4a-1111-2222-3333-444455556666"
        ));
        assert!(is_found_id("freesound:42") && !is_found_id("openverse:42"));
    }
}
