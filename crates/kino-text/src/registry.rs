//! Font registry, `(path, size, mtime)` file caching, variable font axis resolution,
//! bounded LRU variation caches, and per-grapheme fallback chain.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use lru::LruCache;
use read_fonts::TableProvider;
use serde::{Deserialize, Serialize};
use skrifa::instance::{Location, NormalizedCoord};
use skrifa::string::StringId;
use skrifa::{FontRef, GlyphId, MetadataProvider, Tag};
use unicode_segmentation::UnicodeSegmentation;

use crate::color_font::{ColorFontTables, ColorGlyphData, ColorGlyphMetrics};
use crate::layout_cache::LayoutCache;
use crate::outline::extract_glyph_outline_unscaled;
use crate::utf16::nfc_normalize;
use crate::{FontStyle, TextError};

/// Standard variable font axes supported by kino's axis validation.
pub const STANDARD_AXIS_TAGS: [&str; 4] = ["wght", "wdth", "slnt", "opsz"];

/// Limits `(min, max)` for each standard axis tag.
pub fn standard_axis_limits(tag: &str) -> Option<(f64, f64)> {
    match tag {
        "wght" => Some((1.0, 1_000.0)),
        "wdth" => Some((1.0, 1_000.0)),
        "slnt" => Some((-90.0, 90.0)),
        "opsz" => Some((1.0, 1_000.0)),
        "ital" => Some((0.0, 1.0)),
        _ => None,
    }
}

/// Variable font axis range reported by a face's `fvar` table.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AxisRange {
    pub min: f64,
    pub default: f64,
    pub max: f64,
}

/// Requested variable font axis coordinates (e.g. `wght`, `wdth`, `slnt`, `opsz`, `ital`, or custom 4-byte tags).
pub type FontAxes = BTreeMap<String, f64>;

/// Font lookup specification for a text layer or style run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FontSpec {
    pub family: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default = "default_weight")]
    pub weight: f64,
    #[serde(default)]
    pub style: FontStyle,
    #[serde(default)]
    pub axes: FontAxes,
    /// True when the layer animates variable axes (enables quantization and 256-slot cache).
    #[serde(default)]
    pub animated_axes: bool,
}

fn default_weight() -> f64 {
    400.0
}

impl Default for FontSpec {
    fn default() -> Self {
        Self {
            family: "Inter".to_string(),
            source: None,
            weight: 400.0,
            style: FontStyle::Normal,
            axes: FontAxes::new(),
            animated_axes: false,
        }
    }
}

/// Metadata supplied when registering a font face.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FontRegistrationMetadata {
    pub id: Option<String>,
    pub family: Option<String>,
    pub aliases: Vec<String>,
    pub weight: Option<f64>,
    pub style: Option<FontStyle>,
    pub source: Option<String>,
    pub subset: Option<String>,
    pub default_subset: Option<String>,
}

/// Summary metadata for a registered face (safe to serialize and inspect).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FontEntry {
    pub id: String,
    pub family: String,
    pub aliases: Vec<String>,
    pub weight: f64,
    pub style: FontStyle,
    pub source: Option<String>,
    pub units_per_em: u16,
    pub ascent: f64,
    pub descent: f64,
    pub variable_axes: BTreeMap<String, AxisRange>,
}

/// Cached variation instance coordinates for a variable font.
#[derive(Debug, Clone, PartialEq)]
pub struct VariationInstance {
    pub settings: FontAxes,
    pub normalized_coords: Vec<NormalizedCoord>,
}

/// Shared parsed font face stored in `FontRegistry`.
pub struct RegisteredFace {
    pub entry: FontEntry,
    pub bytes: Arc<Vec<u8>>,
    pub color_tables: Arc<ColorFontTables>,
    static_variations: Mutex<LruCache<String, Arc<VariationInstance>>>,
    animated_variations: Mutex<LruCache<String, Arc<VariationInstance>>>,
    coverage_cache: Mutex<LruCache<String, bool>>,
}

