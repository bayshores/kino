//! A song's drums, bass, voices and the rest as four sound files, made once a song and kept in
//! `<data>/cache/stems` (512 MB, oldest first). A mix with `stemMix`, lip sync and
//! `detect_beats {part}` read the same files. A small model splits the song on this computer;
//! until it is here a rough way does (kino_ml::stems), and the agent's answer says so.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::Duration;

use kino_audio::dsp::ExternalStemBuffers;
use kino_audio::{DecodedClipCache, StereoAudio, WavSampleFormat};
use kino_audio_plan::SongPart;
use kino_ml::onnx::OnnxRuntimeManager;
use kino_ml::stems::{SONG_RATE, SongParts, split_song, split_song_roughly};
use kino_ml::transcribe::WhisperModelSpec;
use kino_schema::{Document, Scene};
use kino_store::{CachePruner, MediaLibrary, parse_media_source};
use serde_json::json;

use crate::AgentService;
use crate::file_cache::{cache_key, file_stamp};
use crate::local_models::{LocalModel, NotYet, here, ready};

/// SCNet in its small form (13 MB, MIT): takes about 1 s for 6 s of song.
pub(crate) const SONG_PARTS: LocalModel = LocalModel {
    name: "the song splitting model",
    folder: "stems",
    setting: "KINO_STEMS_DOWNLOAD",
    files: &[("", SCNET)],
};
const SCNET: WhisperModelSpec<'static> = WhisperModelSpec {
    file: "scnet.int8.onnx",
    url: "https://huggingface.co/audiojs/scnet/resolve/e71bcdb42bce1d62b7fae25ba90fcbcf90f73f46/scnet.int8.onnx",
    bytes: 12_900_277,
    sha256: "98228931494151762a1c4ab1ec7899a894b1f81fd4a509921a9d2f9bacc50845",
};
/// Names the rough way in the key of what it made. Goes up when the way changes.
const ROUGH: &str = "rough 2";
/// How long a call that needs the parts waits for them before it says "ask again".
const WAIT: Duration = Duration::from_secs(50);

/// The four files of one song.
pub(crate) struct PartFiles {
    folder: PathBuf,
}

impl PartFiles {
    pub(crate) fn of(&self, part: SongPart) -> PathBuf {
        self.folder.join(format!("{}.wav", part.name()))
    }

    fn here(&self) -> bool {
        SongPart::ALL.iter().all(|part| self.of(*part).is_file())
    }
}

/// The model's file, when it is on this computer.
fn model(data_dir: &Path) -> Option<PathBuf> {
    let folder = data_dir.join("models").join(SONG_PARTS.folder);
    here(&SONG_PARTS, data_dir).then(|| folder.join(SCNET.file))
}

/// Where the parts of `song` are kept: another file or another way to split is another folder.
fn files_of(data_dir: &Path, song: &Path, model: Option<&PathBuf>) -> PartFiles {
    let (bytes, modified) = file_stamp(song);
    let way = model.map_or(ROUGH, |_| SCNET.sha256);
    let name = song.file_name().unwrap_or_default().to_string_lossy();
    let key = cache_key(&json!([name, bytes, modified.to_string(), way]));
    PartFiles {
        folder: CachePruner::new(data_dir).stems_dir().join(key),
    }
}

/// The parts of `song` when they are made already.
fn kept(data_dir: &Path, song: &Path) -> Option<PartFiles> {
    Some(files_of(data_dir, song, model(data_dir).as_ref())).filter(PartFiles::here)
}

/// The parts of `song`, made now when they are not kept: about 30 s for three minutes of song.
pub(crate) fn split(data_dir: &Path, song: &Path) -> Result<PartFiles, String> {
    /// One song at a time. A second call for the same song finds the first one's files.
    static ONE: Mutex<()> = Mutex::new(());
    let model = model(data_dir);
    let files = files_of(data_dir, song, model.as_ref());
    if files.here() {
        return Ok(files);
    }
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if files.here() {
        return Ok(files);
    }
    let sound = kino_audio::decode_media_sound(song, SONG_RATE)
        .map_err(|e| e.to_string())?
        .ok_or("the file has no sound")?;
    let sound = [sound.left, sound.right];
    let parts = match &model {
        Some(model) => {
            let runtime = OnnxRuntimeManager::new().with_search_root(data_dir.to_path_buf());
            split_song(&runtime, model, &sound).map_err(|e| e.to_string())?
        }
        None => split_song_roughly(&sound),
    };
    drop(sound);
    keep(parts, &files).map_err(|e| format!("the parts could not be saved: {e}"))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let _ = CachePruner::new(data_dir).prune_stems(None, None, now);
    Ok(files)
}

