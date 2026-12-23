//! The stage's desk: the real things the agent opens while it works and the video has no picture
//! yet. The person's note comes first; each file, picture, song, reference, command or search
//! the agent touches lands on top, newest last, at most `DESK_MAX`. `desk_view` draws them.
//!
//! The bridge thread builds the list on each sync. File previews are read here, at most 2 KB
//! each, kept by path, size and modified time (`FILE_CACHE_ENTRIES`, oldest out). kino never
//! reads inside a macOS-guarded folder (Downloads, Music, cloud folders...) or a file that looks
//! like it holds secrets: those show their name only, so the desk itself never makes macOS ask.

use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

/// Most things on the desk at once.
pub const DESK_MAX: usize = 6;
/// Lines and bytes of a file the desk shows.
const FILE_LINES: usize = 14;
const FILE_BYTES: u64 = 2048;
/// Longest line kept from a file, in characters.
const LINE_CHARS: usize = 120;
/// File previews kept at once.
const FILE_CACHE_ENTRIES: usize = 32;
/// Largest picture the desk opens.
const PICTURE_MAX_BYTES: u64 = 25 * 1024 * 1024;
/// First-seen times kept for things without a time of their own (cleared when full).
const SEEN_ENTRIES: usize = 64;

/// One thing on the desk, with a key that stays the same while it moves back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeskEntry {
    pub key: String,
    pub item: DeskItem,
}

/// What a desk entry shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DeskItem {
    /// The person's note that started this turn.
    Brief { text: String },
    /// The first lines of a text file the agent opened; no lines for a file kino did not read.
    FileText { name: String, lines: Vec<String> },
    /// A picture the agent opened or brought in, from a file on this Mac.
    Picture { name: String, path: String },
    /// A sound brought into the video; `src` asks for its waveform, `peaks` draw it (0..1).
    Sound {
        name: String,
        src: String,
        peaks: Vec<f32>,
    },
    /// A saved reference edit, as its frame strip.
    Reference { title: String, strip: String },
    /// A command, search or kino call: the agent's sentence and what it ran.
    Words { said: String, target: String },
    /// A call that reaches macOS-guarded places, and whether it still runs.
    Access {
        places: Vec<String>,
        said: String,
        running: bool,
    },
}