impl RegisteredFace {
    /// Parses a `skrifa::FontRef` view over the owned font bytes.
    pub fn font_ref(&self) -> Result<FontRef<'_>, TextError> {
        FontRef::new(self.bytes.as_slice())
            .map_err(|e| TextError::Font(format!("invalid font data: {e}")))
    }

    /// Returns the number of cached static variation instances (max 16).
    pub fn static_variation_cache_len(&self) -> usize {
        self.static_variations.lock().map(|c| c.len()).unwrap_or(0)
    }

    /// Returns the number of cached animated variation instances (max 256).
    pub fn animated_variation_cache_len(&self) -> usize {
        self.animated_variations
            .lock()
            .map(|c| c.len())
            .unwrap_or(0)
    }
}

/// A resolved face ready for shaping and outline extraction.
#[derive(Clone)]
pub struct ResolvedFace {
    pub face: Arc<RegisteredFace>,
    pub variation: Option<Arc<VariationInstance>>,
    pub missing_reference: bool,
    pub missing_glyph: bool,
    pub fallback_for: Option<String>,
    pub missing_for: Option<String>,
}

impl ResolvedFace {
    /// Stable identifier distinguishing fallback/missing/variation states.
    pub fn run_id(&self) -> String {
        if self.missing_glyph {
            format!("{}:missing", self.face.entry.id)
        } else {
            self.face.entry.id.clone()
        }
    }

    /// Returns the normalized skrifa variation coordinates (empty for static fonts).
    pub fn normalized_coords(&self) -> &[NormalizedCoord] {
        self.variation
            .as_deref()
            .map_or(&[], |v| v.normalized_coords.as_slice())
    }

    /// Converts variation settings into `rustybuzz::Variation` items.
    pub fn rustybuzz_variations(&self) -> Vec<rustybuzz::Variation> {
        let Some(ref var) = self.variation else {
            return Vec::new();
        };
        var.settings
            .iter()
            .filter_map(|(tag, &val)| {
                let bytes = tag.as_bytes();
                if bytes.len() == 4 {
                    let rb_tag = rustybuzz::ttf_parser::Tag::from_bytes(&[
                        bytes[0], bytes[1], bytes[2], bytes[3],
                    ]);
                    Some(rustybuzz::Variation {
                        tag: rb_tag,
                        value: val as f32,
                    })
                } else {
                    None
                }
            })
            .collect()
    }
}

/// A contiguous run of text assigned to one resolved font face.
#[derive(Clone)]
pub struct FaceRun {
    pub text: String,
    /// UTF-8 byte start offset in the input string.
    pub byte_start: usize,
    /// UTF-16 code-unit start offset in the input string.
    pub utf16_start: usize,
    pub face: ResolvedFace,
}

/// File cache key matching `AGENTS.md`: `(path, size, mtime)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FileCacheKey {
    path: PathBuf,
    size: u64,
    mtime: SystemTime,
}

/// Font registry holding loaded faces, `(path, size, mtime)` file cache,
/// variable font instance LRU caches, and per-grapheme fallback resolution.
pub struct FontRegistry {
    faces: Vec<Arc<RegisteredFace>>,
    file_cache: LruCache<FileCacheKey, Arc<RegisteredFace>>,
    version: u64,
    file_cache_hits: u64,
    file_loads: u64,
    /// Text laid out with exactly these faces; replaced whenever they change.
    pub(crate) layouts: Arc<LayoutCache>,
}

impl Default for FontRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// A copy shares the parsed faces (`Arc`) and the `(path, size, mtime)` cache entries: no font
/// is read or parsed again, so a kept registry can be handed out per call.
impl Clone for FontRegistry {
    fn clone(&self) -> Self {
        let mut file_cache = LruCache::new(self.file_cache.cap());
        for (key, face) in self.file_cache.iter().rev() {
            file_cache.put(key.clone(), Arc::clone(face));
        }
        Self {
            faces: self.faces.clone(),
            file_cache,
            version: self.version,
            file_cache_hits: self.file_cache_hits,
            file_loads: self.file_loads,
            layouts: Arc::clone(&self.layouts),
        }
    }
}

impl FontRegistry {
    /// Creates an empty font registry with a bounded 256-entry `(path, size, mtime)` cache.
    pub fn new() -> Self {
        Self {
            faces: Vec::new(),
            file_cache: LruCache::new(NonZeroUsize::new(256).unwrap()),
            version: 0,
            file_cache_hits: 0,
            file_loads: 0,
            layouts: Arc::default(),
        }
    }

