//! Workspace piece library (`<dataRoot>/pieces/`) and strict `.kinopiece` ZIP export/import,
//! ported 1:1 from `backend/pieces.mjs`, `backend/piece-file.mjs`, and `engine/piece.js`.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use chrono::Utc;
use kino_schema::{
    MAX_UPLOAD_BYTES, PIECE_DESCRIPTION_MAX, PIECE_FORMAT, PIECE_MAX_MEDIA, PIECE_NAME_MAX,
    PIECE_VERSION, Piece, PieceCanvas, PieceKind, PieceMedia, parse_piece_value,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::atomic::{FILE_MODE, ensure_private_dir, write_atomic};
use crate::error::{StoreError, StoreResult};
use crate::media::{MediaLibrary, MediaProjectRef, MediaRecord, is_valid_media_id};

/// Checks one media file of an imported piece (its id, type and bytes) before anything is
/// written: the facts for its record, or the sentence that refuses the piece.
pub type PieceMediaCheck<'a> =
    &'a (dyn Fn(&str, &str, &[u8]) -> Result<BTreeMap<String, Value>, String> + Send + Sync);

/// Strict archive limits for `.kinopiece` imports (`backend/piece-file.mjs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PieceFileLimits {
    pub max_entries: usize,
    pub max_media_files: usize,
    pub max_media_bytes: u64,
    pub max_json_bytes: u64,
    pub max_total_bytes: u64,
}

impl Default for PieceFileLimits {
    fn default() -> Self {
        Self {
            max_entries: 500,
            max_media_files: PIECE_MAX_MEDIA,         // 400
            max_media_bytes: MAX_UPLOAD_BYTES as u64, // 100 MiB
            max_json_bytes: 8 * 1024 * 1024,          // 8 MiB
            max_total_bytes: 400 * 1024 * 1024,       // 400 MiB
        }
    }
}

/// Stored workspace piece record (`<pieces>/<uuid>.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredPiece {
    pub id: String,
    pub saved_at: String,
    #[serde(flatten)]
    pub piece: Piece,
}

/// Input to save a new piece in the workspace.
#[derive(Debug, Clone)]
pub struct SavePieceInput {
    pub name: String,
    pub description: String,
    pub kind: PieceKind,
    pub envelope: Value,
    pub canvas: PieceCanvas,
    pub length: f64,
    pub layer_names: Vec<String>,
    pub layer_count: usize,
    pub media: Vec<PieceMedia>,
    pub replace: bool,
}

/// Summary returned by [`PieceStore::export_to`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportPieceResult {
    pub piece: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub media: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
}

/// Summary returned by [`PieceStore::import_from`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportPieceResult {
    pub piece: String,
    pub id: String,
    pub media: usize,
    pub line: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PieceFileManifestEntry {
    id: String,
    name: String,
    mime: String,
}

/// One-line summary of a piece matching `engine/piece.js pieceLine`.
pub fn piece_line(piece: &Piece) -> String {
    let fonts = piece
        .media
        .iter()
        .filter(|m| m.media_type == "font")
        .count();
    let files = piece.media.len().saturating_sub(fonts);
    let tail = format!(
        "{}x{}, {}s, {} layer{}, needs {} font{} and {} media",
        piece.canvas.width,
        piece.canvas.height,
        piece.length,
        piece.layer_count,
        if piece.layer_count == 1 { "" } else { "s" },
        fonts,
        if fonts == 1 { "" } else { "s" },
        files
    );
    let holds = match piece.kind {
        PieceKind::Scene => "scene".to_string(),
        PieceKind::Layers => format!("layers {}", piece.layer_names.join(", ")),
    };
    let head = format!("{} ({holds})", piece.name);
    let room = 118usize.saturating_sub(tail.len() + 2);
    if head.len() > room {
        let keep = room.saturating_sub(3).max(8);
        let prefix: String = head.chars().take(keep).collect();
        format!("{prefix}...: {tail}")
    } else {
        format!("{head}: {tail}")
    }
}

fn clean_piece_name(name: &str) -> StoreResult<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > PIECE_NAME_MAX {
        return Err(StoreError::piece(format!(
            "A piece needs a name of 1 to {PIECE_NAME_MAX} characters."
        )));
    }
    Ok(trimmed.to_string())
}

fn is_piece_json_filename(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".json") else {
        return false;
    };
    !stem.is_empty()
        && stem
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b'-'))
}

