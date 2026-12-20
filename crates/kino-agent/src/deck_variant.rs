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

use std::collections::{BTreeSet, HashMap, HashSet};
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
/// The other projects whose decks and 6-axis house fingerprints the deal steers away from.
pub(crate) const RECENT_PROJECTS: usize = 18;

/// Guaranteed-contrast studio palette spanning light, chromatic, neutral, and dark worlds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StudioPalette {
    pub name: &'static str,
    pub polarity: &'static str,
    pub bg_hex: &'static str,
    pub fg_hex: &'static str,
    pub accent_hex: &'static str,
}

/// Curated studio palettes (60% non-dark worlds, all verified WCAG >= 7.0:1 fg/bg contrast).
pub(crate) const STUDIO_PALETTES: [StudioPalette; 10] = [
    StudioPalette {
        name: "warm-paper",
        polarity: "light",
        bg_hex: "#F6F2EA",
        fg_hex: "#18181B",
        accent_hex: "#C84B31",
    },
    StudioPalette {
        name: "deep-cobalt",
        polarity: "chromatic",
        bg_hex: "#142E63",
        fg_hex: "#F7F8FA",
        accent_hex: "#F2C14E",
    },
    StudioPalette {
        name: "cool-mist",
        polarity: "light",
        bg_hex: "#EEF2F6",
        fg_hex: "#12161C",
        accent_hex: "#1D4ED8",
    },
    StudioPalette {
        name: "forest-editorial",
        polarity: "chromatic",
        bg_hex: "#16382C",
        fg_hex: "#F2F5EE",
        accent_hex: "#E8985E",
    },
    StudioPalette {
        name: "obsidian-studio",
        polarity: "dark",
        bg_hex: "#0F1115",
        fg_hex: "#F5F3EE",
        accent_hex: "#FF5A36",
    },
    StudioPalette {
        name: "sand-stone",
        polarity: "neutral",
        bg_hex: "#E7DFD3",
        fg_hex: "#1E1B18",
        accent_hex: "#9A3412",
    },
    StudioPalette {
        name: "terracotta-clay",
        polarity: "chromatic",
        bg_hex: "#8F341D",
        fg_hex: "#FAF6F0",
        accent_hex: "#F3D382",
    },
    StudioPalette {
        name: "slate-architect",
        polarity: "neutral",
        bg_hex: "#262B34",
        fg_hex: "#F4F5F7",
        accent_hex: "#7DD3FC",
    },
    StudioPalette {
        name: "ivory-swiss",
        polarity: "light",
        bg_hex: "#FAF8F5",
        fg_hex: "#111317",
        accent_hex: "#D9381E",
    },
    StudioPalette {
        name: "charcoal-velvet",
        polarity: "dark",
        bg_hex: "#141318",
        fg_hex: "#F3EFEA",
        accent_hex: "#C084FC",
    },
];

/// Open-foundry `(display, body, font_class)` triples from `assets/foundry-fonts.json`
/// (zero Inter/Montserrat/Anton defaults).
pub(crate) const OPEN_FOUNDRY_PAIRS: [(&str, &str, &str); 16] = [
    ("Sporting Grotesque", "Absans", "grotesque"),
    ("Mazius Display", "Schibsted Grotesk", "editorial-serif"),
    ("Apfel Grotezk", "Commit Mono", "technical-mono"),
    ("Ribes", "Instrument Sans", "condensed-impact"),
    ("Mattone", "Hanken Grotesk", "geometric-display"),
    ("Ortica", "Familjen Grotesk", "editorial-serif"),
    ("Ronzino", "Necto Mono", "grotesque"),
    ("Format 1452", "Manrope", "technical-mono"),
    ("Coconat", "DM Sans", "editorial-serif"),
    ("Big Shoulders", "Instrument Sans", "condensed-impact"),
    ("Messapia", "Karla", "geometric-display"),
    ("Sprat", "Work Sans", "editorial-serif"),
    (
        "Aujournuit Condensed",
        "Plus Jakarta Sans",
        "condensed-impact",
    ),
    ("Sneaky Times", "Departure Mono", "technical-mono"),
    ("Unbounded", "Courrrier", "geometric-display"),
    ("Halibut", "Geist", "editorial-serif"),
];

const NARRATIVE_FORMS: [&str; 8] = [
    "daylight-editorial",
    "cold-open-doc",
    "swiss-kinetic-print",
    "ui-as-cinema",
    "sound-led-montage",
    "tactile-cutout",
    "contrast-cut-teaser",
    "nocturnal-architecture",
];

const OPENING_DEVICES: [&str; 6] = [
    "cold-open-footage",
    "ui-macro",
    "voice-lead",
    "kinetic-headline",
    "split-frame-hook",
    "title-card",
];

const ENDING_DEVICES: [&str; 6] = [
    "footage-hold",
    "product-freeze",
    "statement-card",
    "cut-to-beat",
    "split-outro",
    "logo-lockup",
];

const REVEAL_GRAMMARS: [&str; 5] = ["words", "letters", "slides", "clip", "whole"];

