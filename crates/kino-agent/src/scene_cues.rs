//! check's cue lines for a built scene (`service-soundtrack.mjs sceneCueLinesFor`): what plays on
//! the song's drop and section starts and on the story's cues (the board's payoff and longest shot
//! as the scene built them, else the spine's payoff beat), the Move Bank's one line for the drop,
//! and one line when the saved board and the built scene say different things about a cue
//! (`board-pace.mjs sceneCueShows`, `builtBoard`, `shownParts`). Facts only: no finding.
//!
//! The song's sections come from its kept song shape (`timeline_ops::saved_song_shape`, kept by the
//! file's size and modified time), read through every piece of the file the scene plays
//! (`played_sections`, which the mix readout reads too).

use std::cell::RefCell;
use std::collections::HashMap;

use kino_anim::{
    ExpandComponentsOptions, expand_components, hidden_ranges, is_gif_layer, media_playback_range,
    media_sound_time,
};
use kino_audio_plan::music::{SongPlay, song_plays};
use kino_blocks::footage_plan::cue_shows::{Cue, CueFacts, CueSpan, cue_shows};
use kino_blocks::footage_plan::pace::{PlayWindow, Section, song_sections_played};
use kino_schema::board::Board;
use kino_schema::{Document, Layer, LayerType, Scene};
use kino_store::AgentState;
use serde_json::Value;

use crate::AgentService;

const EPS: f64 = 1e-3;