    /// Creates a registry that already holds the fonts shipped with kino.
    pub fn with_bundled() -> Self {
        let mut registry = Self::new();
        registry.faces = crate::bundled::bundled_faces().to_vec();
        registry.version = registry.faces.len() as u64;
        registry
    }

    /// A registry holding only the bundled faces that keeps this one's `(path, size, mtime)`
    /// cache, so a file registered again is not read or parsed again.
    pub fn bundled_keeping_cache(&self) -> Self {
        let mut registry = self.clone();
        registry.faces = crate::bundled::bundled_faces().to_vec();
        registry.version = self.version + 1;
        registry.layouts = Arc::default();
        registry
    }

    /// Monotonically increasing version bumped whenever registered faces change.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Number of times `register_file` hit the `(path, size, mtime)` cache without re-parsing.
    pub fn file_cache_hits(&self) -> u64 {
        self.file_cache_hits
    }

    /// Number of times `register_file` actually read and parsed a font file from disk.
    pub fn file_loads(&self) -> u64 {
        self.file_loads
    }

    /// Returns metadata entries for all registered faces.
    pub fn entries(&self) -> Vec<FontEntry> {
        self.faces.iter().map(|f| f.entry.clone()).collect()
    }

    /// The registered faces with their bytes, in registration order (used by font similarity
    /// matching to draw and measure each face).
    pub fn faces(&self) -> &[Arc<RegisteredFace>] {
        &self.faces
    }

    /// Removes the face with this id. Answers whether one was removed.
    pub fn unregister(&mut self, id: &str) -> bool {
        let before = self.faces.len();
        self.faces.retain(|f| f.entry.id != id);
        let removed = self.faces.len() != before;
        if removed {
            self.version += 1;
            self.layouts = Arc::default();
        }
        removed
    }

    /// Registers a font face from raw `.ttf`, `.otf`, `.woff` or `.woff2` bytes.
    pub fn register_bytes(
        &mut self,
        bytes: Vec<u8>,
        metadata: FontRegistrationMetadata,
    ) -> Result<FontEntry, TextError> {
        let face = Arc::new(build_registered_face(bytes, metadata)?);
        let entry = face.entry.clone();
        self.insert_face(face);
        Ok(entry)
    }

    /// Registers a font face from disk, caching parsed faces by `(path, size, mtime)`.
    ///
    /// Re-registering an unchanged file reuses the cached face with zero disk reads
    /// and zero re-parsing (`file_loads` does not increase).
    pub fn register_file(
        &mut self,
        path: impl AsRef<Path>,
        metadata: FontRegistrationMetadata,
    ) -> Result<FontEntry, TextError> {
        let path_buf = path.as_ref().to_path_buf();
        let meta = std::fs::metadata(&path_buf).map_err(|e| {
            TextError::Font(format!("could not stat font {}: {e}", path_buf.display()))
        })?;
        let key = FileCacheKey {
            path: path_buf.clone(),
            size: meta.len(),
            mtime: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        };

        if let Some(cached) = self.file_cache.get(&key).cloned() {
            self.file_cache_hits += 1;
            let entry = cached.entry.clone();
            if !self.faces.iter().any(|f| f.entry.id == entry.id) {
                self.insert_face(cached);
            }
            return Ok(entry);
        }

        let bytes = std::fs::read(&path_buf).map_err(|e| {
            TextError::Font(format!("could not read font {}: {e}", path_buf.display()))
        })?;
        self.file_loads += 1;
        let face = Arc::new(build_registered_face(bytes, metadata)?);
        let entry = face.entry.clone();
        self.file_cache.put(key, Arc::clone(&face));
        self.insert_face(face);
        Ok(entry)
    }

    fn insert_face(&mut self, face: Arc<RegisteredFace>) {
        self.faces.retain(|f| f.entry.id != face.entry.id);
        self.faces.push(face);
        self.version += 1;
        self.layouts = Arc::default();
    }

