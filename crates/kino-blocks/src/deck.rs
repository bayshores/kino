//! Deterministic creative deck dealing and its technique cards.

use serde::{Deserialize, Serialize};

use crate::looks::seeded_rng;

/// One creative technique card in the kino deck catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TechniqueCard {
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub material: &'static str,
    pub tags: &'static [&'static str],
    pub moves: &'static [&'static str],
    pub summary: &'static str,
}

/// Tags indicating loud / high-impact visual energy.
pub const LOUD_TAGS: [&str; 5] = ["impact", "flash", "glitch", "kinetic", "punch"];

/// All built-in creative technique cards across camera, cut, type, light, and finish materials.
pub const TECHNIQUES: [TechniqueCard; 16] = [
    TechniqueCard {
        id: "kinetic-type",
        label: "Kinetic Type",
        group: "type",
        material: "type",
        tags: &["kinetic", "type", "punch"],
        moves: &["word-panel", "push-through-type", "roll"],
        summary: "Oversized words driving cut momentum across the frame",
    },
    TechniqueCard {
        id: "editorial-serif",
        label: "Editorial Serif",
        group: "type",
        material: "type",
        tags: &["editorial", "calm", "clean"],
        moves: &["headline-write", "masked-type", "status-line"],
        summary: "Restrained serif titles paired with crisp margin rules",
    },
    TechniqueCard {
        id: "live-typewriter",
        label: "Live Stream Type",
        group: "type",
        material: "type",
        tags: &["clean", "type"],
        moves: &["type-on", "stream", "rewrite", "decode"],
        summary: "Character-by-character typing and inline text rewrites",
    },
    TechniqueCard {
        id: "whip-cut",
        label: "Whip Cut",
        group: "cut",
        material: "motion",
        tags: &["kinetic", "impact"],
        moves: &["whip-pan", "zoom-blur", "smear"],
        summary: "Directional whip-pan and velocity bridges between shots",
    },
    TechniqueCard {
        id: "flash-accent",
        label: "Flash Accent",
        group: "cut",
        material: "light",
        tags: &["impact", "flash", "punch"],
        moves: &["flash", "overexpose", "backdrop-flash"],
        summary: "Brief exposure blooms locking cuts onto song accents",
    },
    TechniqueCard {
        id: "shape-portal",
        label: "Shape Portal",
        group: "cut",
        material: "mask",
        tags: &["clean", "graphic"],
        moves: &["mask-through-shape", "shape-wipe", "zoom-through"],
        summary: "Geometric mask wipes and zoom portals linking scenes",
    },
    TechniqueCard {
        id: "glitch-slice",
        label: "Glitch Slice",
        group: "cut",
        material: "digital",
        tags: &["glitch", "impact"],
        moves: &["glitch", "rgb-split-hit", "slice"],
        summary: "Chromatic channel splits and stepped horizontal scan slices",
    },
    TechniqueCard {
        id: "beat-velocity",
        label: "Beat Velocity",
        group: "rhythm",
        material: "time",
        tags: &["kinetic", "punch"],
        moves: &["velocity", "speed-ramp", "beat-repeat"],
        summary: "Speed ramps and rhythmic pulses aligned to beat hits",
    },
    TechniqueCard {
        id: "freeze-frame",
        label: "Shutter Freeze",
        group: "rhythm",
        material: "time",
        tags: &["editorial", "impact"],
        moves: &["freeze-shutter", "punch-in"],
        summary: "Camera shutter stop-frame holds highlighting hero moments",
    },
    TechniqueCard {
        id: "split-compare",
        label: "Split Compare",
        group: "layout",
        material: "frame",
        tags: &["clean", "editorial"],
        moves: &["split-screen", "split-fields", "picture-in-picture"],
        summary: "Side-by-side dual frames and picture-in-picture insets",
    },
    TechniqueCard {
        id: "product-plane",
        label: "Product Plane",
        group: "product",
        material: "ui",
        tags: &["clean", "minimal"],
        moves: &[
            "ui-plane",
            "window-punch-in",
            "lift-focus",
            "card-into-device",
        ],
        summary: "Elevated UI windows and focused detail punches",
    },
    TechniqueCard {
        id: "guided-cursor",
        label: "Guided Cursor",
        group: "product",
        material: "ui",
        tags: &["clean", "steady"],
        moves: &["screen-recording", "cursor", "swipe-cards"],
        summary: "Smoothed pointer paths with clamped spring click zooms",
    },
    TechniqueCard {
        id: "hand-doodle",
        label: "Hand Doodle",
        group: "accent",
        material: "ink",
        tags: &["editorial", "graphic"],
        moves: &["draw-on", "accent-hit", "energy-aura"],
        summary: "Procedural hand-drawn underlines, circles, and ink accents",
    },
    TechniqueCard {
        id: "warm-light",
        label: "Warm Light Leak",
        group: "light",
        material: "light",
        tags: &["calm", "editorial"],
        moves: &["light-leak", "light-sweep", "light-shape"],
        summary: "Organic diagonal light sweeps and filmic leak washes",
    },
    TechniqueCard {
        id: "mosaic-grid",
        label: "Mosaic Grid",
        group: "layout",
        material: "frame",
        tags: &["graphic", "kinetic"],
        moves: &["mosaic-reveal", "tile-ring", "parallax-stack"],
        summary: "Multi-tile grids and layered parallax depth planes",
    },
    TechniqueCard {
        id: "graphic-silhouette",
        label: "Impact Silhouette",
        group: "accent",
        material: "graphic",
        tags: &["impact", "punch"],
        moves: &["impact-silhouette", "impact-accent", "shatter"],
        summary: "High-contrast graphic cutouts and radial bursts on peak beats",
    },
];

