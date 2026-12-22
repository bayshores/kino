//! Films of the Internet Archive that anyone may use: the open animated films a character can be
//! cut out of, and what a clip search falls back on while Wikimedia Commons is busy.
//!
//! - `search(words, animated)` asks the Archive at call time (no list of films is kept in kino):
//!   freely licensed items, the ones the words name first, then the most downloaded. Only an
//!   item with a copy kino can import is listed.
//! - `find(svc, "archive:<item>")` picks the largest copy up to 1080p (2048 wide at most) that
//!   kino keeps; one over the person's import limit asks first (`project.rs`). `import` brings it
//!   in and keeps the maker and the license as its credit.
//! - Answers are kept for a day with the other footage searches (`footage_finder::keep_answer`).
//! - The requests carry kino's own agent name and the search words only.

use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::commons::{clock, plain};
use crate::types::{AgentError, ToolResponse};

const USER_AGENT: &str = "kino (https://github.com/bayshores/kino)";
/// The items asked for, the ones looked at more closely, and the most listed.
const ASKED: &str = "40";
const LOOKED_AT: usize = 12;
const LISTED: usize = 6;
/// The longest side taken: a 2048 px wide film is fine, 4K is not.
const LONGEST_SIDE: u64 = 2048;
const SECONDS: std::ops::RangeInclusive<f64> = 20.0..=2400.0;

/// Words that say a search is for something drawn or animated. The first are about the medium,
/// the rest about who is in it, which counts only next to one of the first.
const DRAWN: [&str; 13] = [
    "animated",
    "animation",
    "animations",
    "cartoon",
    "cartoons",
    "cgi",
    "3d",
    "toon",
    "drawn",
    "pixar",
    "blender",
    "mascot",
    "claymation",
];
/// Words about the medium or the use, which say nothing about which film fits.
const PLAIN: [&str; 14] = [
    "character",
    "characters",
    "film",
    "films",
    "movie",
    "open",
    "short",
    "clip",
    "video",
    "a",
    "an",
    "the",
    "of",
    "with",
];

fn words_of(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Whether a clip search asks for an animated character or film.
pub(crate) fn wants_animation(search: &str) -> bool {
    let words = words_of(search);
    words.iter().any(|w| DRAWN.contains(&w.as_str()))
        || search.to_lowercase().contains("open film")
        || search.to_lowercase().contains("open movie")
}

/// One film as kino lists it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Film {
    id: String,
    pub(crate) title: String,
    maker: String,
    license: String,
    license_url: String,
    seconds: f64,
    width: u64,
    height: u64,
    pub(crate) bytes: u64,
    file: String,
}

impl Film {
    fn code(&self) -> String {
        format!("archive:{}", self.id)
    }

    fn page(&self) -> String {
        format!("https://archive.org/details/{}", self.id)
    }

    pub(crate) fn line(&self) -> String {
        let short = |text: &str, most: usize| text.chars().take(most).collect::<String>();
        format!(
            "{} \"{}\" {} {}x{} {} MB, {}, {}",
            self.code(),
            short(&self.title, 60),
            clock(self.seconds),
            self.width,
            self.height,
            self.bytes.div_ceil(1024 * 1024),
            self.license,
            short(&self.maker, 40),
        )
    }

    pub(crate) fn data(&self) -> Value {
        json!({ "id": self.code(), "title": self.title, "seconds": self.seconds,
            "width": self.width, "height": self.height, "license": self.license,
            "author": self.maker, "page": self.page() })
    }

    pub(crate) fn picture(&self) -> crate::found_sheet::Found {
        crate::found_sheet::Found {
            code: self.code(),
            pictures: vec![format!("{}/services/img/{}", api(), self.id)],
        }
    }

    fn kept(&self) -> Value {
        json!([
            self.id,
            self.title,
            self.maker,
            self.license,
            self.license_url,
            self.seconds,
            self.width,
            self.height,
            self.bytes,
            self.file
        ])
    }

    fn from_kept(kept: &Value) -> Option<Self> {
        let text = |i: usize| kept.get(i)?.as_str().map(str::to_string);
        let number = |i: usize| kept.get(i)?.as_u64();
        Some(Self {
            id: text(0)?,
            title: text(1)?,
            maker: text(2)?,
            license: text(3)?,
            license_url: text(4)?,
            seconds: kept.get(5)?.as_f64()?,
            width: number(6)?,
            height: number(7)?,
            bytes: number(8)?,
            file: text(9)?,
        })
    }
}

