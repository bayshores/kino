//! variants {vary:"deck"}: the project's next decks and a composition made again with each.
//!
//! The deal follows `engine/deck.js` dealDeck and `backend/agent/deck.mjs` newDeal: the same
//! project, reroll, style spec, material and recent decks give the same hand. What each card
//! changes in a composition follows `engine/blocks/deckVariant.js`:
//!   transition  push-transition and mask-wipe become every beat's transition
//!   type        type-words, type-letters, type-slide, type-pop, type-fade and type-mask-rise
//!               become the beats' entrance (enter), on the beats whose recipe offers it
//!   camera      slow-push and drift move each large picture slowly (40% of the frame or more)
//!   texture     particles and light-sweep lay an effect over the frame; rgb-split and
//!               motion-blur hit each headline as it enters
//! A card a composition cannot show is listed as left to build, never faked.

use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

use kino_anim::effects::{EffectKind, effect_definition};
use kino_blocks::BlocksError;
use kino_blocks::project_seed;
use kino_blocks::scene::build::Seeded;
use kino_blocks::scene::moves::fields::{SHEETS, Sheet};
use kino_blocks::scene::values::{Object, round};
use kino_quality::StyleContext;
use kino_quality::techniques::{LOUD_TAGS, PLAIN_TAGS, TECHNIQUES, technique_of};
use kino_schema::Document;
use kino_store::RecentDeckEntry;
use regex_lite::Regex;
use serde_json::{Value, json};

const DECK_GROUPS: [&str; 4] = ["transition", "camera", "type", "texture"];
// What an agent makes when left alone; a hand never holds more than one of them.
const DEFAULT_SET: [&str; 5] = ["cut", "type-cut", "type-pop", "beat-kick", "slow-push"];
const MOST_CARDS: usize = 6;
const RECENT_WEIGHT: f64 = 0.2;
const GUESSED_WEIGHT: f64 = 2.0;
const EVIDENCE_WEIGHT: f64 = 3.0;
const MOST_MADE: usize = 2;
// The moves that took an old name's place (engine/blocks/moves RENAMED_MOVES).
const RENAMED_MOVES: [&str; 1] = ["headline-write"];
/// The other projects whose decks the deal steers away from.
pub(crate) const RECENT_PROJECTS: usize = 3;
// Transitions kino reads at a change of full-frame picture: likelier when there are pictures.
const BETWEEN_PICTURES: [&str; 7] = [
    "dissolve",
    "fade-black",
    "blur-through",
    "zoom-through",
    "whip-pan",
    "mask-wipe",
    "push-transition",
];

// What a card needs from the material. A card whose need is missing is not dealt.
fn needs_of(tag: &str) -> &'static [&'static str] {
    match tag {
        "speed-ramp" | "freeze-frame" => &["video"],
        "depth-blur" | "logo-match-move" | "tile-ring" => &["pictures"],
        "split-screen" | "clip-field" => &["twoPictures"],
        "type-fade" | "type-slide" | "type-pop" | "type-mask-rise" | "type-giant"
        | "type-kinetic" | "type-letters" | "type-words" | "type-swap" | "accent-hit" => &["text"],
        "type-counter" => &["text", "numbers"],
        "swipe-cards" | "device-in-scene" | "screen-zoom" | "status-line" => &["device"],
        _ => &[],
    }
}

// The made cards (one-call treatments), dealt only on a measured fact here: the labeled
// references that can also deal them are not kept by this app.
struct MadeCard {
    name: &'static str,
    needs: &'static [&'static str],
    fact: Option<&'static str>,
    loud: bool,
}

const MADE_CARDS: [MadeCard; 10] = [
    MadeCard {
        name: "cut_out",
        needs: &["cutOut"],
        fact: Some("subject"),
        loud: false,
    },
    MadeCard {
        name: "keep_line",
        needs: &["lines"],
        fact: Some("lines"),
        loud: false,
    },
    MadeCard {
        name: "rim-light",
        needs: &["cutOut"],
        fact: Some("subject"),
        loud: false,
    },
    MadeCard {
        name: "backdrop-flash",
        needs: &["subject"],
        fact: None,
        loud: true,
    },
    MadeCard {
        name: "edge-lines",
        needs: &["video"],
        fact: None,
        loud: false,
    },
    MadeCard {
        name: "split-fields",
        needs: &["pictures"],
        fact: None,
        loud: false,
    },
    MadeCard {
        name: "overexpose",
        needs: &["pictures"],
        fact: None,
        loud: true,
    },
    MadeCard {
        name: "smear",
        needs: &["video"],
        fact: None,
        loud: true,
    },
    MadeCard {
        name: "shatter",
        needs: &["pictures"],
        fact: None,
        loud: true,
    },
    MadeCard {
        name: "scene-background",
        needs: &["pictures"],
        fact: None,
        loud: false,
    },
];

/// What the project is made of (engine/deck.js materialOf). `known` is false while there is
/// nothing to read: then nothing is filtered.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Material {
    pub known: bool,
    pub video: bool,
    pub pictures: bool,
    pub picture_count: usize,
    pub text: bool,
    pub numbers: bool,
    pub sound: bool,
    pub device: bool,
    pub subject: bool,
    /// The clips with a subject the agent marked (a card's why counts them).
    pub subject_clips: usize,
    pub cut_out: bool,
}

