//! The kind of edit a brief describes, and the display and caption faces that suit it.

use serde::Serialize;

/// One face of a kind pair: its family and weight.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct KindFace {
    pub family: &'static str,
    pub weight: u32,
}

/// One display and caption pair of a kind, and why it suits the kind.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct KindPair {
    pub display: KindFace,
    pub caption: KindFace,
    pub why: &'static str,
}

/// One kind of edit: what it is and its two pairs (`KIND_FACES[kind]`).
pub struct KindEntry {
    pub kind: &'static str,
    pub about: &'static str,
    pub pairs: [KindPair; 2],
}

const fn face(family: &'static str, weight: u32) -> KindFace {
    KindFace { family, weight }
}

/// The display and caption faces by the kind of edit (`KIND_FACES`), in the JS key order. Every
/// family is an SIL OFL Google family in kino's font catalog; nothing here bans a face.
pub const KIND_FACES: [KindEntry; 4] = [
    KindEntry {
        kind: "music",
        about: "a hard music edit (cut on the beat, AMV, hype)",
        pairs: [
            KindPair {
                display: face("Big Shoulders", 900),
                caption: face("Instrument Sans", 700),
                why: "tall compressed black caps for one word a beat, a crisp geometric grotesk for lines",
            },
            KindPair {
                display: face("Anybody", 900),
                caption: face("Schibsted Grotesk", 800),
                why: "a heavy display grotesk with sharp, odd joins that lands like a hit, a newspaper grotesk for lines",
            },
        ],
    },
    KindEntry {
        kind: "lyric",
        about: "a lyric or kinetic type video",
        pairs: [
            KindPair {
                display: face("Bodoni Moda", 900),
                caption: face("Syne", 600),
                why: "a high-contrast didone reads like a record sleeve, not a slide",
            },
            KindPair {
                display: face("Young Serif", 400),
                caption: face("Familjen Grotesk", 600),
                why: "a soft heavy retro serif with a quirky grotesk for words that move",
            },
        ],
    },
    KindEntry {
        kind: "captions",
        about: "spoken-word captions (podcast, talk, interview)",
        pairs: [
            KindPair {
                display: face("Syne", 800),
                caption: face("Familjen Grotesk", 700),
                why: "a characterful grotesk carries word-by-word captions without the stock caption look",
            },
            KindPair {
                display: face("Gloock", 400),
                caption: face("Schibsted Grotesk", 900),
                why: "a black newspaper grotesk for the words, a sharp serif for the hook",
            },
        ],
    },
    KindEntry {
        kind: "product",
        about: "a product, car or app spot, or a trailer",
        pairs: [
            KindPair {
                display: face("Unbounded", 700),
                caption: face("Instrument Sans", 500),
                why: "wide caps read engineered and premium, a quiet grotesk for small lines",
            },
            KindPair {
                display: face("Syne", 700),
                caption: face("Hanken Grotesk", 500),
                why: "a wide geometric headline over clean small type",
            },
        ],
    },
];

/// Every family the kind pairs name, once each in order (`KIND_FAMILIES`; check counts them as
/// kino's own picks, not a reference's).
pub fn kind_families() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for entry in &KIND_FACES {
        for pair in &entry.pairs {
            for family in [pair.display.family, pair.caption.family] {
                if !out.contains(&family) {
                    out.push(family);
                }
            }
        }
    }
    out
}

/// The same whole number for a project id every time (FNV-1a over code points, as `seedOf`).
fn kind_seed(project_id: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for character in project_id.chars() {
        hash = (hash ^ character as u32).wrapping_mul(0x0100_0193);
    }
    hash
}

/// The kind of edit words describe (`editKind`): music, lyric, captions or product, else `None`.
/// The words are tried in this order: a lyric video cut to a beat is a lyric video.
pub fn edit_kind(text: &str) -> Option<&'static str> {
    use std::sync::OnceLock;
    static WORDS: OnceLock<Vec<(&'static str, regex::Regex)>> = OnceLock::new();
    let words = WORDS.get_or_init(|| {
        [
            ("lyric", r"(?i)\blyric|kinetic type|\bchorus\b|\bverse\b|sing-?along"),
            ("captions", r"(?i)caption|subtitle|podcast|interview|talking head|\bspeech\b"),
            (
                "product",
                r"(?i)\bproduct|trailer|\bspots?\b|commercial|\bads?\b|launch|promo|\bcars?\b|\bdriv|\bapp\b",
            ),
            (
                "music",
                r"(?i)hard edit|\bamv\b|\bbeats?\b|phonk|\bhype\b|\bdrop\b|anime|\bfight|montage|music edit",
            ),
        ]
        .into_iter()
        .map(|(kind, pattern)| {
            // JS `\b` is an ASCII word boundary.
            let ascii = pattern.replace(r"\b", r"(?-u:\b)");
            (kind, regex::Regex::new(&ascii).expect("kind words compile"))
        })
        .collect()
    });
    words
        .iter()
        .find(|(_, pattern)| pattern.is_match(text))
        .map(|(kind, _)| *kind)
}

/// The display and caption faces for a kind of edit and a project (`kindFaces`): the pair the
/// project's seed picks, with the kind and what it is; `None` for no kind.
pub fn kind_faces(kind: &str, project_id: &str) -> Option<(&'static KindEntry, KindPair)> {
    let entry = KIND_FACES.iter().find(|entry| entry.kind == kind)?;
    let pair = entry.pairs[(kind_seed(project_id) as usize) % entry.pairs.len()];
    Some((entry, pair))
}
