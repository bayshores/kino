//! The music map of each song a scene plays (`backend/music-map.mjs` and `musicMapsFor` in
//! `service-soundtrack.mjs`): built from the song shape detect_beats and fit_music save beside the
//! file (`<file>.song`), never from a decode. A map is kept in memory by the `.song` file's size and
//! modified time (the key), at most LIMIT maps, the oldest asked for going first; asking again
//! costs one stat.
//!
//! `song_places` puts the maps' sections on the scene's clock (`songPlaces` in `footage/heroes.mjs`):
//! the section under a scene second and where each section starts, for the board's heroes line.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use kino_audio_plan::MusicMap;
use kino_audio_plan::music::SongShape;
use kino_schema::{LayerType, Scene};
use serde_json::Value;

use crate::AgentService;
use crate::footage_events::r2;

/// Maps kept (a few KB each).
const LIMIT: usize = 12;
/// Songs a scene reads at most.
const MOST_SONGS: usize = 4;

type Stamp = (u64, Option<SystemTime>);
/// A kept map: the `.song` file, its stamp, the map or none when it has no bar grid.
type Kept = (PathBuf, Stamp, Option<Arc<MusicMap>>);

static KEPT: Mutex<VecDeque<Kept>> = Mutex::new(VecDeque::new());

fn stamp(file: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(file).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

/// The music map of a media file from its saved song shape (`maps.saved`): none when the song is
/// not measured yet or has no steady beat (no bar grid). Its name is "the song" (a caller that
/// prints the map names it).
pub(crate) fn saved_map(file: &Path) -> Option<Arc<MusicMap>> {
    let song = PathBuf::from(format!("{}.song", file.display()));
    let key = stamp(&song)?;
    if let Ok(mut kept) = KEPT.lock()
        && let Some(index) = kept
            .iter()
            .position(|(path, at, _)| *path == song && *at == key)
    {
        let entry = kept.remove(index)?;
        let map = entry.2.clone();
        kept.push_back(entry);
        return map;
    }
    let map = crate::timeline_ops::saved_song_shape(file)
        .and_then(|shape| serde_json::from_value::<SongShape>(shape).ok())
        .and_then(|shape| kino_audio_plan::build_music_map(&shape, "the song"))
        .map(Arc::new);
    if let Ok(mut kept) = KEPT.lock() {
        kept.retain(|(path, _, _)| *path != song);
        kept.push_back((song, key, map.clone()));
        while kept.len() > LIMIT {
            kept.pop_front();
        }
    }
    map
}

/// {src: map} of the songs a scene plays, from their saved song shapes (no decode): its audio
/// layers that are not sound effects, at most MOST_SONGS files.
pub(crate) fn music_maps_for(svc: &AgentService, scene: &Scene) -> HashMap<String, Arc<MusicMap>> {
    let mut maps = HashMap::new();
    let mut seen = 0;
    for layer in &scene.layers {
        if layer.layer_type != LayerType::Audio
            || layer.src.is_empty()
            || maps.contains_key(&layer.src)
            || layer.id.starts_with("sfx-")
            || seen >= MOST_SONGS
        {
            continue;
        }
        let Some(file) = crate::audio_measure::library_file(svc, layer) else {
            continue;
        };
        seen += 1;
        if let Some(map) = saved_map(&file) {
            maps.insert(layer.src.clone(), map);
        }
    }
    maps
}

/// One stretch of a mapped song the scene plays: scene seconds `start` to `end` play file seconds
/// `from` to `to` (`songPieces`).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SongPiece {
    pub src: String,
    pub start: f64,
    pub end: f64,
    pub from: f64,
    pub to: f64,
}

/// The pieces of mapped songs a scene plays, in scene order: enabled, heard, not a sound effect,
/// not a song move's slice and not slowed or sped up (`songPieces`).
pub(crate) fn song_pieces(scene: &Scene, maps: &HashMap<String, Arc<MusicMap>>) -> Vec<SongPiece> {
    let mut pieces: Vec<SongPiece> = scene
        .layers
        .iter()
        .filter(|layer| {
            layer.layer_type == LayerType::Audio
                && !layer.src.is_empty()
                && layer.extra.get("enabled").and_then(Value::as_bool) != Some(false)
                && !layer.id.starts_with("sfx-")
                && !kino_audio_plan::is_move_layer(layer)
                && maps.contains_key(&layer.src)
                && layer.volume > 0.0
        })
        .filter_map(|layer| {
            let range = kino_anim::playback::media_playback_range(layer, scene.duration)?;
            (!range.remapped).then(|| SongPiece {
                src: layer.src.clone(),
                start: range.start,
                end: range.end,
                from: range.offset,
                to: range.offset + range.duration,
            })
        })
        .collect();
    pieces.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.end.total_cmp(&b.end)));
    pieces
}