fn is_safe_archive_entry_name(name: &str) -> StoreResult<()> {
    if name.is_empty()
        || name.starts_with('/')
        || name.contains('\\')
        || name.contains(':')
        || name
            .chars()
            .any(|c| (c as u32) <= 0x1F || (c as u32) == 0x7F)
        || name
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        let display: String = name
            .chars()
            .map(|c| if (' '..='~').contains(&c) { c } else { '?' })
            .take(60)
            .collect();
        return Err(StoreError::piece(format!(
            "This is not a usable piece file: the entry \"{display}\" has an unsafe path (absolute, parent folder or odd characters)."
        )));
    }
    if name == "piece.json" {
        return Ok(());
    }
    if let Some(media_id) = name.strip_prefix("media/")
        && is_valid_media_id(media_id)
    {
        return Ok(());
    }
    let display: String = name.chars().take(60).collect();
    Err(StoreError::piece(format!(
        "This is not a usable piece file: the entry \"{display}\" is not allowed: a piece file holds piece.json and media/<file> only."
    )))
}

fn read_capped<R: Read>(mut reader: R, cap: u64, entry_name: &str) -> StoreResult<Vec<u8>> {
    let mut buf = Vec::new();
    let mut limited = reader.by_ref().take(cap.saturating_add(1));
    limited.read_to_end(&mut buf).map_err(|err| {
        StoreError::piece(format!(
            "This is not a usable piece file: could not read \"{entry_name}\": {err}"
        ))
    })?;
    if buf.len() as u64 > cap {
        return Err(StoreError::piece(format!(
            "This is not a usable piece file: the entry \"{entry_name}\" exceeds the limit of {cap} bytes."
        )));
    }
    Ok(buf)
}

fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let n = a.len();
    let m = b.len();
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate().take(n + 1) {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate().take(m + 1) {
        *cell = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut val = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                val = val.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = val;
        }
    }
    d[n][m]
}

fn closest_names(word: &str, choices: &[String], count: usize) -> Vec<String> {
    let lower = word.to_ascii_lowercase();
    let mut unique: Vec<String> = choices
        .iter()
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    unique.sort_by(|a, b| {
        let sa = damerau_levenshtein(&lower, &a.to_ascii_lowercase());
        let sb = damerau_levenshtein(&lower, &b.to_ascii_lowercase());
        sa.cmp(&sb).then_with(|| a.cmp(b))
    });
    unique.truncate(count);
    unique
}

/// Workspace piece manager (`<dataRoot>/pieces/`) with `.kinopiece` ZIP export/import.
#[derive(Debug, Clone)]
pub struct PieceStore {
    directory: PathBuf,
    media_root: PathBuf,
    limits: PieceFileLimits,
}

