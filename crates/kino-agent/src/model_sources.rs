//! The three places kino finds free 3D models, each asked without a key or an account:
//!
//! - Wikimedia Commons: `.stl` files (the only 3D type it takes), any license that allows the use.
//! - The Smithsonian's open collection (CC0): its 3D search names the objects, and its public
//!   bucket, which holds the open ones only, gives the files. Its Draco files are skipped: kino
//!   has no decoder, and every object has a plain `.glb` beside them.
//! - Poly Haven (CC0): its whole list is searched here; the 1k `.gltf` and its files are packed
//!   into one `.glb` (model_pack.rs).
//!
//! The requests carry a general agent name and the search words, nothing about the person. Only
//! the hosts in [`HOSTS`] are asked. model_finder.rs has the search and the import.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::commons::plain;

pub(crate) const AGENT: &str = "video-research/1.0";
const COMMONS: &str = "https://commons.wikimedia.org/w/api.php";
const SMITHSONIAN: &str = "https://3d-api.si.edu";
const BUCKET: &str = "https://smithsonian-open-access.s3-us-west-2.amazonaws.com";
const POLY_HAVEN: &str = "https://api.polyhaven.com";
const HOSTS: [&str; 6] = [
    "commons.wikimedia.org",
    "upload.wikimedia.org",
    "3d-api.si.edu",
    "smithsonian-open-access.s3-us-west-2.amazonaws.com",
    "api.polyhaven.com",
    "dl.polyhaven.org",
];
const CC0: &str = "https://creativecommons.org/publicdomain/zero/1.0/";
/// The seconds waited before each new try of a busy source (none in a test).
const WAITS: [u64; 3] = [1, 2, 4];
const SECOND: Duration = Duration::from_millis(if cfg!(test) { 1 } else { 1000 });
/// The most a data answer may be.
const ANSWER_BYTES: usize = 16 * 1024 * 1024;
/// Requests to one source at a time.
const AT_ONCE: usize = 6;

/// A model kino can import.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct FoundModel {
    /// `commons:<page id>`, `smithsonian:<object id>` or `polyhaven:<name>`.
    pub code: String,
    pub title: String,
    pub author: String,
    pub license: String,
    pub license_url: String,
    pub page: String,
    /// The size of the download.
    pub bytes: u64,
    /// About how many triangles, when the source says it.
    pub triangles: Option<u64>,
    pub picture: Option<String>,
    /// More words about it, for picking the best fits.
    pub about: String,
    pub url: String,
    /// The other files of a `.gltf`: the path it names them by, and their address.
    pub parts: Vec<(String, String)>,
}

impl FoundModel {
    pub(crate) fn source(&self) -> &'static str {
        match self.code.split(':').next() {
            Some("commons") => "Wikimedia Commons",
            Some("smithsonian") => "Smithsonian Open Access",
            _ => "Poly Haven",
        }
    }
}

/// A test's stub: it gets `/<host>/<path>` for every address.
#[cfg(test)]
pub(crate) static STUB: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The address to ask, or None for one kino does not ask.
fn allowed(address: &str) -> Option<String> {
    let url = url::Url::parse(address).ok()?;
    let known = url.scheme() == "https" && HOSTS.contains(&url.host_str()?);
    #[cfg(test)]
    {
        let stub = STUB.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
        known.then(|| address.replacen("https:/", &stub, 1))
    }
    #[cfg(not(test))]
    known.then(|| address.to_string())
}

/// What went wrong with one request; `true` when the source is only busy.
type Trouble = (bool, String);