/// The line above the listed films.
pub(crate) fn heading(count: usize, animated: bool) -> String {
    if animated {
        format!(
            "{count} open animated films (whole films by their makers, on the Internet Archive; free to use with credit, which kino keeps). To cut a character out: import a film, then library {{topic:\"footage\", scan:\"<its name>\", want:\"<what the shot shows>\"}} finds the moment, and the cutout reference (skills/kino/references/cutout.md) says how:"
        )
    } else {
        format!(
            "{count} films from the Internet Archive meanwhile (whole films, many old; import one by its code, its credit is kept):"
        )
    }
}

fn api() -> String {
    let base = crate::soundtrack_finder::archive_api();
    base.trim_end_matches('/').to_string()
}

async fn get(url: &str, longest: Duration) -> Result<reqwest::Response, String> {
    // A test asks its own stub only.
    if cfg!(test) && !url.starts_with("http://127.0.0.1") {
        return Err("The Internet Archive is not asked in tests.".to_string());
    }
    let answer = reqwest::Client::builder()
        .timeout(longest)
        .user_agent(USER_AGENT)
        .build()
        .map_err(|e| e.to_string())?
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status);
    answer.map_err(|e| format!("The Internet Archive did not answer ({}).", e.without_url()))
}

/// A text field that may be one text or a list of them.
fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => plain(text),
        Value::Array(all) => all.iter().map(text_of).collect::<Vec<_>>().join(", "),
        _ => String::new(),
    }
}

/// The Archive's question for a search.
fn query(search: &str, animated: bool) -> String {
    let free = r"mediatype:movies AND NOT access-restricted-item:true AND licenseurl:(*licenses\/by\/* OR *licenses\/by-sa\/*";
    if animated {
        // The public domain mark is left out here: people put it on films that are not theirs.
        return format!(
            "{free}) AND (collection:open-film-trust OR subject:(\"open movie\" OR \"open film\" OR \"animated short\" OR \"short animation\" OR \"blender\"))"
        );
    }
    let named = words_of(search)
        .iter()
        .take(6)
        .map(|w| format!(" AND (title:({w}) OR subject:({w}))"))
        .collect::<String>();
    format!("{free} OR *publicdomain*){named}")
}

/// A title that is about a film, not one, and what kino never lists.
fn not_a_film(title: &str, about: &str) -> bool {
    const ABOUT_A_FILM: [&str; 16] = [
        "tutorial",
        "how to",
        "interview",
        "making of",
        "documentary",
        "trailer",
        "teaser",
        "sources",
        "training",
        "lesson",
        "course",
        "basics",
        "episode",
        "podcast",
        "season",
        "collection",
    ];
    const ADULT: [&str; 8] = [
        "porn", "sex", "nsfw", "hentai", "nude", "erotic", "xxx", "stripper",
    ];
    let title = title.to_lowercase();
    ABOUT_A_FILM.iter().any(|word| title.contains(word))
        || words_of(&format!("{title} {about}"))
            .iter()
            .any(|word| ADULT.iter().any(|bad| word.starts_with(bad)))
}

/// One found item before its files are known.
struct Item {
    id: String,
    title: String,
    maker: String,
    license: String,
    license_url: String,
}

/// The items worth a closer look, best first: how many of the search's own words the item says,
/// then the most downloaded (the Archive's order).
fn items_of(body: &Value, search: &str, animated: bool) -> Vec<Item> {
    let wanted: Vec<String> = words_of(search)
        .into_iter()
        .filter(|w| !DRAWN.contains(&w.as_str()) && !PLAIN.contains(&w.as_str()))
        .collect();
    let docs = body.pointer("/response/docs").and_then(Value::as_array);
    let mut found: Vec<(usize, Item)> = Vec::new();
    for doc in docs.into_iter().flatten() {
        let (title, maker) = (text_of(&doc["title"]), text_of(&doc["creator"]));
        let about = format!(
            "{} {}",
            text_of(&doc["subject"]),
            text_of(&doc["description"])
        );
        let license_url = text_of(&doc["licenseurl"]);
        let Some((license, version)) = crate::soundtrack_finder::license_from_url(&license_url)
        else {
            continue;
        };
        let license = crate::soundtrack_finder::license_name(&license, Some(&version));
        let id = text_of(&doc["identifier"]);
        if !is_file(&format!("archive:{id}"))
            || !crate::inspire::vet_license(&license).allowed
            || not_a_film(&title, &about)
        {
            continue;
        }
        let said = words_of(&format!("{title} {maker} {about}"));
        let drawn = |w: &String| {
            DRAWN.contains(&w.as_str()) || w.starts_with("animat") || w.starts_with("cartoon")
        };
        if animated && !said.iter().any(drawn) {
            continue;
        }
        // The same film is there more than once: the one most people took stands for it.
        let same = crate::ref_names::plain_key(&title);
        if (found.iter()).any(|(_, item)| crate::ref_names::plain_key(&item.title) == same) {
            continue;
        }
        let hits = wanted.iter().filter(|w| {
            let stem = w.strip_suffix('s').filter(|s| s.len() > 2).unwrap_or(w);
            said.iter().any(|one| one.starts_with(stem))
        });
        found.push((
            hits.count(),
            Item {
                id,
                title,
                maker: if maker.is_empty() {
                    "unknown maker".to_string()
                } else {
                    maker
                },
                license,
                license_url,
            },
        ));
    }
    found.sort_by_key(|(hits, _)| std::cmp::Reverse(*hits));
    found.into_iter().map(|(_, item)| item).collect()
}