/// Writes the four files beside their place, then puts them there together.
fn keep(parts: SongParts, files: &PartFiles) -> Result<(), kino_audio::AudioError> {
    let making = files
        .folder
        .with_extension(format!("{}.part", std::process::id()));
    std::fs::create_dir_all(&making)?;
    let made = PartFiles { folder: making };
    for (part, [left, right]) in [
        (SongPart::Drums, parts.drums),
        (SongPart::Bass, parts.bass),
        (SongPart::Vocals, parts.vocals),
        (SongPart::Other, parts.other),
    ] {
        let sound = StereoAudio::new(left, right, SONG_RATE, SONG_RATE, 2);
        kino_audio::write_wav_file(&made.of(part), &sound, WavSampleFormat::Pcm16)?;
    }
    Ok(kino_store::atomic::replace_folder(
        &made.folder,
        &files.folder,
    )?)
}

/// What an answer says when the rough way is used, and what helps.
fn rough_words(why: &str) -> String {
    format!("The song was split the rough way, so each part keeps some of the others: {why}.")
}

/// The parts of `song` for a call that cannot go on without them, and what to say when they are
/// rough. `Err` says what is wrong, or to send the call again when it takes longer than a call
/// waits.
pub(crate) async fn get(
    svc: &AgentService,
    song: &Path,
) -> Result<(PartFiles, Option<String>), String> {
    let rough = match ready(&SONG_PARTS, svc.config()).await {
        Ok(()) => None,
        Err(NotYet::Fetching(mb)) => {
            return Err(format!(
                "Kino is fetching the model that splits songs into their parts ({mb} MB, once): send the same call again in a minute."
            ));
        }
        Err(NotYet::Off(why) | NotYet::Failed(why)) => Some(rough_words(&why)),
    };
    let (data_dir, song) = (svc.config().data_dir.clone(), song.to_path_buf());
    let work = crate::background::spawn(async move {
        tokio::task::spawn_blocking(move || split(&data_dir, &song)).await
    });
    match tokio::time::timeout(crate::background::patience(WAIT), work).await {
        Err(_) => Err("Kino is still splitting this song into its parts: send the same call again in a minute.".into()),
        Ok(Ok(Ok(parts))) => Ok((parts?, rough)),
        Ok(Ok(Err(stopped)) | Err(stopped)) => {
            Err(format!("splitting the song into its parts stopped: {stopped}"))
        }
    }
}

/// The songs a scene plays in parts (`stemMix`): the layer's id and the file.
fn songs(library: &MediaLibrary, scene: &Scene) -> Vec<(String, PathBuf)> {
    kino_audio::dsp::sounding_layers(scene)
        .into_iter()
        .filter(|(layer, _)| layer.stem_mix.is_some())
        .filter_map(|(layer, _)| {
            let file = library.media_path(&parse_media_source(&layer.src)?.id);
            file.is_file().then(|| (layer.id.clone(), file))
        })
        .collect()
}

/// Makes the model ready for scenes that play a song in parts. The answer is what to say when the
/// parts are rough for now.
pub(crate) async fn prepare(svc: &AgentService, scenes: &[Scene]) -> Option<String> {
    if scenes
        .iter()
        .all(|scene| songs(svc.media(), scene).is_empty())
    {
        return None;
    }
    match ready(&SONG_PARTS, svc.config()).await {
        Ok(()) => None,
        Err(NotYet::Fetching(mb)) => Some(format!(
            "stemMix: kino is fetching the model that splits songs into their parts ({mb} MB, once). A look or render before it is here, in about a minute, uses a rough split."
        )),
        Err(NotYet::Off(why) | NotYet::Failed(why)) => {
            Some(format!("stemMix: {}", rough_words(&why)))
        }
    }
}

/// What the receipt says about songs this edit starts to play in parts. It also starts splitting
/// them, so the next look or render does not wait for it.
pub(crate) async fn notes(
    svc: &AgentService,
    before: &Document,
    after: &Document,
) -> Option<String> {
    let in_parts = |doc: &Document| -> Vec<(String, PathBuf)> {
        let scenes = doc.scenes.iter();
        scenes.flat_map(|scene| songs(svc.media(), scene)).collect()
    };
    let mut new = in_parts(after);
    if new.is_empty() || svc.is_dry_run() {
        return None;
    }
    let known = in_parts(before);
    new.retain(|song| !known.contains(song));
    if new.is_empty() {
        return None;
    }
    let note = prepare(svc, &after.scenes).await;
    if !crate::background::ends_with_call() {
        drop(split_later(
            svc.media(),
            new.into_iter().map(|(_, file)| file).collect(),
        ));
    }
    note
}

fn data_dir_of(library: &MediaLibrary) -> PathBuf {
    let folder = library.media_root().parent();
    folder.unwrap_or(Path::new(".")).to_path_buf()
}

/// The parts of `song` as the mixer plays them, split now when they are not kept.
pub(crate) fn sound(
    library: &MediaLibrary,
    song: &Path,
    cache: &DecodedClipCache,
) -> Result<ExternalStemBuffers, String> {
    decoded(&split(&data_dir_of(library), song)?, cache)
}