/// Compute sRGB WCAG 2.1 contrast ratio between two `#RRGGBB` hex colors (`1.0..=21.0`).
pub(crate) fn wcag_contrast_ratio(hex_a: &str, hex_b: &str) -> f64 {
    let parse = |hex: &str| -> (u8, u8, u8) {
        let c = hex.trim().trim_start_matches('#');
        if c.len() < 6 {
            return (128, 128, 128);
        }
        (
            u8::from_str_radix(&c[0..2], 16).unwrap_or(128),
            u8::from_str_radix(&c[2..4], 16).unwrap_or(128),
            u8::from_str_radix(&c[4..6], 16).unwrap_or(128),
        )
    };
    let lin = |ch: u8| -> f64 {
        let s = f64::from(ch) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    let lum = |(r, g, b): (u8, u8, u8)| 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
    let la = lum(parse(hex_a));
    let lb = lum(parse(hex_b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Choose `#141418` or `#F7F6F2` foreground text color maximizing WCAG contrast on `bg_hex`.
pub(crate) fn guaranteed_contrast_fg(bg_hex: &str) -> &'static str {
    let dark_fg = "#141418";
    let light_fg = "#F7F6F2";
    if wcag_contrast_ratio(bg_hex, dark_fg) >= wcag_contrast_ratio(bg_hex, light_fg) {
        dark_fg
    } else {
        light_fg
    }
}

/// Zero-HouseMemory deterministic palette pick seeded by `project_id` (safe for `status` hot path).
pub(crate) fn seeded_studio_palette(project_id: &str) -> &'static StudioPalette {
    let idx = (project_seed(project_id) as usize) % STUDIO_PALETTES.len();
    &STUDIO_PALETTES[idx]
}

/// Zero-HouseMemory deterministic open-foundry font pair seeded by `project_id` (safe for `status`).
pub(crate) fn seeded_open_foundry_pair(project_id: &str) -> (&'static str, &'static str) {
    let idx = (project_seed(project_id) as usize) % OPEN_FOUNDRY_PAIRS.len();
    let (display, body, _) = OPEN_FOUNDRY_PAIRS[idx];
    (display, body)
}

/// 6-axis novelty-repelled direction chosen via farthest-point sampling against recent `HouseMemory`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NoveltyDirection {
    pub palette: StudioPalette,
    pub font_class: &'static str,
    pub display_font: &'static str,
    pub body_font: &'static str,
    pub dominant_reveal: &'static str,
    pub narrative_form: &'static str,
    pub opening_device: &'static str,
    pub ending_device: &'static str,
    pub min_house_distance: f32,
}

impl NoveltyDirection {
    pub fn to_json(&self) -> Value {
        json!({
            "palette": self.palette.name,
            "worldPolarity": self.palette.polarity,
            "primaryBgHex": self.palette.bg_hex,
            "fgHex": self.palette.fg_hex,
            "accentHex": self.palette.accent_hex,
            "fontClass": self.font_class,
            "displayFont": self.display_font,
            "bodyFont": self.body_font,
            "dominantReveal": self.dominant_reveal,
            "narrativeForm": self.narrative_form,
            "openingDevice": self.opening_device,
            "endingDevice": self.ending_device,
            "minHouseDistance": ((self.min_house_distance * 100.0).round() / 100.0),
        })
    }

    pub fn to_fingerprint(&self) -> kino_store::agent_state::HouseFingerprint {
        let grade_l = match self.palette.polarity {
            "light" => 0.88,
            "neutral" => 0.55,
            "chromatic" => 0.42,
            _ => 0.14,
        };
        let style_vec = kino_schema::dna::DnaStyleVector {
            grade_l,
            chroma: if self.palette.polarity == "chromatic" {
                0.22
            } else {
                0.04
            },
            ..kino_schema::dna::DnaStyleVector::default()
        };
        kino_store::agent_state::HouseFingerprint {
            fingerprint_version: Some(kino_store::agent_state::HOUSE_FINGERPRINT_VERSION),
            world_polarity: Some(self.palette.polarity.to_string()),
            primary_bg_hex: Some(self.palette.bg_hex.to_string()),
            display_fonts: vec![self.display_font.to_string()],
            body_fonts: vec![self.body_font.to_string()],
            dominant_reveal: Some(self.dominant_reveal.to_string()),
            narrative_form: Some(self.narrative_form.to_string()),
            opening_device: Some(self.opening_device.to_string()),
            ending_device: Some(self.ending_device.to_string()),
            dna_style_vec: Some(style_vec),
            ..kino_store::agent_state::HouseFingerprint::default()
        }
    }
}

fn pick_farthest_label<'a>(
    candidates: &[&'a str],
    recent_values: &[Option<String>],
    seed_offset: usize,
) -> &'a str {
    let n = candidates.len();
    let mut best_idx = seed_offset % n;
    let mut best_penalty = f64::INFINITY;
    for step in 0..n {
        let idx = (seed_offset + step) % n;
        let cand = candidates[idx];
        let mut penalty = 0.0_f64;
        for (rank, val) in recent_values.iter().enumerate() {
            if val.as_deref().is_some_and(|v| v.eq_ignore_ascii_case(cand)) {
                // Stronger repulsion for immediate predecessors + linear count weight across window.
                let recency_boost = if rank == 0 {
                    4.0
                } else {
                    0.86_f64.powi(rank as i32)
                };
                penalty += 1.0 + recency_boost;
            }
        }
        if penalty < best_penalty - 1e-9 {
            best_penalty = penalty;
            best_idx = idx;
        }
    }
    candidates[best_idx]
}

