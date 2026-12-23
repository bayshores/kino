//! The timeline's lanes beyond Film and Layers, worked out once per revision (and on a scene
//! switch), never while drawing a frame:
//!   voice     a block per spoken sentence (the voices' kept transcripts), plus a block per voice
//!             clip no sentence covers
//!   captions  a block per caption page while it is on screen
//!   music     the sound layers named as music ("music", "song", "bgm", ...)
//!   sound     every other sound layer (drawn by the timeline from the layers themselves)
//!   agents    a pinned lane per agent holding a part of this scene (crew locks)
//! A lane with nothing in it is not shown.

use kino_schema::{Layer, LayerRole, LayerType, Scene};
use serde::{Deserialize, Serialize};

/// One block on a lane: where it is (scene seconds), its words (may be empty) and its layer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LaneBlock {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub layer_id: String,
}

/// One spoken sentence of the open video, in the scene `scene_id`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SpokenLine {
    pub scene_id: String,
    pub block: LaneBlock,
}

/// A part of the video an agent holds now: its name and the lock's key (`scene:<id>`,
/// `layer:<scene>/<layer>`, `music`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HeldPart {
    pub holder: String,
    pub key: String,
}

/// An agent's pinned lane: its name and the stretches it holds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentLane {
    pub name: String,
    pub blocks: Vec<LaneBlock>,
}

/// The lanes of one scene.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimelineLanes {
    pub voice: Vec<LaneBlock>,
    pub captions: Vec<LaneBlock>,
    /// Sound layers the voice lane shows (left out of the sound rows).
    pub voice_ids: Vec<String>,
    /// Caption text layers the captions lane shows (left out of the layer rows).
    pub caption_ids: Vec<String>,
    /// Sound layers of the music row.
    pub music_ids: Vec<String>,
    pub agents: Vec<AgentLane>,
    /// Each sound clip's loudness (0 to 1) across its span, by layer id, from its file's kept
    /// waveform peaks (`crate::sound_waves`). A clip without peaks yet is drawn as before.
    #[serde(default)]
    pub waves: std::collections::BTreeMap<String, Vec<f32>>,
    /// The songs' measured beats, in scene seconds.
    #[serde(default)]
    pub beats: Vec<f64>,
}

// The words in a sound layer's name that make it a voice or music; a layer has no such flag.
const VOICE_WORDS: [&str; 11] = [
    "vo",
    "voice",
    "voices",
    "voiceover",
    "narration",
    "narrator",
    "speech",
    "dialog",
    "dialogue",
    "interview",
    "speaker",
];
const MUSIC_WORDS: [&str; 5] = ["music", "song", "soundtrack", "score", "bgm"];

fn name_words(name: &str) -> impl Iterator<Item = String> + '_ {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
}

/// "voice", "music" or "other" by the layer's name.
fn sound_kind(name: &str) -> &'static str {
    if name_words(name).any(|w| VOICE_WORDS.contains(&w.as_str()) || w.starts_with("voice")) {
        "voice"
    } else if name_words(name).any(|w| MUSIC_WORDS.contains(&w.as_str())) {
        "music"
    } else {
        "other"
    }
}

/// When a layer is on screen, in scene seconds: a video or sound layer while it plays, any other
/// layer the whole scene, minus the times its hide and show operations hide it.
fn on_screen(layer: &Layer, duration: f64) -> Vec<(f64, f64)> {
    if !layer.visible || duration <= 0.0 {
        return Vec::new();
    }
    let (start, end) = if matches!(layer.layer_type, LayerType::Audio | LayerType::Video) {
        match kino_anim::media_playback_range(layer, duration) {
            Some(range) => (range.start, range.end),
            None => return Vec::new(),
        }
    } else {
        (0.0, duration)
    };
    let mut ranges = vec![(start, end)];
    for (h_start, h_end) in kino_anim::hidden_ranges(&layer.animations, duration) {
        ranges = ranges
            .into_iter()
            .flat_map(|(from, to)| {
                if h_end <= from || h_start >= to {
                    vec![(from, to)]
                } else {
                    [(from, to.min(h_start)), (from.max(h_end), to)]
                        .into_iter()
                        .filter(|(a, b)| b - a > 1e-6)
                        .collect()
                }
            })
            .collect();
    }
    ranges
}