impl PieceStore {
    pub fn new(directory: impl Into<PathBuf>, media_root: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
            media_root: media_root.into(),
            limits: PieceFileLimits::default(),
        }
    }

    pub fn with_limits(mut self, limits: PieceFileLimits) -> Self {
        self.limits = limits;
        self
    }

    fn file_of(&self, id: &str) -> PathBuf {
        let base = Path::new(id)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("piece");
        self.directory.join(format!("{base}.json"))
    }

    fn write_piece(&self, piece: &StoredPiece) -> StoreResult<()> {
        ensure_private_dir(&self.directory)?;
        let target = self.file_of(&piece.id);
        let bytes = serde_json::to_vec(piece)?;
        write_atomic(&target, &bytes)?;
        Ok(())
    }

    /// List all saved pieces sorted alphabetically by name. Corrupted files are skipped.
    pub fn list(&self) -> StoreResult<Vec<StoredPiece>> {
        let entries = match fs::read_dir(&self.directory) {
            Ok(rd) => rd,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        let mut pieces = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !is_piece_json_filename(name_str) {
                continue;
            }
            let Ok(text) = fs::read_to_string(entry.path()) else {
                continue;
            };
            if let Ok(piece) = serde_json::from_str::<StoredPiece>(&text) {
                pieces.push(piece);
            }
        }
        pieces.sort_by(|a, b| a.piece.name.cmp(&b.piece.name));
        Ok(pieces)
    }

    /// Find a piece by ID or case-insensitive exact name.
    pub fn find(&self, reference: &str) -> StoreResult<StoredPiece> {
        let pieces = self.list()?;
        if let Some(by_id) = pieces.iter().find(|p| p.id == reference) {
            return Ok(by_id.clone());
        }
        let lower = reference.to_ascii_lowercase();
        let matches: Vec<&StoredPiece> = pieces
            .iter()
            .filter(|p| p.piece.name.to_ascii_lowercase() == lower)
            .collect();
        if matches.len() == 1 {
            return Ok(matches[0].clone());
        }
        if !matches.is_empty() {
            return Err(StoreError::piece(format!(
                "Several pieces are named \"{reference}\"; use an id from list."
            )));
        }
        if pieces.is_empty() {
            return Err(StoreError::coded(
                "ERR_PIECE_NOT_FOUND",
                404,
                format!("No piece \"{reference}\": none are saved yet."),
            ));
        }
        let names: Vec<String> = pieces.iter().map(|p| p.piece.name.clone()).collect();
        let near = closest_names(reference, &names, 3);
        let hint = if near.is_empty() {
            String::new()
        } else {
            let quoted: Vec<String> = near.iter().map(|n| format!("\"{n}\"")).collect();
            format!("Did you mean {}? ", quoted.join(" or "))
        };
        let sample: Vec<&str> = names.iter().take(12).map(String::as_str).collect();
        Err(StoreError::coded(
            "ERR_PIECE_NOT_FOUND",
            404,
            format!(
                "No piece \"{reference}\". {hint}Saved pieces: {}.",
                sample.join(", ")
            ),
        ))
    }

    fn taken(&self, name: &str, except_id: Option<&str>) -> StoreResult<Option<StoredPiece>> {
        let lower = name.to_ascii_lowercase();
        Ok(self.list()?.into_iter().find(|p| {
            except_id.is_none_or(|ex| p.id != ex) && p.piece.name.to_ascii_lowercase() == lower
        }))
    }

    fn store_piece(&self, piece: Piece, replace: bool) -> StoreResult<StoredPiece> {
        let same = self.taken(&piece.name, None)?;
        if same.is_some() && !replace {
            return Err(StoreError::coded(
                "ERR_PIECE_EXISTS",
                409,
                format!(
                    "A piece named \"{}\" already exists. Pick another name, or send replace:true to overwrite it.",
                    piece.name
                ),
            ));
        }
        let stored = StoredPiece {
            id: same.map_or_else(|| Uuid::new_v4().to_string(), |s| s.id),
            saved_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            piece,
        };
        self.write_piece(&stored)?;
        Ok(stored)
    }

    /// Validate and save a new piece in `<pieces>/<uuid>.json`.
    pub fn save(&self, input: SavePieceInput) -> StoreResult<StoredPiece> {
        let name = clean_piece_name(&input.name)?;
        let description: String = input
            .description
            .chars()
            .take(PIECE_DESCRIPTION_MAX)
            .collect();
        let raw_piece = Piece {
            format: PIECE_FORMAT.to_string(),
            version: PIECE_VERSION,
            name,
            description,
            kind: input.kind,
            envelope: input.envelope,
            canvas: input.canvas,
            length: input.length,
            layer_names: input.layer_names.into_iter().take(12).collect(),
            layer_count: input.layer_count,
            media: input.media.into_iter().take(PIECE_MAX_MEDIA).collect(),
            extra: BTreeMap::new(),
        };
        let checked = parse_piece_value(&serde_json::to_value(&raw_piece)?)?;
        self.store_piece(checked, input.replace)
    }

    /// Rename an existing piece.
    pub fn rename(&self, reference: &str, new_name: &str) -> StoreResult<StoredPiece> {
        let mut piece = self.find(reference)?;
        let next = clean_piece_name(new_name)?;
        if self.taken(&next, Some(&piece.id))?.is_some() {
            return Err(StoreError::coded(
                "ERR_PIECE_EXISTS",
                409,
                format!("A piece named \"{next}\" already exists. Pick another name."),
            ));
        }
        piece.piece.name = next;
        self.write_piece(&piece)?;
        Ok(piece)
    }

    /// Delete a piece from `<pieces>/`.
    pub fn delete(&self, reference: &str) -> StoreResult<StoredPiece> {
        let piece = self.find(reference)?;
        let _ = fs::remove_file(self.file_of(&piece.id));
        Ok(piece)
    }

    /// Pseudo-project media references (`piece:<id>`) used by `release_project_media` so deleting
    /// a project keeps media files still needed by any saved piece.
    pub fn media_references(&self) -> StoreResult<Vec<MediaProjectRef>> {
        Ok(self
            .list()?
            .into_iter()
            .map(|p| MediaProjectRef {
                id: format!("piece:{}", p.id),
                media_ids: p.piece.media.into_iter().map(|m| m.id).collect(),
            })
            .collect())
    }

    /// Export a saved piece and its referenced media into a new `.kinopiece` ZIP archive.
    /// Fails if `out` already exists (never overwrites silently).
    pub fn export_to(&self, reference: &str, out: &Path) -> StoreResult<ExportPieceResult> {
        let stored = self.find(reference)?;
        if out.exists() {
            return Err(StoreError::coded(
                "ERR_FILE_EXISTS",
                409,
                format!("{} already exists; pick another out path.", out.display()),
            ));
        }
        if let Some(parent) = out.parent() {
            ensure_private_dir(parent)?;
        }

        let mut manifest_files: Vec<PieceFileManifestEntry> = Vec::new();
        let mut media_paths: Vec<(String, PathBuf)> = Vec::new();
        let mut missing: Vec<String> = Vec::new();

        for item in &stored.piece.media {
            if !is_valid_media_id(&item.id) {
                missing.push(item.name.clone());
                continue;
            }
            let rec_path = self.media_root.join(format!("{}.json", item.id));
            let bin_path = self.media_root.join(&item.id);
            let Ok(rec_text) = fs::read_to_string(&rec_path) else {
                missing.push(item.name.clone());
                continue;
            };
            let Ok(record) = serde_json::from_str::<MediaRecord>(&rec_text) else {
                missing.push(item.name.clone());
                continue;
            };
            if !bin_path.is_file() {
                missing.push(item.name.clone());
                continue;
            }
            let mime = record
                .mime
                .or_else(|| item.mime.clone())
                .unwrap_or_else(|| "application/octet-stream".to_string());
            let name = record
                .name
                .unwrap_or_else(|| item.name.clone())
                .chars()
                .take(200)
                .collect();
            manifest_files.push(PieceFileManifestEntry {
                id: item.id.clone(),
                name,
                mime,
            });
            media_paths.push((format!("media/{}", item.id), bin_path));
        }

        let mut piece_json_val = serde_json::to_value(&stored.piece)?;
        if let Some(obj) = piece_json_val.as_object_mut() {
            obj.insert("files".to_string(), serde_json::to_value(&manifest_files)?);
        }
        let piece_json_bytes = serde_json::to_vec(&piece_json_val)?;

        // Write exclusively (`create_new(true)`, `0o600`) so two concurrent exports cannot clobber.
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(FILE_MODE)
            .open(out)
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::AlreadyExists {
                    StoreError::coded(
                        "ERR_FILE_EXISTS",
                        409,
                        format!("{} already exists; pick another out path.", out.display()),
                    )
                } else {
                    StoreError::Io(err)
                }
            })?;

        let write_result = (|| -> StoreResult<()> {
            let mut zip = ZipWriter::new(file);
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            zip.start_file("piece.json", options)
                .map_err(|e| StoreError::piece(format!("Could not write piece.json: {e}")))?;
            zip.write_all(&piece_json_bytes)?;

            for (entry_name, src_path) in &media_paths {
                zip.start_file(entry_name, options)
                    .map_err(|e| StoreError::piece(format!("Could not write {entry_name}: {e}")))?;
                let bytes = fs::read(src_path)?;
                zip.write_all(&bytes)?;
            }

            let finished = zip
                .finish()
                .map_err(|e| StoreError::piece(format!("Could not finish piece archive: {e}")))?;
            finished.sync_all()?;
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_file(out);
            return Err(err);
        }

        let bytes = fs::metadata(out)?.len();
        Ok(ExportPieceResult {
            piece: stored.piece.name,
            path: out.to_path_buf(),
            bytes,
            media: manifest_files.len(),
            missing,
        })
    }

    /// Strictly validate and import a `.kinopiece` ZIP archive (`piece.json` + `media/<id>`).
    /// Enforces entry limits, max 400 media files, no symlinks, no path traversal, no encryption,
    /// and strict stored/deflate size caps before writing anything to disk.
    pub async fn import_from(
        &self,
        zip_path: &Path,
        replace: bool,
        media: Option<&MediaLibrary>,
    ) -> StoreResult<ImportPieceResult> {
        self.import_checked(zip_path, replace, media, None).await
    }

    /// [`Self::import_from`] with `check` run on each media file the piece holds before anything
    /// is written (`importPieceMedia`'s validateUploadBytes): a .glb model or .riv file is checked
    /// as a direct import is, its facts go on its record, and a refusal stops the whole import.
    pub async fn import_checked(
        &self,
        zip_path: &Path,
        replace: bool,
        media: Option<&MediaLibrary>,
        check: Option<PieceMediaCheck<'_>>,
    ) -> StoreResult<ImportPieceResult> {
        let meta = fs::metadata(zip_path).map_err(|_| {
            StoreError::piece("This is not a usable piece file: the file was not found.")
        })?;
        if !meta.is_file() {
            return Err(StoreError::piece(
                "This is not a usable piece file: it is not a regular file.",
            ));
        }

        let file = File::open(zip_path)?;
        let mut archive = ZipArchive::new(file).map_err(|_| {
            StoreError::piece("This is not a usable piece file: it is not a zip file.")
        })?;

        let entry_count = archive.len();
        if entry_count > self.limits.max_entries {
            return Err(StoreError::piece(format!(
                "This is not a usable piece file: it holds {entry_count} entries; at most {} are accepted.",
                self.limits.max_entries
            )));
        }

        // First pass: validate EVERY entry header before extracting any bytes.
        let mut seen_names = HashSet::with_capacity(entry_count);
        let mut media_indices = Vec::new();
        let mut piece_json_index = None;
        let mut declared_total: u64 = 0;

        for idx in 0..entry_count {
            let entry = archive.by_index_raw(idx).map_err(|_| {
                StoreError::piece("This is not a usable piece file: its directory is damaged.")
            })?;
            let name = entry.name().to_string();
            is_safe_archive_entry_name(&name)?;
            if !seen_names.insert(name.clone()) {
                return Err(StoreError::piece(format!(
                    "This is not a usable piece file: the entry \"{name}\" appears twice."
                )));
            }
            if entry.encrypted() {
                return Err(StoreError::piece(
                    "This is not a usable piece file: encrypted entries are not accepted.",
                ));
            }
            if let Some(mode) = entry.unix_mode()
                && (mode & 0o170000) == 0o120000
            {
                return Err(StoreError::piece(format!(
                    "This is not a usable piece file: the entry \"{name}\" is a link, which is not accepted."
                )));
            }
            if !matches!(
                entry.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            ) {
                return Err(StoreError::piece(
                    "This is not a usable piece file: unsupported compression method.",
                ));
            }

            let cap = if name == "piece.json" {
                self.limits.max_json_bytes
            } else {
                self.limits.max_media_bytes
            };
            let declared_size = entry.size();
            if declared_size > cap {
                return Err(StoreError::piece(format!(
                    "This is not a usable piece file: the entry \"{name}\" is {declared_size} bytes; the limit for it is {cap}."
                )));
            }
            declared_total = declared_total.saturating_add(declared_size);
            if declared_total > self.limits.max_total_bytes {
                return Err(StoreError::piece(format!(
                    "This is not a usable piece file: it unpacks to more than {} bytes.",
                    self.limits.max_total_bytes
                )));
            }

            if name == "piece.json" {
                piece_json_index = Some(idx);
            } else {
                media_indices.push((idx, name));
            }
        }

        if media_indices.len() > self.limits.max_media_files {
            return Err(StoreError::piece(format!(
                "This is not a usable piece file: it holds {} media files; at most {} are accepted.",
                media_indices.len(),
                self.limits.max_media_files
            )));
        }

        let Some(pj_idx) = piece_json_index else {
            return Err(StoreError::piece(
                "This is not a usable piece file: it has no piece.json.",
            ));
        };

        // Read and validate piece.json with strict byte cap (protects against deflate bombs).
        let piece_json_bytes = {
            let entry = archive.by_index(pj_idx).map_err(|_| {
                StoreError::piece("This is not a usable piece file: piece.json is damaged.")
            })?;
            read_capped(entry, self.limits.max_json_bytes, "piece.json")?
        };
        let mut actual_total: u64 = piece_json_bytes.len() as u64;

        let raw_json: Value = serde_json::from_slice(&piece_json_bytes).map_err(|_| {
            StoreError::piece("This is not a usable piece file: piece.json is not valid JSON.")
        })?;

        let declared_files: Vec<PieceFileManifestEntry> = match raw_json.get("files") {
            Some(Value::Array(arr)) => {
                if arr.len() > self.limits.max_media_files {
                    return Err(StoreError::piece(format!(
                        "This is not a usable piece file: it lists {} media files; at most {} are accepted.",
                        arr.len(),
                        self.limits.max_media_files
                    )));
                }
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    if let Ok(entry) =
                        serde_json::from_value::<PieceFileManifestEntry>(item.clone())
                    {
                        out.push(entry);
                    }
                }
                out
            }
            _ => Vec::new(),
        };

        // Validate piece schema without `files` extra clutter.
        let mut piece_for_parse = raw_json.clone();
        if let Some(obj) = piece_for_parse.as_object_mut() {
            obj.remove("files");
        }
        let parsed_piece = parse_piece_value(&piece_for_parse)?;

        // Check name collision BEFORE writing any media files.
        if self.taken(&parsed_piece.name, None)?.is_some() && !replace {
            return Err(StoreError::coded(
                "ERR_PIECE_EXISTS",
                409,
                format!(
                    "A piece named \"{}\" already exists. Rename it first, or send replace:true to overwrite it.",
                    parsed_piece.name
                ),
            ));
        }

        // Read all media entries with strict actual-size caps (defends against zip bombs).
        struct IncomingMedia {
            id: String,
            name: String,
            mime: String,
            bytes: Vec<u8>,
            already_exists: bool,
            extra: BTreeMap<String, Value>,
        }

        let mut incoming: Vec<IncomingMedia> = Vec::with_capacity(media_indices.len());
        for (idx, entry_name) in media_indices {
            let id = entry_name
                .strip_prefix("media/")
                .expect("validated media prefix")
                .to_string();
            let info = declared_files.iter().find(|f| f.id == id).ok_or_else(|| {
                StoreError::piece(format!(
                    "This is not a usable piece file: it holds media/{id}, which piece.json does not list."
                ))
            })?;

            let remaining_budget = self.limits.max_total_bytes.saturating_sub(actual_total);
            let effective_cap = self.limits.max_media_bytes.min(remaining_budget);
            let entry = archive.by_index(idx).map_err(|_| {
                StoreError::piece(format!(
                    "This is not a usable piece file: the entry \"{entry_name}\" is damaged."
                ))
            })?;
            let bytes = read_capped(entry, effective_cap, &entry_name)?;
            actual_total = actual_total.saturating_add(bytes.len() as u64);
            if actual_total > self.limits.max_total_bytes {
                return Err(StoreError::piece(format!(
                    "This is not a usable piece file: it unpacks to more than {} bytes.",
                    self.limits.max_total_bytes
                )));
            }

            let extra = match check {
                Some(check) => check(&id, &info.mime, &bytes).map_err(StoreError::piece)?,
                None => BTreeMap::new(),
            };
            let target = self.media_root.join(&id);
            let already_exists = match fs::read(&target) {
                Ok(existing) => {
                    if existing != bytes {
                        return Err(StoreError::piece(format!(
                            "The piece file's media/{id} clashes with a different file of the same name already in the library, so it was not imported."
                        )));
                    }
                    true
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
                Err(err) => return Err(err.into()),
            };

            incoming.push(IncomingMedia {
                id,
                name: info.name.chars().take(200).collect(),
                mime: info.mime.clone(),
                bytes,
                already_exists,
                extra,
            });
        }

        // Write new media files with rollback on any error.
        ensure_private_dir(&self.media_root)?;
        let mut written_ids = Vec::new();
        let write_media_res: StoreResult<()> = async {
            for item in &incoming {
                if item.already_exists {
                    continue;
                }
                let target = self.media_root.join(&item.id);
                let mut f = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(FILE_MODE)
                    .open(&target)?;
                f.write_all(&item.bytes)?;
                f.sync_all()?;
                written_ids.push(item.id.clone());

                let record = MediaRecord {
                    id: item.id.clone(),
                    src: Some(format!("/api/media/{}", item.id)),
                    name: Some(item.name.clone()),
                    mime: Some(item.mime.clone()),
                    size: Some(item.bytes.len() as u64),
                    project_id: None,
                    used_in_projects: None,
                    extra: item.extra.clone(),
                };
                if let Some(lib) = media {
                    lib.write_record(&item.id, &record).await?;
                } else {
                    let rec_bytes = serde_json::to_vec(&record)?;
                    write_atomic(
                        &self.media_root.join(format!("{}.json", item.id)),
                        &rec_bytes,
                    )?;
                }
            }
            Ok(())
        }
        .await;

        if let Err(err) = write_media_res {
            for id in written_ids {
                let _ = fs::remove_file(self.media_root.join(&id));
                let _ = fs::remove_file(self.media_root.join(format!("{id}.json")));
            }
            return Err(err);
        }

        let saved = self.store_piece(parsed_piece, replace)?;
        Ok(ImportPieceResult {
            piece: saved.piece.name.clone(),
            id: saved.id,
            media: incoming.len(),
            line: piece_line(&saved.piece),
        })
    }
}