/// The song under a scene, in scene seconds (`songPlaces`): the section kind at a scene second,
/// and where each section starts.
pub(crate) struct SongPlaces {
    pieces: Vec<(SongPiece, Arc<MusicMap>)>,
    pub starts: Vec<(String, f64)>,
}

impl SongPlaces {
    /// The kind of the song section playing at scene second `at`, if a song plays there.
    pub(crate) fn section_of(&self, at: f64) -> Option<&str> {
        let (piece, map) = self
            .pieces
            .iter()
            .find(|(piece, _)| at >= piece.start - 1e-6 && at < piece.end)?;
        kino_audio_plan::section_at(map, piece.from + at - piece.start)
            .map(|part| part.kind.as_str())
    }
}

/// The song's places for `pieces` (song_pieces) of the songs in `maps`; none without a piece.
pub(crate) fn song_places(
    pieces: Vec<SongPiece>,
    maps: &HashMap<String, Arc<MusicMap>>,
) -> Option<SongPlaces> {
    if pieces.is_empty() {
        return None;
    }
    let pieces: Vec<(SongPiece, Arc<MusicMap>)> = pieces
        .into_iter()
        .filter_map(|piece| {
            let map = maps.get(&piece.src)?.clone();
            Some((piece, map))
        })
        .collect();
    let mut starts: Vec<(String, f64)> = Vec::new();
    for (piece, map) in &pieces {
        for part in &map.sections {
            if part.to <= piece.from || part.from >= piece.to {
                continue;
            }
            let at = r2(piece.start.max(piece.start + part.from - piece.from));
            if starts.last().map(|(kind, _)| kind.as_str()) != Some(part.kind.as_str()) {
                starts.push((part.kind.clone(), at));
            }
        }
    }
    Some(SongPlaces { pieces, starts })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The map is built from the saved `.song` (with its bar grid), kept while the file is the
    /// same, and none for a song measured without a steady beat.
    #[test]
    fn saved_music_map_is_built_once_from_the_kept_song() {
        let dir = std::env::temp_dir().join(format!("kino-music-map-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let file = dir.join("song.mp3");
        let version = kino_audio_plan::song_shape::SONG_SHAPE_VERSION;
        let shape = serde_json::json!({ "version": version, "seconds": 20.0,
            "sections": [{ "kind": "intro", "at": 0.0, "weight": 0.4, "bar": 0 },
                { "kind": "drop", "at": 8.0, "weight": 0.95, "bar": 4 },
                { "kind": "outro", "at": 16.0, "weight": 0.3, "bar": 8 }],
            "bars": { "lines": (0..10).map(|i| f64::from(i) * 2.0).collect::<Vec<_>>(),
                "all": [-18.0, -18.0, -16.0, -14.0, -9.0, -9.0, -10.0, -10.0, -16.0, -18.0] } });
        std::fs::write(dir.join("song.mp3.song"), shape.to_string()).expect("song");
        let map = saved_map(&file).expect("a map");
        assert!(
            map.sections.iter().any(|part| part.kind == "drop"),
            "{map:?}"
        );
        assert!(Arc::ptr_eq(&map, &saved_map(&file).expect("kept")));
        let flat = serde_json::json!({ "version": version, "sections": [] });
        std::fs::write(dir.join("song.mp3.song"), format!("{flat} ")).expect("song");
        assert!(saved_map(&file).is_none());
        std::fs::remove_dir_all(&dir).expect("clean");
    }

    /// A map with only its sections, (kind, from, to) in song seconds.
    pub(crate) fn test_map(sections: &[(&str, f64, f64)]) -> Arc<MusicMap> {
        use kino_audio_plan::music::{MusicMapSection, PhraseGrid};
        Arc::new(MusicMap {
            name: "the song".into(),
            seconds: sections.last().map_or(0.0, |part| part.2),
            bar: 2.0,
            bpm: 120.0,
            lines: Vec::new(),
            energy: Vec::new(),
            key: None,
            phrase: PhraseGrid { four: 0, eight: 0 },
            voice: Vec::new(),
            vocals_measured: false,
            chroma: None,
            sections: sections
                .iter()
                .map(|(kind, from, to)| MusicMapSection {
                    from: *from,
                    to: *to,
                    bar: 0,
                    bars: 0,
                    kind: (*kind).into(),
                    energy: 0,
                    vocals: None,
                    key: None,
                    edge: 0,
                    no_kick: false,
                })
                .collect(),
        })
    }
}
