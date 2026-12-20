//! The one-word treatments of compose {footage} (`engine/footage/treatments.js`): captions,
//! camera, transitions and cutting density together, then varied by the project's deck and seed.

use super::json::J;
use super::order;
use crate::scene::build::Seeded;
use crate::scene::style::{contrast_ratio, hex_luminance, high_contrast_text_for, look_named};
use serde_json::{Value, json};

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

/// Expanded open-foundry typography catalog (beyond the 2 legacy pairs per treatment) so
/// direction and reference grammars can rotate across distinct editorial, humanist, geometric,
/// neo-grotesk, condensed, and mono pairings.
pub const EXPANDED_TYPE_PAIRS: [[(&str, u32); 2]; 12] = [
    [("Fraunces", 600), ("DM Sans", 500)],
    [("Instrument Serif", 400), ("Instrument Sans", 500)],
    [("Playfair Display", 700), ("Plus Jakarta Sans", 500)],
    [("Newsreader", 600), ("Inter", 500)],
    [("Syne", 700), ("Manrope", 500)],
    [("Space Grotesk", 700), ("IBM Plex Sans", 500)],
    [("Archivo", 800), ("Work Sans", 500)],
    [("Plus Jakarta Sans", 700), ("IBM Plex Mono", 500)],
    [("Bricolage", 700), ("Karla", 500)],
    [("Cormorant Garamond", 600), ("Source Sans 3", 500)],
    [("Bebas Neue", 400), ("Space Mono", 600)],
    [("Anton", 400), ("JetBrains Mono", 500)],
];

/// Expanded chromatic and editorial accent catalog (beyond the 3 legacy accents per treatment).
pub const EXPANDED_ACCENTS: [&str; 14] = [
    "#175CD3", // daylight cobalt
    "#C44D34", // paper terracotta
    "#225546", // botanical sage
    "#C82333", // poster crimson
    "#D97706", // warm ochre
    "#0F766E", // deep teal
    "#6D28D9", // editorial violet
    "#B45309", // burnt sienna
    "#FF5A36", // cinema vermilion
    "#FFD23F", // solar amber
    "#3DDC97", // mint signal
    "#E11D48", // chromatic rose
    "#0284C7", // cerulean studio
    "#4D7C0F", // olive editorial
];

/// Resolved palette for a footage edit across light, paper, daylight, editorial, chromatic, or
/// dark worlds, with guaranteed WCAG-readable text contrast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteSpec {
    pub bg: String,
    pub surface: String,
    pub text: String,
    pub accent: String,
    pub accent2: String,
    pub transparent_title_card: bool,
}

impl PaletteSpec {
    pub fn is_light(&self) -> bool {
        hex_luminance(&self.bg).is_some_and(|l| l > 0.38)
    }

    pub fn to_value(&self) -> Value {
        let mut obj = json!({
            "bg": self.bg,
            "surface": self.surface,
            "text": self.text,
            "accent": self.accent,
            "accent2": self.accent2,
        });
        if self.transparent_title_card {
            obj["transparentTitleCard"] = json!(true);
        }
        obj
    }

    pub fn to_json(&self) -> J {
        J::from(&self.to_value())
    }
}