    /// Strictly resolves a face matching `spec`, returning `TextError::FontUnavailable` if absent.
    pub fn resolve(&self, spec: &FontSpec) -> Result<ResolvedFace, TextError> {
        let family = if spec.family.trim().is_empty() {
            "Inter"
        } else {
            spec.family.as_str()
        };

        let sourced: Option<Vec<&Arc<RegisteredFace>>> = match spec.source.as_deref() {
            Some(src) if !src.is_empty() => {
                let list: Vec<_> = self
                    .faces
                    .iter()
                    .filter(|f| f.entry.source.as_deref() == Some(src))
                    .collect();
                if list.is_empty() {
                    return Err(TextError::FontUnavailable(format!(
                        "The linked font for \"{family}\" is unavailable."
                    )));
                }
                Some(list)
            }
            _ => None,
        };

        let mut matches: Vec<&Arc<RegisteredFace>> = match sourced {
            Some(list) => list
                .into_iter()
                .filter(|f| f.entry.style == spec.style)
                .collect(),
            None => self
                .faces
                .iter()
                .filter(|f| matches_family(&f.entry, family) && f.entry.style == spec.style)
                .collect(),
        };

        if matches.is_empty() {
            let style_label = if spec.style == FontStyle::Italic {
                " italic"
            } else {
                ""
            };
            return Err(TextError::FontUnavailable(format!(
                "Font \"{family}\"{style_label} is unavailable."
            )));
        }

        let target_weight = if spec.weight.is_finite() && spec.weight > 0.0 {
            spec.weight
        } else {
            400.0
        };
        matches.sort_by(|a, b| {
            let da = (a.entry.weight - target_weight).abs();
            let db = (b.entry.weight - target_weight).abs();
            da.total_cmp(&db)
        });
        let face = Arc::clone(matches[0]);

        let variation = resolve_face_variation(&face, spec)?;
        Ok(ResolvedFace {
            face,
            variation,
            missing_reference: false,
            missing_glyph: false,
            fallback_for: None,
            missing_for: None,
        })
    }

    /// Resolves a rendering face, falling back to an available style or family ("Inter" or first
    /// loaded face) with `missing_reference = true` when the requested face is not loaded.
    pub fn rendering_face(&self, spec: &FontSpec) -> Result<ResolvedFace, TextError> {
        match self.resolve(spec) {
            Ok(resolved) => Ok(resolved),
            Err(TextError::FontUnavailable(_)) => {
                let family = if self
                    .faces
                    .iter()
                    .any(|f| matches_family(&f.entry, &spec.family))
                {
                    spec.family.clone()
                } else if self.faces.iter().any(|f| matches_family(&f.entry, "Inter")) {
                    "Inter".to_string()
                } else if let Some(first) = self.faces.first() {
                    first.entry.family.clone()
                } else {
                    return Err(TextError::FontUnavailable(format!(
                        "No fonts are registered to render \"{}\".",
                        spec.family
                    )));
                };

                let style = if self
                    .faces
                    .iter()
                    .any(|f| matches_family(&f.entry, &family) && f.entry.style == spec.style)
                {
                    spec.style
                } else if self.faces.iter().any(|f| {
                    matches_family(&f.entry, &family) && f.entry.style == FontStyle::Normal
                }) {
                    FontStyle::Normal
                } else {
                    self.faces
                        .iter()
                        .find(|f| matches_family(&f.entry, &family))
                        .map_or(FontStyle::Normal, |f| f.entry.style)
                };

                let fallback_spec = FontSpec {
                    family,
                    source: None,
                    weight: spec.weight,
                    style,
                    axes: spec.axes.clone(),
                    animated_axes: spec.animated_axes,
                };
                let mut resolved = self.resolve(&fallback_spec)?;
                resolved.missing_reference = true;
                Ok(resolved)
            }
            Err(other) => Err(other),
        }
    }

    /// Checks whether `resolved` has visible artwork (outline or supported color glyph)
    /// for all non-ignorable code points in `text`. Results are cached per face (max 10,000 entries).
    pub fn covers(&self, resolved: &ResolvedFace, text: &str) -> bool {
        if is_whitespace_or_ignorable(text) {
            return true;
        }
        if let Ok(mut cache) = resolved.face.coverage_cache.lock()
            && let Some(&cached) = cache.get(text)
        {
            return cached;
        }
        let supported = compute_face_coverage(resolved, text);
        if let Ok(mut cache) = resolved.face.coverage_cache.lock() {
            if cache.len() >= 10_000 {
                cache.pop_lru();
            }
            cache.put(text.to_string(), supported);
        }
        supported
    }

