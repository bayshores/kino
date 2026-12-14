//! Bundled asset and vector catalog loader and cosine top-K search.
//!
//! Loads and queries all 6 bundled JSON catalogs shipped with kino:
//! 1. `assets/foundry-fonts.json` (`FoundryFontsCatalog`)
//! 2. `assets/hero-prompt-vectors.json` (`HeroPromptVectors`, 768-d SigLIP)
//! 3. `assets/sound-label-vectors.json` (`SoundLabelVectors`, 512-d CLAP)
//! 4. `assets/sound-library.json` (`SoundLibraryCatalog`)
//! 5. `assets/move-bank.json` (`MoveBankCatalog`)
//! 6. `backend/music-lane-vectors.json` (or `assets/music-lane-vectors.json`) (`MusicLaneVectors`, 512-d CLAP)

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::embeddings::{centered_cosine, cosine_similarity, decode_vector, l2_normalize};
use crate::MlError;

/// Canonical music lane ID-to-prompt pairs matching `backend/music-embed.mjs LANES`.
pub const MUSIC_LANES: &[(&str, &str)] = &[
    (
        "electronic pop",
        "bright upbeat electronic pop music with synths",
    ),
    (
        "house",
        "energetic house dance music with a four on the floor kick",
    ),
    ("guitar", "indie rock or funk band with electric guitar"),
    ("hip-hop", "hip hop beat with sampled drums"),
    ("lo-fi", "mellow lo-fi chill beat"),
    (
        "cinematic",
        "cinematic orchestral strings and piano score",
    ),
    ("synthwave", "retro 80s synthwave"),
    ("ambient", "calm ambient downtempo electronic"),
    ("folk", "acoustic folk guitar and singing"),
    ("trap", "trap beat with 808 bass and hi-hats"),
];

// ---- Generic Vector Index -------------------------------------------------------------------

/// One pre-decoded vector entry in a bundled vector index.
#[derive(Debug, Clone)]
pub struct VectorEntry {
    /// Primary key (e.g. prompt text, sound label, or lane ID).
    pub key: String,
    /// Optional human-readable prompt or alias (e.g. lane prompt when `key` is the lane ID).
    pub label: Option<String>,
    /// Original base64 float16 encoding from disk.
    pub raw_base64: String,
    /// Pre-decoded, L2-normalized vector.
    pub vector: Vec<f32>,
}

/// Top-K cosine similarity search hit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoredMatch {
    pub key: String,
    pub label: Option<String>,
    pub score: f32,
}

/// Fast in-memory cosine similarity search index over pre-decoded embeddings.
#[derive(Debug, Clone)]
pub struct VectorIndex {
    pub model: String,
    pub about: Option<String>,
    pub dim: usize,
    entries: Vec<VectorEntry>,
    key_to_idx: BTreeMap<String, usize>,
}

/// Optional key-mapping callback converting raw JSON keys into `(mapped_key, human_label)`.
pub type LabelLookup<'a> = &'a dyn Fn(&str) -> Option<(String, String)>;

