//! One picture of a footage search's results: the small picture each source already gives for a
//! clip, side by side, each with the code that imports or scans it.
//!
//! - The pictures come from Wikimedia Commons, the Internet Archive and YouTube only, and for 3D
//!   models from the Smithsonian and Poly Haven, with a general agent name.
//! - Each is kept once by its address in `<data>/footage/thumbs` (at most [`THUMB_FILES`] files
//!   and [`THUMB_BYTES`], the oldest go first), so the same search asks for nothing again.
//! - A picture that does not come in time is left out. The text answer never waits longer than
//!   [`WAIT`] and never fails because of a picture.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer;
use kino_render_gpu::look::{TILE_LONG_EDGE, compose_sheet};
use serde_json::{Value, json};

use crate::AgentService;
use crate::look_plan::columns_for;
use crate::types::ToolResponse;

const USER_AGENT: &str = "kino (https://github.com/bayshores/kino)";
const THUMB_FILES: usize = 400;
const THUMB_BYTES: u64 = 12 * 1024 * 1024;
/// The most one small picture may be.
const ONE_THUMB: usize = 512 * 1024;
const AT_ONCE: usize = 4;
const WAIT: Duration = Duration::from_secs(8);
const TILE: (u32, u32) = (TILE_LONG_EDGE, TILE_LONG_EDGE * 9 / 16);

/// One result: its code and where its small picture may be, the best address first.
pub(crate) struct Found {
    pub code: String,
    pub pictures: Vec<String>,
}

/// A YouTube video's own frame from its middle, else the cover its uploader made.
pub(crate) fn youtube_pictures(video_id: &str) -> Vec<String> {
    ["mq2", "mqdefault"]
        .iter()
        .map(|name| format!("https://i.ytimg.com/vi/{video_id}/{name}.jpg"))
        .collect()
}

/// Whether kino asks this address for a picture. A test only asks its own stub.
fn allowed(address: &str) -> bool {
    let Ok(url) = url::Url::parse(address) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default();
    if host == "127.0.0.1" {
        return true;
    }
    !cfg!(test)
        && url.scheme() == "https"
        && (host == "i.ytimg.com"
            || host.ends_with(".wikimedia.org")
            || host == "archive.org"
            || host.ends_with(".archive.org")
            || host == "smithsonian-open-access.s3-us-west-2.amazonaws.com"
            || host == "cdn.polyhaven.com")
}

/// The kept or fetched picture at `address`.
async fn picture(client: &reqwest::Client, folder: &Path, address: &str) -> Option<Vec<u8>> {
    use sha2::{Digest, Sha256};
    let file = folder.join(format!("{:x}", Sha256::digest(address.as_bytes())));
    if let Ok(kept) = std::fs::read(&file) {
        return Some(kept);
    }
    if !allowed(address) {
        return None;
    }
    let mut response = client.get(address).send().await.ok()?;
    if !response.status().is_success() || !allowed(response.url().as_str()) {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > ONE_THUMB {
            return None;
        }
    }
    // Written under its own name first, so two searches at once never read half a picture.
    let part = folder.join(format!("{}.part", uuid::Uuid::new_v4().simple()));
    if std::fs::write(&part, &bytes).is_err() || std::fs::rename(&part, &file).is_err() {
        let _ = std::fs::remove_file(&part);
    }
    Some(bytes)
}

/// Every result's picture that came in time, in the results' order.
async fn pictures(
    folder: PathBuf,
    found: Vec<Found>,
    agent: &str,
) -> Vec<(String, RgbaFrameBuffer)> {
    let Ok(client) = reqwest::Client::builder()
        .timeout(WAIT)
        .user_agent(agent)
        .build()
    else {
        return Vec::new();
    };
    let turns = Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
    let mut jobs = tokio::task::JoinSet::new();
    for (index, one) in found.into_iter().enumerate() {
        let (client, folder, turns) = (client.clone(), folder.clone(), turns.clone());
        jobs.spawn(async move {
            let _turn = turns.acquire().await.ok()?;
            for address in &one.pictures {
                if let Some(bytes) = picture(&client, &folder, address).await
                    && let Ok(image) = image::load_from_memory(&bytes)
                {
                    let image = image.thumbnail(TILE.0 * 2, TILE.1 * 2).to_rgba8();
                    let (width, height) = image.dimensions();
                    let frame = RgbaFrameBuffer {
                        width,
                        height,
                        data: image.into_raw(),
                    };
                    return Some((index, one.code, frame));
                }
            }
            None
        });
    }
    let mut drawn = Vec::new();
    let _ = tokio::time::timeout(WAIT, async {
        while let Some(done) = jobs.join_next().await {
            drawn.extend(done.ok().flatten());
        }
    })
    .await;
    drawn.sort_by_key(|(index, ..)| *index);
    drawn
        .into_iter()
        .map(|(_, code, frame)| (code, frame))
        .collect()
}

/// Puts one sheet of the results' pictures in the answer. Without any picture the answer stays
/// as it is.
pub(crate) async fn attach(
    svc: &AgentService,
    input: &Value,
    answer: &mut ToolResponse,
    found: Vec<Found>,
) {
    attach_as(svc, input, answer, found, USER_AGENT).await;
}

/// [`attach`], asking for the pictures under another agent name.
pub(crate) async fn attach_as(
    svc: &AgentService,
    input: &Value,
    answer: &mut ToolResponse,
    found: Vec<Found>,
    agent: &str,
) {
    let data_dir = svc.config().data_dir.clone();
    let folder = data_dir.join("footage").join("thumbs");
    if std::fs::create_dir_all(&folder).is_err() {
        return;
    }
    let pictures = pictures(folder.clone(), found, agent).await;
    if pictures.is_empty() {
        return;
    }
    let drawn = tokio::task::spawn_blocking(move || {
        crate::footage_words::prune(&folder, THUMB_FILES, THUMB_BYTES);
        let tiles = pictures
            .into_iter()
            .map(|(code, frame)| crate::look_frames::tile(frame, code, TILE))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        let columns = columns_for(tiles.len(), TILE.0, TILE.1);
        let sheet = compose_sheet(&tiles, columns, TILE.0, TILE.1).ok()?;
        crate::look::cache_picture(&data_dir, "library", "footage", 0, &sheet).ok()
    })
    .await;
    if let Ok(Some(path)) = drawn {
        answer.data["path"] = json!(path);
        let _ = crate::look::attach_pictures(answer, input);
    }
}
