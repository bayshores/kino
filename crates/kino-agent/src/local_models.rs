//! The models that run on this computer (what a sound is like, what a picture shows, where a drawn
//! figure is) and the ONNX Runtime library that runs most of them, fetched on first use into
//! `<data>/models`. Every file is pinned by size and SHA-256. The library is unpacked from
//! Microsoft's release archive; only it and its license are kept.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use kino_ml::onnx::{
    ONNX_RUNTIME, ORT_DYLIB_FILENAME, OnnxRuntimeRelease, discover_onnx_dylib, has_sha256,
    onnx_runtime_folder, open_library,
};
use kino_ml::transcribe::WhisperModelSpec;

use crate::types::ServiceConfig;

/// How long a call of an open kino waits for a fetch before it answers "ask again".
const WAIT: Duration = Duration::from_secs(8);
/// A fetch that failed is told again for this long before the next call tries it once more.
const RETRY: Duration = Duration::from_secs(60);
/// A `.part` file this old belongs to a kino that stopped in the middle.
const LEFT_OVER: Duration = Duration::from_secs(3_600);

/// One fetch at a time in this process.
static FETCHING: LazyLock<Arc<tokio::sync::Mutex<()>>> = LazyLock::new(Arc::default);
/// The last fetch that failed: which model, when and why.
static FAILED: Mutex<Option<(&'static str, Instant, String)>> = Mutex::new(None);

/// A model a feature needs.
#[derive(Clone, Copy)]
pub(crate) struct LocalModel {
    /// What it is to a reader ("the sound model").
    pub name: &'static str,
    /// Its folder under `<data>/models`.
    pub folder: &'static str,
    /// The setting that turns its download off with 0.
    pub setting: &'static str,
    /// ONNX Runtime runs it; else macOS does.
    pub library: bool,
    /// Its files by folder.
    pub files: &'static [(&'static str, WhisperModelSpec<'static>)],
}

impl LocalModel {
    /// The folder its files are in.
    pub fn home(&self, data_dir: &Path) -> PathBuf {
        data_dir.join("models").join(self.folder)
    }
}

/// SigLIP in its small form (213 MB): the image model, which compares pictures with words.
pub(crate) const PICTURES: LocalModel = LocalModel {
    name: "the image model",
    folder: "hf/Xenova/siglip-base-patch16-224",
    setting: "KINO_LOOK_DOWNLOAD",
    library: true,
    files: &[
        (
            "",
            WhisperModelSpec {
                file: "tokenizer.json",
                url: "https://huggingface.co/Xenova/siglip-base-patch16-224/resolve/main/tokenizer.json",
                bytes: 2_398_744,
                sha256: "4a17c975210be5ab4c36b47d8dae4eefb866dbfb1e676e394aad85dc30a3ae08",
            },
        ),
        (
            "onnx",
            WhisperModelSpec {
                file: "vision_model_quantized.onnx",
                url: "https://huggingface.co/Xenova/siglip-base-patch16-224/resolve/main/onnx/vision_model_quantized.onnx",
                bytes: 99_499_129,
                sha256: "ef14a954f3d57e1806666432bd9785004c1dc27100aa260eee0cb0f10a5de058",
            },
        ),
        (
            "onnx",
            WhisperModelSpec {
                file: "text_model_quantized.onnx",
                url: "https://huggingface.co/Xenova/siglip-base-patch16-224/resolve/main/onnx/text_model_quantized.onnx",
                bytes: 111_475_220,
                sha256: "ad0329b1f35acc66d8953ff2559ce358da8eb0a7011794cf951523d63a4dbce2",
            },
        ),
    ],
};

/// Why a model cannot be used in this call.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NotYet {
    /// Being fetched now: the size in MB.
    Fetching(u64),
    /// It will not come without a change: what is wrong and what helps.
    Off(String),
    /// The fetch failed just now: why.
    Failed(String),
}

impl NotYet {
    /// The words for an answer; `what` is the model being fetched ("its image model").
    pub fn words(self, what: &str) -> String {
        match self {
            Self::Fetching(mb) => format!(
                "Kino is fetching {what} ({mb} MB, once): send the same call again in a minute."
            ),
            Self::Off(why) | Self::Failed(why) => {
                let mut letters = why.chars();
                let first = letters.next().map(|c| c.to_uppercase().to_string());
                format!("{}{}.", first.unwrap_or_default(), letters.as_str())
            }
        }
    }
}

fn missing(model: &LocalModel, data_dir: &Path) -> Vec<(PathBuf, WhisperModelSpec<'static>)> {
    let folder = model.home(data_dir);
    (model.files.iter())
        .map(|(at, spec)| (folder.join(at), *spec))
        .filter(|(at, spec)| !at.join(spec.file).is_file())
        .collect()
}

/// Whether the library that runs a model is still to come.
fn no_library(model: &LocalModel, data_dir: &Path) -> bool {
    model.library && discover_onnx_dylib(&[data_dir.to_path_buf()]).is_none()
}

