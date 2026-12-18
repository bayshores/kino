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

/// The type of an edit made without a brand kit: two pairs per treatment (headline, then
/// captions and small text), never a common default font.
fn type_pairs(name: &str) -> [[(&'static str, u32); 2]; 2] {
    match name {
        "calm" => [
            [("Fraunces", 600), ("DM Sans", 500)],
            [("Cormorant Garamond", 600), ("Karla", 600)],
        ],
        "punchy" => [
            [("Space Grotesk", 700), ("Space Grotesk", 500)],
            [("Archivo", 800), ("Archivo", 600)],
        ],
        "loud" => [
            [("Anton", 400), ("Space Mono", 700)],
            [("Bebas Neue", 400), ("IBM Plex Mono", 600)],
        ],
        _ => [
            [("Instrument Serif", 400), ("Manrope", 600)],
            [("DM Serif Display", 400), ("Work Sans", 500)],
        ],
    }
}

/// Every family kino's own pairs use (`KINO_PAIR_FAMILIES`): check tells these from a font a
/// reference or the person chose.
pub fn kino_pair_families() -> Vec<&'static str> {
    let mut families: Vec<&'static str> = Vec::new();
    for name in TREATMENT_NAMES {
        for pair in type_pairs(name) {
            for (family, _) in pair {
                if !families.contains(&family) {
                    families.push(family);
                }
            }
        }
    }
    families
}

/// Every family kino picks by itself, once each (`KINO_OWN_FAMILIES`): the treatment pairs, the
/// kind pairs, the looks' fonts and Noto Serif (a word's face when nothing set one). check names a
/// text in one of these as kino's own pick unless a reference's moment or the brief chose it.
pub fn kino_own_families() -> Vec<&'static str> {
    let mut families = kino_pair_families();
    let looks = crate::scene::style::LOOKS
        .iter()
        .flat_map(|look| look.families());
    for family in crate::creative::kind_families()
        .into_iter()
        .chain(looks)
        .chain(["Noto Serif"])
    {
        if !families.contains(&family) {
            families.push(family);
        }
    }
    families
}

fn accents(name: &str) -> [&'static str; 3] {
    match name {
        "calm" => ["#E8D2A6", "#B9D3C2", "#D8B4A0"],
        "punchy" => ["#FF5A36", "#FFD23F", "#3DDC97"],
        "loud" => ["#C6FF3D", "#FF2E88", "#36E2F2"],
        _ => ["#F2B544", "#E8846B", "#8FC1E3"],
    }
}

/// `footageBrand(name, seed, {fonts})`: a brand kit for an edit made without one, {fonts, colors,
/// motion} from the treatment and seed. `fonts: false` leaves the fonts out.
pub fn footage_brand(name: &str, seed: f64, fonts: bool) -> Value {
    let mut rng = Seeded::new(seed * 17.0 + 11.0);
    let pairs = type_pairs(name);
    let list = accents(name);
    let pair = pairs[(rng.roll() * 2.0).floor() as usize % 2];
    let index = (rng.roll() * 3.0).floor() as usize % 3;
    let accent = list[index];
    let mut kit = serde_json::Map::new();
    if fonts {
        kit.insert(
            "fonts".into(),
            Value::Array(
                pair.iter()
                    .map(|(family, weight)| serde_json::json!({"family": family, "weight": weight}))
                    .collect(),
            ),
        );
    }
    kit.insert(
        "colors".into(),
        serde_json::json!({"bg": "#0A0A0C", "surface": "#17171B", "text": "#F5F3EE", "accent": accent, "accent2": list[(index + 1) % 3]}),
    );
    let motion = match name {
        "calm" => "calm",
        "story" => "smooth",
        _ => "snappy",
    };
    kit.insert("motion".into(), Value::String(motion.into()));
    Value::Object(kit)
}

fn alias(word: &str) -> Option<&'static str> {
    Some(match word {
        "chill" | "soft" | "slow" | "clean" | "elegant" | "dreamy" | "minimal" => "calm",
        "doc" | "documentary" | "narrative" | "talk" | "explainer" | "interview" => "story",
        "fast" | "hype" | "energetic" | "upbeat" | "bold" | "trailer" => "punchy",
        "glitch" | "glitchy" | "raw" | "aggressive" | "noisy" | "rough" => "loud",
        _ => return None,
    })
}