/// The copy to import: the largest picture of 2K or less that is under the limit.
fn film_of(item: &Item, metadata: &Value, limit: u64) -> Option<Film> {
    let number = |file: &Value, key: &str| -> f64 {
        match &file[key] {
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            Value::String(text) => match text.split_once(':') {
                Some(_) => text
                    .split(':')
                    .fold(0.0, |sum, part| sum * 60.0 + part.parse().unwrap_or(0.0)),
                None => text.trim().parse().unwrap_or(0.0),
            },
            _ => 0.0,
        }
    };
    let mut best: Option<((u64, bool, u64), Film)> = None;
    for file in metadata["files"].as_array().into_iter().flatten() {
        let name = file["name"].as_str().unwrap_or_default();
        let lower = name.to_lowercase();
        let ending = lower.rsplit('.').next().unwrap_or_default();
        let (width, height) = (number(file, "width") as u64, number(file, "height") as u64);
        let (bytes, seconds) = (number(file, "size") as u64, number(file, "length"));
        if !["mp4", "webm", "ogv", "mov", "m4v"].contains(&ending)
            || lower.contains("trailer")
            || lower.contains("making")
            || file["private"].as_str() == Some("true")
            || width * height == 0
            || width.max(height) > LONGEST_SIDE
            || crate::footage_measure::over_1080p(width as f64, height as f64)
            || bytes == 0
            || bytes > limit
            || !SECONDS.contains(&seconds)
        {
            continue;
        }
        let rank = (width * height, ending == "mp4", u64::MAX - bytes);
        if best.as_ref().is_none_or(|(had, _)| rank > *had) {
            best = Some((
                rank,
                Film {
                    id: item.id.clone(),
                    title: item.title.clone(),
                    maker: item.maker.clone(),
                    license: item.license.clone(),
                    license_url: item.license_url.clone(),
                    seconds,
                    width,
                    height,
                    bytes,
                    file: name.to_string(),
                },
            ));
        }
    }
    best.map(|(_, film)| film)
}

/// The item's record, files included.
async fn metadata(id: &str) -> Result<Value, String> {
    let answer = get(&format!("{}/metadata/{id}", api()), Duration::from_secs(12)).await?;
    let body: Result<Value, _> = answer.json().await;
    body.map_err(|_| "The Internet Archive sent no data.".to_string())
}