/// Built-in palette presets for named worlds (`daylight`, `paper`, `editorial`, `chromatic`,
/// `linen`, `sage`, `cobalt`, `poster`, `terracotta`, `dark`).
pub fn palette_for_world(world: &str) -> Option<PaletteSpec> {
    let key = world.trim().to_ascii_lowercase();
    let preset = match key.as_str() {
        "daylight" | "light" | "bright" | "white" | "clean-light" => {
            ("#F7F8FA", "#EAEEF4", "#11151E", "#175CD3", "#D94832")
        }
        "paper" | "warm-paper" | "cream" | "print" => {
            ("#F6F1E7", "#EAE2D3", "#1C1915", "#C44D34", "#2E6151")
        }
        "linen" | "sand" | "warm" => ("#F1ECE3", "#E5DDD0", "#231F1A", "#3D6B62", "#A85E44"),
        "sage" | "botanical" | "mint" => ("#E8EEE9", "#DAE3DC", "#16231C", "#225546", "#BA563B"),
        "cobalt" | "sky" | "ice" => ("#ECF1F8", "#DFE7F2", "#10203A", "#1D4ED8", "#C2410C"),
        "poster" | "editorial-light" => ("#FFFDF7", "#F0EBE0", "#111111", "#C82333", "#0F4C5C"),
        "chromatic" | "terracotta" | "clay" => {
            ("#F2DFD3", "#E8CBB9", "#241612", "#B83B1D", "#1E4D5C")
        }
        "chromatic-cobalt" | "studio-blue" => {
            ("#1B3B6F", "#254B87", "#F7F9FC", "#FFBE0B", "#FB5607")
        }
        "chromatic-forest" | "emerald" => ("#16382E", "#214C3F", "#F4F6F1", "#E9C46A", "#F4A261"),
        "editorial" => ("#F3EDE2", "#E6DDCE", "#1E1A16", "#B84A2E", "#2B5B4E"),
        "dark" | "obsidian" | "cinema-dark" => {
            ("#0F1115", "#1A1D24", "#F5F3EE", "#FF5A36", "#FFD23F")
        }
        _ => {
            if let Ok(look) = look_named(&key) {
                return Some(PaletteSpec {
                    bg: look.palette_color("bg").to_string(),
                    surface: look.palette_color("surface").to_string(),
                    text: look.palette_color("text").to_string(),
                    accent: look.palette_color("accent").to_string(),
                    accent2: look.palette_color("accent2").to_string(),
                    transparent_title_card: false,
                });
            }
            return None;
        }
    };
    Some(PaletteSpec {
        bg: preset.0.to_string(),
        surface: preset.1.to_string(),
        text: preset.2.to_string(),
        accent: preset.3.to_string(),
        accent2: preset.4.to_string(),
        transparent_title_card: false,
    })
}

fn hex_str(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.starts_with('#') && (s.len() == 7 || s.len() == 9))
        .map(str::to_string)
}