    /// Assigns one resolved face per extended grapheme cluster and coalesces adjacent
    /// graphemes that share the same face, mirroring `FontRegistry.textRuns()`.
    pub fn text_runs(&self, text: &str, spec: &FontSpec) -> Result<Vec<FaceRun>, TextError> {
        let base = self.rendering_face(spec)?;
        if text.is_empty() {
            return Ok(vec![FaceRun {
                text: String::new(),
                byte_start: 0,
                utf16_start: 0,
                face: base,
            }]);
        }

        // Order fallback candidates: other registered faces sorted by weight closeness to requested weight.
        let mut fallback_candidates: Vec<Arc<RegisteredFace>> = self
            .faces
            .iter()
            .filter(|f| f.entry.id != base.face.entry.id)
            .cloned()
            .collect();
        fallback_candidates.sort_by(|a, b| {
            let a_style = u8::from(a.entry.style != spec.style);
            let b_style = u8::from(b.entry.style != spec.style);
            let a_w = (a.entry.weight - spec.weight).abs();
            let b_w = (b.entry.weight - spec.weight).abs();
            a_style
                .cmp(&b_style)
                .then_with(|| a_w.total_cmp(&b_w))
                .then_with(|| a.entry.id.cmp(&b.entry.id))
        });

        let mut runs: Vec<FaceRun> = Vec::new();
        let mut u16_cursor = 0usize;

        for (byte_start, grapheme) in text.grapheme_indices(true) {
            let chosen = if self.covers(&base, grapheme) {
                base.clone()
            } else {
                let mut found: Option<ResolvedFace> = None;
                for candidate in &fallback_candidates {
                    let candidate_resolved = ResolvedFace {
                        face: Arc::clone(candidate),
                        variation: None,
                        missing_reference: false,
                        missing_glyph: false,
                        fallback_for: Some(base.face.entry.family.clone()),
                        missing_for: None,
                    };
                    if self.covers(&candidate_resolved, grapheme) {
                        found = Some(candidate_resolved);
                        break;
                    }
                }
                found.unwrap_or_else(|| {
                    let mut missing = base.clone();
                    missing.missing_glyph = true;
                    missing.missing_for = Some(base.face.entry.family.clone());
                    missing
                })
            };

            let run_id = chosen.run_id();
            if let Some(prev) = runs.last_mut()
                && prev.face.run_id() == run_id
            {
                prev.text.push_str(grapheme);
                u16_cursor += grapheme.encode_utf16().count();
                continue;
            }
            runs.push(FaceRun {
                text: grapheme.to_string(),
                byte_start,
                utf16_start: u16_cursor,
                face: chosen,
            });
            u16_cursor += grapheme.encode_utf16().count();
        }

        if runs.is_empty() {
            runs.push(FaceRun {
                text: text.to_string(),
                byte_start: 0,
                utf16_start: 0,
                face: base,
            });
        }
        Ok(runs)
    }
}

fn family_key(name: &str) -> String {
    nfc_normalize(name).trim().to_lowercase()
}

fn matches_family(entry: &FontEntry, family: &str) -> bool {
    let target = family_key(family);
    if family_key(&entry.family) == target {
        return true;
    }
    entry
        .aliases
        .iter()
        .any(|alias| family_key(alias) == target)
}

/// Web fonts (WOFF and WOFF2) are unpacked to plain OpenType; other files pass through.
fn unpack_web_font(bytes: Vec<u8>) -> Result<Vec<u8>, TextError> {
    let unpacked = match bytes.get(..4) {
        Some(b"wOF2") => wuff::decompress_woff2(&bytes),
        Some(b"wOFF") => wuff::decompress_woff1(&bytes),
        _ => return Ok(bytes),
    };
    unpacked.map_err(|e| TextError::Font(format!("unreadable web font: {e:?}")))
}