/// Films for a clip search. A source that does not answer gives none: the search says what the
/// others gave.
pub(crate) async fn search(svc: &AgentService, words: &str, animated: bool) -> Vec<Film> {
    if crate::inspire::is_offline(svc) && !api().starts_with("http://127.0.0.1") {
        return Vec::new();
    }
    let limit = crate::media_import::MAX_CLIP_BYTES;
    let key = format!("archive\n{animated}\n{limit}\n{}", words.to_lowercase());
    let kept = crate::footage_finder::search_cache_file(&svc.config().data_dir, &key);
    if let Some(Value::Array(films)) = crate::footage_finder::kept_answer(&kept) {
        return films.iter().filter_map(Film::from_kept).collect();
    }
    let asked = query(words, animated);
    let mut url = match url::Url::parse(&format!("{}/advancedsearch.php", api())) {
        Ok(url) => url,
        Err(_) => return Vec::new(),
    };
    url.query_pairs_mut()
        .extend_pairs([("q", asked.as_str()), ("rows", ASKED), ("output", "json")])
        .append_pair("sort[]", "downloads desc")
        .extend_pairs(
            [
                "identifier",
                "title",
                "creator",
                "licenseurl",
                "subject",
                "description",
            ]
            .map(|field| ("fl[]", field)),
        );
    let Ok(answer) = get(url.as_str(), Duration::from_secs(12)).await else {
        return Vec::new();
    };
    let Ok(body) = answer.json::<Value>().await else {
        return Vec::new();
    };
    let mut items = items_of(&body, words, animated);
    items.truncate(LOOKED_AT);
    let mut jobs = tokio::task::JoinSet::new();
    for (index, item) in items.into_iter().enumerate() {
        jobs.spawn(async move {
            let record = metadata(&item.id).await.ok()?;
            Some((index, film_of(&item, &record, limit)?))
        });
    }
    let mut films: Vec<(usize, Film)> = Vec::new();
    while let Some(done) = jobs.join_next().await {
        films.extend(done.ok().flatten());
    }
    // A small copy cannot fill the frame: those come last.
    films.sort_by_key(|(index, film)| (film.width.max(film.height) < 1280, *index));
    let films: Vec<Film> = films.into_iter().map(|(_, f)| f).take(LISTED).collect();
    if !films.is_empty() {
        let list = films.iter().map(Film::kept).collect();
        crate::footage_finder::keep_answer(&kept, &Value::Array(list));
    }
    films
}

/// Whether `project import` should ask the Archive for this film (`archive:<item>`; a song is
/// `archive:<item>/<file>`).
pub(crate) fn is_file(value: &str) -> bool {
    value.trim().strip_prefix("archive:").is_some_and(|id| {
        !id.is_empty()
            && id.len() <= 100
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    })
}

/// The film's file inside its own temp folder.
async fn download(film: &Film, limit: u64) -> Result<std::path::PathBuf, String> {
    let mut url = url::Url::parse(&format!("{}/download/{}", api(), film.id))
        .map_err(|e| format!("Bad address ({e})."))?;
    if let Ok(mut path) = url.path_segments_mut() {
        path.extend(film.file.split('/'));
    }
    let mut answer = get(url.as_str(), Duration::from_secs(600)).await?;
    let host = answer.url().host_str().unwrap_or_default();
    let home = host == "archive.org" || host.ends_with(".archive.org");
    if !home && api() == "https://archive.org" {
        return Err(format!(
            "The film's file is on {host}, which kino does not download from."
        ));
    }
    let folder = crate::import_jobs::download_folder("film");
    let whole = answer.content_length().unwrap_or(film.bytes);
    let ending = film.file.rsplit('.').next().unwrap_or("mp4").to_lowercase();
    let target = folder.join(format!("film.{ending}"));
    let written = async {
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let mut out = std::fs::File::create(&target).map_err(|e| e.to_string())?;
        let mut size = 0;
        while let Some(chunk) = answer.chunk().await.map_err(|e| e.to_string())? {
            size += chunk.len() as u64;
            if size > limit {
                return Err("it is over the import limit".to_string());
            }
            std::io::Write::write_all(&mut out, &chunk).map_err(|e| e.to_string())?;
            crate::import_jobs::tell("downloading", size, whole);
        }
        Ok(())
    }
    .await;
    match written {
        Ok(()) => Ok(target),
        Err(why) => {
            let _ = std::fs::remove_dir_all(&folder);
            Err(why)
        }
    }
}

fn refused(value: &str, why: &str) -> ToolResponse {
    ToolResponse::error("failed", format!("{value} was not imported: {why}"))
}

/// The copy `project {action:"import", file:"archive:<item>"}` brings in.
// The refusal is the answer itself, as in the other import paths.
#[allow(clippy::result_large_err)]
pub(crate) async fn find(svc: &AgentService, value: &str) -> Result<Film, ToolResponse> {
    let value = value.trim();
    let id = value.strip_prefix("archive:").unwrap_or(value);
    if crate::inspire::is_offline(svc) && api() == "https://archive.org" {
        return Err(refused(value, "kino is offline."));
    }
    let record = metadata(id).await.map_err(|why| refused(value, &why))?;
    let mut about = record["metadata"].clone();
    if about.is_null() {
        return Err(refused(value, "the Internet Archive has no such item."));
    }
    about["identifier"] = json!(id);
    let found = json!({ "response": { "docs": [about] } });
    let Some(item) = items_of(&found, "", false).into_iter().next() else {
        return Err(refused(
            value,
            "its license does not allow this use, or it is not a film.",
        ));
    };
    let limit = crate::media_import::MAX_CLIP_BYTES;
    film_of(&item, &record, limit).ok_or_else(|| {
        refused(
            value,
            &format!(
                "it has no copy kino takes (1080p or less, 40 minutes or less, under {} MB).",
                limit / (1024 * 1024)
            ),
        )
    })
}