/// Whether a model and the library that runs it are on this computer.
pub(crate) fn here(model: &LocalModel, data_dir: &Path) -> bool {
    !no_library(model, data_dir) && missing(model, data_dir).is_empty()
}

/// Makes a model ready: fetches it and the library that runs it when they are not here. The call
/// waits a little (a one-shot command: until it is done), then the fetch goes on without it.
pub(crate) async fn ready(
    model: &'static LocalModel,
    config: &ServiceConfig,
) -> Result<(), NotYet> {
    let data_dir = &config.data_dir;
    let until = Instant::now() + crate::background::patience(WAIT);
    loop {
        if here(model, data_dir) {
            let home = data_dir.clone();
            return match tokio::task::spawn_blocking(move || open_library(&home)).await {
                Ok(Err(why)) => Err(NotYet::Failed(format!(
                    "{} did not start: {why}",
                    model.name
                ))),
                _ => Ok(()),
            };
        }
        let files = missing(model, data_dir);
        let no_library = no_library(model, data_dir);
        let library = ONNX_RUNTIME.filter(|_| no_library);
        let bytes: u64 = files.iter().map(|(_, spec)| spec.bytes).sum::<u64>()
            + library.map_or(0, |release| release.bytes);
        let mb = bytes.div_ceil(1_000_000);
        if let Some(why) = refused(model, config, no_library, mb) {
            return Err(NotYet::Off(why));
        }
        let left = until.saturating_duration_since(Instant::now());
        let Ok(turn) = FETCHING.clone().try_lock_owned() else {
            // Another call fetches: wait for it, then look again.
            match tokio::time::timeout(left, FETCHING.lock()).await {
                Ok(_) => continue,
                Err(_) => return Err(NotYet::Fetching(mb)),
            }
        };
        if let Some(why) = failed_lately(model.name) {
            return Err(NotYet::Failed(why));
        }
        let (home, name) = (data_dir.clone(), model.name);
        let work = crate::background::spawn(async move {
            let _turn = turn;
            let result = fetch(&home, library, files).await;
            if let Ok(mut failed) = FAILED.lock() {
                *failed = result
                    .err()
                    .map(|why| (name, Instant::now(), failed_text(name, &why)));
            }
        });
        if tokio::time::timeout(left, work).await.is_err() {
            return Err(NotYet::Fetching(mb));
        }
        if let Some(why) = failed_lately(model.name) {
            return Err(NotYet::Failed(why));
        }
    }
}

/// Why nothing is fetched here, or None.
fn refused(
    model: &LocalModel,
    config: &ServiceConfig,
    no_library: bool,
    mb: u64,
) -> Option<String> {
    let name = model.name;
    if no_library && ONNX_RUNTIME.is_none() {
        return Some(format!(
            "{name} needs ONNX Runtime 1.31 or newer, and there is no ready-made one for this computer (Microsoft makes it for Apple silicon Macs). Set ORT_DYLIB_PATH to one you built"
        ));
    }
    let off = |key: &str, value: &str| std::env::var(key).is_ok_and(|v| v == value);
    if off(model.setting, "0") {
        return Some(format!(
            "{name} is not on this computer and {}=0 turns its download off",
            model.setting
        ));
    }
    let offline = cfg!(test) || config.no_outside || off("KINO_NO_OUTSIDE", "1");
    offline.then(|| {
        format!(
            "{name} is not on this computer and kino's web access is off: turn it on once and kino fetches it ({mb} MB)"
        )
    })
}

fn failed_text(name: &str, why: &str) -> String {
    format!(
        "{name} could not be fetched ({why}). Check the internet connection; kino tries again when you call this in a minute"
    )
}

fn failed_lately(name: &str) -> Option<String> {
    let failed = FAILED.lock().ok()?;
    (failed.as_ref())
        .filter(|(of, at, _)| *of == name && at.elapsed() < RETRY)
        .map(|(_, _, why)| why.clone())
}