/// Farthest-point / novelty repulsion direction selector across the last `max_projects` (15-20)
/// `HouseMemory` projects. Actively pushes away from recent palettes/polarities, font families &
/// classes, narrative forms, opening/ending devices, and reveal grammars.
pub(crate) fn choose_novel_direction(
    project_id: &str,
    house: &[kino_store::HouseMemoryRecord],
    max_projects: usize,
) -> NoveltyDirection {
    let seed = project_seed(project_id) as usize;
    let sorted = crate::direction_lock::sort_house_newest_first(house);
    let recent_fps: Vec<kino_store::agent_state::HouseFingerprint> = sorted
        .into_iter()
        .take(max_projects)
        .map(kino_store::HouseMemoryRecord::fingerprint)
        .collect();

    // 1. Palette & polarity farthest-point pick (balancing non-dark >= 50% and repelling recent bg).
    let recent_polarities: Vec<Option<String>> = recent_fps
        .iter()
        .map(|fp| fp.world_polarity.clone())
        .collect();
    let recent_hexes: Vec<Option<String>> = recent_fps
        .iter()
        .map(|fp| fp.primary_bg_hex.clone())
        .collect();
    let dark_count = recent_polarities
        .iter()
        .filter(|p| p.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("dark")))
        .count();
    let mut best_pal_idx = seed % STUDIO_PALETTES.len();
    let mut best_pal_penalty = f64::INFINITY;
    for step in 0..STUDIO_PALETTES.len() {
        let idx = (seed + step) % STUDIO_PALETTES.len();
        let pal = STUDIO_PALETTES[idx];
        let mut penalty = 0.0_f64;
        for (rank, (pol, hex)) in recent_polarities
            .iter()
            .zip(recent_hexes.iter())
            .enumerate()
        {
            let decay = if rank == 0 {
                4.5
            } else {
                0.86_f64.powi(rank as i32)
            };
            if pol
                .as_deref()
                .is_some_and(|p| p.eq_ignore_ascii_case(pal.polarity))
            {
                penalty += 1.2 + decay;
            }
            if hex
                .as_deref()
                .is_some_and(|h| h.eq_ignore_ascii_case(pal.bg_hex))
            {
                penalty += 2.0 + decay;
            }
        }
        // Prevent dark-world mode collapse whenever dark share reaches >= 30% of recent batch.
        if pal.polarity == "dark"
            && !recent_fps.is_empty()
            && dark_count * 10 >= recent_fps.len() * 3
        {
            penalty += 3.5;
        }
        if penalty < best_pal_penalty - 1e-9 {
            best_pal_penalty = penalty;
            best_pal_idx = idx;
        }
    }
    let palette = STUDIO_PALETTES[best_pal_idx];

    // 2. Open-foundry font pair + font class farthest-point pick.
    let recent_font_sets: Vec<Vec<String>> = recent_fps
        .iter()
        .map(kino_store::agent_state::HouseFingerprint::all_fonts_lower)
        .collect();
    let font_class_of = |font_lower: &str| -> Option<&'static str> {
        OPEN_FOUNDRY_PAIRS
            .iter()
            .find(|(d, b, _)| {
                d.eq_ignore_ascii_case(font_lower) || b.eq_ignore_ascii_case(font_lower)
            })
            .map(|(_, _, cls)| *cls)
    };
    let mut best_font_idx = seed % OPEN_FOUNDRY_PAIRS.len();
    let mut best_font_penalty = f64::INFINITY;
    for step in 0..OPEN_FOUNDRY_PAIRS.len() {
        let idx = (seed + step) % OPEN_FOUNDRY_PAIRS.len();
        let (disp, body, cls) = OPEN_FOUNDRY_PAIRS[idx];
        let mut penalty = 0.0_f64;
        for (rank, used) in recent_font_sets.iter().enumerate() {
            let decay = if rank == 0 {
                5.0
            } else {
                0.88_f64.powi(rank as i32)
            };
            if used.iter().any(|f| f.eq_ignore_ascii_case(disp)) {
                penalty += 4.0 + decay * 2.0;
            }
            if used.iter().any(|f| f.eq_ignore_ascii_case(body)) {
                penalty += 1.5 + decay;
            }
            if used.iter().any(|f| font_class_of(f) == Some(cls)) {
                penalty += 0.6 + decay * 0.5;
            }
        }
        if penalty < best_font_penalty - 1e-9 {
            best_font_penalty = penalty;
            best_font_idx = idx;
        }
    }
    let (display_font, body_font, font_class) = OPEN_FOUNDRY_PAIRS[best_font_idx];

    // 3. Narrative form, opening device, ending device, and dominant reveal farthest-point picks.
    let narrative_form = pick_farthest_label(
        &NARRATIVE_FORMS,
        &recent_fps
            .iter()
            .map(|fp| fp.narrative_form.clone())
            .collect::<Vec<_>>(),
        seed,
    );
    let opening_device = pick_farthest_label(
        &OPENING_DEVICES,
        &recent_fps
            .iter()
            .map(|fp| fp.opening_device.clone())
            .collect::<Vec<_>>(),
        seed.wrapping_add(3),
    );
    let ending_device = pick_farthest_label(
        &ENDING_DEVICES,
        &recent_fps
            .iter()
            .map(|fp| fp.ending_device.clone())
            .collect::<Vec<_>>(),
        seed.wrapping_add(7),
    );
    let dominant_reveal = pick_farthest_label(
        &REVEAL_GRAMMARS,
        &recent_fps
            .iter()
            .map(|fp| fp.dominant_reveal.clone())
            .collect::<Vec<_>>(),
        seed.wrapping_add(11),
    );

    let mut chosen = NoveltyDirection {
        palette,
        font_class,
        display_font,
        body_font,
        dominant_reveal,
        narrative_form,
        opening_device,
        ending_device,
        min_house_distance: 1.0,
    };
    if !recent_fps.is_empty() {
        let cand_fp = chosen.to_fingerprint();
        let min_d = recent_fps
            .iter()
            .filter_map(|other| cand_fp.six_axis_distance(other))
            .fold(1.0_f32, f32::min);
        chosen.min_house_distance = min_d;
    }
    chosen
}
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

// The made cards (one-call treatments), dealt only on evidence: a measured fact that holds, or a
// technique the project's labeled references show.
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
    /// The clips with a face kino found or a subject the agent marked (a card's why counts them).
    pub subject_clips: usize,
    pub cut_out: bool,
    /// The lines the clips say (saved transcripts).
    pub lines: usize,
    /// The files that are dark.
    pub dark: usize,
}

/// What kino measured about the footage, from saved files only (never a new decode): the files
/// with a face, the lines the clips say and the dark files (engine/deck.js materialOf facts).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct FootageFacts {
    pub face_clips: usize,
    pub lines: usize,
    pub dark_clips: usize,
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
            "lines" => self.lines > 0,
            "dark" => self.dark > 0,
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

