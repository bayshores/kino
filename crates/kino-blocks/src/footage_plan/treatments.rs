//! The one-word treatments of compose {footage} (`engine/footage/treatments.js`): captions,
//! camera, transitions and cutting density together, then varied by the project's deck and seed.

use super::json::J;
use super::order;
use crate::scene::build::Seeded;
use serde_json::Value;

/// One treatment's own choices.
pub struct Treatment {
    pub line: &'static str,
    pub transitions: &'static [&'static str],
    pub density: f64,
    pub beats: [f64; 2],
    pub camera: &'static [&'static str],
    pub captions: &'static str,
    pub title: &'static str,
    pub hits: &'static [&'static str],
}

pub const TREATMENT_NAMES: [&str; 4] = ["calm", "story", "punchy", "loud"];

/// `FOOTAGE_TREATMENTS[name]`.
pub fn treatment(name: &str) -> Option<Treatment> {
    Some(match name {
        "calm" => Treatment {
            line: "slow and clean: long holds, soft dissolves, calm captions",
            transitions: &["dissolve", "blur-through", "fade-black"],
            density: 0.45,
            beats: [4.0, 8.0],
            camera: &["slow-push", "drift"],
            captions: "calm",
            title: "fade",
            hits: &[],
        },
        "story" => Treatment {
            line: "a told story: shots on the phrase, shape wipes and dissolves, talk captions",
            transitions: &["dissolve", "mask-wipe", "zoom-through", "push-transition"],
            density: 0.4,
            beats: [2.0, 4.0],
            camera: &["drift", "slow-push", "parallax"],
            captions: "talk",
            title: "lines",
            hits: &[],
        },
        "punchy" => Treatment {
            line: "fast and bright: cuts on the beat, whips and zooms, short captions",
            transitions: &["whip-pan", "zoom-through", "flash"],
            density: 0.5,
            beats: [1.0, 2.0],
            camera: &["slow-push", "drift"],
            captions: "high",
            title: "push-through-type",
            hits: &["rgb-split"],
        },
        "loud" => Treatment {
            line: "raw energy: a glitch or flash cut and a color split, only on a real drop",
            transitions: &["glitch-hit", "flash", "whip-pan", "zoom-through"],
            density: 0.6,
            beats: [1.0, 2.0],
            camera: &["drift", "slow-push"],
            captions: "high",
            title: "push-through-type",
            hits: &["rgb-split", "flash"],
        },
        _ => return None,
    })
}

const TRANSITION_CARDS: &[&str] = &[
    "dissolve",
    "fade-black",
    "blur-through",
    "zoom-through",
    "whip-pan",
    "mask-wipe",
    "glitch-hit",
    "flash",
    "push-transition",
];
const CAMERA_CARDS: &[&str] = &["slow-push", "drift", "parallax"];

fn hit_card(tag: &str) -> Option<&'static str> {
    match tag {
        "rgb-split" | "shake" | "glitch-hit" => Some("rgb-split"),
        "flash" => Some("flash"),
        _ => None,
    }
}

fn title_card(tag: &str) -> Option<&'static str> {
    match tag {
        "type-giant" | "type-kinetic" => Some("push-through-type"),
        "type-letters" => Some("letters"),
        "type-blur-in" | "type-fade" => Some("fade"),
        "type-mask-rise" => Some("lines"),
        "type-pop" => Some("scale"),
        "type-slide" => Some("fade-up"),
        _ => None,
    }
}

/// The style of one edit (`editStyle`).
#[derive(Debug, Clone)]
pub struct Style {
    pub name: String,
    pub line: String,
    pub transitions: Vec<String>,
    pub density: f64,
    pub beats: [f64; 2],
    pub camera: Vec<String>,
    pub captions: String,
    pub title: String,
    pub hits: Vec<String>,
    pub speed_ramp: bool,
    pub freeze: bool,
    pub set_piece: Option<String>,
    pub cards_used: Vec<String>,
}

