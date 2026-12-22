//! The folder a check keeps its small pictures of a scene in (`cache/probes`), one file a scene:
//! the newest [`MOST_BYTES`] in all, the oldest file deleted first.

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

use kino_store::MediaLibrary;

/// Bytes of all the files together.
const MOST_BYTES: u64 = 256 << 20;

pub(crate) struct PictureFolder<'a> {
    folder: PathBuf,
    project: &'a str,
    library: &'a MediaLibrary,
}

fn hash_of(value: impl Hash) -> u64 {
    let mut hash = DefaultHasher::new();
    value.hash(&mut hash);
    hash.finish()
}

fn changed_at(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// This build of kino: another one may draw the same scene in another way.
fn build() -> u64 {
    static BUILD: OnceLock<u64> = OnceLock::new();
    *BUILD.get_or_init(|| {
        hash_of(
            std::env::current_exe()
                .ok()
                .and_then(|exe| changed_at(&exe)),
        )
    })
}

impl<'a> PictureFolder<'a> {
    pub(crate) fn new(project: &'a str, library: &'a MediaLibrary) -> Self {
        let root = library.media_root();
        Self {
            folder: root.parent().unwrap_or(root).join("cache").join("probes"),
            project,
            library,
        }
    }

    fn file(&self, scene_id: &str) -> PathBuf {
        let name = hash_of((self.project, scene_id));
        self.folder.join(format!("{name:016x}.bin"))
    }

    fn write(&self, scene_id: &str, pictures: &[u8]) -> std::io::Result<()> {
        fs::create_dir_all(&self.folder)?;
        let file = self.file(scene_id);
        let part = file.with_extension(format!("{}.part", std::process::id()));
        let written = (|| {
            let mut out = fs::File::create(&part)?;
            out.write_all(&build().to_le_bytes())?;
            let mut out = flate2::write::ZlibEncoder::new(out, flate2::Compression::fast());
            out.write_all(pictures)?;
            out.finish()?;
            fs::rename(&part, &file)
        })();
        if written.is_err() {
            let _ = fs::remove_file(&part);
        }
        crate::sound_library::keep_under_limit(&self.folder, &file, MOST_BYTES);
        written
    }
}

impl kino_quality::PictureShelf for PictureFolder<'_> {
    fn load(&self, scene_id: &str) -> Option<Vec<u8>> {
        let mut file = fs::File::open(self.file(scene_id)).ok()?;
        let mut of = [0; 8];
        file.read_exact(&mut of).ok()?;
        if u64::from_le_bytes(of) != build() {
            return None;
        }
        let mut pictures = Vec::new();
        flate2::read::ZlibDecoder::new(file)
            .read_to_end(&mut pictures)
            .ok()?;
        Some(pictures)
    }

    /// Without the file the next check draws again, so a failed write is not an error.
    fn keep(&self, scene_id: &str, pictures: &[u8]) {
        let _ = self.write(scene_id, pictures);
    }

    fn stamp(&self, src: &str) -> u64 {
        let path = kino_store::parse_media_source(src).map(|m| self.library.media_path(&m.id));
        hash_of(path.and_then(|path| changed_at(&path)))
    }
}