/// Downloads the copy `find` picked and adds it to the library; `note` is added to the answer.
pub(crate) async fn import(
    svc: &AgentService,
    film: &Film,
    project_id: Option<String>,
    note: &str,
) -> Result<ToolResponse, AgentError> {
    let limit = crate::media_import::MAX_CLIP_BYTES;
    let path = match download(film, limit).await {
        Ok(path) => path,
        Err(why) => return Ok(refused(&film.code(), &why)),
    };
    let line = format!(
        "\"{}\" by {}, {} ({})",
        film.title,
        film.maker,
        film.license,
        film.page()
    );
    let mut fields = Map::new();
    fields.insert(
        "credit".into(),
        json!({ "source": "archive", "id": film.code(), "title": film.title,
            "creator": film.maker, "page": film.page(), "license": film.license,
            "licenseUrl": film.license_url, "line": line,
            "file": format!("{}x{} from the Internet Archive", film.width, film.height) }),
    );
    let ending = film.file.rsplit('.').next().unwrap_or("mp4");
    let name: String = film.title.chars().take(120).collect();
    let made = Box::pin(crate::media_import::import_media_file_with(
        svc.media(),
        &path,
        Some(&format!("{name}.{ending}")),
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
        "{}\ncredit kept with the file: {line}.{note}",
        crate::media_import::imported_text(&made, None)
    );
    Ok(ToolResponse::ok(json!({ "media": &made.record }), text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_animated_search_lists_open_films_by_words_and_leaves_out_what_is_no_film() {
        assert!(wants_animation("animated fox character"));
        assert!(wants_animation("3D cartoon creature jumping"));
        assert!(!wants_animation("ocean waves drone"));
        assert!(!wants_animation("character actor portrait"));
        let by = "https://creativecommons.org/licenses/by/4.0/";
        let doc = |id: &str, title: &str, about: &str, license: &str| {
            json!({ "identifier": id, "title": title, "creator": ["Studio A", "Studio B"],
                "licenseurl": license, "subject": ["blender"], "description": about })
        };
        let body = json!({ "response": { "docs": [
            doc("Bird", "Bird", "a small bird", by),
            doc("Fox", "Fox - Open Movie", "<b>Foxes</b> run in the snow", by),
            doc("Fox2", "Fox - open movie", "the same film again", by),
            doc("T", "How to animate a fox", "", by),
            doc("P", "Fox", "a sexy film", by),
            doc("N", "Closed fox", "", "https://creativecommons.org/licenses/by-nd/4.0/"),
        ] } });
        let items = items_of(&body, "animated fox character", true);
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["Fox", "Bird"]);
        // The largest copy of 2K or less under the limit; its line says maker and license.
        let file = |name: &str, width: u64, mb: u64| {
            json!({ "name": name, "width": width.to_string(), "height": (width / 2).to_string(),
                "size": (mb * 1024 * 1024).to_string(), "length": "2:30" })
        };
        let record = json!({ "files": [
            file("fox-4k.mp4", 3840, 90), file("fox.ogv", 640, 9),
            file("fox.mp4", 1920, 80), file("fox-big.mp4", 2048, 400) ] });
        let film = film_of(&items[0], &record, 200 * 1024 * 1024).expect("a copy");
        assert_eq!(
            film.line(),
            "archive:Fox \"Fox - Open Movie\" 2:30 1920x960 80 MB, CC BY 4.0, Studio A, Studio B"
        );
        assert_eq!(Film::from_kept(&film.kept()), Some(film));
        // The most kino keeps is the ceiling of a search: the best copy, over 200 MB too.
        let best =
            film_of(&items[0], &record, crate::media_import::MAX_CLIP_BYTES).expect("a copy");
        assert!(best.line().contains("2048x1024 400 MB"), "{}", best.line());
        assert!(film_of(&items[0], &record, 1024).is_none());
        assert!(is_file("archive:Fox") && !is_file("archive:Fox/song.mp3"));
    }
}