impl Material {
    fn has(&self, need: &str) -> bool {
        match need {
            "video" => self.video,
            "pictures" => self.pictures,
            "twoPictures" => self.picture_count >= 2,
            "text" => self.text,
            "numbers" => self.numbers,
            "sound" => self.sound,
            "device" => self.device,
            "subject" => self.subject,
            "cutOut" => self.cut_out,
            // Lines a clip says and dark clips are measured facts this app does not keep yet.
            _ => false,
        }
    }
}

fn words(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a fixed pattern")
}

static PHONE_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    words(
        r"(?i)\b(phone|iphone|android|device|mockup|screen ?recording|screen ?rec|screenshots?|app)\b",
    )
});
static VIDEO_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    words(r"(?i)\.(mp4|mov|m4v|webm|mkv)\b|\b(footage|clips?|video|recording|filmed|b-roll)\b")
});
static PICTURE_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    words(r"(?i)\.(png|jpe?g|webp|gif|heic)\b|\b(photos?|pictures?|images?|stills?|screenshots?)\b")
});
static SOUND_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    words(r"(?i)\.(mp3|wav|m4a|aac|flac)\b|\b(music|song|track|beat|voice ?over|narration|sound)\b")
});
static TEXT_WORDS: LazyLock<Regex> = LazyLock::new(|| {
    words(r"(?i)\b(captions?|titles?|text|words|lyrics|subtitles?|headline|copy)\b")
});
static FILE_NAMES: LazyLock<Regex> = LazyLock::new(|| words(r"(?i)\S+\.[a-z0-9]{2,4}\b"));

