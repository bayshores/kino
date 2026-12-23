//! What a check keeps on disk, so that the next call has it when each call is its own process:
//! its small pictures of a scene (`cache/probes`, one file a scene, the newest [`MOST_BYTES`] in
//! all) and the last full report of a scene (`cache/checks`, the newest [`MOST_REPORT_BYTES`]).
//! The oldest file is deleted first.

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

use kino_quality::CheckReport;
use kino_schema::Document;
use kino_store::MediaLibrary;

/// Bytes of all the files together.
const MOST_BYTES: u64 = 256 << 20;
/// The same for the reports, each some ten kilobytes.
const MOST_REPORT_BYTES: u64 = 4 << 20;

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
}

/// Writes `file` whole or not at all: `stamp`, then `data` made small.
fn write(folder: &Path, file: &Path, stamp: u64, data: &[u8], most: u64) -> std::io::Result<()> {
    fs::create_dir_all(folder)?;
    let part = file.with_extension(format!("{}.part", std::process::id()));
    let written = (|| {
        let mut out = fs::File::create(&part)?;
        out.write_all(&stamp.to_le_bytes())?;
        let mut out = flate2::write::ZlibEncoder::new(out, flate2::Compression::fast());
        out.write_all(data)?;
        out.finish()?;
        fs::rename(&part, file)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&part);
    }
    crate::sound_library::keep_under_limit(folder, file, most);
    written
}

/// What [`write`] put in `file`, when it was written with the same stamp.
fn read(file: &Path, stamp: u64) -> Option<Vec<u8>> {
    let mut file = fs::File::open(file).ok()?;
    let mut of = [0; 8];
    file.read_exact(&mut of).ok()?;
    if u64::from_le_bytes(of) != stamp {
        return None;
    }
    let mut data = Vec::new();
    flate2::read::ZlibDecoder::new(file)
        .read_to_end(&mut data)
        .ok()?;
    Some(data)
}

/// The full check report of one scene on disk: `of` is everything it was made with (the
/// revision, the facts, the rate), and a project put back from a copy can come to the same
/// revision with other layers, so the document itself counts too.
pub(crate) struct ReportFile {
    folder: PathBuf,
    file: PathBuf,
    stamp: u64,
}

impl ReportFile {
    pub(crate) fn new(library: &MediaLibrary, scene: (&str, &str, u64), of: impl Hash) -> Self {
        let root = library.media_root();
        let folder = root.parent().unwrap_or(root).join("cache").join("checks");
        Self {
            file: folder.join(format!("{:016x}.bin", hash_of(scene))),
            folder,
            stamp: hash_of((build(), of)),
        }
    }

    pub(crate) fn load(&self, doc: &Document) -> Option<CheckReport> {
        let kept = read(&self.file, self.stamp)?;
        let (of, report) = serde_json::from_slice::<(u64, CheckReport)>(&kept).ok()?;
        (of == document_hash(doc)).then_some(report)
    }

    /// Without the file the next check runs again, so a failed write is not an error.
    pub(crate) fn keep(&self, doc: &Document, report: &CheckReport) {
        if let Ok(data) = serde_json::to_vec(&(document_hash(doc), report)) {
            let _ = write(
                &self.folder,
                &self.file,
                self.stamp,
                &data,
                MOST_REPORT_BYTES,
            );
        }
    }
}

fn document_hash(doc: &Document) -> u64 {
    hash_of(serde_json::to_vec(doc).unwrap_or_default())
}

impl kino_quality::PictureShelf for PictureFolder<'_> {
    fn load(&self, scene_id: &str) -> Option<Vec<u8>> {
        read(&self.file(scene_id), build())
    }

    /// Without the file the next check draws again, so a failed write is not an error.
    fn keep(&self, scene_id: &str, pictures: &[u8]) {
        let _ = write(
            &self.folder,
            &self.file(scene_id),
            build(),
            pictures,
            MOST_BYTES,
        );
    }

    fn stamp(&self, src: &str) -> u64 {
        let path = kino_store::parse_media_source(src).map(|m| self.library.media_path(&m.id));
        hash_of(path.and_then(|path| changed_at(&path)))
    }
}