/// The song's sections as the scene plays its file (`songSections(shape, {plays, to})`): each
/// piece reads its own stretch of the file, a part no piece plays is left out. Empty with no piece.
pub(crate) fn played_sections(plays: &[SongPlay<'_>], shape: &Value, to: f64) -> Vec<Section> {
    if plays.is_empty() {
        return Vec::new();
    }
    let windows: Vec<PlayWindow<'_>> = plays
        .iter()
        .map(|play| PlayWindow {
            from: play.from,
            to: play.to,
            full: play.full,
            at: Box::new(move |time| play.at(time).unwrap_or(f64::NAN)),
        })
        .collect();
    song_sections_played(shape, &windows, &[], to, 1.0)
        .map(|song| song.sections)
        .unwrap_or_default()
}

/// `shownParts`: the stretches a picture or clip layer is on screen, its Play range less the
/// ranges its Hide and Show hide it.
pub(crate) fn shown_parts(layer: &Layer, seconds: f64) -> Vec<(f64, f64)> {
    let Some(range) = media_playback_range(layer, seconds) else {
        return Vec::new();
    };
    let mut parts = vec![(range.start, range.end)];
    for (hide_start, hide_end) in hidden_ranges(&layer.animations, seconds) {
        parts = parts
            .into_iter()
            .flat_map(|(start, end)| [(start, end.min(hide_start)), (start.max(hide_end), end)])
            .filter(|(start, end)| end - start > EPS)
            .collect();
    }
    parts
}

/// A cut-out (`cutoutOf`) shows its clip's own pixels on top of it: the clip below is the shot.
fn is_cutout(layer: &Layer) -> bool {
    layer
        .extra
        .get("cutoutOf")
        .is_some_and(|value| match value {
            Value::Null => false,
            Value::Bool(flag) => *flag,
            Value::String(text) => !text.is_empty(),
            _ => true,
        })
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

/// `builtBoard`: each shot whose layer compose made (`board-<id>`) takes that layer's first shown
/// stretch as its cue and length, so the story's moments are the scene's own after later edits.
pub(crate) fn built_board(board: &Board, scene: &Scene) -> Board {
    let mut built = board.clone();
    for shot in &mut built.shots {
        let name = format!("board-{}", shot.id);
        let lower = format!("board-{}", shot.id.to_lowercase());
        let part = scene
            .layers
            .iter()
            .find(|layer| {
                matches!(layer.layer_type, LayerType::Video | LayerType::Image)
                    && !is_cutout(layer)
                    && (layer.name == name || layer.id == lower)
            })
            .and_then(|layer| shown_parts(layer, scene.duration).first().copied());
        if let Some((start, end)) = part {
            shot.cue = round3(start);
            shot.dur = round3(end - start);
        }
    }
    built
}

/// What the cue rows read from the library: a file's name, the scan tags of the shot a found clip
/// was imported from, and the unused scanned shots (`cueMediaFor`).
pub(crate) struct SceneMedia<'a> {
    pub name_of: &'a dyn Fn(&str) -> String,
    pub tags_of: &'a dyn Fn(&str) -> Option<Value>,
    pub pool: &'a [Value],
}

/// `sceneCueShows`: the scene's video and picture layers by their file time (speed and reverse
/// counted) against the section starts of `music`'s song shape and the story's cues. `None` with
/// no cue inside the scene or no picture.
pub(crate) fn scene_cue_shows(
    doc: &Document,
    scene: &Scene,
    music: Option<(&Layer, &Value)>,
    media: &SceneMedia<'_>,
    story: &[Cue],
) -> Option<CueFacts> {
    let seconds = scene.duration;
    let sections = music
        .map(|(layer, shape)| played_sections(&song_plays(scene, &layer.src), shape, seconds))
        .unwrap_or_default();
    let cues: Vec<Cue> = sections
        .iter()
        .filter(|part| part.starts && part.from > EPS && part.from < seconds - EPS)
        .map(|part| (part.from, part.kind.clone()))
        .collect();
    let told: Vec<Cue> = story
        .iter()
        .filter(|cue| cue.0 > EPS && cue.0 < seconds - EPS)
        .cloned()
        .collect();
    if cues.is_empty() && told.is_empty() {
        return None;
    }
    // Groups and components with their own clock: their layers as drawn, on the scene's clock. A
    // scene that cannot be expanded keeps the saved list.
    let options = ExpandComponentsOptions {
        selected_id: None,
        fresh_ids: false,
        camera: false,
        fonts: None,
    };
    let drawn = expand_components(doc, &scene.id, &options).ok();
    let layers = drawn
        .as_ref()
        .map_or(scene.layers.as_slice(), |drawn| drawn.layers.as_slice());
    let spans: Vec<CueSpan<'_>> = layers
        .iter()
        .filter(|layer| {
            matches!(layer.layer_type, LayerType::Video | LayerType::Image)
                && layer.visible
                && !layer.src.is_empty()
                && !is_cutout(layer)
        })
        .flat_map(|layer| {
            // A picture is a still (an animated GIF with a Play range moves like a clip).
            let still = layer.layer_type == LayerType::Image
                && !(is_gif_layer(layer) && layer.media_duration > 0.0);
            let label = format!(
                "layer {}",
                if layer.name.is_empty() {
                    &layer.id
                } else {
                    &layer.name
                }
            );
            let name = (media.name_of)(&layer.src);
            let tags = (media.tags_of)(&layer.src);
            shown_parts(layer, seconds)
                .into_iter()
                .map(move |(start, end)| {
                    let file_at: Box<dyn Fn(f64) -> f64 + '_> = if still {
                        Box::new(|_| 0.0)
                    } else {
                        Box::new(move |time| media_sound_time(layer, time))
                    };
                    CueSpan {
                        at: start,
                        end,
                        label: label.clone(),
                        name: Some(name.clone()).filter(|name| !name.is_empty()),
                        file: Some(layer.src.clone()),
                        file_at,
                        still,
                        tags: tags.clone(),
                    }
                })
        })
        .collect();
    (!spans.is_empty()).then(|| cue_shows(&spans, &cues, &told, seconds, media.pool))
}

/// The spine's payoff beat start (the last payoff beat with a start).
fn spine_payoff(spine: Option<&Value>) -> Option<f64> {
    spine?
        .as_array()?
        .iter()
        .filter(|beat| beat["role"] == "payoff")
        .filter_map(|beat| beat["from"].as_f64())
        .rfind(|from| from.is_finite())
}