pub(crate) fn build_registered_face(
    bytes: Vec<u8>,
    metadata: FontRegistrationMetadata,
) -> Result<RegisteredFace, TextError> {
    let bytes = unpack_web_font(bytes)?;
    let font =
        FontRef::new(&bytes).map_err(|e| TextError::Font(format!("unsupported font file: {e}")))?;

    let head = font
        .head()
        .map_err(|_| TextError::Font("font is missing head table".to_string()))?;
    let units_per_em = head.units_per_em();
    if units_per_em == 0 {
        return Err(TextError::Font("font has zero unitsPerEm".to_string()));
    }

    let metrics = skrifa::metrics::Metrics::new(
        &font,
        skrifa::instance::Size::unscaled(),
        skrifa::instance::LocationRef::default(),
    );
    let ascent = f64::from(metrics.ascent);
    // skrifa descent is negative (like hhea.descender); keep positive magnitude for layout convenience.
    let descent = f64::from(-metrics.descent);

    let os2_weight = font
        .os2()
        .ok()
        .map(|o| f64::from(o.us_weight_class()))
        .unwrap_or(400.0);

    let name_family = font
        .localized_strings(StringId::TYPOGRAPHIC_FAMILY_NAME)
        .english_or_first()
        .or_else(|| {
            font.localized_strings(StringId::FAMILY_NAME)
                .english_or_first()
        })
        .map(|s| s.to_string())
        .unwrap_or_default();

    let name_subfamily = font
        .localized_strings(StringId::TYPOGRAPHIC_SUBFAMILY_NAME)
        .english_or_first()
        .or_else(|| {
            font.localized_strings(StringId::SUBFAMILY_NAME)
                .english_or_first()
        })
        .map(|s| s.to_string())
        .unwrap_or_default();

    let family = metadata
        .family
        .filter(|f| !f.trim().is_empty())
        .unwrap_or_else(|| name_family.trim().to_string());
    if family.is_empty() {
        return Err(TextError::Font("The font has no family name.".to_string()));
    }

    let weight = metadata.weight.unwrap_or(os2_weight);
    let style = metadata.style.unwrap_or_else(|| {
        let lower = name_subfamily.to_ascii_lowercase();
        if lower.contains("italic") || lower.contains("oblique") {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        }
    });

    let id = metadata.id.unwrap_or_else(|| {
        let style_str = match style {
            FontStyle::Normal => "normal",
            FontStyle::Italic => "italic",
        };
        format!("{family}-{}-{style_str}", weight as u32)
    });

    let mut variable_axes = BTreeMap::new();
    for axis in font.axes().iter() {
        let tag = axis.tag().to_string();
        variable_axes.insert(
            tag,
            AxisRange {
                min: f64::from(axis.min_value()),
                default: f64::from(axis.default_value()),
                max: f64::from(axis.max_value()),
            },
        );
    }

    let color_tables = Arc::new(ColorFontTables::parse(&bytes).unwrap_or_default());

    let aliases: Vec<String> = metadata
        .aliases
        .into_iter()
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty())
        .collect();

    Ok(RegisteredFace {
        entry: FontEntry {
            id,
            family,
            aliases,
            weight,
            style,
            source: metadata.source,
            units_per_em,
            ascent,
            descent,
            variable_axes,
        },
        bytes: Arc::new(bytes),
        color_tables,
        static_variations: Mutex::new(LruCache::new(NonZeroUsize::new(16).unwrap())),
        animated_variations: Mutex::new(LruCache::new(NonZeroUsize::new(256).unwrap())),
        coverage_cache: Mutex::new(LruCache::new(NonZeroUsize::new(10_000).unwrap())),
    })
}

fn resolve_face_variation(
    face: &RegisteredFace,
    spec: &FontSpec,
) -> Result<Option<Arc<VariationInstance>>, TextError> {
    if face.entry.variable_axes.is_empty() {
        return Ok(None);
    }
    let settings = variation_settings(
        &face.entry.variable_axes,
        spec.weight,
        &spec.axes,
        spec.animated_axes,
    );
    if settings.is_empty() {
        return Ok(None);
    }
    let key = serde_json::to_string(&settings).unwrap_or_default();
    let cache = if spec.animated_axes {
        &face.animated_variations
    } else {
        &face.static_variations
    };

    if let Ok(mut guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return Ok(Some(Arc::clone(hit)));
    }

    let font = face.font_ref()?;
    let skrifa_settings: Vec<(Tag, f32)> = settings
        .iter()
        .filter_map(|(k, &v)| {
            let b = k.as_bytes();
            if b.len() == 4 {
                Some((Tag::new(&[b[0], b[1], b[2], b[3]]), v as f32))
            } else {
                None
            }
        })
        .collect();
    let location: Location = font.axes().location(skrifa_settings);
    let instance = Arc::new(VariationInstance {
        settings,
        normalized_coords: location.coords().to_vec(),
    });

    if let Ok(mut guard) = cache.lock() {
        guard.put(key, Arc::clone(&instance));
    }
    Ok(Some(instance))
}