impl Style {
    pub fn to_json(&self) -> J {
        J::obj([
            ("name", J::from(self.name.as_str())),
            ("line", J::from(self.line.as_str())),
            ("transitions", J::from(self.transitions.clone())),
            ("density", J::Num(self.density)),
            (
                "beats",
                J::Arr(vec![J::Num(self.beats[0]), J::Num(self.beats[1])]),
            ),
            ("camera", J::from(self.camera.clone())),
            ("captions", J::from(self.captions.as_str())),
            ("title", J::from(self.title.as_str())),
            ("hits", J::from(self.hits.clone())),
            ("speedRamp", J::Bool(self.speed_ramp)),
            ("freeze", J::Bool(self.freeze)),
            ("setPiece", J::from(self.set_piece.clone())),
            ("cardsUsed", J::from(self.cards_used.clone())),
        ])
    }
}

/// The tags of a deck's cards.
pub fn deck_tags(deck: Option<&Value>) -> Vec<String> {
    deck.and_then(|d| d.get("cards"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|card| {
            card.get("tag")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        })
        .collect()
}

fn push_new(list: &mut Vec<String>, value: &str) {
    if !list.iter().any(|entry| entry == value) {
        list.push(value.to_string());
    }
}

/// `editStyle(name, deck, seed)`.
pub fn edit_style(name: &str, deck: Option<&Value>, seed: f64) -> Option<Style> {
    let base = treatment(name)?;
    let mut rng = Seeded::new(seed * 13.0 + 5.0);
    let cards = deck_tags(deck);
    let mut shuffle = |list: &[&str]| -> Vec<String> {
        let mut keyed: Vec<(String, f64)> = list
            .iter()
            .map(|value| (value.to_string(), rng.roll()))
            .collect();
        keyed.sort_by(|a, b| order(a.1 - b.1));
        keyed.into_iter().map(|(value, _)| value).collect()
    };
    let mut used: Vec<String> = Vec::new();
    let deck_transitions: Vec<String> = cards
        .iter()
        .filter(|t| TRANSITION_CARDS.contains(&t.as_str()))
        .cloned()
        .collect();
    for tag in &deck_transitions {
        push_new(&mut used, tag);
    }
    let mut transitions: Vec<String> = Vec::new();
    for tag in deck_transitions
        .iter()
        .cloned()
        .chain(shuffle(base.transitions))
    {
        push_new(&mut transitions, &tag);
    }
    transitions.truncate(deck_transitions.len().max(3));
    let deck_camera: Vec<String> = cards
        .iter()
        .filter(|t| CAMERA_CARDS.contains(&t.as_str()))
        .cloned()
        .collect();
    for tag in &deck_camera {
        push_new(&mut used, tag);
    }
    let mut camera: Vec<String> = Vec::new();
    for tag in deck_camera.iter().cloned().chain(shuffle(base.camera)) {
        push_new(&mut camera, &tag);
    }
    let mut title = base.title.to_string();
    if let Some(card) = cards.iter().find(|t| title_card(t).is_some()) {
        title = title_card(card).unwrap_or_default().to_string();
        push_new(&mut used, card);
    }
    let mut hits: Vec<String> = base.hits.iter().map(|h| h.to_string()).collect();
    for tag in &cards {
        if let Some(hit) = hit_card(tag) {
            push_new(&mut hits, hit);
            push_new(&mut used, tag);
        }
    }
    for tag in ["type-words", "depth-blur", "motion-blur"] {
        if cards.iter().any(|c| c == tag) {
            push_new(&mut used, tag);
        }
    }
    let speed_ramp = cards.iter().any(|c| c == "speed-ramp");
    if speed_ramp {
        push_new(&mut used, "speed-ramp");
    }
    let freeze = cards.iter().any(|c| c == "freeze-frame");
    if freeze {
        push_new(&mut used, "freeze-frame");
    }
    let set_piece = deck
        .and_then(|d| d.get("setPiece"))
        .filter(|piece| piece.get("kind").and_then(Value::as_str) == Some("move"))
        .map(|piece| {
            piece
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        });
    Some(Style {
        name: name.to_string(),
        line: base.line.to_string(),
        transitions,
        density: base.density,
        beats: base.beats,
        camera,
        captions: base.captions.to_string(),
        title,
        hits,
        speed_ramp,
        freeze,
        set_piece,
        cards_used: used,
    })
}