/// The desk in order: the brief first, then real artifacts and recent words by time, newest last.
/// Rapid command/tool bursts (`Words`) never evict real files, pictures, songs, or references
/// already laid out on the light table.
pub fn arrange(brief: Option<DeskEntry>, mut moments: Vec<(i64, DeskEntry)>) -> Vec<DeskEntry> {
    moments.sort_by_key(|(at, _)| *at);

    // Keep distinct real artifacts per kind (newest kept) so 20+ rapid tool calls never wipe
    // opened pictures, code sheets, waveforms, or saved reference strips off the light table.
    const MAX_FILES: usize = 2;
    const MAX_PICTURES: usize = 3;
    const MAX_SOUNDS: usize = 2;
    const MAX_REFS: usize = 4;
    const MAX_WORDS_WITH_MEDIA: usize = 3;

    let mut has_rich_material = false;
    let mut keep_flags = vec![false; moments.len()];
    let mut seen_files: Vec<String> = Vec::new();
    let mut seen_pics: Vec<String> = Vec::new();
    let mut seen_sounds: Vec<String> = Vec::new();
    let mut seen_refs: Vec<String> = Vec::new();
    let mut access_kept = 0usize;
    let mut words_indices: Vec<usize> = Vec::new();

    for (idx, (_, entry)) in moments.iter().enumerate().rev() {
        match &entry.item {
            DeskItem::FileText { name, .. } => {
                has_rich_material = true;
                if seen_files.len() < MAX_FILES && !seen_files.iter().any(|n| n == name) {
                    seen_files.push(name.clone());
                    keep_flags[idx] = true;
                }
            }
            DeskItem::Picture { path, .. } => {
                has_rich_material = true;
                if seen_pics.len() < MAX_PICTURES && !seen_pics.iter().any(|p| p == path) {
                    seen_pics.push(path.clone());
                    keep_flags[idx] = true;
                }
            }
            DeskItem::Sound { src, name, .. } => {
                has_rich_material = true;
                let id = if src.is_empty() { name } else { src };
                if seen_sounds.len() < MAX_SOUNDS && !seen_sounds.iter().any(|s| s == id) {
                    seen_sounds.push(id.clone());
                    keep_flags[idx] = true;
                }
            }
            DeskItem::Reference { strip, .. } => {
                has_rich_material = true;
                if seen_refs.len() < MAX_REFS && !seen_refs.iter().any(|s| s == strip) {
                    seen_refs.push(strip.clone());
                    keep_flags[idx] = true;
                }
            }
            DeskItem::Access { running, .. } => {
                if *running || access_kept == 0 {
                    access_kept += 1;
                    keep_flags[idx] = true;
                }
            }
            DeskItem::Words { .. } => {
                words_indices.push(idx);
            }
            DeskItem::Brief { .. } => {
                keep_flags[idx] = true;
            }
        }
    }

    if !has_rich_material {
        let mut desk: Vec<DeskEntry> = brief.into_iter().collect();
        desk.extend(moments.into_iter().map(|(_, entry)| entry));
        let extra = desk.len().saturating_sub(DESK_MAX);
        desk.drain(..extra);
        return desk;
    }

    for &idx in words_indices.iter().take(MAX_WORDS_WITH_MEDIA) {
        keep_flags[idx] = true;
    }

    let mut desk: Vec<DeskEntry> = brief.into_iter().collect();
    for ((_, entry), keep) in moments.into_iter().zip(keep_flags) {
        if keep {
            desk.push(entry);
        }
    }
    desk
}

/// The entry for one provider tool call: guarded places first (while it runs, the person sees
/// why macOS may ask), then a file or picture it opened, else its sentence and target.
/// `words` names the tool in plain words ("Reading a file"); `None` skips a call that says
/// nothing.
pub fn tool_entry(
    key: String,
    words: &str,
    said: &str,
    target: &str,
    running: bool,
    files: &mut FileCache,
) -> Option<DeskEntry> {
    let places = kino_agent::tool_target::protected_places(target);
    let said_or_words = if said.trim().is_empty() { words } else { said };
    let item = if !places.is_empty() {
        DeskItem::Access {
            places: places.iter().map(|p| (*p).to_string()).collect(),
            said: said_or_words.to_string(),
            running,
        }
    } else if opens_a_file(words) && is_absolute_path(target) {
        let path = Path::new(target.trim());
        let name = file_name(path);
        if is_picture(path) && picture_fits(path) {
            DeskItem::Picture {
                name,
                path: target.trim().to_string(),
            }
        } else {
            DeskItem::FileText {
                name,
                lines: files.lines(path).unwrap_or_default(),
            }
        }
    } else if said.trim().is_empty() && target.trim().is_empty() {
        return None;
    } else {
        DeskItem::Words {
            said: said_or_words.to_string(),
            target: target.to_string(),
        }
    };
    Some(DeskEntry { key, item })
}

/// Whether plain tool words name a call that opens or writes one file.
fn opens_a_file(words: &str) -> bool {
    matches!(words, "Reading a file" | "Writing a file")
}

fn is_absolute_path(target: &str) -> bool {
    let t = target.trim();
    t.starts_with('/') && !t.contains('\n') && !t.contains(" && ") && !t.contains(" | ")
}

/// The last part of a path, or the whole path when it has none.
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn is_picture(path: &Path) -> bool {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif")
}

fn picture_fits(path: &Path) -> bool {
    let text = path.to_string_lossy();
    kino_agent::tool_target::protected_places(&text).is_empty()
        && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= PICTURE_MAX_BYTES)
}