fn number(value: &Value, key: &str) -> f64 {
    value.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn word<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

/// The material a document and the brief's made_from words show (engine/deck.js materialOf).
pub(crate) fn material_of(document: &Value, made_from: &str) -> Material {
    let none = Vec::new();
    let list = |value: &Value, key: &str| {
        value
            .get(key)
            .and_then(Value::as_array)
            .unwrap_or(&none)
            .clone()
    };
    let scenes: Vec<Value> = list(document, "scenes")
        .into_iter()
        .filter(|scene| scene.get("isComponent") != Some(&json!(true)))
        .filter(|scene| {
            let of = scene.get("variant").and_then(|variant| variant.get("of"));
            of.is_none_or(|of| of == scene.get("id").unwrap_or(&Value::Null))
        })
        .collect();
    let layers: Vec<(Value, &Value)> = scenes
        .iter()
        .flat_map(|scene| {
            list(scene, "layers")
                .into_iter()
                .map(move |layer| (layer, scene))
        })
        .collect();
    let of_type = |kind: &str| -> Vec<&(Value, &Value)> {
        layers
            .iter()
            .filter(|(layer, _)| word(layer, "type") == kind)
            .collect()
    };
    let texts: Vec<String> = of_type("text")
        .iter()
        .map(|(layer, _)| word(layer, "text").to_string())
        .filter(|text| !text.trim().is_empty())
        .collect();
    let sources: Vec<String> = list(document, "sources")
        .iter()
        .map(|source| {
            let text = source.get("text").or_else(|| source.get("name"));
            text.and_then(Value::as_str).unwrap_or("").to_string()
        })
        .collect();
    let pictures: Vec<&(Value, &Value)> = [of_type("video"), of_type("image")].concat();
    let tall = pictures.iter().any(|(layer, scene)| {
        let (w, h) = (number(layer, "width"), number(layer, "height"));
        h >= 1.8 * w && w * h < 0.9 * number(scene, "width") * number(scene, "height")
    });
    let named = layers
        .iter()
        .any(|(layer, _)| PHONE_WORDS.is_match(word(layer, "name")));
    let video = !of_type("video").is_empty() || VIDEO_WORDS.is_match(made_from);
    let kinds: BTreeSet<String> = pictures
        .iter()
        .map(|(layer, _)| {
            let src = word(layer, "src");
            if src.is_empty() {
                word(layer, "id")
            } else {
                src
            }
            .to_string()
        })
        .collect();
    let picture_count = if kinds.is_empty() {
        usize::from(PICTURE_WORDS.is_match(made_from) || VIDEO_WORDS.is_match(made_from))
    } else {
        kinds.len()
    };
    // A box the agent marked (mark_subject) is a subject; faces kino found are not kept here.
    let marked: BTreeSet<&str> = pictures
        .iter()
        .filter(|(layer, _)| {
            let boxes = layer.get("subjectBoxes");
            let src = boxes.and_then(|boxes| boxes.get("src"));
            let any = boxes
                .and_then(|boxes| boxes.get("boxes"))
                .and_then(Value::as_array)
                .is_some_and(|list| !list.is_empty());
            any && src.is_some() && src == layer.get("src")
        })
        .map(|(layer, _)| word(layer, "src"))
        .collect();
    let bare = FILE_NAMES.replace_all(made_from, "").to_string();
    let rhythm = document.get("rhythm").and_then(|rhythm| rhythm.get("bpm"));
    Material {
        known: !layers.is_empty() || !made_from.trim().is_empty(),
        video,
        pictures: picture_count > 0,
        picture_count,
        text: !texts.is_empty()
            || sources.iter().any(|text| !text.trim().is_empty())
            || TEXT_WORDS.is_match(made_from),
        numbers: texts
            .iter()
            .chain(&sources)
            .chain([&bare])
            .any(|text| text.chars().any(|c| c.is_ascii_digit())),
        sound: !of_type("audio").is_empty()
            || rhythm.is_some_and(|bpm| bpm.as_f64().is_some_and(|bpm| bpm != 0.0))
            || SOUND_WORDS.is_match(made_from),
        device: tall || named || PHONE_WORDS.is_match(made_from),
        subject: !marked.is_empty(),
        subject_clips: marked.len(),
        cut_out: !marked.is_empty() && picture_count > 0,
    }
}

/// The footage a document shows (video and image sources), sorted (engine/deck.js mediaKeys).
pub(crate) fn media_keys(document: &Value) -> Vec<String> {
    let all = |value: &Value, key: &str| {
        value
            .get(key)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let files: BTreeSet<String> = all(document, "scenes")
        .iter()
        .flat_map(|scene| all(scene, "layers"))
        .filter(|layer| matches!(word(layer, "type"), "video" | "image"))
        .map(|layer| word(&layer, "src").to_string())
        .filter(|src| !src.is_empty())
        .collect();
    files.into_iter().collect()
}

/// The project's next `count` decks after its current one (service-deck.mjs nextDecks): rerolls
/// current + 1 to current + count, dealt from the brief's style, the material and recent decks.
pub(crate) fn next_decks(
    document: &Document,
    state: &kino_store::AgentState,
    recent: &[RecentDeckEntry],
    count: usize,
) -> Vec<Value> {
    let brief = crate::brief::load_brief(state);
    let style = brief
        .style
        .as_ref()
        .and_then(crate::check_facts::style_context);
    let line = |key: &str| {
        brief.fields.get(key).map_or(String::new(), |line| {
            format!("{} {}", line.text, line.quote.as_deref().unwrap_or(""))
                .trim()
                .to_string()
        })
    };
    let doc = serde_json::to_value(document).unwrap_or_default();
    let material = material_of(&doc, &line("made_from"));
    let media = media_keys(&doc);
    let story = story_of(
        &brief
            .fields
            .get("message")
            .map_or(String::new(), |l| l.text.clone()),
    );
    let inputs = DealInputs {
        style: style.as_ref(),
        material: &material,
        recent: recent_tags(recent, &media, &story),
    };
    let current = state
        .deck
        .as_ref()
        .and_then(|deck| deck.get("reroll"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    (1..=count as u64)
        .map(|step| deal_deck(&document.id, (current + step) as u32, &inputs))
        .collect()
}

// True when the material has what a card needs. Unknown material fits everything.
fn fits(tag: &str, material: &Material) -> bool {
    !material.known || needs_of(tag).iter().all(|need| material.has(need))
}

fn base_weight(tag: &str, material: &Material) -> f64 {
    if !material.known {
        return 1.0;
    }
    let mut weight = 1.0;
    if BETWEEN_PICTURES.contains(&tag) && !material.pictures {
        weight *= 0.5;
    }
    if tag == "orbit-3d" && material.device {
        weight *= 1.5;
    }
    weight
}

fn move_fits(sheet: &Sheet, material: &Material) -> bool {
    if !material.known {
        return true;
    }
    if sheet.needs.iter().any(|need| !material.has(need)) {
        return false;
    }
    let device = sheet
        .tags
        .iter()
        .any(|tag| needs_of(tag).contains(&"device"))
        || ["phone", "device", "screen"]
            .iter()
            .any(|part| sheet.name.contains(part));
    if device && !material.device {
        return false;
    }
    sheet.tags.first().is_none_or(|tag| fits(tag, material))
}

// Picks one value with the random source, or None when no weight is left.
fn pick_weighted<T: Clone>(rng: &mut Seeded, entries: &[(T, f64)]) -> Option<T> {
    let total: f64 = entries.iter().map(|(_, weight)| weight).sum();
    if total.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    let mut point = rng.roll() * total;
    for (value, weight) in entries {
        point -= weight;
        if point <= 0.0 {
            return Some(value.clone());
        }
    }
    entries.last().map(|(value, _)| value.clone())
}

/// The tags a group may deal: ones check can find, not plain and not kept out of the deal.
fn dealable_tags(group: &str) -> Vec<&'static str> {
    TECHNIQUES
        .iter()
        .filter(|entry| {
            entry.group == group && entry.detect && entry.deal && !PLAIN_TAGS.contains(&entry.tag)
        })
        .map(|entry| entry.tag)
        .collect()
}

fn group_of(tag: &str) -> &'static str {
    technique_of(tag).map_or("", |entry| entry.group)
}

// Mixes the bits of neighboring seeds (the MurmurHash3 finalizer), as engine/deck.js does.
fn scramble(seed: u32) -> u32 {
    let mut value = seed ^ 0x9e37_79b9;
    value = (value ^ (value >> 16)).wrapping_mul(0x85eb_ca6b);
    value = (value ^ (value >> 13)).wrapping_mul(0xc2b2_ae35);
    match value ^ (value >> 16) {
        0 => 1,
        mixed => mixed,
    }
}

/// What a deal reads besides the project and the reroll.
pub(crate) struct DealInputs<'a> {
    pub style: Option<&'a StyleContext>,
    pub material: &'a Material,
    /// Tags and move names the last few other projects were dealt or used.
    pub recent: HashSet<String>,
}

/// One hand: `{seed, reroll, cards:[{tag, group, why}], setPiece:{kind, name, tags, why?}|null}`
/// (engine/deck.js dealDeck, without labeled references or the person's asked moves).
pub(crate) fn deal_deck(project_id: &str, reroll: u32, inputs: &DealInputs) -> Value {
    let seed = project_seed(project_id).wrapping_add(reroll);
    let mut rng = Seeded::new(f64::from(scramble(seed)));
    let material = inputs.material;
    let style = inputs.style;
    let avoids: HashSet<&str> = style
        .map(|s| s.avoids.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let backed: Vec<&str> = style
        .map(|s| {
            s.backed
                .iter()
                .map(String::as_str)
                .filter(|tag| !avoids.contains(tag))
                .collect()
        })
        .unwrap_or_default();
    let guessed: HashSet<&str> = style
        .map(|s| s.guessed.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let recent = &inputs.recent;
    let weight_of = |tag: &str| {
        base_weight(tag, material)
            * if guessed.contains(tag) {
                GUESSED_WEIGHT
            } else {
                1.0
            }
            * if recent.contains(tag) {
                RECENT_WEIGHT
            } else {
                1.0
            }
    };
    let open = |group: &str, taken: &HashSet<String>| -> Vec<&'static str> {
        dealable_tags(group)
            .into_iter()
            .filter(|tag| !avoids.contains(tag) && !taken.contains(*tag) && fits(tag, material))
            .filter(|tag| {
                !(group == "type"
                    && material.known
                    && !material.text
                    && needs_of(tag).contains(&"text"))
            })
            .collect()
    };
    // The original's move list ends with each renamed move's new sheet again (kicker-headline is
    // headline-write), so the same seed draws the same set piece.
    let renamed = RENAMED_MOVES
        .iter()
        .filter_map(|name| SHEETS.iter().find(|sheet| sheet.name == *name));
    let moves: Vec<&Sheet> = SHEETS
        .iter()
        .chain(renamed)
        .filter(|sheet| sheet.deal)
        .collect();
    // At most one set piece: a move when one fits, else split-screen when it fits. For the
    // signature (`force`) there always is one when anything fits: a set-piece technique last.
    let draw_set_piece = |rng: &mut Seeded,
                          taken: &HashSet<String>,
                          force: bool|
     -> Option<Value> {
        let usable: Vec<&&Sheet> = moves
            .iter()
            .filter(|sheet| move_fits(sheet, material))
            .filter(|sheet| {
                !sheet
                    .tags
                    .iter()
                    .any(|tag| avoids.contains(tag.as_str()) || LOUD_TAGS.contains(&tag.as_str()))
            })
            .collect();
        if !usable.is_empty() {
            let entries: Vec<(&str, f64)> = usable
                .iter()
                .map(|sheet| {
                    let weight = if recent.contains(&sheet.name) {
                        RECENT_WEIGHT
                    } else {
                        1.0
                    } * if sheet.tags.iter().any(|tag| backed.contains(&tag.as_str()))
                    {
                        4.0
                    } else {
                        1.0
                    } * if sheet.tags.iter().any(|tag| taken.contains(tag)) {
                        0.3
                    } else {
                        1.0
                    };
                    (sheet.name.as_str(), weight)
                })
                .collect();
            let name = pick_weighted(rng, &entries)?;
            let sheet = usable.iter().find(|sheet| sheet.name == name)?;
            return Some(json!({ "kind": "move", "name": sheet.name, "tags": sheet.tags }));
        }
        if !avoids.contains("split-screen")
            && fits("split-screen", material)
            && material.known
            && (force || backed.contains(&"split-screen") || rng.roll() < 0.5)
        {
            return Some(
                json!({ "kind": "technique", "name": "split-screen", "tags": ["split-screen"] }),
            );
        }
        if !force {
            return None;
        }
        let entries: Vec<(&str, f64)> = dealable_tags("set-piece")
            .into_iter()
            .filter(|tag| !avoids.contains(tag) && fits(tag, material))
            .map(|tag| {
                (
                    tag,
                    if recent.contains(tag) {
                        RECENT_WEIGHT
                    } else {
                        1.0
                    },
                )
            })
            .collect();
        let tag = pick_weighted(rng, &entries)?;
        Some(json!({ "kind": "technique", "name": tag, "tags": [tag] }))
    };

    let mut cards: Vec<Value> = Vec::new();
    let mut taken: HashSet<String> = HashSet::new();
    let add = |cards: &mut Vec<Value>, taken: &mut HashSet<String>, tag: &str, why: &str| {
        cards.push(json!({ "tag": tag, "group": group_of(tag), "why": why }));
        taken.insert(tag.to_string());
    };
    let card_group = |card: &Value| card["group"].as_str().unwrap_or("").to_string();
    // 0. Around the signature: its technique is dealt first, else a set piece.
    let mut set_piece: Option<Value> = None;
    if let Some(style) = style.filter(|s| !s.moments.is_empty() || !s.signatures.is_empty()) {
        let dealable = |entry: &str| {
            let group = group_of(entry);
            !LOUD_TAGS.contains(&entry)
                && (!DECK_GROUPS.contains(&group) || dealable_tags(group).contains(&entry))
        };
        let tag = style
            .moments
            .iter()
            .map(|moment| moment.tag.as_str())
            .find(|entry| {
                technique_of(entry).is_some() && !avoids.contains(entry) && dealable(entry)
            });
        match tag {
            Some(tag) if DECK_GROUPS.contains(&group_of(tag)) => {
                add(&mut cards, &mut taken, tag, "signature")
            }
            Some(tag) => {
                set_piece = Some(json!({ "kind": "technique", "name": tag, "tags": [tag] }))
            }
            None => set_piece = draw_set_piece(&mut rng, &taken, true),
        }
        if let Some(piece) = set_piece.as_mut() {
            piece["why"] = json!("signature");
            for tag in piece["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                taken.insert(tag.to_string());
            }
        }
    }
    // 1. The spec's backed wants, up to 2 per group, in a seeded order.
    let wanted: Vec<&str> = backed
        .iter()
        .copied()
        .filter(|tag| {
            DECK_GROUPS.contains(&group_of(tag)) && dealable_tags(group_of(tag)).contains(tag)
        })
        .collect();
    let mut keyed: Vec<(&str, f64)> = wanted.iter().map(|tag| (*tag, rng.roll())).collect();
    keyed.sort_by(|a, b| a.1.total_cmp(&b.1));
    for (tag, _) in keyed {
        let group = group_of(tag);
        let in_group = cards
            .iter()
            .filter(|card| card_group(card) == group)
            .count();
        if !taken.contains(tag) && in_group < 2 && cards.len() < MOST_CARDS {
            add(&mut cards, &mut taken, tag, "spec");
        }
    }
    // 2. One card for every group that has none, then one more in a seeded group.
    let draw = |rng: &mut Seeded,
                cards: &[Value],
                taken: &HashSet<String>,
                group: &str|
     -> Option<&'static str> {
        let defaults = cards
            .iter()
            .filter(|card| {
                DEFAULT_SET.contains(&card["tag"].as_str().unwrap_or("")) && card["why"] != "spec"
            })
            .count();
        let entries: Vec<(&'static str, f64)> = open(group, taken)
            .into_iter()
            .filter(|tag| !(DEFAULT_SET.contains(tag) && defaults >= 1))
            .map(|tag| (tag, weight_of(tag)))
            .collect();
        pick_weighted(rng, &entries)
    };
    for group in DECK_GROUPS {
        if cards.iter().any(|card| card_group(card) == group) {
            continue;
        }
        if let Some(tag) = draw(&mut rng, &cards, &taken, group) {
            add(&mut cards, &mut taken, tag, "deal");
        }
    }
    if cards.len() < MOST_CARDS.min(5) {
        // Words get a second card only when the project has words.
        let groups: Vec<&str> = DECK_GROUPS
            .into_iter()
            .filter(|group| {
                cards
                    .iter()
                    .filter(|card| card_group(card) == *group)
                    .count()
                    < 2
            })
            .filter(|group| !open(group, &taken).is_empty())
            .filter(|group| !(*group == "type" && material.known && !material.text))
            .collect();
        if !groups.is_empty() {
            let index = (rng.roll() * groups.len() as f64) as usize % groups.len();
            if let Some(tag) = draw(&mut rng, &cards, &taken, groups[index]) {
                add(&mut cards, &mut taken, tag, "deal");
            }
        }
    }
    let rank = |card: &Value| {
        DECK_GROUPS
            .iter()
            .position(|group| *group == card_group(card))
            .unwrap_or(usize::MAX)
    };
    cards.sort_by_key(rank);
    // 3. Made cards, on a measured fact only.
    for _ in 0..MOST_MADE {
        let entries: Vec<(&MadeCard, f64)> = MADE_CARDS
            .iter()
            .filter(|card| !taken.contains(card.name) && !avoids.contains(card.name))
            .filter(|card| card.needs.iter().all(|need| material.has(need)))
            .filter(|card| card.fact.is_some_and(|fact| material.has(fact)) && !card.loud)
            .map(|card| (card, EVIDENCE_WEIGHT))
            .collect();
        let Some(card) = pick_weighted(&mut rng, &entries) else {
            break;
        };
        cards.push(json!({ "tag": card.name, "group": "made", "why": "fact", "fact": card.fact }));
        taken.insert(card.name.to_string());
    }
    // 4. The set piece, when the signature did not deal one.
    if set_piece.is_none() {
        set_piece = draw_set_piece(&mut rng, &taken, false);
    }
    json!({ "seed": seed, "reroll": reroll, "cards": cards, "setPiece": set_piece })
}

/// True when a recent project shares more than half of the smaller one's footage, or tells the
/// same story (engine/deck.js sharesMaterial): the deal does not steer away from it.
pub(crate) fn shares_material(recent: &RecentDeckEntry, media: &[String], story: &str) -> bool {
    let mine: HashSet<&str> = media.iter().map(String::as_str).collect();
    let theirs: HashSet<&str> = recent
        .media
        .as_ref()
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let shared = theirs.iter().filter(|file| mine.contains(*file)).count();
    if shared * 2 > mine.len().min(theirs.len()) {
        return true;
    }
    !story.is_empty() && recent.story.as_ref().and_then(Value::as_str) == Some(story)
}

/// The tags and move names of recent decks that do not share material with this project.
pub(crate) fn recent_tags(
    recent: &[RecentDeckEntry],
    media: &[String],
    story: &str,
) -> HashSet<String> {
    recent
        .iter()
        .filter(|entry| !shares_material(entry, media, story))
        .flat_map(|entry| {
            let used = entry
                .used
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string);
            entry.cards.iter().cloned().chain(used)
        })
        .collect()
}

/// The brief's message, compared loosely: lowercase words only (backend/agent/deck.mjs storyOf).
pub(crate) fn story_of(message: &str) -> String {
    let lower = message.to_lowercase();
    let mut out = String::new();
    let mut gap = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if gap && !out.is_empty() {
                out.push(' ');
            }
            gap = false;
            out.push(c);
        } else {
            gap = true;
        }
    }
    out
}