/// `usedNames(madeNamesIn(scene), techniques)`: the scene's made moves and the check's technique
/// tags that are not plain.
fn used_names(scene: &Scene, techniques: &[(String, usize)]) -> Vec<String> {
    let mut used = crate::board_pace::edit_uses(Some(scene), None);
    for (tag, count) in techniques {
        if *count > 0
            && !kino_quality::techniques::PLAIN_TAGS.contains(&tag.as_str())
            && !used.contains(tag)
        {
            used.push(tag.clone());
        }
    }
    used
}

/// `sceneCueLinesFor`: check's cue lines for `scene`, then the Move Bank's line for its drop, then
/// the line where the saved board and the built scene disagree. Reads the kept song shape, the
/// files' media records and the kept scans; writes nothing.
pub(crate) fn scene_cue_lines_for(
    svc: &AgentService,
    doc: &Document,
    state: &AgentState,
    scene: &Scene,
    techniques: &[(String, usize)],
) -> Vec<String> {
    let song = crate::timeline_ops::scene_song(svc, doc, scene).filter(|song| song.shape.is_some());
    let spine = state.brief.as_ref().map(|brief| &brief["style"]["spine"]);
    // The board's times are the main scene's, read from the layers compose built.
    let main = doc.scenes.iter().find(|scene| !scene.is_component);
    let from_board = match (doc.board.as_ref(), main) {
        (Some(board), Some(main)) if !board.shots.is_empty() && main.id == scene.id => {
            crate::board_pace::board_story_cues(&built_board(board, scene), spine, 0.0)
        }
        _ => Vec::new(),
    };
    let story: Vec<Cue> = if !from_board.is_empty() {
        from_board.clone()
    } else {
        spine_payoff(spine)
            .map(|from| vec![(from, "payoff beat".to_string())])
            .unwrap_or_default()
    };
    if song.is_none() && story.is_empty() {
        return Vec::new();
    }
    let cue_media = crate::footage_scans::cue_media_for(svc, doc, state);
    // Each file's name from its media record, read once per file.
    let names: RefCell<HashMap<String, String>> = RefCell::default();
    let name_of = |src: &str| {
        names
            .borrow_mut()
            .entry(src.to_string())
            .or_insert_with(|| {
                crate::footage_scans::record_of(svc, src)
                    .and_then(|record| record.name)
                    .unwrap_or_else(|| src.rsplit('/').next().unwrap_or(src).to_string())
            })
            .clone()
    };
    let tags_of = |src: &str| cue_media.tags_of(src);
    let media = SceneMedia {
        name_of: &name_of,
        tags_of: &tags_of,
        pool: &cue_media.pool,
    };
    let music = song
        .as_ref()
        .and_then(|song| Some((song.layer, song.shape.as_ref()?)));
    let shows = scene_cue_shows(doc, scene, music, &media, &story);
    let mut lines = shows
        .as_ref()
        .map(crate::board_pace::cue_show_lines)
        .unwrap_or_default();
    // The drop's human moves (one line), away from what the scene already uses.
    lines.extend(crate::board_pace::bank_cue_lines(
        shows.as_ref(),
        &used_names(scene, techniques),
        svc.config().repo_root.as_deref(),
        1,
        true,
    ));
    // The saved board and the built scene can say different things about one cue (the scene was
    // edited after compose): one line names both and the call that builds the scene again.
    if let Some(shows) = shows.as_ref().filter(|_| !from_board.is_empty()) {
        let media_root = svc.media().media_path("");
        let input = crate::board_pace::PaceInput {
            doc,
            media_root: &media_root,
            refs: Vec::new(),
            name_of: &name_of,
            tags_of: &tags_of,
            pool: &cue_media.pool,
            spine,
        };
        let (_, saved) = crate::board_pace::board_pace_lines(&input);
        if let Some(apart) = saved
            .as_ref()
            .and_then(|saved| crate::board_pace::cue_disagreement(saved, shows))
        {
            lines.push(apart);
        }
    }
    lines
}