/// Whether a path looks like it holds keys, passwords or tokens, or sits in a folder that does.
pub fn looks_secret(path: &Path) -> bool {
    let name = file_name(path).to_ascii_lowercase();
    let secret_name = name.starts_with(".env")
        || name.starts_with("id_")
        || [
            ".pem",
            ".key",
            ".p12",
            ".pfx",
            ".keychain",
            ".keychain-db",
            ".kdbx",
        ]
        .iter()
        .any(|ext| name.ends_with(ext))
        || [
            "secret",
            "token",
            "credential",
            "password",
            "apikey",
            "api_key",
            ".netrc",
            ".npmrc",
            ".pypirc",
        ]
        .iter()
        .any(|word| name.contains(word));
    let secret_folder = path.components().any(|part| {
        let part = part.as_os_str().to_string_lossy().to_ascii_lowercase();
        matches!(
            part.as_str(),
            ".ssh" | ".aws" | ".gnupg" | ".docker" | ".kube" | "keychains" | ".config"
        )
    });
    secret_name || secret_folder
}

/// File previews kept by path, size and modified time.
#[derive(Default)]
pub struct FileCache {
    files: VecDeque<CachedFile>,
}

struct CachedFile {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    lines: Option<Vec<String>>,
}

impl FileCache {
    /// The first lines of a text file, read once per size and modified time. `None` for a
    /// missing, binary, secret-looking or macOS-guarded file.
    pub fn lines(&mut self, path: &Path) -> Option<Vec<String>> {
        if looks_secret(path)
            || !kino_agent::tool_target::protected_places(&path.to_string_lossy()).is_empty()
        {
            return None;
        }
        let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
        let (len, modified) = (meta.len(), meta.modified().ok());
        if let Some(kept) = self
            .files
            .iter()
            .find(|f| f.path == path && f.len == len && f.modified == modified)
        {
            return kept.lines.clone();
        }
        let lines = read_preview(path);
        self.files.retain(|f| f.path != path);
        self.files.push_back(CachedFile {
            path: path.to_path_buf(),
            len,
            modified,
            lines: lines.clone(),
        });
        while self.files.len() > FILE_CACHE_ENTRIES {
            self.files.pop_front();
        }
        lines
    }
}

/// The first `FILE_LINES` lines of the first 2 KB, tabs as spaces; `None` for binary bytes.
fn read_preview(path: &Path) -> Option<Vec<String>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(FILE_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.contains(&0) {
        return None;
    }
    let text = String::from_utf8_lossy(&bytes);
    if text.chars().filter(|c| *c == '\u{fffd}').count() > 4 {
        return None;
    }
    Some(
        text.lines()
            .take(FILE_LINES)
            .map(|line| {
                let line = line.replace('\t', "    ");
                line.trim_end().chars().take(LINE_CHARS).collect()
            })
            .collect(),
    )
}

/// Bars in a song's wave on the desk.
pub const WAVE_BARS: usize = 120;

/// A song's peaks as `bars` loudness values (0..1), each the loudest peak in its share, scaled so
/// the loudest bar is 1.
pub fn wave_bars(peaks: &[f32], bars: usize) -> Vec<f32> {
    if peaks.is_empty() || bars == 0 {
        return Vec::new();
    }
    let mut wave: Vec<f32> = (0..bars)
        .map(|i| {
            let from = i * peaks.len() / bars;
            let to = ((i + 1) * peaks.len() / bars)
                .max(from + 1)
                .min(peaks.len());
            peaks[from.min(peaks.len() - 1)..to]
                .iter()
                .fold(0.0_f32, |m, p| m.max(p.abs()))
        })
        .collect();
    let loudest = wave.iter().fold(0.0_f32, |m, v| m.max(*v));
    if loudest > 0.0 {
        wave.iter_mut().for_each(|v| *v /= loudest);
    }
    wave
}

/// When the bridge first saw a thing that has no time of its own (a song, a reference).
#[derive(Default)]
pub struct SeenClock {
    seen: HashMap<String, i64>,
}