fn compute_face_coverage(resolved: &ResolvedFace, text: &str) -> bool {
    let Ok(font) = resolved.face.font_ref() else {
        return false;
    };
    let charmap = font.charmap();
    let loc = skrifa::instance::LocationRef::new(resolved.normalized_coords());
    let has_color = resolved.face.color_tables.has_color_tables();
    let upm = f64::from(resolved.face.entry.units_per_em);
    let metrics = ColorGlyphMetrics {
        units_per_em: upm,
        ascent: resolved.face.entry.ascent,
        descent: resolved.face.entry.descent,
        advance_width: upm,
    };

    for ch in text.chars() {
        if ch == '\u{2800}' || is_ignorable_char(ch) {
            continue;
        }
        let Some(gid) = charmap.map(ch) else {
            return false;
        };
        if gid == GlyphId::NOTDEF {
            return false;
        }
        let gid16 = gid.to_u32() as u16;
        if has_color && let Some(color) = resolved.face.color_tables.glyph(gid16, 128.0, metrics) {
            if matches!(color, ColorGlyphData::Unsupported { .. }) {
                return false;
            }
            continue;
        }
        match extract_glyph_outline_unscaled(&font, gid16, loc) {
            Ok(outline) if !outline.is_empty() => {}
            _ => return false,
        }
    }
    true
}

/// True if every character in `text` is whitespace, blank (U+2800, a braille cell without dots),
/// control, or a Unicode Default_Ignorable code point: nothing is drawn for it.
pub fn is_whitespace_or_ignorable(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_whitespace() || c == '\u{2800}' || is_ignorable_char(c))
}

/// True for a space that ends a word. The non-breaking ones (U+00A0, U+2007, U+202F) keep the two
/// sides together as one word on one line.
pub fn is_word_space(ch: char) -> bool {
    ch.is_whitespace() && !matches!(ch, '\u{a0}' | '\u{2007}' | '\u{202f}')
}

/// How many words `text` has.
pub fn word_count(text: &str) -> usize {
    text.split(is_word_space).filter(|w| !w.is_empty()).count()
}

/// True if `text` is non-empty and consists solely of control / Default_Ignorable formatting code points.
pub fn is_formatting_only(text: &str) -> bool {
    !text.is_empty() && text.chars().all(is_ignorable_char)
}

/// Checks if a character is a control or Default_Ignorable code point (ZWJ, ZWNJ, variation selectors, bidi marks, soft hyphen, etc.).
pub fn is_ignorable_char(ch: char) -> bool {
    if ch.is_control() {
        return true;
    }
    let cp = ch as u32;
    matches!(
        cp,
        0x00AD
            | 0x034F
            | 0x061C
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xE0001
            | 0xE0020..=0xE007F
            | 0xE0100..=0xE01EF
    )
}

// ---------------------------------------------------------------------------
// Variable font axis helpers
// ---------------------------------------------------------------------------

/// Validates saved variable font axes (`wght`, `wdth`, `slnt`, `opsz`), or custom 4-ASCII-char axes
/// when `allow_custom` is true.
pub fn normalize_axes(axes: &FontAxes, allow_custom: bool) -> Result<FontAxes, TextError> {
    let mut out = FontAxes::new();
    for (tag, &val) in axes {
        if !val.is_finite() {
            return Err(TextError::Font(format!(
                "axes.{tag}: must be a finite number"
            )));
        }
        if let Some((min, max)) = standard_axis_limits(tag) {
            if val < min || val > max {
                return Err(TextError::Font(format!(
                    "axes.{tag}: must be a number from {min} to {max}"
                )));
            }
            out.insert(tag.clone(), val);
        } else if allow_custom && tag.len() == 4 && tag.bytes().all(|b| (0x20..=0x7E).contains(&b))
        {
            out.insert(tag.clone(), val);
        } else {
            return Err(TextError::Font(format!(
                "axes.{tag}: kino animates the axes {}",
                STANDARD_AXIS_TAGS.join(", ")
            )));
        }
    }
    Ok(out)
}