/// Deterministic project seed in `1..=9999` from a project ID string (FNV-1a over Unicode
/// codepoints).
pub fn project_seed(project_key: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for ch in project_key.chars() {
        hash ^= ch as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    (hash % 9999) + 1
}

/// Options for dealing a creative deck hand.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DealOptions {
    pub seed: u32,
    pub count: usize,
    #[serde(default)]
    pub prefer_tags: Vec<String>,
    #[serde(default)]
    pub exclude_ids: Vec<String>,
    #[serde(default)]
    pub max_loud: Option<usize>,
}

impl Default for DealOptions {
    fn default() -> Self {
        Self {
            seed: 1,
            count: 3,
            prefer_tags: Vec::new(),
            exclude_ids: Vec::new(),
            max_loud: Some(1),
        }
    }
}

/// One dealt creative deck hand.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DealtDeck {
    pub seed: u32,
    pub cards: Vec<TechniqueCard>,
}

fn is_loud(card: &TechniqueCard) -> bool {
    card.tags.iter().any(|t| LOUD_TAGS.contains(t))
}

/// Deterministically deal `opts.count` non-colliding technique cards respecting material diversity
/// and loud-tag balance.
pub fn deal_deck(opts: &DealOptions) -> DealtDeck {
    let target = opts.count.clamp(1, 6);
    let max_loud = opts.max_loud.unwrap_or(1);
    let mut rng = seeded_rng(opts.seed);

    let mut pool: Vec<(f64, TechniqueCard)> = TECHNIQUES
        .iter()
        .filter(|c| {
            !opts
                .exclude_ids
                .iter()
                .any(|ex| ex.eq_ignore_ascii_case(c.id))
        })
        .map(|c| {
            let mut bonus = 0.0;
            for pt in &opts.prefer_tags {
                let p = pt.to_ascii_lowercase();
                if c.tags.iter().any(|t| *t == p) || c.group == p || c.material == p {
                    bonus += 1.5;
                }
            }
            let score = rng.next_f64() + bonus;
            (score, *c)
        })
        .collect();

    pool.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(b.1.id)));

    let mut hand: Vec<TechniqueCard> = Vec::with_capacity(target);
    let mut loud_count = 0usize;
    for (_, card) in &pool {
        if hand.len() >= target {
            break;
        }
        if hand.iter().any(|h| h.material == card.material) {
            continue;
        }
        if is_loud(card) && loud_count >= max_loud {
            continue;
        }
        if is_loud(card) {
            loud_count += 1;
        }
        hand.push(*card);
    }

    // Backfill if strict filters left fewer than `target` cards
    if hand.len() < target {
        for (_, card) in &pool {
            if hand.len() >= target {
                break;
            }
            if !hand.iter().any(|h| h.id == card.id) {
                hand.push(*card);
            }
        }
    }

    DealtDeck {
        seed: opts.seed,
        cards: hand,
    }
}

/// Format a one-line human-readable summary of a dealt deck hand.
pub fn deck_line(deck: &DealtDeck) -> String {
    let names: Vec<&str> = deck.cards.iter().map(|c| c.label).collect();
    format!("Deck #{}: {}", deck.seed, names.join(" + "))
}