// ---- what each card changes in a composition ----

const DRIFT: [f64; 4] = [0.37, 0.0, 0.63, 1.0];
const HIT: [f64; 4] = [0.16, 1.0, 0.3, 1.0];

fn deck_transition(tag: &str) -> Option<&'static str> {
    match tag {
        "push-transition" => Some("push"),
        "mask-wipe" => Some("mask-wipe"),
        _ => None,
    }
}

fn deck_entrance(tag: &str) -> Option<&'static str> {
    match tag {
        "type-words" => Some("rise"),
        "type-letters" => Some("letters"),
        "type-slide" => Some("slide-left"),
        "type-pop" => Some("pop"),
        "type-fade" => Some("fade"),
        "type-mask-rise" => Some("lines"),
        _ => None,
    }
}

fn overlay(tag: &str) -> Option<&'static str> {
    match tag {
        "particles" => Some("dust"),
        "light-sweep" => Some("light-leaks"),
        _ => None,
    }
}

fn headline_hit(tag: &str) -> Option<&'static str> {
    match tag {
        "rgb-split" => Some("rgb-shift"),
        "motion-blur" => Some("zoom-blur"),
        _ => None,
    }
}

fn card_tags(deck: &Value) -> Vec<String> {
    let cards = deck["cards"].as_array().into_iter().flatten();
    cards
        .filter_map(|card| card["tag"].as_str().map(str::to_string))
        .collect()
}