async fn fetch(
    data_dir: &Path,
    library: Option<OnnxRuntimeRelease>,
    files: Vec<(PathBuf, WhisperModelSpec<'static>)>,
) -> Result<(), String> {
    if let Some(release) = library {
        let folder = onnx_runtime_folder(data_dir);
        clear_left_over(&folder);
        let spec = WhisperModelSpec {
            file: release.archive,
            url: release.url,
            bytes: release.bytes,
            sha256: release.sha256,
        };
        let archive = crate::transcripts::fetch_model(&folder, spec).await?;
        tokio::task::spawn_blocking(move || {
            let done = install(&archive, &release, &folder);
            let _ = std::fs::remove_file(&archive);
            done
        })
        .await
        .map_err(|e| e.to_string())??;
    }
    for (folder, spec) in files {
        clear_left_over(&folder);
        crate::transcripts::fetch_model(&folder, spec).await?;
    }
    Ok(())
}

fn clear_left_over(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let old = (entry.metadata().and_then(|m| m.modified()).ok())
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age > LEFT_OVER);
        if old && entry.path().extension().is_some_and(|e| e == "part") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Unpacks the library and its license from the release archive. The library gets its name only
/// once its size and hash are right.
fn install(archive: &Path, release: &OnnxRuntimeRelease, folder: &Path) -> Result<(), String> {
    let io = |e: std::io::Error| format!("ONNX Runtime could not be unpacked: {e}");
    let (license, library) = (
        folder.join("LICENSE"),
        folder.join(format!("{}.part", std::process::id())),
    );
    let done = (|| {
        let wanted = [
            (release.license, license.as_path()),
            (release.library, library.as_path()),
        ];
        let file = std::fs::File::open(archive).map_err(io)?;
        let found = unpack(flate2::read::GzDecoder::new(file), &wanted).map_err(io)?;
        let size = std::fs::metadata(&library).map_or(0, |m| m.len());
        if found != wanted.len()
            || size != release.library_bytes
            || !has_sha256(&library, release.library_sha256)
        {
            return Err("ONNX Runtime was not the file kino expects, so it was not kept".into());
        }
        kino_store::atomic::move_into_place(&library, &folder.join(ORT_DYLIB_FILENAME)).map_err(io)
    })();
    let _ = std::fs::remove_file(&library);
    done
}

/// Writes the wanted files of a tar stream to their places; answers how many it found. Nothing is
/// written under a name the archive chose.
fn unpack(mut tar: impl Read, wanted: &[(&str, &Path)]) -> std::io::Result<usize> {
    let text = |bytes: &[u8]| {
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        String::from_utf8_lossy(&bytes[..end]).trim().to_string()
    };
    let mut found = 0;
    let mut header = [0u8; 512];
    while found < wanted.len() {
        tar.read_exact(&mut header)?;
        let name = text(&header[..100]);
        if name.is_empty() {
            break;
        }
        let size = u64::from_str_radix(&text(&header[124..136]), 8)
            .map_err(|_| std::io::Error::other("the archive cannot be read"))?;
        let mut body = tar.by_ref().take(size);
        let place = (wanted.iter()).find(|(of, _)| *of == name.trim_start_matches("./"));
        if let Some((_, to)) = place {
            std::io::copy(&mut body, &mut std::fs::File::create(to)?)?;
            found += 1;
        }
        std::io::copy(&mut body, &mut std::io::sink())?;
        let padding = size.next_multiple_of(512) - size;
        std::io::copy(&mut tar.by_ref().take(padding), &mut std::io::sink())?;
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    /// A `.tgz` with these files.
    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = Vec::new();
        for (name, body) in files {
            let mut header = [0u8; 512];
            header[..name.len()].copy_from_slice(name.as_bytes());
            header[124..135].copy_from_slice(format!("{:011o}", body.len()).as_bytes());
            tar.extend_from_slice(&header);
            tar.extend_from_slice(body);
            tar.resize(tar.len().next_multiple_of(512), 0);
        }
        tar.extend_from_slice(&[0u8; 1024]);
        let mut packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut packed, &tar).expect("pack");
        packed.finish().expect("pack")
    }

    #[test]
    fn only_the_library_that_matches_its_hash_is_kept() {
        let dir = std::env::temp_dir().join(format!("kino-ort-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let packed = dir.join("ort.tgz");
        let files: [(&str, &[u8]); 3] = [
            ("./ort/include/a.h", &[7; 700]),
            ("./ort/lib/ort.dylib", b"the library"),
            ("./ort/LICENSE", b"MIT"),
        ];
        std::fs::write(&packed, archive(&files)).expect("write");
        let hash: String = (Sha256::digest(b"the library").iter())
            .map(|b| format!("{b:02x}"))
            .collect();
        let release = |sha256: &str| OnnxRuntimeRelease {
            url: "",
            archive: "ort.tgz",
            bytes: 0,
            sha256: "",
            library: "ort/lib/ort.dylib",
            library_bytes: 11,
            library_sha256: Box::leak(sha256.to_string().into_boxed_str()),
            license: "ort/LICENSE",
        };
        let kept = dir.join("kept");
        std::fs::create_dir_all(&kept).expect("temp dir");
        assert!(install(&packed, &release("00"), &kept).is_err());
        assert!(!kept.join(ORT_DYLIB_FILENAME).exists());
        install(&packed, &release(&hash), &kept).expect("installed");
        let mut names: Vec<_> = (std::fs::read_dir(&kept).expect("folder").flatten())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        assert_eq!(names, ["LICENSE", ORT_DYLIB_FILENAME]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_model_that_is_not_here_says_what_turns_it_on() {
        let config = ServiceConfig::new(std::env::temp_dir().join("kino-no-models"));
        let drawn = &crate::cutout_drawn::FIGURES;
        for model in [&crate::sound_heard::EAR, &PICTURES, drawn] {
            let Err(NotYet::Off(why)) = ready(model, &config).await else {
                panic!("a test never fetches");
            };
            assert!(
                why.contains("web access is off") || why.contains("Apple silicon"),
                "{why}"
            );
        }
    }
}