impl SeenClock {
    pub fn at(&mut self, key: &str, now_ms: i64) -> i64 {
        if self.seen.len() >= SEEN_ENTRIES && !self.seen.contains_key(key) {
            self.seen.clear();
        }
        *self.seen.entry(key.to_string()).or_insert(now_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(key: &str) -> DeskEntry {
        DeskEntry {
            key: key.to_string(),
            item: DeskItem::Words {
                said: key.to_string(),
                target: String::new(),
            },
        }
    }

    #[test]
    fn desk_keeps_brief_first_newest_last_and_never_reads_secrets() {
        let brief = DeskEntry {
            key: "brief".to_string(),
            item: DeskItem::Brief {
                text: "make me a trailer".to_string(),
            },
        };
        let desk = arrange(
            Some(brief.clone()),
            vec![(30, words("c")), (10, words("a"))],
        );
        let keys: Vec<&str> = desk.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys, vec!["brief", "a", "c"]);
        let many: Vec<(i64, DeskEntry)> = (0..9).map(|i| (i, words(&format!("w{i}")))).collect();
        let desk = arrange(Some(brief), many);
        assert_eq!(desk.len(), DESK_MAX);
        assert_eq!(desk.last().unwrap().key, "w8");

        let dir = std::env::temp_dir().join(format!("kino-desk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let env = dir.join(".env");
        std::fs::write(&env, "OPENAI_API_KEY=sk-123\n").unwrap();
        let readme = dir.join("README.md");
        std::fs::write(&readme, "# godspeed\n\tlearn faster\n").unwrap();
        let mut files = FileCache::default();
        let secret = tool_entry(
            "t1".into(),
            "Reading a file",
            "",
            &env.to_string_lossy(),
            false,
            &mut files,
        );
        assert!(matches!(
            secret.unwrap().item,
            DeskItem::FileText { name, lines } if name == ".env" && lines.is_empty()
        ));
        let text = tool_entry(
            "t2".into(),
            "Reading a file",
            "",
            &readme.to_string_lossy(),
            false,
            &mut files,
        );
        assert!(matches!(
            text.unwrap().item,
            DeskItem::FileText { lines, .. } if lines == vec!["# godspeed", "    learn faster"]
        ));
        let guarded = tool_entry(
            "t3".into(),
            "Running a command",
            "Look for the song",
            "ls ~/Music",
            true,
            &mut files,
        );
        assert!(matches!(
            guarded.unwrap().item,
            DeskItem::Access { places, running: true, .. } if places == vec!["Music"]
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn arrange_preserves_pictures_files_and_sounds_under_heavy_tool_bursts() {
        let brief = DeskEntry {
            key: "brief".to_string(),
            item: DeskItem::Brief {
                text: "make me a trailer".to_string(),
            },
        };
        let mut moments = vec![
            (
                10,
                DeskEntry {
                    key: "file-fly".into(),
                    item: DeskItem::FileText {
                        name: "fly.py".into(),
                        lines: vec!["# hero loop".into()],
                    },
                },
            ),
            (
                20,
                DeskEntry {
                    key: "pic-icon".into(),
                    item: DeskItem::Picture {
                        name: "icon.png".into(),
                        path: "/tmp/icon.png".into(),
                    },
                },
            ),
            (
                30,
                DeskEntry {
                    key: "sound-scorned".into(),
                    item: DeskItem::Sound {
                        name: "Rawthang - Scorned".into(),
                        src: "soundtrack:yt:sample00004".into(),
                        peaks: vec![0.4, 0.8, 1.0],
                    },
                },
            ),
        ];
        for i in 0..20 {
            moments.push((40 + i, words(&format!("cmd-{i}"))));
        }
        let desk = arrange(Some(brief), moments);
        assert!(
            desk.iter()
                .any(|e| matches!(e.item, DeskItem::FileText { .. }))
        );
        assert!(
            desk.iter()
                .any(|e| matches!(e.item, DeskItem::Picture { .. }))
        );
        assert!(
            desk.iter()
                .any(|e| matches!(e.item, DeskItem::Sound { .. }))
        );
        assert_eq!(desk.last().unwrap().key, "cmd-19");
    }
}