/// `treatmentNamed(word)`: the treatment a word names (its name or a near word).
pub fn treatment_named(word: Option<&Value>) -> Option<&'static str> {
    let text = match word {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    };
    let text = text.trim().to_lowercase();
    TREATMENT_NAMES
        .iter()
        .copied()
        .find(|name| *name == text)
        .or_else(|| alias(&text))
}

/// `treatmentFromPick(pick)`: the treatment a brief's picked direction reads as ({idea, move, rhythm}).
pub fn treatment_from_pick(pick: Option<&Value>) -> Option<&'static str> {
    let pick = pick.filter(|p| !p.is_null() && p.as_bool() != Some(false))?;
    let field = |key: &str| match pick.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    };
    let text = format!("{} {} {}", field("idea"), field("move"), field("rhythm")).to_lowercase();
    let mut votes = [0.0f64; 4];
    let slot = |name: &str| TREATMENT_NAMES.iter().position(|n| *n == name);
    for word in text
        .split(|c: char| !c.is_ascii_lowercase())
        .filter(|w| !w.is_empty())
    {
        if let Some(index) = alias(word).and_then(slot).or_else(|| slot(word)) {
            votes[index] += 1.0;
        }
    }
    let any = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if any(&["whip", "zoom", "beat", "cut fast", "drop"]) {
        votes[2] += 1.0;
    }
    if any(&["glitch", "flash", "rgb", "split"]) {
        votes[3] += 1.0;
    }
    if any(&["dissolve", "hold", "breath", "quiet"]) {
        votes[0] += 1.0;
    }
    if any(&["story", "voice", "said", "interview", "tell"]) {
        votes[1] += 1.0;
    }
    let mut ranked: Vec<usize> = (0..4).collect();
    ranked.sort_by(|a, b| order(votes[*b] - votes[*a]));
    (votes[ranked[0]] > 0.0).then(|| TREATMENT_NAMES[ranked[0]])
}

/// `guessTreatment({speechShare, bpm, deck, seed})`: the treatment for an edit when none is
/// given, from the material, the seed choosing between the two best fits when they are close.
pub fn guess_treatment(
    speech_share: f64,
    bpm: Option<f64>,
    deck: Option<&Value>,
    seed: f64,
) -> &'static str {
    let mut cards = deck_tags(deck);
    if let Some(name) = deck
        .and_then(|d| d.get("setPiece"))
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
    {
        cards.push(name.to_string());
    }
    let has = |tag: &str| cards.iter().any(|c| c == tag);
    // calm, story, punchy, loud.
    let mut score = [1.0f64, 1.0, 1.0, 0.6];
    if speech_share >= 0.4 {
        score[1] += 2.0;
    }
    let bpm = bpm.filter(|b| *b != 0.0 && !b.is_nan());
    if let Some(bpm) = bpm {
        if bpm >= 115.0 {
            score[2] += 1.5;
            score[3] += 1.0;
        }
        if bpm < 95.0 {
            score[0] += 1.5;
        }
    } else {
        score[0] += 0.5;
    }
    let bump = |score: &mut [f64; 4], tags: &[&str], slot: usize, by: f64| {
        for tag in tags {
            if has(tag) {
                score[slot] += by;
            }
        }
    };
    bump(
        &mut score,
        &["glitch-hit", "rgb-split", "flash", "shake"],
        3,
        0.8,
    );
    bump(
        &mut score,
        &["whip-pan", "zoom-through", "speed-ramp"],
        2,
        0.6,
    );
    bump(
        &mut score,
        &["dissolve", "drift", "slow-push", "blur-through"],
        0,
        0.5,
    );
    bump(&mut score, &["mask-wipe", "parallax", "type-words"], 1, 0.4);
    let mut ranked: Vec<usize> = (0..4).collect();
    ranked.sort_by(|a, b| order(score[*b] - score[*a]));
    let mut rng = Seeded::new(seed * 7.0 + 3.0);
    if score[ranked[1]] >= score[ranked[0]] - 1.0 && rng.roll() < 0.35 {
        TREATMENT_NAMES[ranked[1]]
    } else {
        TREATMENT_NAMES[ranked[0]]
    }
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