/// Every card's name: technique tags, then the set piece's name.
pub(crate) fn card_names(deck: &Value) -> Vec<String> {
    let mut names = card_tags(deck);
    if let Some(name) = deck["setPiece"]["name"].as_str() {
        names.push(name.to_string());
    }
    names
}

/// A variant's label, at most 80 characters: whole card names, then "+N".
pub(crate) fn deck_label(deck: &Value) -> String {
    let seed = &deck["seed"];
    let names = card_names(deck);
    let mut label = format!("Deck {seed}: {}", names.join(", "));
    let mut kept = names.len().saturating_sub(1);
    while label.chars().count() > 80 && kept > 0 {
        label = format!(
            "Deck {seed}: {} +{}",
            names[..kept].join(", "),
            names.len() - kept
        );
        kept -= 1;
    }
    label
}

/// The composition input with the deck's seed, transition and entrance, and the card tags it used.
pub(crate) fn deck_composition(input: &Object, deck: &Value) -> (Object, Vec<String>) {
    let tags = card_tags(deck);
    let transition = tags.iter().find_map(|tag| deck_transition(tag));
    let enter = tags.iter().find_map(|tag| deck_entrance(tag));
    let applied = tags
        .iter()
        .filter(|tag| {
            (transition.is_some() && deck_transition(tag) == transition)
                || (enter.is_some() && deck_entrance(tag) == enter)
        })
        .cloned()
        .collect();
    let seed = deck["seed"].as_u64().unwrap_or(1);
    let mut out = input.clone();
    if let Some(beats) = out.get_mut("beats").and_then(Value::as_array_mut) {
        for (index, beat) in beats.iter_mut().enumerate() {
            let Some(beat) = beat.as_object_mut() else {
                continue;
            };
            if let Some(transition) = transition.filter(|_| index > 0) {
                beat.insert("transition".into(), json!(transition));
            }
            if let Some(enter) = enter {
                beat.insert("enter".into(), json!(enter));
            }
            if beat.contains_key("seed") {
                beat.insert("seed".into(), json!(seed + index as u64));
            }
        }
    }
    out.insert("seed".into(), json!(seed));
    (out, applied)
}