async fn get_once(address: &str, most: usize) -> Result<Vec<u8>, Trouble> {
    let host = url::Url::parse(address)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_default();
    let no = |why: String| (false, format!("{host} {why}"));
    let asked =
        allowed(address).ok_or_else(|| no("is not a place kino gets models from".into()))?;
    let lost = |e: reqwest::Error| no(format!("did not answer ({})", e.without_url()));
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(300))
        .user_agent(AGENT)
        .build()
        .map_err(lost)?;
    let mut response = client.get(asked).send().await.map_err(lost)?;
    let status = response.status().as_u16();
    if !response.status().is_success() {
        let busy = status == 429 || status >= 500;
        return Err((busy, format!("{host} answered HTTP {status}")));
    }
    // Followed somewhere else: only to another of the known hosts.
    if !cfg!(test) && allowed(response.url().as_str()).is_none() {
        return Err(no("sent kino to another site".into()));
    }
    let over = || no(format!("sent more than {} MB", most / (1024 * 1024)));
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(lost)? {
        if bytes.len() + chunk.len() > most {
            return Err(over());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Asks again while the source is busy.
async fn patiently<T, F>(request: impl Fn() -> F) -> Result<T, String>
where
    F: Future<Output = Result<T, Trouble>>,
{
    for wait in WAITS {
        match request().await {
            Ok(answer) => return Ok(answer),
            Err((false, why)) => return Err(why),
            Err((true, _)) => tokio::time::sleep(SECOND * wait as u32).await,
        }
    }
    request().await.map_err(|(_, why)| why)
}

/// A file's bytes, at most `most`.
pub(crate) async fn get(address: &str, most: usize) -> Result<Vec<u8>, String> {
    patiently(|| get_once(address, most)).await
}

async fn ask_once(address: &str) -> Result<Value, Trouble> {
    let bytes = get_once(address, ANSWER_BYTES).await?;
    let body: Value = serde_json::from_slice(&bytes)
        .map_err(|_| (false, "the answer was not data".to_string()))?;
    // Commons says that its search is too busy in an answer that is otherwise fine (HTTP 200).
    if let Some(code) = body.pointer("/error/code").and_then(Value::as_str) {
        let busy = code.contains("busy") || ["maxlag", "ratelimited", "readonly"].contains(&code);
        return Err((busy, format!("its search answered {code}")));
    }
    Ok(body)
}

async fn ask(base: &str, pairs: &[(&str, &str)]) -> Result<Value, String> {
    let url = url::Url::parse_with_params(base, pairs).map_err(|e| e.to_string())?;
    patiently(|| ask_once(url.as_str())).await
}

/// Runs the jobs, a few at a time, and gives their results in order.
async fn together<T, F>(jobs: impl IntoIterator<Item = F>) -> Vec<T>
where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
{
    let turns = std::sync::Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
    let mut running = tokio::task::JoinSet::new();
    for (index, job) in jobs.into_iter().enumerate() {
        let turns = turns.clone();
        running.spawn(async move {
            let _turn = turns.acquire_owned().await;
            (index, job.await)
        });
    }
    let mut done: Vec<(usize, T)> = running.join_all().await;
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

fn text<'a>(value: &'a Value, path: &str) -> &'a str {
    value.pointer(path).and_then(Value::as_str).unwrap_or("")
}

/// The words of a text, small and without a plural s, so that "Skulls" fits "skull".
pub(crate) fn words_of(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| match word.strip_suffix('s') {
            Some(one) if one.len() > 2 && !one.ends_with('s') => one.to_string(),
            _ => word.to_string(),
        })
        .collect()
}

/// How many of the search's words `text` has. The last word names the thing ("roman bust"): a
/// text without it is about something else and gets 0.
pub(crate) fn fit(words: &[String], text: &str) -> usize {
    let said = words_of(text);
    let has = |word: &String| said.contains(word);
    match words.last() {
        Some(thing) if has(thing) => words.iter().filter(|word| has(word)).count(),
        _ => 0,
    }
}

// Wikimedia Commons

const COMMONS_PROPS: [(&str, &str); 6] = [
    ("action", "query"),
    ("format", "json"),
    ("prop", "imageinfo"),
    ("iiprop", "url|size|mime|extmetadata"),
    ("iiurlwidth", "330"),
    (
        "iiextmetadatafilter",
        "LicenseShortName|LicenseUrl|Artist|Categories|ImageDescription",
    ),
];

/// The `.stl` models of a Commons answer, in its own order.
pub(crate) fn commons_models(body: &Value) -> Vec<FoundModel> {
    let pages = body.pointer("/query/pages").and_then(Value::as_object);
    let mut pages: Vec<&Value> = pages.into_iter().flat_map(|all| all.values()).collect();
    pages.sort_by_key(|page| page["index"].as_u64());
    pages.into_iter().filter_map(commons_model).collect()
}