/// Computes clamped (and optionally quantized) variation settings for a face.
///
/// When `quantize` is true, `wght` rounds to multiples of 5 and every other axis rounds
/// to 1% of its range, so animated sweeps reuse cached instances.
pub fn variation_settings(
    face_axes: &BTreeMap<String, AxisRange>,
    font_weight: f64,
    layer_axes: &FontAxes,
    quantize: bool,
) -> FontAxes {
    let mut asked = FontAxes::new();
    if font_weight.is_finite() {
        asked.insert("wght".to_string(), font_weight);
    }
    for (tag, &val) in layer_axes {
        if val.is_finite() {
            asked.insert(tag.clone(), val);
        }
    }

    let mut settings = FontAxes::new();
    for (tag, &raw) in &asked {
        let Some(axis) = face_axes.get(tag) else {
            continue;
        };
        let mut value = raw.clamp(axis.min, axis.max);
        if quantize {
            let step = if tag == "wght" {
                5.0
            } else {
                (axis.max - axis.min) / 100.0
            };
            if step > 0.0 {
                value = (axis.min + ((value - axis.min) / step).round() * step)
                    .clamp(axis.min, axis.max);
            }
        }
        let rounded = (value * 1000.0).round() / 1000.0;
        settings.insert(tag.clone(), rounded);
    }
    settings
}

/// Returns an actionable error string if `face` lacks a requested axis or a value is out of range.
pub fn axes_problem(face: &FontEntry, axes: &FontAxes) -> Option<String> {
    for (tag, &value) in axes {
        match face.variable_axes.get(tag) {
            None => {
                let available: Vec<&str> = face.variable_axes.keys().map(String::as_str).collect();
                let hint = if available.is_empty() {
                    " (it is not a variable font)".to_string()
                } else {
                    format!(" (it has {})", available.join(", "))
                };
                return Some(format!("{} has no {tag} axis{hint}", face.family));
            }
            Some(axis) => {
                if value < axis.min || value > axis.max {
                    return Some(format!(
                        "{tag} {value} is outside {}'s range {} to {}",
                        face.family, axis.min, axis.max
                    ));
                }
            }
        }
    }
    None
}

/// Merges an axis patch (`None` removes an axis), matching `mergeAxes`.
pub fn merge_axes(current: &FontAxes, patch: &BTreeMap<String, Option<f64>>) -> FontAxes {
    let mut merged = current.clone();
    for (tag, val) in patch {
        match val {
            Some(v) => {
                merged.insert(tag.clone(), *v);
            }
            None => {
                merged.remove(tag);
            }
        }
    }
    merged
}

/// Interpolates variable axes between `from` and `to` at `progress`, falling back to
/// `layer_axes` / `font_weight` when only one side names an axis (`interpolateAxes`).
pub fn interpolate_axes(
    from: &FontAxes,
    to: &FontAxes,
    progress: f64,
    font_weight: f64,
    layer_axes: &FontAxes,
) -> FontAxes {
    let mut own = FontAxes::new();
    if font_weight.is_finite() {
        own.insert("wght".to_string(), font_weight);
    }
    for (k, &v) in layer_axes {
        own.insert(k.clone(), v);
    }

    let mut result = FontAxes::new();
    for tag in from.keys().chain(to.keys()) {
        if result.contains_key(tag) {
            continue;
        }
        let start = from
            .get(tag)
            .or_else(|| own.get(tag))
            .or_else(|| to.get(tag))
            .copied()
            .unwrap_or(0.0);
        let end = to
            .get(tag)
            .or_else(|| own.get(tag))
            .or_else(|| from.get(tag))
            .copied()
            .unwrap_or(start);
        result.insert(tag.clone(), start + (end - start) * progress);
    }
    result
}