/// [`sound`] when the parts are kept already.
pub(crate) fn kept_sound(
    library: &MediaLibrary,
    song: &Path,
    cache: &DecodedClipCache,
) -> Result<Option<ExternalStemBuffers>, String> {
    let parts = kept(&data_dir_of(library), song);
    parts.map(|parts| decoded(&parts, cache)).transpose()
}

fn decoded(parts: &PartFiles, cache: &DecodedClipCache) -> Result<ExternalStemBuffers, String> {
    ExternalStemBuffers::from_paths(
        &parts.of(SongPart::Vocals),
        &parts.of(SongPart::Drums),
        &parts.of(SongPart::Bass),
        &parts.of(SongPart::Other),
        cache,
    )
    .map_err(|e| e.to_string())
}

/// The songs a scene plays in parts that are not made yet, for a player that cannot wait.
pub fn not_split_yet(library: &MediaLibrary, scene: &Scene) -> Vec<PathBuf> {
    let data_dir = data_dir_of(library);
    let mut files: Vec<PathBuf> = songs(library, scene).into_iter().map(|(_, f)| f).collect();
    files.retain(|file| kept(&data_dir, file).is_none());
    files
}

/// Splits songs one after the other on a thread of its own, behind everything else. The thread
/// ends with what went wrong.
pub fn split_later(
    library: &MediaLibrary,
    songs: Vec<PathBuf>,
) -> std::io::Result<JoinHandle<Vec<String>>> {
    let data_dir = data_dir_of(library);
    let thread = std::thread::Builder::new().name("kino-song-parts".to_string());
    thread.spawn(move || {
        crate::background::lower_thread_priority();
        let failed = songs.iter().filter_map(|song| split(&data_dir, song).err());
        failed
            .map(|why| format!("A song could not be split into its parts: {why}"))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{TempWorkspace, create_sample_project, edit_call};

    /// Two seconds of a low tone with a click every half second.
    fn write_song(file: &Path, seconds: usize) {
        let side: Vec<f32> = (0..SONG_RATE as usize * seconds)
            .map(|i| {
                let low = (i as f32 * 80.0 * std::f32::consts::TAU / SONG_RATE as f32).sin();
                let click = i % (SONG_RATE as usize / 2) < 200;
                0.3 * low + if click && i % 2 == 0 { 0.5 } else { 0.0 }
            })
            .collect();
        let sound = StereoAudio::new(side.clone(), side, SONG_RATE, SONG_RATE, 2);
        kino_audio::write_wav_file(file, &sound, WavSampleFormat::Pcm16).expect("song");
    }

    #[test]
    fn a_song_is_split_once_and_again_when_its_file_changes() {
        let ws = TempWorkspace::new("song-parts");
        let song = ws.dir.join("song.wav");
        write_song(&song, 2);
        assert!(kept(&ws.dir, &song).is_none());
        let first = split(&ws.dir, &song).expect("split");
        let made = |parts: &PartFiles| {
            let file = std::fs::metadata(parts.of(SongPart::Bass)).expect("bass");
            file.modified().expect("time")
        };
        let when = made(&first);
        assert_eq!(made(&split(&ws.dir, &song).expect("kept")), when);
        write_song(&song, 1);
        assert!(kept(&ws.dir, &song).is_none(), "another song now");
        let second = split(&ws.dir, &song).expect("split again");
        assert_ne!(second.folder, first.folder);
        // What is not a song leaves nothing behind.
        std::fs::write(&song, "no sound").expect("text");
        assert!(split(&ws.dir, &song).is_err());
        let folders = std::fs::read_dir(first.folder.parent().expect("stems")).expect("stems");
        assert_eq!(folders.count(), 2);
    }

    #[tokio::test]
    async fn an_edit_that_plays_a_song_in_parts_splits_it_and_says_how() {
        let ws = TempWorkspace::new("stem-mix-note");
        let svc = ws.service();
        let id = "0123abcd-0000-4000-8000-0000000050a6.wav";
        let song = svc.media().media_path(id);
        std::fs::create_dir_all(song.parent().expect("media")).expect("media");
        write_song(&song, 2);
        let pid = create_sample_project(&svc, "Parts").await;
        let edit = |op: serde_json::Value| edit_call(&svc, json!({ "project": pid, "ops": [op] }));
        let properties =
            json!({ "src": format!("/api/media/{id}"), "stemMix": { "drumsDb": -60 } });
        let made = Box::pin(edit(json!({
            "op": "add_layer", "layerType": "audio", "name": "Song", "properties": properties
        })))
        .await;
        assert!(made.ok, "{}", made.text);
        assert!(
            made.text
                .contains("stemMix: The song was split the rough way"),
            "{}",
            made.text
        );
        for _ in 0..100 {
            if kept(&ws.dir, &song).is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(kept(&ws.dir, &song).is_some(), "split after the edit");
        let quieter =
            json!({ "op": "update_layer", "layer": "Song", "properties": { "volume": 0.5 } });
        let again = Box::pin(edit(quieter)).await;
        assert!(
            again.ok && !again.text.contains("rough"),
            "said once: {}",
            again.text
        );
    }
}