/// The material a document, the brief's made_from words and the footage facts show
/// (engine/deck.js materialOf).
pub(crate) fn material_of(document: &Value, made_from: &str, facts: &FootageFacts) -> Material {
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
    // A file with a face kino found is a subject, and so is a box the agent marked (mark_subject).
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
    let subject_clips = marked.len().max(facts.face_clips);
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
        subject: subject_clips > 0,
        subject_clips,
        cut_out: subject_clips > 0 && picture_count > 0,
        lines: facts.lines,
        dark: facts.dark_clips,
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
/// current + 1 to current + count, dealt from the brief's style, the material, the footage facts,
/// the labeled references, recent decks, and the last `RECENT_PROJECTS` house memory entries.
pub(crate) fn next_decks_with_house(
    document: &Document,
    state: &kino_store::AgentState,
    recent: &[RecentDeckEntry],
    house: &[kino_store::HouseMemoryRecord],
    count: usize,
    found: (&FootageFacts, &[Evidence]),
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
    let (facts, evidence) = found;
    let material = material_of(&doc, &line("made_from"), facts);
    let media = media_keys(&doc);
    let story = story_of(
        &brief
            .fields
            .get("message")
            .map_or(String::new(), |l| l.text.clone()),
    );
    let asks: Vec<String> = brief.asks.iter().map(|ask| ask.text.clone()).collect();
    let asked = asked_moves(&asks);
    let recent_set = recent_tags(recent, &media, &story);
    let tag_weights = house_tag_weights(house, recent, &media, &story, RECENT_PROJECTS);
    let novelty = choose_novel_direction(&document.id, house, RECENT_PROJECTS);
    let inputs = DealInputs {
        style: style.as_ref(),
        material: &material,
        recent: recent_set,
        evidence,
        asked: &asked,
    };
    let current = state
        .deck
        .as_ref()
        .and_then(|deck| deck.get("reroll"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    (1..=count as u64)
        .map(|step| {
            let mut dealt = deal_deck_with_weights(
                &document.id,
                (current + step) as u32,
                &inputs,
                &tag_weights,
            );
            dealt["novelty"] = novelty.to_json();
            dealt
        })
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

// At most MOST_LABELED cards of a hand come from labeled references, and at most LABELS_PER_REF
// from one reference (at most half of a hand of 6 or more).
const MOST_LABELED: usize = 3;
const LABELS_PER_REF: usize = 2;

// The on-screen kinds a label names, as the made card that builds them. A guess: "spoken" is a
// line a clip says, "composite" most often a subject cut out over another picture; the label's
// words decide the rest.
fn kind_names(kind: &str) -> &'static [&'static str] {
    match kind {
        "spoken" => &["keep_line"],
        "composite" => &["cut_out"],
        _ => &[],
    }
}

// What a card the deck can deal is: a technique of the four groups, or a made card.
fn dealable_name(name: &str) -> bool {
    MADE_CARDS.iter().any(|card| card.name == name) || {
        let group = group_of(name);
        DECK_GROUPS.contains(&group) && dealable_tags(group).contains(&name)
    }
}

/// One deck name the project's labeled references show, and the references that show it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Evidence {
    pub name: String,
    pub refs: Vec<String>,
}

/// What the project's labeled references show, as deck names, most references first
/// (backend/agent/deck.mjs labelEvidence). `refs` is each saved reference's id and labels.
pub(crate) fn label_evidence(
    refs: &[(String, Vec<crate::references::SeenLabel>)],
) -> Vec<Evidence> {
    let tags: Vec<&str> = DECK_GROUPS.into_iter().flat_map(dealable_tags).collect();
    let mut found: Vec<Evidence> = Vec::new();
    for (id, seen) in refs {
        let mut names: Vec<String> = Vec::new();
        let mut add = |name: &str| {
            if !names.iter().any(|one| one == name) {
                names.push(name.to_string());
            }
        };
        for entry in seen {
            for kind in &entry.kinds {
                kind_names(kind).iter().for_each(|name| add(name));
            }
            for name in crate::seen_names::seen_name_list(&entry.words) {
                add(&name);
            }
            // A technique named in the words ("dissolve", "punch in"), by its tag with spaces.
            let text = format!(" {} ", crate::seen_names::plain_words(&entry.words));
            for tag in &tags {
                if text.contains(&format!(" {} ", tag.replace('-', " "))) {
                    add(tag);
                }
            }
        }
        for name in names.into_iter().filter(|name| dealable_name(name)) {
            match found.iter_mut().find(|entry| entry.name == name) {
                Some(entry) => entry.refs.push(id.clone()),
                None => found.push(Evidence {
                    name,
                    refs: vec![id.clone()],
                }),
            }
        }
    }
    found.sort_by(|a, b| {
        b.refs
            .len()
            .cmp(&a.refs.len())
            .then_with(|| a.name.cmp(&b.name))
    });
    found
}

/// What a deal reads besides the project and the reroll.
pub(crate) struct DealInputs<'a> {
    pub style: Option<&'a StyleContext>,
    pub material: &'a Material,
    /// Tags and move names the last few other projects were dealt or used.
    pub recent: HashSet<String>,
    /// What the labeled references show ([`label_evidence`]).
    pub evidence: &'a [Evidence],
    /// The moves the person's stored ask names ([`asked_moves`]).
    pub asked: &'a [Value],
}

/// The moves the deck may deal as a set piece. The original's move list ends with each renamed
/// move's new sheet again (kicker-headline is headline-write), so the same seed draws the same set
/// piece and a word counts the same moves.
fn dealt_moves() -> Vec<&'static Sheet> {
    let renamed = RENAMED_MOVES
        .iter()
        .filter_map(|name| SHEETS.iter().find(|sheet| sheet.name == *name));
    SHEETS
        .iter()
        .chain(renamed)
        .filter(|sheet| sheet.deal)
        .collect()
}

// Words too plain to point at one move (engine/askWords.js PLAIN).
const PLAIN_WORDS: &[&str] = &[
    "about",
    "after",
    "again",
    "also",
    "back",
    "before",
    "being",
    "best",
    "both",
    "come",
    "could",
    "each",
    "edit",
    "even",
    "every",
    "from",
    "give",
    "have",
    "here",
    "into",
    "just",
    "like",
    "look",
    "make",
    "made",
    "more",
    "most",
    "much",
    "need",
    "only",
    "over",
    "some",
    "such",
    "than",
    "that",
    "their",
    "them",
    "then",
    "there",
    "these",
    "they",
    "this",
    "very",
    "want",
    "what",
    "when",
    "where",
    "which",
    "while",
    "with",
    "would",
    "your",
    "video",
    "clip",
    "clips",
    "shot",
    "shots",
    "second",
    "seconds",
    "please",
    "something",
    "really",
    "the",
    "and",
    "for",
    "our",
    "new",
    "its",
    "you",
    "can",
    "get",
    "has",
    "his",
    "her",
    "one",
    "two",
    "all",
    "any",
    "but",
    "not",
    "out",
    "own",
    "how",
    "why",
    "who",
    "use",
    "via",
    "per",
    "way",
    "let",
    "too",
    "off",
    "now",
    "lot",
    "bit",
    "yet",
    "are",
    "was",
    "him",
    "she",
    "my",
    "end",
    "big",
    "few",
    "set",
    "put",
    "add",
    "app",
];

// Lowercase words of 3 or more letters, plain words left out, each once (askWords.js askWords).
pub(crate) fn plain_ask_words(text: &str) -> Vec<String> {
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z][a-z']*[a-z]").unwrap());
    let lower = text.to_lowercase();
    let mut found: Vec<String> = Vec::new();
    for word in WORD.find_iter(&lower) {
        let word = word.as_str();
        let word = word.strip_suffix("'s").unwrap_or(word).to_string();
        if word.len() >= 3 && !PLAIN_WORDS.contains(&word.as_str()) && !found.contains(&word) {
            found.push(word);
        }
    }
    found
}

// A word and its plural or -ing form count as the same word (askWords.js forms).
pub(crate) fn word_forms(word: &str) -> Vec<String> {
    let stem = word
        .strip_suffix("es")
        .or_else(|| word.strip_suffix('s'))
        .or_else(|| word.strip_suffix("ing"))
        .unwrap_or(word);
    vec![
        word.to_string(),
        format!("{word}s"),
        format!("{word}es"),
        format!("{word}ing"),
        stem.to_string(),
    ]
}