/// The lanes of `scene` from its layers, the open video's spoken sentences and the parts the
/// agents hold now.
pub fn build_lanes(scene: &Scene, spoken: &[SpokenLine], held: &[HeldPart]) -> TimelineLanes {
    let duration = scene.duration.max(0.0);
    let by_id = |id: &str| scene.layers.iter().find(|l| l.id == id);
    let said: Vec<LaneBlock> = spoken
        .iter()
        .filter(|line| line.scene_id == scene.id)
        .map(|line| line.block.clone())
        .collect();
    // A voice's other pieces play the same file as the layer its sentences name.
    let spoken_srcs: Vec<&str> = said
        .iter()
        .filter_map(|b| by_id(&b.layer_id).map(|l| l.src.as_str()))
        .collect();

    let mut lanes = TimelineLanes::default();
    let mut clips = Vec::new();
    for layer in &scene.layers {
        if layer.layer_type != LayerType::Audio || layer.src.is_empty() {
            continue;
        }
        let kind = if spoken_srcs.contains(&layer.src.as_str()) {
            "voice"
        } else {
            sound_kind(&layer.name)
        };
        match kind {
            "voice" => {
                lanes.voice_ids.push(layer.id.clone());
                for (start, end) in on_screen(layer, duration) {
                    if !said.iter().any(|b| b.start < end && b.end > start) {
                        clips.push(LaneBlock {
                            start,
                            end,
                            text: String::new(),
                            layer_id: layer.id.clone(),
                        });
                    }
                }
            }
            "music" => lanes.music_ids.push(layer.id.clone()),
            _ => {}
        }
    }
    lanes.voice = said.into_iter().chain(clips).collect();
    lanes.voice.sort_by(|a, b| a.start.total_cmp(&b.start));

    // Caption pages: a page group (`captions-1`, ...) can hold several word text layers.
    // Merge words sharing the same parent group into one block per page, and mark both the
    // caption text layers and any wrapper groups whose children are all captions so none of
    // them leak into the Layers rows as full-scene bars.
    let mut page_order: Vec<String> = Vec::new();
    let mut page_words: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    let mut caption_leaf_ids: Vec<String> = Vec::new();

    for layer in &scene.layers {
        if layer.layer_type != LayerType::Text
            || layer.role != Some(LayerRole::Caption)
            || layer.text.trim().is_empty()
        {
            continue;
        }
        // A page shows and hides as a group: its time is its group's.
        let page = layer.parent_id.as_deref().and_then(by_id).unwrap_or(layer);
        let spans = on_screen(page, duration);
        let is_title = spans.len() == 1
            && spans[0].1 - spans[0].0 >= duration - 1e-6
            && std::ptr::eq(page, layer);
        if spans.is_empty() || is_title {
            continue;
        }
        caption_leaf_ids.push(layer.id.clone());
        let cleaned = layer.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if std::ptr::eq(page, layer) {
            for (start, end) in spans {
                lanes.captions.push(LaneBlock {
                    start,
                    end,
                    text: cleaned.clone(),
                    layer_id: layer.id.clone(),
                });
            }
        } else {
            let entry = page_words.entry(page.id.clone()).or_insert_with(|| {
                page_order.push(page.id.clone());
                Vec::new()
            });
            entry.push(cleaned);
        }
    }

    for page_id in page_order {
        let Some(page) = by_id(&page_id) else {
            continue;
        };
        let joined = page_words.remove(&page_id).unwrap_or_default().join(" ");
        for (start, end) in on_screen(page, duration) {
            lanes.captions.push(LaneBlock {
                start,
                end,
                text: joined.clone(),
                layer_id: page.id.clone(),
            });
        }
    }

    lanes.caption_ids = caption_leaf_ids;
    // Any group whose children are all caption layers (page groups like `captions-1` and the
    // outer `captions` container) leaves the Layers rows along with its captions.
    loop {
        let mut added = false;
        for layer in &scene.layers {
            if layer.layer_type != LayerType::Group || lanes.caption_ids.contains(&layer.id) {
                continue;
            }
            let mut has_child = false;
            let mut all_captions = true;
            for child in &scene.layers {
                if child.parent_id.as_deref() == Some(layer.id.as_str()) {
                    has_child = true;
                    if !lanes.caption_ids.contains(&child.id) {
                        all_captions = false;
                        break;
                    }
                }
            }
            if has_child && all_captions {
                lanes.caption_ids.push(layer.id.clone());
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    lanes.captions.sort_by(|a, b| a.start.total_cmp(&b.start));

    for part in held {
        let blocks: Vec<LaneBlock> = if part.key == "music" {
            lanes
                .music_ids
                .iter()
                .filter_map(|id| by_id(id))
                .flat_map(|l| held_blocks(l, duration))
                .collect()
        } else if let Some(id) = part.key.strip_prefix("scene:") {
            if id == scene.id {
                vec![LaneBlock {
                    start: 0.0,
                    end: duration,
                    ..LaneBlock::default()
                }]
            } else {
                Vec::new()
            }
        } else if let Some((scene_id, layer_id)) = part
            .key
            .strip_prefix("layer:")
            .and_then(|rest| rest.split_once('/'))
        {
            match by_id(layer_id).filter(|_| scene_id == scene.id) {
                Some(layer) => held_blocks(layer, duration),
                None => Vec::new(),
            }
        } else {
            Vec::new()
        };
        if blocks.is_empty() {
            continue;
        }
        match lanes.agents.iter_mut().find(|a| a.name == part.holder) {
            Some(lane) => lane.blocks.extend(blocks),
            None => lanes.agents.push(AgentLane {
                name: part.holder.clone(),
                blocks,
            }),
        }
    }
    lanes
}

fn held_blocks(layer: &Layer, duration: f64) -> Vec<LaneBlock> {
    on_screen(layer, duration)
        .into_iter()
        .map(|(start, end)| LaneBlock {
            start,
            end,
            text: String::new(),
            layer_id: layer.id.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_schema::create_layer;

    fn scene() -> Scene {
        let mut scene = kino_schema::create_scene_with_id("s1");
        scene.duration = 10.0;
        let mut voice = create_layer(LayerType::Audio);
        voice.id = "vo".into();
        voice.name = "Narration".into();
        voice.src = "/api/media/vo".into();
        voice.media_duration = 6.0;
        let mut song = create_layer(LayerType::Audio);
        song.id = "bed".into();
        song.name = "Song bed".into();
        song.src = "/api/media/song".into();
        let mut whoosh = create_layer(LayerType::Audio);
        whoosh.id = "fx".into();
        whoosh.name = "Whoosh".into();
        whoosh.src = "/api/media/fx".into();
        let mut caption = create_layer(LayerType::Text);
        caption.id = "cap1".into();
        caption.role = Some(LayerRole::Caption);
        caption.text = "Hello   there".into();
        scene.layers = vec![voice, song, whoosh, caption];
        scene
    }

    #[test]
    fn lanes_come_from_the_layers_the_transcript_and_the_locks() {
        let scene = scene();
        let spoken = vec![SpokenLine {
            scene_id: scene.id.clone(),
            block: LaneBlock {
                start: 0.5,
                end: 2.0,
                text: "Hello there.".into(),
                layer_id: "vo".into(),
            },
        }];
        let held = vec![HeldPart {
            holder: "Claude".into(),
            key: format!("layer:{}/fx", scene.id),
        }];
        let lanes = build_lanes(&scene, &spoken, &held);
        // The sentence covers the voice clip, so no extra clip block.
        assert_eq!(lanes.voice.len(), 1);
        assert_eq!(lanes.voice[0].text, "Hello there.");
        assert_eq!(lanes.voice_ids, ["vo"]);
        assert_eq!(lanes.music_ids, ["bed"]);
        // A caption shown the whole scene is a title, not a page: it stays a layer.
        assert!(lanes.captions.is_empty() && lanes.caption_ids.is_empty());
        assert_eq!(lanes.agents.len(), 1);
        assert_eq!(lanes.agents[0].name, "Claude");
        assert_eq!(lanes.agents[0].blocks[0].layer_id, "fx");
    }

    #[test]
    fn empty_lanes_stay_empty() {
        let mut scene = scene();
        scene.layers.retain(|l| l.id == "fx");
        let lanes = build_lanes(&scene, &[], &[]);
        assert!(lanes.voice.is_empty() && lanes.captions.is_empty());
        assert!(lanes.music_ids.is_empty() && lanes.agents.is_empty());
        // Without a transcript a voice layer is still a block per clip.
        let lanes = build_lanes(&self::scene(), &[], &[]);
        assert_eq!(lanes.voice.len(), 1);
        assert!(lanes.voice[0].text.is_empty());
        assert!((lanes.voice[0].end - 6.0).abs() < 1e-9);
    }

    #[test]
    fn grouped_caption_pages_merge_words_and_exclude_wrapper_groups() {
        let mut scene = kino_schema::create_scene_with_id("s1");
        scene.duration = 20.0;

        let mut container = create_layer(LayerType::Group);
        container.id = "cap-root".into();
        container.name = "captions".into();

        let mut page = create_layer(LayerType::Group);
        page.id = "cap-p1".into();
        page.name = "captions-1".into();
        page.parent_id = Some("cap-root".into());
        page.animations = vec![
            kino_schema::Animation::Show(kino_schema::VisibilityAnimation {
                id: "a1".into(),
                name: "Show".into(),
                start: 1.0,
                enabled: None,
                extra: Default::default(),
            }),
            kino_schema::Animation::Hide(kino_schema::VisibilityAnimation {
                id: "a2".into(),
                name: "Hide".into(),
                start: 3.5,
                enabled: None,
                extra: Default::default(),
            }),
        ];

        let mut w1 = create_layer(LayerType::Text);
        w1.id = "cap-p1-1".into();
        w1.parent_id = Some("cap-p1".into());
        w1.role = Some(LayerRole::Caption);
        w1.text = "Testing".into();

        let mut w2 = create_layer(LayerType::Text);
        w2.id = "cap-p1-2".into();
        w2.parent_id = Some("cap-p1".into());
        w2.role = Some(LayerRole::Caption);
        w2.text = "the effect".into();

        let mut bg = create_layer(LayerType::Video);
        bg.id = "vid1".into();
        bg.name = "Main clip".into();

        scene.layers = vec![bg, container, page, w1, w2];
        let lanes = build_lanes(&scene, &[], &[]);

        assert_eq!(lanes.captions.len(), 1);
        assert_eq!(lanes.captions[0].text, "Testing the effect");
        assert!((lanes.captions[0].start - 1.0).abs() < 1e-6);
        assert!((lanes.captions[0].end - 3.5).abs() < 1e-6);
        for id in ["cap-p1-1", "cap-p1-2", "cap-p1", "cap-root"] {
            assert!(
                lanes.caption_ids.iter().any(|x| x == id),
                "expected {id} in caption_ids: {:?}",
                lanes.caption_ids
            );
        }
        assert!(!lanes.caption_ids.iter().any(|x| x == "vid1"));
    }
}