fn commons_model(page: &Value) -> Option<FoundModel> {
    let info = page.pointer("/imageinfo/0")?;
    let meta = |key: &str| text(info, &format!("/extmetadata/{key}/value"));
    let address = text(info, "/url").split('?').next().unwrap_or_default();
    if !address.to_ascii_lowercase().ends_with(".stl")
        || crate::commons::ai_made(meta("Categories"))
    {
        return None;
    }
    let license = plain(meta("LicenseShortName"));
    if !crate::inspire::vet_license(&license).allowed {
        return None;
    }
    let title = text(page, "/title");
    let title = title.strip_prefix("File:").unwrap_or(title);
    let title = title.rsplit_once('.').map_or(title, |(stem, _)| stem);
    let author: String = plain(meta("Artist")).chars().take(120).collect();
    let bytes = info["size"].as_u64().unwrap_or(0);
    Some(FoundModel {
        code: format!("commons:{}", page["pageid"].as_u64()?),
        title: title.to_string(),
        author: match author.is_empty() {
            true => "unknown author".to_string(),
            false => author,
        },
        license,
        license_url: meta("LicenseUrl").to_string(),
        page: text(info, "/descriptionurl").to_string(),
        bytes,
        // A binary .stl is 84 bytes and 50 for each triangle.
        triangles: bytes
            .checked_sub(84)
            .filter(|rest| rest.is_multiple_of(50))
            .map(|rest| rest / 50),
        picture: info["thumburl"].as_str().map(str::to_string),
        about: format!("{} {}", plain(meta("ImageDescription")), meta("Categories")),
        url: address.to_string(),
        parts: Vec::new(),
    })
}

pub(crate) async fn commons_search(words: &str) -> Result<Vec<FoundModel>, String> {
    let asked = format!("filetype:3d {words}");
    let search = [
        ("generator", "search"),
        ("gsrnamespace", "6"),
        ("gsrlimit", "30"),
        ("gsrsearch", asked.as_str()),
    ];
    let body = ask(COMMONS, &[&COMMONS_PROPS[..], &search].concat()).await?;
    Ok(commons_models(&body))
}

pub(crate) async fn commons_one(id: &str) -> Result<Option<FoundModel>, String> {
    let body = ask(COMMONS, &[&COMMONS_PROPS[..], &[("pageids", id)]].concat()).await?;
    Ok(commons_models(&body).into_iter().next())
}

// Smithsonian Open Access

/// The objects of a Smithsonian answer: id, title and the names of their files.
pub(crate) fn smithsonian_objects(body: &Value) -> Vec<(String, String, String)> {
    let mut objects: Vec<(String, String, String)> = Vec::new();
    for row in body["rows"].as_array().into_iter().flatten() {
        let Some(id) = text(row, "/content/model_url").strip_prefix("3d_package:") else {
            continue;
        };
        let file = text(row, "/content/uri").rsplit('/').next().unwrap_or("");
        match objects.iter_mut().find(|(known, ..)| known == id) {
            Some((.., files)) => *files = format!("{files} {file}"),
            None => objects.push((id.to_string(), plain(text(row, "/title")), file.to_string())),
        }
    }
    objects
}

/// The files of a bucket listing: name and size.
fn bucket_files(listing: &str) -> Vec<(String, u64)> {
    let between = |part: &str, tag: &str| {
        let after = part.split_once(&format!("<{tag}>"))?.1;
        Some(after.split_once('<')?.0.to_string())
    };
    let files = listing.split("<Contents>").skip(1);
    files
        .filter_map(|part| {
            let key = between(part, "Key")?
                .replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&#39;", "'")
                .replace("&amp;", "&");
            Some((key, between(part, "Size")?.parse().ok()?))
        })
        .collect()
}

/// An address part, with everything but plain letters, digits and `-._~/` written as %XX.
fn encoded(path: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~/".contains(&b);
    path.bytes()
        .map(|b| match plain(b) {
            true => (b as char).to_string(),
            false => format!("%{b:02X}"),
        })
        .collect()
}

/// "bust-150k-4096.glb" has about 150,000 triangles.
fn thousands_in(name: &str) -> Option<u64> {
    name.split(['-', '_', '.'])
        .find_map(|part| part.strip_suffix('k')?.parse::<u64>().ok())
        .map(|thousands| thousands * 1000)
}