/// The moves the brief's stored ask names: `[{word, name, named?}]`, one per move in the ask's
/// word order (deck.mjs askedMoves with engine/askWords.js askMatches). named: the word is in the
/// move's own name, the strong match. A word found in more than 3 moves points at none of them.
pub(crate) fn asked_moves(asks: &[String]) -> Vec<Value> {
    let text = asks.join(" ");
    if text.trim().is_empty() {
        return Vec::new();
    }
    static LETTERS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z]+").unwrap());
    let words_of = |text: &str| -> HashSet<String> {
        LETTERS
            .find_iter(&text.to_lowercase())
            .map(|m| m.as_str().to_string())
            .collect()
    };
    let tokens: Vec<(&str, HashSet<String>, HashSet<String>)> = dealt_moves()
        .into_iter()
        .map(|sheet| {
            let all = format!("{} {} {}", sheet.name, sheet.about, sheet.fits);
            (sheet.name.as_str(), words_of(&sheet.name), words_of(&all))
        })
        .collect();
    let mut found = Vec::new();
    let mut named: HashSet<&str> = HashSet::new();
    for word in plain_ask_words(&text) {
        let variants: Vec<String> = word_forms(&word)
            .into_iter()
            .filter(|form| form.len() >= 3)
            .collect();
        let hits: Vec<&(&str, HashSet<String>, HashSet<String>)> = tokens
            .iter()
            .filter(|(_, _, words)| variants.iter().any(|form| words.contains(form)))
            .collect();
        if hits.is_empty() || hits.len() > 3 {
            continue;
        }
        for (name, own, _) in hits {
            if !named.insert(name) {
                continue;
            }
            let mut entry = json!({ "word": word, "name": name });
            if variants.iter().any(|form| own.contains(form)) {
                entry["named"] = json!(true);
            }
            found.push(entry);
        }
    }
    found
}

// The label caps of one deal: a label card is dealt only while they allow.
struct Labels<'a> {
    seen: Vec<(&'a str, &'a [String])>,
    per_ref: std::collections::HashMap<&'a str, usize>,
    labeled: usize,
}

impl<'a> Labels<'a> {
    fn refs(&self, name: &str) -> Option<&'a [String]> {
        self.seen
            .iter()
            .rev()
            .find(|(one, _)| *one == name)
            .map(|(_, refs)| *refs)
    }

    fn open(&self, name: &str) -> bool {
        self.refs(name).is_some_and(|refs| {
            self.labeled < MOST_LABELED
                && refs
                    .iter()
                    .all(|id| self.per_ref.get(id.as_str()).copied().unwrap_or(0) < LABELS_PER_REF)
        })
    }

    fn count(&mut self, name: &str) {
        self.labeled += 1;
        for id in self.refs(name).unwrap_or_default() {
            *self.per_ref.entry(id.as_str()).or_insert(0) += 1;
        }
    }
}

/// One hand: `{seed, reroll, cards:[{tag, group, why, refs?}], setPiece:{kind, name, tags, why?}|null}`
/// (engine/deck.js dealDeck).
pub(crate) fn deal_deck(project_id: &str, reroll: u32, inputs: &DealInputs) -> Value {
    deal_deck_with_weights(project_id, reroll, inputs, &HashMap::new())
}