/// Composes with `compose`; a beat whose recipe does not offer the deck's entrance keeps its own
/// (the refusal names the beat).
pub(crate) fn compose_lenient<T>(
    input: Object,
    compose: impl Fn(&Object) -> Result<T, BlocksError>,
) -> Result<T, BlocksError> {
    static BEAT: LazyLock<Regex> = LazyLock::new(|| words(r"beat (\d+)"));
    static ENTER: LazyLock<Regex> = LazyLock::new(|| words(r"\benter\b"));
    let mut current = input;
    let count = current
        .get("beats")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    for _ in 0..=count {
        let error = match compose(&current) {
            Ok(result) => return Ok(result),
            Err(error) => error,
        };
        let message = error.to_string();
        let index = match &error {
            BlocksError::Compose {
                beat: Some(beat), ..
            } => Some(*beat),
            _ => BEAT
                .captures(&message)
                .and_then(|found| found[1].parse::<usize>().ok())
                .and_then(|number| number.checked_sub(1)),
        };
        let beat = index.and_then(|index| {
            current
                .get_mut("beats")?
                .as_array_mut()?
                .get_mut(index)?
                .as_object_mut()
        });
        match beat {
            Some(beat) if ENTER.is_match(&message) && beat.contains_key("enter") => {
                beat.remove("enter");
            }
            _ => return Err(error),
        }
    }
    compose(&current)
}