/// Resolve an explicit palette from a plan/input/direction object (`palette`, `colors`,
/// `brand.colors`, `direction.palette`, `look`, or `world`). Returns `None` when no palette
/// direction is present (preserving legacy default parity).
pub fn resolve_palette(spec: Option<&Value>, seed: f64) -> Option<PaletteSpec> {
    let root = spec?.as_object()?;
    let direction = root.get("direction").and_then(Value::as_object);
    let world_name = root
        .get("world")
        .or_else(|| root.get("look"))
        .or_else(|| direction.and_then(|d| d.get("world").or_else(|| d.get("look"))))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let color_obj = root
        .get("palette")
        .and_then(Value::as_object)
        .or_else(|| root.get("colors").and_then(Value::as_object))
        .or_else(|| {
            root.get("brand")
                .and_then(|b| b.get("colors"))
                .and_then(Value::as_object)
        })
        .or_else(|| {
            direction.and_then(|d| {
                d.get("palette")
                    .and_then(Value::as_object)
                    .or_else(|| d.get("colors").and_then(Value::as_object))
            })
        });
    let nested_world = color_obj
        .and_then(|c| c.get("world").or_else(|| c.get("look")))
        .and_then(Value::as_str);

    if world_name.is_none() && nested_world.is_none() && color_obj.is_none() {
        return None;
    }

    let mut base = world_name
        .or(nested_world)
        .and_then(palette_for_world)
        .unwrap_or_else(|| {
            let mut rng = Seeded::new(seed * 19.0 + 7.0);
            let idx = (rng.roll() * EXPANDED_ACCENTS.len() as f64).floor() as usize
                % EXPANDED_ACCENTS.len();
            PaletteSpec {
                bg: "#F6F1E7".to_string(),
                surface: "#EAE2D3".to_string(),
                text: "#1C1915".to_string(),
                accent: EXPANDED_ACCENTS[idx].to_string(),
                accent2: EXPANDED_ACCENTS[(idx + 3) % EXPANDED_ACCENTS.len()].to_string(),
                transparent_title_card: false,
            }
        });

    if let Some(obj) = color_obj {
        if let Some(bg) = hex_str(obj.get("bg").or_else(|| obj.get("background"))) {
            let light = hex_luminance(&bg).is_some_and(|l| l > 0.38);
            base.bg = bg;
            if hex_str(obj.get("surface")).is_none() {
                base.surface = if light {
                    "#EAE6DE".to_string()
                } else {
                    "#1A1D24".to_string()
                };
            }
        }
        if let Some(surface) = hex_str(obj.get("surface")) {
            base.surface = surface;
        }
        if let Some(text) = hex_str(obj.get("text").or_else(|| obj.get("ink"))) {
            base.text = text;
        }
        if let Some(accent) = hex_str(obj.get("accent")) {
            base.accent = accent;
        }
        if let Some(accent2) = hex_str(obj.get("accent2")) {
            base.accent2 = accent2;
        }
        if obj
            .get("transparentTitleCard")
            .or_else(|| obj.get("noCard"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            base.transparent_title_card = true;
        }
    }

    // Guarantee WCAG AA (>= 4.5:1) high-contrast text on both light and dark worlds.
    if contrast_ratio(&base.bg, &base.text).is_none_or(|ratio| ratio < 4.5) {
        base.text = high_contrast_text_for(&base.bg).to_string();
    }

    Some(base)
}

/// Parse custom font pairs from direction/reference JSON (`typography`, `fonts`, or
/// `direction.typography` / `direction.fonts`).
fn custom_fonts_from(direction: Option<&Value>) -> Option<Vec<Value>> {
    let root = direction?.as_object()?;
    let raw = root
        .get("fonts")
        .or_else(|| root.get("typography"))
        .or_else(|| {
            root.get("direction")
                .and_then(|d| d.get("fonts").or_else(|| d.get("typography")))
        })?;
    if let Some(list) = raw.as_array() {
        let mut out = Vec::new();
        for item in list {
            if let Some(family) = item.as_str().filter(|s| !s.trim().is_empty()) {
                let weight = if out.is_empty() { 700 } else { 500 };
                out.push(json!({ "family": family.trim(), "weight": weight }));
            } else if let Some(obj) = item.as_object()
                && let Some(family) = obj
                    .get("family")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
            {
                let weight = obj
                    .get("weight")
                    .and_then(Value::as_u64)
                    .unwrap_or(if out.is_empty() { 700 } else { 500 });
                out.push(json!({ "family": family.trim(), "weight": weight }));
            }
        }
        if !out.is_empty() {
            return Some(out);
        }
    } else if let Some(obj) = raw.as_object() {
        let display = obj
            .get("display")
            .or_else(|| obj.get("headline"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let body = obj
            .get("body")
            .or_else(|| obj.get("caption"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        if let Some(display) = display {
            let body = body.unwrap_or(display);
            let dw = obj
                .get("displayWeight")
                .and_then(Value::as_u64)
                .unwrap_or(700);
            let bw = obj.get("bodyWeight").and_then(Value::as_u64).unwrap_or(500);
            return Some(vec![
                json!({ "family": display.trim(), "weight": dw }),
                json!({ "family": body.trim(), "weight": bw }),
            ]);
        }
    }
    None
}

/// Direction-aware brand kit builder: honors arbitrary palette/world/look, expanded open-foundry
/// typography, expanded accents, and motion feel from direction or references without hardcoding
/// `#0A0A0C` when a light, paper, editorial, or chromatic palette is supplied.
pub fn footage_brand_with_direction(
    name: &str,
    seed: f64,
    fonts: bool,
    direction: Option<&Value>,
) -> Value {
    let Some(dir) = direction.filter(|d| !d.is_null()) else {
        return footage_brand(name, seed, fonts);
    };
    let mut rng = Seeded::new(seed * 17.0 + 11.0);
    let mut kit = serde_json::Map::new();
    if fonts {
        let resolved_fonts = custom_fonts_from(Some(dir)).unwrap_or_else(|| {
            let idx = (rng.roll() * EXPANDED_TYPE_PAIRS.len() as f64).floor() as usize
                % EXPANDED_TYPE_PAIRS.len();
            EXPANDED_TYPE_PAIRS[idx]
                .iter()
                .map(|(family, weight)| json!({ "family": family, "weight": weight }))
                .collect()
        });
        kit.insert("fonts".into(), Value::Array(resolved_fonts));
    }
    let colors = if let Some(palette) = resolve_palette(Some(dir), seed) {
        palette.to_value()
    } else {
        let idx =
            (rng.roll() * EXPANDED_ACCENTS.len() as f64).floor() as usize % EXPANDED_ACCENTS.len();
        json!({
            "bg": "#0A0A0C",
            "surface": "#17171B",
            "text": "#F5F3EE",
            "accent": EXPANDED_ACCENTS[idx],
            "accent2": EXPANDED_ACCENTS[(idx + 4) % EXPANDED_ACCENTS.len()],
        })
    };
    kit.insert("colors".into(), colors);
    let motion = dir
        .get("motion")
        .or_else(|| dir.get("feel"))
        .or_else(|| {
            dir.get("direction")
                .and_then(|d| d.get("motion").or_else(|| d.get("feel")))
        })
        .and_then(Value::as_str)
        .filter(|m| matches!(*m, "calm" | "smooth" | "snappy"))
        .unwrap_or(match name {
            "calm" => "calm",
            "story" => "smooth",
            _ => "snappy",
        });
    kit.insert("motion".into(), Value::String(motion.into()));
    Value::Object(kit)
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
    "whip-zoom",
    "whip-spin",
    "mask-wipe",
    "subject-matte-wipe",
    "clock-wipe",
    "diamond-wipe",
    "barn-wipe",
    "film-burn",
    "light-leak",
    "match-motion",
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

/// Grammar-aware `editStyle`: honors arbitrary transition, camera, title, and density grammar
/// passed from a direction or studied reference, while delegating to `edit_style` when none is
/// given.
pub fn edit_style_with_grammar(
    name: &str,
    deck: Option<&Value>,
    seed: f64,
    grammar: Option<&Value>,
) -> Option<Style> {
    let mut style = edit_style(name, deck, seed)?;
    let Some(root) = grammar.and_then(Value::as_object) else {
        return Some(style);
    };
    let explicit_gram = root.get("grammar").and_then(Value::as_object).or_else(|| {
        root.get("direction")
            .and_then(|d| d.get("grammar"))
            .and_then(Value::as_object)
    });
    let transition_list = explicit_gram
        .and_then(|g| g.get("transitions"))
        .or_else(|| root.get("transitions"))
        .and_then(Value::as_array);
    if let Some(list) = transition_list {
        let custom: Vec<String> = list
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| TRANSITION_CARDS.contains(&s.as_str()))
            .collect();
        if !custom.is_empty() {
            style.transitions = custom;
        }
    }
    if let Some(gram) = explicit_gram {
        if let Some(list) = gram.get("camera").and_then(Value::as_array) {
            let custom: Vec<String> = list
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| CAMERA_CARDS.contains(&s.as_str()) || s == "hold")
                .collect();
            if !custom.is_empty() {
                style.camera = custom;
            }
        }
        if let Some(title) = gram
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            style.title = title.trim().to_string();
        }
        if let Some(density) = gram
            .get("density")
            .and_then(Value::as_f64)
            .filter(|d| d.is_finite() && (0.0..=1.0).contains(d))
        {
            style.density = density;
        }
    }
    Some(style)
}