/// Same as [`deal_deck`], with optional recency-decayed per-tag multipliers (`0.05..=1.0`) across
/// 15-20 recent projects so novelty repulsion never saturates into equal weights.
pub(crate) fn deal_deck_with_weights(
    project_id: &str,
    reroll: u32,
    inputs: &DealInputs,
    tag_weights: &HashMap<String, f64>,
) -> Value {
    let seed = project_seed(project_id).wrapping_add(reroll);
    let mut rng = Seeded::new(f64::from(scramble(seed)));
    let material = inputs.material;
    let style = inputs.style;
    let avoids: HashSet<&str> = style
        .map(|s| s.avoids.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let labels = std::cell::RefCell::new(Labels {
        seen: inputs
            .evidence
            .iter()
            .filter(|entry| {
                !entry.name.is_empty()
                    && !entry.refs.is_empty()
                    && !avoids.contains(entry.name.as_str())
            })
            .map(|entry| (entry.name.as_str(), entry.refs.as_slice()))
            .collect(),
        per_ref: std::collections::HashMap::new(),
        labeled: 0,
    });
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
    let recent_mult = |name: &str| -> f64 {
        let lower = name.to_ascii_lowercase();
        if let Some(&w) = tag_weights.get(&lower) {
            w
        } else if recent.contains(&lower) {
            RECENT_WEIGHT
        } else {
            1.0
        }
    };
    let weight_of = |tag: &str| {
        base_weight(tag, material)
            * if guessed.contains(tag) {
                GUESSED_WEIGHT
            } else {
                1.0
            }
            * recent_mult(tag)
            * if labels.borrow().open(tag) {
                EVIDENCE_WEIGHT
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
    let moves = dealt_moves();
    // asked: [{word, name, named?}], the moves the person's own words name ([`asked_moves`]).
    // One whose own name holds the word ("aura" -> energy-aura) and fits the material is the set
    // piece; a word found only in a move's about or fits text weighs it 4x (as a backed tag), since
    // adjectives match loosely there ("calm" -> logo-settle).
    let asked = inputs.asked;
    let asked_name = |entry: &Value| entry["name"].as_str().unwrap_or("").to_string();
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
        let named: Vec<&Value> = asked
            .iter()
            .filter(|entry| {
                entry["named"] == json!(true)
                    && usable.iter().any(|sheet| sheet.name == asked_name(entry))
            })
            .collect();
        if !named.is_empty() {
            let index = ((rng.roll() * named.len() as f64).floor() as usize) % named.len();
            let entry = named[index];
            let sheet = usable
                .iter()
                .find(|sheet| sheet.name == asked_name(entry))?;
            return Some(
                json!({ "kind": "move", "name": sheet.name, "tags": sheet.tags, "word": entry["word"] }),
            );
        }
        if !usable.is_empty() {
            let entries: Vec<(&str, f64)> = usable
                .iter()
                .map(|sheet| {
                    let weight = recent_mult(&sheet.name)
                        * if sheet.tags.iter().any(|tag| backed.contains(&tag.as_str())) {
                            4.0
                        } else {
                            1.0
                        }
                        * if sheet.tags.iter().any(|tag| taken.contains(tag)) {
                            0.3
                        } else {
                            1.0
                        }
                        * if asked.iter().any(|entry| asked_name(entry) == sheet.name) {
                            4.0
                        } else {
                            1.0
                        };
                    (sheet.name.as_str(), weight)
                })
                .collect();
            let name = pick_weighted(rng, &entries)?;
            let sheet = usable.iter().find(|sheet| sheet.name == name)?;
            let mut piece = json!({ "kind": "move", "name": sheet.name, "tags": sheet.tags });
            if let Some(entry) = asked.iter().find(|entry| asked_name(entry) == sheet.name) {
                piece["word"] = entry["word"].clone();
            }
            return Some(piece);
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
            .map(|tag| (tag, recent_mult(tag)))
            .collect();
        let tag = pick_weighted(rng, &entries)?;
        Some(json!({ "kind": "technique", "name": tag, "tags": [tag] }))
    };

    let mut cards: Vec<Value> = Vec::new();
    let mut taken: HashSet<String> = HashSet::new();
    let add = |cards: &mut Vec<Value>, taken: &mut HashSet<String>, tag: &str, why: &str| {
        // A drawn card the references show is a label card: it says so, and counts against the caps.
        let label = why == "deal" && labels.borrow().open(tag);
        if label {
            let refs = labels.borrow().refs(tag).map_or(0, <[String]>::len);
            cards.push(json!({ "tag": tag, "group": group_of(tag), "why": "seen", "refs": refs }));
            labels.borrow_mut().count(tag);
        } else {
            cards.push(json!({ "tag": tag, "group": group_of(tag), "why": why }));
        }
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
    // 3. Made cards, on evidence only: a measured fact that holds, or a reference label.
    for _ in 0..MOST_MADE {
        let entries: Vec<((&MadeCard, bool), f64)> = MADE_CARDS
            .iter()
            .filter(|card| !taken.contains(card.name) && !avoids.contains(card.name))
            .filter(|card| card.needs.iter().all(|need| material.has(need)))
            .filter_map(|card| {
                let fact = card.fact.is_some_and(|fact| material.has(fact)) && !card.loud;
                let open = labels.borrow().open(card.name);
                let refs = labels.borrow().refs(card.name).map_or(0, <[String]>::len);
                let weight = if open {
                    EVIDENCE_WEIGHT * refs as f64
                } else {
                    0.0
                } + if fact { EVIDENCE_WEIGHT } else { 0.0 };
                (fact || open).then_some(((card, open), weight))
            })
            .collect();
        let Some((card, label)) = pick_weighted(&mut rng, &entries) else {
            break;
        };
        // A label wins the why when both hold: the reference is the stronger reason to build it.
        if label {
            let refs = labels.borrow().refs(card.name).map_or(0, <[String]>::len);
            cards.push(json!({ "tag": card.name, "group": "made", "why": "seen", "refs": refs }));
            labels.borrow_mut().count(card.name);
        } else {
            cards.push(
                json!({ "tag": card.name, "group": "made", "why": "fact", "fact": card.fact }),
            );
        }
        taken.insert(card.name.to_string());
    }
    // 4. The set piece, when the signature did not deal one.
    if set_piece.is_none() {
        set_piece = draw_set_piece(&mut rng, &taken, false);
    }
    // At most half the hand from labels: a small hand drops its last label made card.
    loop {
        let from_labels = cards.iter().filter(|card| card["why"] == "seen").count();
        if from_labels * 2 <= cards.len() + usize::from(set_piece.is_some()) {
            break;
        }
        let Some(last) = cards
            .iter()
            .rposition(|card| card["why"] == "seen" && card["group"] == "made")
        else {
            break;
        };
        cards.remove(last);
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

/// Compute recency-decayed weight multipliers (`0.06..=1.0`) for tags and move names across
/// the newest `max_projects` house memory entries and recent decks so 15-20 project repulsion
/// preserves contrast between unused, old, and immediately repeated motifs.
pub(crate) fn house_tag_weights(
    house: &[kino_store::HouseMemoryRecord],
    recent: &[RecentDeckEntry],
    media: &[String],
    story: &str,
    max_projects: usize,
) -> HashMap<String, f64> {
    let mut usage: HashMap<String, f64> = HashMap::new();
    let sorted = crate::direction_lock::sort_house_newest_first(house);
    for (rank, record) in sorted.into_iter().take(max_projects).enumerate() {
        let decay = 0.84_f64.powi(rank as i32);
        let mut seen_in_project = HashSet::new();
        if let Some(cards) = record.extra.get("deckCards").and_then(Value::as_array) {
            for tag in cards.iter().filter_map(Value::as_str) {
                let lower = tag.trim().to_ascii_lowercase();
                if !lower.is_empty() && seen_in_project.insert(lower.clone()) {
                    *usage.entry(lower).or_insert(0.0) += decay;
                }
            }
        }
        if let Some(effects) = record
            .structure
            .as_ref()
            .and_then(|s| s.get("effects"))
            .and_then(Value::as_array)
        {
            for eff in effects {
                if let Some(tag) = eff
                    .get("tag")
                    .and_then(Value::as_str)
                    .or_else(|| eff.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    && seen_in_project.insert(tag.clone())
                {
                    *usage.entry(tag).or_insert(0.0) += decay;
                }
            }
        }
        // Also repel type entrance tags matching recent dominant_reveal.
        let fp = record.fingerprint();
        if let Some(rev) = fp.dominant_reveal.as_deref() {
            let mapped = match rev {
                "words" => Some("type-words"),
                "letters" => Some("type-letters"),
                "slides" => Some("type-slide"),
                "grows" => Some("type-pop"),
                "clip" => Some("type-mask-rise"),
                _ => None,
            };
            if let Some(tag) = mapped
                && seen_in_project.insert(tag.to_string())
            {
                *usage.entry(tag.to_string()).or_insert(0.0) += decay * 0.75;
            }
        }
    }
    for (rank, entry) in recent
        .iter()
        .filter(|e| !shares_material(e, media, story))
        .take(max_projects)
        .enumerate()
    {
        let decay = 0.84_f64.powi(rank as i32);
        let mut seen_in_deck = HashSet::new();
        for tag in entry
            .cards
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .chain(
                entry
                    .used
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase()),
            )
        {
            if !tag.is_empty() && seen_in_deck.insert(tag.clone()) {
                *usage.entry(tag).or_insert(0.0) += decay;
            }
        }
    }
    usage
        .into_iter()
        .map(|(tag, u)| (tag, (1.0 / (1.0 + 4.0 * u)).clamp(0.06, 1.0)))
        .collect()
}

/// Deck card and structure-effect tags from the newest `max_projects` house memory records,
/// lowercased for case-insensitive matching.
pub(crate) fn house_tags(
    house: &[kino_store::HouseMemoryRecord],
    max_projects: usize,
) -> HashSet<String> {
    let sorted = crate::direction_lock::sort_house_newest_first(house);
    let mut tags = HashSet::new();
    for record in sorted.into_iter().take(max_projects) {
        if let Some(cards) = record.extra.get("deckCards").and_then(Value::as_array) {
            for tag in cards.iter().filter_map(Value::as_str) {
                let lower = tag.trim().to_ascii_lowercase();
                if !lower.is_empty() {
                    tags.insert(lower);
                }
            }
        }
        if let Some(effects) = record
            .structure
            .as_ref()
            .and_then(|s| s.get("effects"))
            .and_then(Value::as_array)
        {
            for eff in effects {
                if let Some(tag) = eff
                    .get("tag")
                    .and_then(Value::as_str)
                    .or_else(|| eff.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                {
                    tags.insert(tag);
                }
            }
        }
    }
    tags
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
                .map(|s| s.trim().to_ascii_lowercase());
            entry
                .cards
                .iter()
                .map(|s| s.trim().to_ascii_lowercase())
                .chain(used)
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
            evidence: &[],
            asked: &[],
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
            evidence: &[],
            asked: &[],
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
        // The person's words name moves (deck.mjs askedMoves): a move named by the word is the set
        // piece when it fits, a word only in a move's about weighs it 4x; the same as the original.
        let aura = asked_moves(&["Make an aura edit, glitchy and calm".to_string()]);
        assert_eq!(
            aura,
            [
                json!({ "word": "aura", "name": "energy-aura", "named": true }),
                json!({ "word": "calm", "name": "logo-settle" }),
                json!({ "word": "calm", "name": "ui-plane" }),
            ]
        );
        let asked_hand = |asked: &[Value], reroll| {
            let inputs = DealInputs {
                style: None,
                material: &words,
                recent: HashSet::new(),
                evidence: &[],
                asked,
            };
            let deck = deal_deck("project-a", reroll, &inputs);
            (card_tags(&deck), deck["setPiece"].clone())
        };
        assert_eq!(asked_hand(&aura, 1).0, hand(1).1);
        assert_eq!(
            asked_hand(&aura, 2).1,
            json!({ "kind": "move", "name": "energy-aura", "tags": ["particles"], "word": "aura" })
        );
        let loose = asked_moves(&["slow calm trailer".to_string()]);
        assert_eq!(loose.len(), 5);
        assert_eq!(asked_hand(&loose, 1).1["name"], "energy-aura");
        assert_eq!(asked_hand(&loose, 2).1["name"], "headline-write");
        // A named move that does not fit the material is not dealt.
        let shatter = asked_moves(&["a shatter title with fog".to_string()]);
        assert_eq!(shatter[0]["named"], true);
        assert_eq!(asked_hand(&shatter, 1).1["name"], "light-shape");
    }

    #[test]
    fn labeled_references_deal_seen_cards_within_the_caps() {
        use crate::references::SeenLabel;
        let label = |at: f64, kind: &str, words: &str| SeenLabel {
            at,
            kinds: vec![kind.to_string()],
            words: words.to_string(),
        };
        let refs = vec![
            (
                "yt:a".to_string(),
                vec![
                    label(1.0, "composite", "Bloom! light leaks"),
                    label(2.0, "spoken", "a dissolve"),
                ],
            ),
            (
                "yt:b".to_string(),
                vec![label(3.0, "composite", "whip pan and light leaks")],
            ),
            ("yt:c".to_string(), Vec::new()),
        ];
        // The original's labelEvidence: deck names only, most references first.
        let evidence = label_evidence(&refs);
        let named: Vec<(&str, usize)> = evidence
            .iter()
            .map(|entry| (entry.name.as_str(), entry.refs.len()))
            .collect();
        assert_eq!(
            named,
            [
                ("cut_out", 2),
                ("dissolve", 1),
                ("keep_line", 1),
                ("light-sweep", 1),
                ("overexpose", 1),
                ("rim-light", 1),
                ("whip-pan", 1)
            ]
        );
        // The hands engine/deck.js dealDeck deals with them: at most 3 label cards, 2 per reference.
        let material = Material {
            known: true,
            text: true,
            video: true,
            pictures: true,
            picture_count: 1,
            subject: true,
            subject_clips: 1,
            cut_out: true,
            lines: 2,
            ..Material::default()
        };
        let inputs = DealInputs {
            style: None,
            material: &material,
            recent: HashSet::new(),
            evidence: &evidence,
            asked: &[],
        };
        let hand = |reroll| {
            let deck = deal_deck("project-a", reroll, &inputs);
            let cards: Vec<String> = deck["cards"]
                .as_array()
                .unwrap()
                .iter()
                .map(|card| match card["why"].as_str() {
                    Some("seen") => {
                        format!("{} seen {}", card["tag"].as_str().unwrap(), card["refs"])
                    }
                    Some("fact") => format!("{} fact", card["tag"].as_str().unwrap()),
                    _ => card["tag"].as_str().unwrap().to_string(),
                })
                .collect();
            (cards, deck["setPiece"]["name"].clone())
        };
        let cards = |list: &[&str]| list.iter().map(|card| card.to_string()).collect::<Vec<_>>();
        assert_eq!(
            hand(1),
            (
                cards(&[
                    "blur-through",
                    "parallax",
                    "freeze-frame",
                    "type-letters",
                    "particles",
                    "rim-light seen 1",
                    "cut_out seen 2"
                ]),
                json!("carry")
            )
        );
        assert_eq!(
            hand(2),
            (
                cards(&[
                    "whip-pan seen 1",
                    "dissolve seen 1",
                    "drift",
                    "type-kinetic",
                    "depth-blur",
                    "overexpose seen 1",
                    "cut_out fact"
                ]),
                json!("voice-type")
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

    #[test]
    fn house_tags_uses_last_three_projects_and_steers_next_decks() {
        let rec =
            |id: &str, saved_at: &str, cards: Vec<&str>, eff: &str| kino_store::HouseMemoryRecord {
                project_id: id.to_string(),
                name: id.to_string(),
                family: id.to_string(),
                rev: 1,
                sig_version: 2,
                saved_at: saved_at.to_string(),
                moments: Vec::new(),
                struct_version: Some(1),
                structure: Some(json!({ "effects": [{ "tag": eff, "at": 0.5, "w": null }] })),
                type_version: None,
                type_sig: None,
                extra: std::iter::once(("deckCards".to_string(), json!(cards))).collect(),
            };
        let house = vec![
            rec(
                "oldest",
                "2026-01-01T00:00:00Z",
                vec!["whip-pan"],
                "film-burn",
            ),
            rec(
                "p2",
                "2026-02-01T10:00:00-08:00",
                vec!["Mask-Wipe"],
                "RGB-Split",
            ),
            rec(
                "p3",
                "2026-03-01T00:00:00Z",
                vec!["Type-Words"],
                "motion-blur",
            ),
            rec("p4", "2026-04-01T00:00:00Z", vec!["slow-push"], "particles"),
        ];
        let tags = house_tags(&house, 3);
        assert!(
            !tags.contains("whip-pan"),
            "4th-oldest record should be excluded when window is 3"
        );
        assert!(!tags.contains("film-burn"));
        assert!(tags.contains("mask-wipe"));
        assert!(tags.contains("rgb-split"));
        assert!(tags.contains("type-words"));
        assert!(tags.contains("slow-push"));
        assert!(tags.contains("particles"));
        // With the upgraded RECENT_PROJECTS (18) window, all 4 records are included.
        assert!((15..=20).contains(&RECENT_PROJECTS));
        let wide_tags = house_tags(&house, RECENT_PROJECTS);
        assert!(wide_tags.contains("whip-pan"));
        assert!(wide_tags.contains("film-burn"));

        // Verify next_decks_with_house rotates away from Project A's cards across a batch of deals
        // using a deterministic pinned doc.id (eliminating random-UUID statistical flake).
        let mut doc = kino_schema::create_document();
        doc.id = "pinned-house-steer-deterministic-v1".to_string();
        let state = kino_store::AgentState::default();
        let found = (FootageFacts::default(), Vec::<Evidence>::new());
        let plain = next_decks_with_house(&doc, &state, &[], &[], 24, (&found.0, &found.1));
        assert!(plain[0]["novelty"].is_object());
        let target_tag = plain[0]["cards"][0]["tag"]
            .as_str()
            .expect("card tag")
            .to_string();
        let count_tag = |decks: &[Value]| {
            decks
                .iter()
                .filter(|d| {
                    d["cards"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|c| c["tag"].as_str() == Some(target_tag.as_str()))
                })
                .count()
        };
        let heavy_house = vec![rec(
            "recent-a",
            "2026-05-01T00:00:00Z",
            vec![target_tag.as_str()],
            "rgb-split",
        )];
        let steered =
            next_decks_with_house(&doc, &state, &[], &heavy_house, 24, (&found.0, &found.1));
        assert!(
            count_tag(&steered) < count_tag(&plain),
            "expected house memory to downweight {target_tag}: plain={} steered={}",
            count_tag(&plain),
            count_tag(&steered)
        );
    }

    #[test]
    fn farthest_point_repulsion_steers_fifteen_sequential_projects_across_all_axes() {
        // Verify every curated studio palette meets WCAG AA (>= 4.5:1) and AAA-grade contrast.
        for pal in STUDIO_PALETTES {
            let ratio = wcag_contrast_ratio(pal.bg_hex, pal.fg_hex);
            assert!(
                ratio >= 7.0,
                "palette {} ({} on {}) contrast {:.2} < 7.0",
                pal.name,
                pal.fg_hex,
                pal.bg_hex,
                ratio
            );
        }

        let mut house: Vec<kino_store::HouseMemoryRecord> = Vec::new();
        let mut polarities: HashMap<String, usize> = HashMap::new();
        let mut fonts: HashSet<String> = HashSet::new();
        let mut forms: HashMap<String, usize> = HashMap::new();
        let mut openings: HashMap<String, usize> = HashMap::new();
        let mut endings: HashMap<String, usize> = HashMap::new();
        let mut prev_polarity: Option<String> = None;

        for i in 0..15usize {
            let pid = format!("saas-trailer-{i:02}");
            let dir = choose_novel_direction(&pid, &house, RECENT_PROJECTS);

            if let Some(prev) = prev_polarity.as_deref() {
                assert_ne!(
                    dir.palette.polarity, prev,
                    "project {i} repeated immediately preceding polarity {prev}"
                );
            }
            prev_polarity = Some(dir.palette.polarity.to_string());

            *polarities
                .entry(dir.palette.polarity.to_string())
                .or_insert(0) += 1;
            fonts.insert(dir.display_font.to_string());
            *forms.entry(dir.narrative_form.to_string()).or_insert(0) += 1;
            *openings.entry(dir.opening_device.to_string()).or_insert(0) += 1;
            *endings.entry(dir.ending_device.to_string()).or_insert(0) += 1;

            // Zero banned generic default fonts.
            let lower_disp = dir.display_font.to_ascii_lowercase();
            assert!(
                !matches!(lower_disp.as_str(), "inter" | "montserrat" | "anton"),
                "unexpected default font {}",
                dir.display_font
            );

            let mut rec = kino_store::HouseMemoryRecord {
                project_id: pid.clone(),
                name: format!("SaaS {i}"),
                family: format!("saas {i}"),
                rev: 1,
                sig_version: 2,
                saved_at: format!("2026-12-{:02}T12:00:00Z", i + 1),
                moments: Vec::new(),
                struct_version: None,
                structure: None,
                type_version: Some(1),
                type_sig: Some(json!({ "family": dir.display_font })),
                extra: Default::default(),
            };
            rec.set_fingerprint(&dir.to_fingerprint());
            house.push(rec);
        }

        // All 15 projects get distinct display fonts (15/15 unique).
        assert_eq!(
            fonts.len(),
            15,
            "expected 15 distinct display fonts: {fonts:?}"
        );

        // >= 50% non-dark worlds and all 4 polarities represented.
        let non_dark = 15 - polarities.get("dark").copied().unwrap_or(0);
        assert!(
            non_dark >= 10,
            "expected >= 10/15 non-dark worlds, got {non_dark}: {polarities:?}"
        );
        assert_eq!(
            polarities.len(),
            4,
            "expected all 4 polarities: {polarities:?}"
        );

        // Opening, ending, and narrative forms spread cleanly (max share <= 20% = 3/15).
        let max_open = openings.values().copied().max().unwrap_or(0);
        let max_end = endings.values().copied().max().unwrap_or(0);
        let max_form = forms.values().copied().max().unwrap_or(0);
        assert!(
            max_open <= 3,
            "opening device repeat too high: {openings:?}"
        );
        assert!(max_end <= 3, "ending device repeat too high: {endings:?}");
        assert!(max_form <= 3, "narrative form repeat too high: {forms:?}");
    }
}