// An ID not taken yet: the base, else the base numbered from 2.
fn free_id(taken: &mut BTreeSet<String>, base: String) -> String {
    let mut name = base.clone();
    let mut number = 2;
    while taken.contains(&name) {
        name = format!("{base}-{number}");
        number += 1;
    }
    taken.insert(name.clone());
    name
}

// Adds an animation `<layer>.<key>` to a layer; a motion moves the whole layer at once.
fn animate(taken: &mut BTreeSet<String>, layer: &mut Object, key: &str, animation: Value) {
    let layer_id = layer
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut made = json!({ "id": free_id(taken, format!("{layer_id}.{key}")) });
    if animation["kind"] != "effect" {
        made["unit"] = json!("layer");
        made["stagger"] = json!(0);
        made["order"] = json!("forward");
    }
    for (field, value) in animation.as_object().into_iter().flatten() {
        made[field] = value.clone();
    }
    let list = layer.entry("animations").or_insert_with(|| json!([]));
    if let Some(list) = list.as_array_mut() {
        list.push(made);
    }
}

/// The camera and texture cards on the made layers: slow moves on large pictures, an effect layer
/// over the frame, a hit on each headline's entrance. Changes `layers` in place and returns the
/// new layers to add on top and the card tags it used.
pub(crate) fn deck_finish(
    layers: &mut [Object],
    deck: &Value,
    frame: (f64, f64),
    duration: f64,
    id: &str,
    taken: &mut BTreeSet<String>,
) -> (Vec<Object>, Vec<String>) {
    let tags = card_tags(deck);
    let mut applied = Vec::new();
    let mut added = Vec::new();
    let (width, height) = frame;
    let kind = |layer: &Object| {
        layer
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let size = |layer: &Object, key: &str| layer.get(key).and_then(Value::as_f64).unwrap_or(0.0);

    // Camera: a slow push (6% over the scene) or a drift (3% of the width) on each large picture.
    let camera = tags
        .iter()
        .find(|tag| *tag == "slow-push" || *tag == "drift");
    let large: Vec<usize> = (0..layers.len())
        .filter(|&index| {
            let layer = &layers[index];
            matches!(kind(layer).as_str(), "image" | "video")
                && size(layer, "width") * size(layer, "height") >= 0.4 * width * height
        })
        .collect();
    if let Some(camera) = camera.filter(|_| !large.is_empty()) {
        for &index in &large {
            let layer = &mut layers[index];
            let grow = 1.06;
            // The camera takes the place of the picture's own hold drift; its exit then starts
            // from where the picture rests again.
            if let Some(list) = layer.get_mut("animations").and_then(Value::as_array_mut) {
                let hold = list.iter().position(|animation| {
                    animation["id"].as_str().unwrap_or("").ends_with(".hold")
                });
                if let Some(hold) = hold {
                    let hold = list.remove(hold);
                    let shift = |axis: &str| {
                        hold["to"][axis].as_f64().unwrap_or(0.0)
                            - hold["from"][axis].as_f64().unwrap_or(0.0)
                    };
                    let (dx, dy) = (shift("x"), shift("y"));
                    for exit in list
                        .iter_mut()
                        .filter(|animation| animation["kind"] == "out")
                    {
                        for side in ["from", "to"] {
                            let Some(side) = exit.get_mut(side).and_then(Value::as_object_mut)
                            else {
                                continue;
                            };
                            for (axis, by) in [("x", dx), ("y", dy)] {
                                if let Some(value) = side.get(axis).and_then(Value::as_f64) {
                                    side.insert(axis.into(), json!(round(value - by)));
                                }
                            }
                        }
                    }
                }
            }
            let x = size(layer, "x");
            let push = camera == "slow-push";
            animate(
                taken,
                layer,
                camera,
                json!({
                    "name": if push { "Slow push" } else { "Drift" }, "kind": "custom", "start": 0,
                    "duration": round(duration), "easing": DRIFT,
                    "from": if push { json!({ "scaleX": 1, "scaleY": 1 }) } else { json!({ "scaleX": grow, "scaleY": grow, "x": x }) },
                    "to": if push { json!({ "scaleX": grow, "scaleY": grow }) } else { json!({ "scaleX": grow, "scaleY": grow, "x": (x - width * 0.03).round() }) },
                }),
            );
        }
        applied.push(camera.clone());
    }
    // Texture over the frame: drifting dust or light leaks, never over 60% opacity.
    for tag in tags.iter().filter(|tag| overlay(tag).is_some()) {
        let name = if tag == "particles" {
            "Dust"
        } else {
            "Light leaks"
        };
        let mut layer = kino_blocks::scene::values::create_layer(
            kino_schema::LayerType::Rectangle,
            json!({
                "id": free_id(taken, format!("{id}-{tag}")), "name": name,
                "x": 0, "y": 0, "width": width, "height": height, "fillEnabled": false, "strokeWidth": 0,
                "blendMode": "screen", "opacity": 0.6, "role": "decor", "allowOverlap": true,
            }),
        );
        animate(
            taken,
            &mut layer,
            "fx",
            json!({
                "name": name, "kind": "effect", "effect": overlay(tag), "start": 0,
                "duration": round(duration), "easing": DRIFT, "to": {},
            }),
        );
        added.push(layer);
        applied.push(tag.clone());
    }
    // A short hit on each headline as it enters.
    for tag in tags.iter() {
        let Some(effect) = headline_hit(tag) else {
            continue;
        };
        let ranged =
            effect_definition(effect).is_ok_and(|definition| definition.kind == EffectKind::Ranged);
        let mut any = false;
        for layer in layers.iter_mut() {
            let role = layer.get("role").and_then(Value::as_str).unwrap_or("");
            if kind(layer) != "text" || !matches!(role, "headline" | "hero") {
                continue;
            }
            any = true;
            let entrance = layer
                .get("animations")
                .and_then(Value::as_array)
                .and_then(|list| list.iter().find(|animation| animation["kind"] == "in"))
                .map(|animation| animation["start"].clone());
            let Some(start) = entrance else { continue };
            let mut hit = json!({
                "name": if tag == "rgb-split" { "RGB split" } else { "Zoom blur" }, "kind": "effect",
                "effect": effect, "start": start, "duration": 0.3, "easing": HIT,
                "from": { "amount": 0.3 }, "to": { "amount": 0 },
            });
            if ranged {
                hit["keepStill"] = json!("off");
            }
            animate(taken, layer, tag, hit);
        }
        if any {
            applied.push(tag.clone());
        }
    }
    (added, applied)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_deal_is_the_same_for_the_same_project_and_reroll_and_differs_by_reroll() {
        let material = Material::default();
        let inputs = DealInputs {
            style: None,
            material: &material,
            recent: HashSet::new(),
        };
        let first = deal_deck("project-a", 1, &inputs);
        assert_eq!(first, deal_deck("project-a", 1, &inputs));
        assert_eq!(first["seed"], json!(project_seed("project-a") + 1));
        assert_ne!(first["cards"], deal_deck("project-a", 2, &inputs)["cards"]);
        // One card per group at least, never a plain or loud card, at most one default card.
        let tags = card_tags(&first);
        for group in DECK_GROUPS {
            assert!(
                first["cards"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|card| card["group"] == group),
                "{first}"
            );
        }
        assert!(
            tags.iter().all(
                |tag| !PLAIN_TAGS.contains(&tag.as_str()) && !LOUD_TAGS.contains(&tag.as_str())
            )
        );
        assert!(
            tags.iter()
                .filter(|tag| DEFAULT_SET.contains(&tag.as_str()))
                .count()
                <= 1
        );
        // The same hands engine/deck.js dealDeck deals for words without pictures.
        let words = Material {
            known: true,
            text: true,
            ..Material::default()
        };
        assert_eq!(
            SHEETS.iter().filter(|sheet| sheet.deal).count(),
            59,
            "moves the deck may deal"
        );
        let inputs = DealInputs {
            style: None,
            material: &words,
            recent: HashSet::new(),
        };
        let hand = |reroll| {
            let deck = deal_deck("project-a", reroll, &inputs);
            (
                deck["seed"].clone(),
                card_tags(&deck),
                deck["setPiece"]["name"].clone(),
            )
        };
        assert_eq!(
            hand(1),
            (
                json!(784),
                [
                    "blur-through",
                    "parallax",
                    "punch-in",
                    "type-letters",
                    "speed-lines"
                ]
                .map(String::from)
                .to_vec(),
                json!("light-shape")
            )
        );
        assert_eq!(
            hand(2),
            (
                json!(785),
                [
                    "zoom-through",
                    "fade-black",
                    "drift",
                    "type-kinetic",
                    "motion-blur"
                ]
                .map(String::from)
                .to_vec(),
                json!("headline-write")
            )
        );
    }

    #[test]
    fn deck_cards_set_the_transition_entrance_and_label() {
        let deck = json!({ "seed": 42, "cards": [{ "tag": "push-transition" }, { "tag": "type-pop" }, { "tag": "drift" }], "setPiece": { "name": "some-move-with-a-very-long-name-that-goes-past-the-limit-of-eighty" } });
        let input =
            json!({ "seed": 3, "beats": [{ "recipe": "a", "seed": 9 }, { "recipe": "b" }] });
        let (made, applied) = deck_composition(input.as_object().unwrap(), &deck);
        assert_eq!(applied, ["push-transition", "type-pop"]);
        assert_eq!(made["seed"], json!(42));
        assert_eq!(
            made["beats"][0],
            json!({ "recipe": "a", "seed": 42, "enter": "pop" })
        );
        assert_eq!(
            made["beats"][1],
            json!({ "recipe": "b", "enter": "pop", "transition": "push" })
        );
        assert_eq!(
            deck_label(&deck),
            "Deck 42: push-transition, type-pop, drift +1"
        );
        // A texture card adds a whole layer (every default filled in) with its effect.
        let dust = json!({ "seed": 1, "cards": [{ "tag": "particles" }] });
        let mut taken = BTreeSet::from(["s2-deck-particles".to_string()]);
        let (added, applied) =
            deck_finish(&mut [], &dust, (1920.0, 1080.0), 4.0, "s2-deck", &mut taken);
        assert_eq!(applied, ["particles"]);
        let layer: kino_schema::Layer =
            serde_json::from_value(Value::Object(added[0].clone())).unwrap();
        assert_eq!(
            (layer.id.as_str(), layer.name.as_str()),
            ("s2-deck-particles-2", "Dust")
        );
        assert_eq!(added[0]["animations"][0]["effect"], json!("dust"));
    }
}