/// The object's plain `.glb`: the largest of at most `most` bytes, else the smallest there is.
/// None when the open collection does not have the object, or only in files kino can't read.
pub(crate) fn smithsonian_model(
    id: &str,
    title: &str,
    files: &str,
    listing: &str,
    most: u64,
) -> Option<FoundModel> {
    let kept = bucket_files(listing);
    let plain_glb = |key: &str| {
        let key = key.to_ascii_lowercase();
        key.contains("/resources/") && key.ends_with(".glb") && !key.contains("draco")
    };
    let mut models: Vec<&(String, u64)> = kept.iter().filter(|(key, _)| plain_glb(key)).collect();
    models.sort_by_key(|(_, bytes)| *bytes);
    let fitting = models.iter().rfind(|(_, bytes)| *bytes <= most);
    let (key, bytes) = fitting.or(models.first())?;
    let name = key.rsplit('/').next().unwrap_or(key);
    let picture = kept
        .iter()
        .find(|(key, _)| key.ends_with("scene-image-thumb.jpg"));
    Some(FoundModel {
        code: format!("smithsonian:{id}"),
        title: match title.is_empty() {
            true => name.trim_end_matches(".glb").replace(['_', '-'], " "),
            false => title.to_string(),
        },
        author: "Smithsonian Institution".to_string(),
        license: "CC0".to_string(),
        license_url: CC0.to_string(),
        page: format!("{SMITHSONIAN}/voyager/3d_package:{id}"),
        bytes: *bytes,
        triangles: thousands_in(name),
        picture: picture.map(|(key, _)| format!("{BUCKET}/{}", encoded(key))),
        about: files.to_string(),
        url: format!("{BUCKET}/{}", encoded(key)),
        parts: Vec::new(),
    })
}

async fn smithsonian_ask(pair: (&str, &str)) -> Result<Vec<(String, String, String)>, String> {
    let address = format!("{SMITHSONIAN}/api/v1.0/content/file/search");
    let body = ask(&address, &[pair, ("file_type", "glb"), ("rows", "1000")]).await?;
    Ok(smithsonian_objects(&body))
}