impl VectorIndex {
    /// Build a `VectorIndex` from a map of `key -> base64 float16`.
    pub fn from_encoded_map(
        model: String,
        about: Option<String>,
        encoded: &BTreeMap<String, String>,
        label_lookup: Option<LabelLookup<'_>>,
    ) -> Result<Self, MlError> {
        let mut entries = Vec::with_capacity(encoded.len());
        let mut key_to_idx = BTreeMap::new();
        let mut expected_dim: Option<usize> = None;

        for (raw_key, b64) in encoded {
            let decoded = decode_vector(b64)?;
            let dim = decoded.len();
            if let Some(prev) = expected_dim {
                if prev != dim {
                    return Err(MlError::InvalidInput(format!(
                        "inconsistent vector dimensions in {}: expected {prev}, got {dim} for key '{raw_key}'",
                        model
                    )));
                }
            } else {
                expected_dim = Some(dim);
            }

            let (key, label) = match label_lookup.and_then(|f| f(raw_key)) {
                Some((mapped_key, mapped_label)) => (mapped_key, Some(mapped_label)),
                None => (raw_key.clone(), None),
            };
            let idx = entries.len();
            key_to_idx.insert(key.clone(), idx);
            if key != *raw_key {
                key_to_idx.insert(raw_key.clone(), idx);
            }
            entries.push(VectorEntry {
                key,
                label,
                raw_base64: b64.clone(),
                vector: l2_normalize(&decoded),
            });
        }

        Ok(Self {
            model,
            about,
            dim: expected_dim.unwrap_or(0),
            entries,
            key_to_idx,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[VectorEntry] {
        &self.entries
    }

    /// Lookup an entry by key (or original prompt key for lane indexes).
    pub fn get(&self, key: &str) -> Option<&VectorEntry> {
        self.key_to_idx.get(key).map(|&idx| &self.entries[idx])
    }

    /// Return the top-`k` most similar entries by cosine similarity (descending, deterministic ties).
    pub fn top_k(&self, query: &[f32], k: usize) -> Vec<ScoredMatch> {
        self.top_k_centered(query, None, k)
    }

    /// Return the top-`k` entries by centered cosine similarity (or plain cosine if `center` is None).
    pub fn top_k_centered(
        &self,
        query: &[f32],
        center: Option<&[f32]>,
        k: usize,
    ) -> Vec<ScoredMatch> {
        if k == 0 || self.entries.is_empty() || query.len() != self.dim {
            return Vec::new();
        }
        let mut scored: Vec<ScoredMatch> = self
            .entries
            .iter()
            .map(|entry| {
                let score = match center {
                    Some(c) => centered_cosine(query, &entry.vector, Some(c)),
                    None => cosine_similarity(query, &entry.vector),
                };
                ScoredMatch {
                    key: entry.key.clone(),
                    label: entry.label.clone(),
                    score,
                }
            })
            .collect();

        scored.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(Ordering::Equal)
                .then_with(|| a.key.cmp(&b.key))
        });
        scored.truncate(k);
        scored
    }
}

// ---- 1. Foundry Fonts (`assets/foundry-fonts.json`) -----------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FoundryInfo {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FontLicense {
    #[serde(rename = "type")]
    pub license_type: String,
    pub url: String,
    pub attribution: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FontFace {
    pub weight: u16,
    pub style: String,
    pub file: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FontFamily {
    pub id: String,
    pub family: String,
    pub foundry: String,
    pub category: String,
    #[serde(default)]
    pub classes: Vec<String>,
    pub version: String,
    pub source: String,
    pub commit: String,
    pub license: FontLicense,
    #[serde(default)]
    pub faces: Vec<FontFace>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FoundryFontsCatalog {
    pub version: u32,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub foundries: BTreeMap<String, FoundryInfo>,
    #[serde(default)]
    pub families: Vec<FontFamily>,
}

// ---- 2, 3, 6. Vector JSON Raw Schemas -------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
struct HeroPromptVectorsJson {
    model: String,
    #[serde(default)]
    about: Option<String>,
    prompts: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
struct SoundLabelVectorsJson {
    model: String,
    #[serde(default)]
    about: Option<String>,
    labels: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
struct MusicLaneVectorsJson {
    model: String,
    #[serde(default)]
    about: Option<String>,
    prompts: BTreeMap<String, String>,
}

// ---- 4. Sound Library (`assets/sound-library.json`) -----------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundSource {
    pub title: String,
    pub author: String,
    pub page: String,
    pub url: String,
    #[serde(default)]
    pub zip: Option<String>,
    #[serde(default)]
    pub file: Option<String>,
    pub license: String,
    #[serde(default)]
    pub license_url: Option<String>,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundEffectEntry {
    pub id: String,
    pub words: String,
    pub seconds: f64,
    pub lufs: f64,
    pub peak: f64,
    pub source: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub reverse: Option<f64>,
    #[serde(default)]
    pub fx: Option<Value>,
    #[serde(default)]
    pub heard: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicTrackEntry {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub moods: Vec<String>,
    pub energy: String,
    pub bpm: f64,
    pub genre: String,
    pub seconds: f64,
    pub lufs: f64,
    pub peak: f64,
    #[serde(default)]
    pub drop: Option<f64>,
    #[serde(default)]
    pub instruments: Option<String>,
    pub url: String,
    pub sha256: String,
    pub bytes: u64,
    pub page: String,
    pub license: String,
    #[serde(default)]
    pub license_url: Option<String>,
    pub credit: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoundLibraryCatalog {
    #[serde(default)]
    pub about: Option<String>,
    #[serde(default)]
    pub sources: BTreeMap<String, SoundSource>,
    #[serde(default)]
    pub sounds: Vec<SoundEffectEntry>,
    #[serde(default)]
    pub music: Vec<MusicTrackEntry>,
}

// ---- 5. Move Bank (`assets/move-bank.json`) -------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveRef {
    pub title: String,
    pub maker: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveEntry {
    pub id: String,
    #[serde(rename = "ref")]
    pub ref_id: String,
    pub at: f64,
    pub section: String,
    pub beat: String,
    pub event: String,
    pub sound: String,
    #[serde(default)]
    pub kino: Vec<String>,
    #[serde(default)]
    pub len: Option<f64>,
    pub what: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveBankCatalog {
    #[serde(default)]
    pub about: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub vocabulary: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub refs: BTreeMap<String, MoveRef>,
    #[serde(default)]
    pub moves: Vec<MoveEntry>,
}

// ---- Unified AssetCatalogs ------------------------------------------------------------------

/// All 6 bundled kino asset and embedding catalogs loaded into memory for fast offline lookup.
#[derive(Debug, Clone)]
pub struct AssetCatalogs {
    pub foundry_fonts: FoundryFontsCatalog,
    pub hero_prompt_vectors: VectorIndex,
    pub sound_label_vectors: VectorIndex,
    pub sound_library: SoundLibraryCatalog,
    pub move_bank: MoveBankCatalog,
    pub music_lane_vectors: VectorIndex,
}

fn read_json_file<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T, MlError> {
    let raw = fs::read_to_string(path).map_err(|err| {
        MlError::ModelUnavailable(format!("Failed to read catalog {}: {err}", path.display()))
    })?;
    serde_json::from_str(&raw).map_err(|err| {
        MlError::Ml(format!("Failed to parse catalog {}: {err}", path.display()))
    })
}

/// Resolve the path to `music-lane-vectors.json` checking `backend_dir` then `assets_dir`.
fn resolve_music_lane_vectors_path(assets_dir: &Path, backend_dir: Option<&Path>) -> PathBuf {
    if let Some(backend) = backend_dir {
        let candidate = backend.join("music-lane-vectors.json");
        if candidate.is_file() {
            return candidate;
        }
    }
    let in_assets = assets_dir.join("music-lane-vectors.json");
    if in_assets.is_file() {
        return in_assets;
    }
    if let Some(parent) = assets_dir.parent() {
        let sibling_backend = parent.join("backend").join("music-lane-vectors.json");
        if sibling_backend.is_file() {
            return sibling_backend;
        }
    }
    in_assets
}

impl AssetCatalogs {
    /// Load all 6 bundled catalogs from a kino repository root (`<root>/assets` and `<root>/backend`).
    pub fn load_from_repo_root(root: &Path) -> Result<Self, MlError> {
        let assets_dir = root.join("assets");
        let backend_dir = root.join("backend");
        Self::load_from_dirs(&assets_dir, Some(&backend_dir))
    }

    /// Load all 6 bundled catalogs from explicit `assets_dir` and optional `backend_dir`.
    pub fn load_from_dirs(
        assets_dir: &Path,
        backend_dir: Option<&Path>,
    ) -> Result<Self, MlError> {
        let foundry_fonts: FoundryFontsCatalog =
            read_json_file(&assets_dir.join("foundry-fonts.json"))?;
        let hero_raw: HeroPromptVectorsJson =
            read_json_file(&assets_dir.join("hero-prompt-vectors.json"))?;
        let sound_labels_raw: SoundLabelVectorsJson =
            read_json_file(&assets_dir.join("sound-label-vectors.json"))?;
        let sound_library: SoundLibraryCatalog =
            read_json_file(&assets_dir.join("sound-library.json"))?;
        let move_bank: MoveBankCatalog = read_json_file(&assets_dir.join("move-bank.json"))?;

        let music_lanes_path = resolve_music_lane_vectors_path(assets_dir, backend_dir);
        let music_lanes_raw: MusicLaneVectorsJson = read_json_file(&music_lanes_path)?;

        let hero_prompt_vectors = VectorIndex::from_encoded_map(
            hero_raw.model,
            hero_raw.about,
            &hero_raw.prompts,
            None,
        )?;
        let sound_label_vectors = VectorIndex::from_encoded_map(
            sound_labels_raw.model,
            sound_labels_raw.about,
            &sound_labels_raw.labels,
            None,
        )?;

        let lane_lookup = |prompt: &str| -> Option<(String, String)> {
            MUSIC_LANES
                .iter()
                .find(|&&(_, p)| p == prompt)
                .map(|&(id, p)| (id.to_string(), p.to_string()))
        };
        let music_lane_vectors = VectorIndex::from_encoded_map(
            music_lanes_raw.model,
            music_lanes_raw.about,
            &music_lanes_raw.prompts,
            Some(&lane_lookup),
        )?;

        Ok(Self {
            foundry_fonts,
            hero_prompt_vectors,
            sound_label_vectors,
            sound_library,
            move_bank,
            music_lane_vectors,
        })
    }

    /// Top-K cosine similarity search over bundled SigLIP hero prompts (768-d).
    pub fn search_hero_prompts(&self, query_siglip: &[f32], k: usize) -> Vec<ScoredMatch> {
        self.hero_prompt_vectors.top_k(query_siglip, k)
    }

    /// Top-K cosine similarity search over bundled CLAP sound labels (512-d).
    pub fn search_sound_labels(&self, query_clap: &[f32], k: usize) -> Vec<ScoredMatch> {
        self.sound_label_vectors.top_k(query_clap, k)
    }

    /// Top-K cosine similarity search over bundled CLAP music lanes (512-d).
    pub fn search_music_lanes(&self, query_clap: &[f32], k: usize) -> Vec<ScoredMatch> {
        self.music_lane_vectors.top_k(query_clap, k)
    }

    /// Lookup a foundry font family by ID or display name (case-insensitive).
    pub fn find_font_family(&self, name_or_id: &str) -> Option<&FontFamily> {
        let needle = name_or_id.trim().to_lowercase();
        self.foundry_fonts
            .families
            .iter()
            .find(|f| f.id.to_lowercase() == needle || f.family.to_lowercase() == needle)
    }

    /// Lookup a built-in sound effect by ID.
    pub fn find_sound(&self, id: &str) -> Option<&SoundEffectEntry> {
        self.sound_library.sounds.iter().find(|s| s.id == id)
    }

    /// Lookup a built-in music track by ID.
    pub fn find_music(&self, id: &str) -> Option<&MusicTrackEntry> {
        self.sound_library.music.iter().find(|m| m.id == id)
    }

    /// Filter Move Bank entries by optional section, beat, event, and sound vocabulary tags.
    pub fn query_moves(
        &self,
        section: Option<&str>,
        beat: Option<&str>,
        event: Option<&str>,
        sound: Option<&str>,
    ) -> Vec<&MoveEntry> {
        self.move_bank
            .moves
            .iter()
            .filter(|m| section.is_none_or(|s| m.section == s))
            .filter(|m| beat.is_none_or(|b| m.beat == b))
            .filter(|m| event.is_none_or(|e| m.event == e))
            .filter(|m| sound.is_none_or(|s| m.sound == s))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embeddings::{encode_vector, CLAP_DIM, CLAP_MODEL, SIGLIP_DIM, SIGLIP_MODEL};

    fn kino_repo_root() -> PathBuf {
        let primary = PathBuf::from("/Users/seane/Code/kino");
        if primary.join("assets").is_dir() {
            return primary;
        }
        // Fallback to kino-rust workspace root which also carries bundled assets/.
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .to_path_buf()
    }

    #[test]
    fn loads_all_six_bundled_catalogs_and_verifies_dimensions_and_counts() {
        let root = kino_repo_root();
        let catalogs = AssetCatalogs::load_from_repo_root(&root).unwrap();

        assert_eq!(catalogs.foundry_fonts.version, 1);
        assert!(catalogs.foundry_fonts.families.len() >= 30);
        assert!(catalogs.find_font_family("absans").is_some());
        assert!(catalogs.find_font_family("Absans").is_some());

        assert_eq!(catalogs.hero_prompt_vectors.model, SIGLIP_MODEL);
        assert_eq!(catalogs.hero_prompt_vectors.dim, SIGLIP_DIM);
        assert_eq!(catalogs.hero_prompt_vectors.len(), 16);

        assert_eq!(catalogs.sound_label_vectors.model, CLAP_MODEL);
        assert_eq!(catalogs.sound_label_vectors.dim, CLAP_DIM);
        assert_eq!(catalogs.sound_label_vectors.len(), 34);

        assert_eq!(catalogs.sound_library.sounds.len(), 154);
        assert_eq!(catalogs.sound_library.music.len(), 36);
        assert!(catalogs.find_sound("back-1").is_some());
        assert!(catalogs.find_music("newer-wave").is_some());

        assert_eq!(catalogs.move_bank.moves.len(), 111);
        assert_eq!(catalogs.move_bank.refs.len(), 15);
        assert!(!catalogs.query_moves(Some("drop"), None, None, None).is_empty());

        assert_eq!(catalogs.music_lane_vectors.model, CLAP_MODEL);
        assert_eq!(catalogs.music_lane_vectors.dim, CLAP_DIM);
        assert_eq!(catalogs.music_lane_vectors.len(), 10);
        assert!(catalogs.music_lane_vectors.get("synthwave").is_some());
    }

    #[test]
    fn real_bundled_vectors_round_trip_and_rank_self_first_with_cosine_search() {
        let root = kino_repo_root();
        let catalogs = AssetCatalogs::load_from_repo_root(&root).unwrap();

        // Test SigLIP hero prompt vector round-trip & self-retrieval.
        let hero_entry = catalogs
            .hero_prompt_vectors
            .get("a skateboarder landing a trick")
            .expect("hero prompt entry");
        let decoded = decode_vector(&hero_entry.raw_base64).unwrap();
        assert_eq!(decoded.len(), SIGLIP_DIM);
        assert_eq!(encode_vector(&decoded), hero_entry.raw_base64);

        let hero_hits = catalogs.search_hero_prompts(&hero_entry.vector, 3);
        assert_eq!(hero_hits.len(), 3);
        assert_eq!(hero_hits[0].key, "a skateboarder landing a trick");
        assert!(hero_hits[0].score > 0.999);
        assert!(hero_hits[0].score > hero_hits[1].score);

        // Test CLAP sound label vector round-trip & self-retrieval.
        let whoosh = catalogs
            .sound_label_vectors
            .get("whoosh")
            .expect("whoosh sound label");
        let decoded_whoosh = decode_vector(&whoosh.raw_base64).unwrap();
        assert_eq!(decoded_whoosh.len(), CLAP_DIM);
        assert_eq!(encode_vector(&decoded_whoosh), whoosh.raw_base64);

        let sound_hits = catalogs.search_sound_labels(&whoosh.vector, 5);
        assert_eq!(sound_hits.len(), 5);
        assert_eq!(sound_hits[0].key, "whoosh");
        assert!(sound_hits[0].score > 0.999);

        // Test CLAP music lane vector self-retrieval by mapped lane ID.
        let synthwave = catalogs
            .music_lane_vectors
            .get("synthwave")
            .expect("synthwave lane");
        let lane_hits = catalogs.search_music_lanes(&synthwave.vector, 3);
        assert_eq!(lane_hits[0].key, "synthwave");
        assert_eq!(
            lane_hits[0].label.as_deref(),
            Some("retro 80s synthwave")
        );
        assert!(lane_hits[0].score > 0.999);
    }
}