async fn bucket_listing(id: String) -> Result<String, String> {
    let prefix = encoded(&format!("3d/{id}/")).replace('/', "%2F");
    let bytes = get(
        &format!("{BUCKET}/?list-type=2&prefix={prefix}"),
        ANSWER_BYTES,
    )
    .await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The best fitting `count` objects that the open collection has.
pub(crate) async fn smithsonian_search(
    words: &str,
    count: usize,
    most: u64,
) -> Result<Vec<FoundModel>, String> {
    let wanted = words_of(words);
    // Its search also finds objects that only share a word with the text about them.
    let mut objects = smithsonian_ask(("q", words)).await?;
    objects.retain(|(_, title, files)| fit(&wanted, &format!("{title} {files}")) > 0);
    objects.sort_by_key(|(_, title, _)| std::cmp::Reverse(fit(&wanted, title)));
    // About half of the objects are not in the open collection.
    objects.truncate((count * 2).max(12));
    let jobs = objects.into_iter().map(|(id, title, files)| async move {
        let listing = bucket_listing(id.clone()).await?;
        Ok(smithsonian_model(&id, &title, &files, &listing, most))
    });
    let mut found: Vec<Result<Option<FoundModel>, String>> = together(jobs).await;
    // One listing that failed is one object less; all of them, and the source is out of reach.
    if !found.is_empty() && found.iter().all(Result::is_err) {
        return Err(found.remove(0).err().unwrap_or_default());
    }
    Ok(found.into_iter().filter_map(|one| one.ok()?).collect())
}

pub(crate) async fn smithsonian_one(id: &str, most: u64) -> Result<Option<FoundModel>, String> {
    let package = format!("3d_package:{id}");
    let (objects, listing) = tokio::join!(
        smithsonian_ask(("model_url", &package)),
        bucket_listing(id.to_string())
    );
    let object = objects?.into_iter().find(|(known, ..)| known == id);
    let (_, title, files) = object.unwrap_or_default();
    Ok(smithsonian_model(id, &title, &files, &listing?, most))
}

// Poly Haven

/// A Poly Haven model without its files: the shape its list and its single records share.
pub(crate) fn poly_haven_model(id: &str, asset: &Value) -> Option<FoundModel> {
    if asset["type"].as_u64() != Some(2) {
        return None;
    }
    let words = |key: &str| -> String {
        let all = asset[key].as_array().into_iter().flatten();
        let all: Vec<&str> = all.filter_map(Value::as_str).collect();
        all.join(" ")
    };
    let authors = asset["authors"].as_object();
    let authors: Vec<&str> = authors
        .into_iter()
        .flat_map(|all| all.keys().map(String::as_str))
        .collect();
    Some(FoundModel {
        code: format!("polyhaven:{id}"),
        title: text(asset, "/name").to_string(),
        author: match authors.is_empty() {
            true => "Poly Haven".to_string(),
            false => authors.join(", "),
        },
        license: "CC0".to_string(),
        license_url: CC0.to_string(),
        page: format!("https://polyhaven.com/a/{id}"),
        bytes: 0,
        triangles: asset["polycount"].as_u64(),
        picture: asset["thumbnail_url"]
            .as_str()
            .map(|address| address.replace("format=webp", "format=png")),
        about: format!("{} {}", words("tags"), words("categories")),
        url: String::new(),
        parts: Vec::new(),
    })
}

/// Fills in the model's 1k `.gltf`, the files it names and their size together.
pub(crate) fn with_files(mut model: FoundModel, files: &Value) -> Option<FoundModel> {
    let gltf = files.pointer("/gltf/1k/gltf")?;
    model.url = gltf["url"].as_str()?.to_string();
    model.bytes = gltf["size"].as_u64()?;
    for (path, file) in gltf["include"].as_object()? {
        model.bytes += file["size"].as_u64()?;
        let address = file["url"].as_str()?.to_string();
        model.parts.push((path.clone(), address));
    }
    Some(model)
}

/// Every model Poly Haven has (about 500), for kino to search itself.
pub(crate) async fn poly_haven_all() -> Result<Vec<FoundModel>, String> {
    let body = ask(&format!("{POLY_HAVEN}/assets"), &[("type", "models")]).await?;
    let assets = body.as_object().ok_or("the answer was not a list")?;
    let models = assets.iter();
    Ok(models
        .filter_map(|(id, asset)| poly_haven_model(id, asset))
        .collect())
}

async fn poly_haven_files(model: FoundModel) -> Result<Option<FoundModel>, String> {
    let id = model.code.split_once(':').map_or("", |(_, id)| id);
    let files = ask(&format!("{POLY_HAVEN}/files/{id}"), &[]).await?;
    Ok(with_files(model, &files))
}

/// The best fitting `count` of all its models, with their files.
pub(crate) async fn poly_haven_search(
    mut all: Vec<FoundModel>,
    words: &str,
    count: usize,
) -> Result<Vec<FoundModel>, String> {
    let wanted = words_of(words);
    let fits = |model: &FoundModel| {
        let title = fit(&wanted, &model.title);
        title * 2 + fit(&wanted, &format!("{} {}", model.title, model.about))
    };
    all.retain(|model| fits(model) > 0);
    all.sort_by_key(|model| std::cmp::Reverse(fits(model)));
    all.truncate(count);
    let found = together(all.into_iter().map(poly_haven_files)).await;
    let found: Result<Vec<Option<FoundModel>>, String> = found.into_iter().collect();
    Ok(found?.into_iter().flatten().collect())
}

pub(crate) async fn poly_haven_one(id: &str) -> Result<Option<FoundModel>, String> {
    let asset = ask(&format!("{POLY_HAVEN}/info/{id}"), &[]).await?;
    match poly_haven_model(id, &asset) {
        Some(model) => poly_haven_files(model).await,
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_commons_answer_gives_its_free_stl_files() {
        let page = |id: u64, index: u64, title: &str, size: u64, license: &str| {
            json!({ "pageid": id, "index": index, "title": title, "imageinfo": [{
                "size": size, "mime": "application/sla",
                "url": format!("https://upload.wikimedia.org/w/{id}.stl?utm_source=x"),
                "thumburl": "https://thumb.wikimedia.org/t/330px.png",
                "descriptionurl": "https://commons.wikimedia.org/wiki/File:B.stl",
                "extmetadata": { "LicenseShortName": { "value": license },
                    "Artist": { "value": "<a>Ann</a>" }, "ImageDescription": { "value": "A Roman" } } }] })
        };
        let body = json!({ "query": { "pages": {
            "7": page(7, 2, "File:Bust two.stl", 85, "CC BY-SA 4.0"),
            "8": page(8, 1, "File:Bust one.stl", 684, "CC0"),
            "9": page(9, 3, "File:Bust no.stl", 684, "Fair use") } } });
        let found = commons_models(&body);
        let codes: Vec<&str> = found.iter().map(|m| m.code.as_str()).collect();
        assert_eq!(codes, ["commons:8", "commons:7"]);
        assert_eq!(found[0].url, "https://upload.wikimedia.org/w/8.stl");
        assert_eq!((found[0].triangles, found[1].triangles), (Some(12), None));
        assert_eq!(
            (found[0].title.as_str(), found[0].author.as_str()),
            ("Bust one", "Ann")
        );
    }

    #[test]
    fn a_smithsonian_object_gives_its_plain_glb_only_when_the_open_collection_has_it() {
        let row = |title: &str, file: &str| {
            json!({ "title": title, "content": { "model_url": "3d_package:aa-1",
                "uri": format!("https://3d-api.si.edu/content/document/3d_package:aa-1/{file}") } })
        };
        let body = json!({ "rows": [row("The <em>Skull</em>", "skull-high.glb"),
            row("The Skull", "resources/skull-150k.glb")] });
        let objects = smithsonian_objects(&body);
        assert_eq!(objects.len(), 1);
        let (id, title, files) = &objects[0];
        assert_eq!((id.as_str(), title.as_str()), ("aa-1", "The Skull"));
        let entry = |name: &str, size: u64| {
            format!("<Contents><Key>3d/aa-1/{name}</Key><Size>{size}</Size></Contents>")
        };
        let listing = [
            entry("skull-high.glb", 60),
            entry("resources/skull (1)&amp;+-150k-4096.glb", 90),
            entry("resources/skull-20k.glb", 9),
            entry("resources/skull-100k_std_draco.glb", 50),
            entry("scene-image-thumb.jpg", 5),
        ]
        .concat();
        let take = |most: u64| smithsonian_model(id, title, files, &listing, most).unwrap();
        let model = take(100);
        assert_eq!((model.bytes, model.triangles), (90, Some(150_000)));
        assert_eq!(
            model.url,
            format!("{BUCKET}/3d/aa-1/resources/skull%20%281%29%26%2B-150k-4096.glb")
        );
        assert!(
            model
                .picture
                .unwrap()
                .ends_with("/3d/aa-1/scene-image-thumb.jpg")
        );
        assert_eq!(take(50).bytes, 9, "a smaller copy under the limit");
        assert_eq!(take(5).bytes, 9, "none fits: the smallest, to be left out");
        assert!(smithsonian_model(id, title, files, "<KeyCount>0</KeyCount>", 100).is_none());
    }

    #[test]
    fn a_poly_haven_model_takes_its_1k_files() {
        let asset = json!({ "type": 2, "name": "Marble Bust 01", "tags": ["statue", "man"],
            "categories": ["decorative"], "authors": { "Rico": "All" }, "polycount": 17456,
            "thumbnail_url": "https://cdn.polyhaven.com/b.png?width=256&format=webp" });
        let model = poly_haven_model("marble_bust_01", &asset).unwrap();
        let file = |name: &str, size: u64| json!({ "url": format!("https://dl.polyhaven.org/{name}"), "size": size });
        let mut gltf = file("b.gltf", 10);
        gltf["include"] =
            json!({ "b.bin": file("b.bin", 20), "textures/b.jpg": file("b.jpg", 30) });
        let model = with_files(model, &json!({ "gltf": { "1k": { "gltf": gltf } } })).unwrap();
        assert_eq!((model.bytes, model.parts.len()), (60, 2));
        assert_eq!(model.parts[1].0, "textures/b.jpg");
        assert!(poly_haven_model("a_sky", &json!({ "type": 0 })).is_none());

        // "roman bust" is a bust first; a roman coin is something else.
        let words = words_of("Roman busts");
        assert_eq!(fit(&words, "Marble Bust 01"), 1);
        assert_eq!(fit(&words, "Bust of a Roman"), 2);
        assert_eq!(fit(&words, "Roman coin"), 0);
    }
}
