//! place_sounds' agent front end: `at` (action ids,
//! seconds, `{at, sound, what, kind, under}` or "all") becomes the engine's `sounds`, each with the
//! file's peaks, its loudness curve (an effect of 3 s or less measured with 0.4 s of silence after
//! it), its catalog level, the louder pool of its kind and what it was heard to be; with the scene's
//! beds and their levels. at:"all" is the sound pass: every visible action without an effect near
//! it, on the song's hit, each sound as bright as the song there, never twice in a row.
//!
//! Built-in sound library offers are
//! read from the catalog (`sound_library::load_catalog`), once per call. A chosen library sound is
//! imported into the media library with its credit the first time (`sound_library`), then reused.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use kino_anim::media_playback_range;
use kino_audio_plan::sfx::{
    CentroidTrack, ClipActionEvent, HeardRecord, HitCandidate, MATCH_BRIGHTNESS,
    SfxChoreographySpec, THEMED_FAMILIES, TechniqueUse, ThemesResult, VisibleAction,
    build_layered_sfx_hit, catalog_level, centroid_at, centroid_track, edit_kinds_for,
    family_of_sound, is_editorial_sfx_allowed, is_game_pack_sfx_id, is_game_pack_sfx_source,
    kind_words, pick_for_hit, plan_sound_pass, themes_called_for, transient_of, visible_actions,
};
use kino_audio_plan::shown_with_groups;
use kino_ml::catalogs::{SoundEffectEntry, SoundLibraryCatalog};
use kino_schema::{Document, Layer, LayerType, Scene};
use kino_store::{MediaRecord, parse_media_source};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::AgentService;
use crate::audio_measure::library_file;
use crate::sound_library::is_library_id;

/// The most visible actions listed (`MAX_ACTIONS`).
const MAX_ACTIONS: usize = 12;
/// A whip pan takes a whoosh this long at most (`WHIP_SECONDS`).
const WHIP_SECONDS: f64 = 1.2;
/// A sound may play this many times in one at:"all" pass (`PASS_REPEATS`).
const PASS_REPEATS: usize = 2;
/// The pass chooses each hit's sound by brightness from this many of its kind (`PASS_POOL`).
const PASS_POOL: usize = 40;
/// What a sound is measured with after it, so its loudest 400 ms window is read (`pad: 0.4`).
const EFFECT_PAD: f64 = 0.4;
/// The song's brightness is decoded at the analysis rate (`ANALYSIS_SAMPLE_RATE`).
const ANALYSIS_RATE: u32 = 22_050;
/// Song brightness tracks kept, by file size and modified time (`SONG_BRIGHTNESS_LIMIT`).
const SONG_BRIGHTNESS_LIMIT: usize = 8;
/// The game packs the automatic pass never picks for a move (`PASS_EXCLUDED`).
const PASS_EXCLUDED: [&str; 2] = ["kenney-interface", "kenney-scifi"];
/// Words of low sounds, offered for impacts only (`LOW_WORDS`).
const LOW_WORDS: [&str; 3] = ["sub", "low", "rumble"];
/// Words a held sound's name is not matched on.
const HELD_SKIP: [&str; 11] = [
    "the", "and", "for", "with", "from", "sound", "sounds", "effect", "effects", "sfx", "audio",
];

/// The resolved op's note on the sounds it could not find; the edit moves it to the receipt.
pub(crate) const LEFT_OUT: &str = "leftOut";

/// place_sounds sent with `at` (the agent's form) or `from:"dna"` is resolved here.
pub(crate) fn needs_resolving(op: &Value) -> bool {
    op.get("at").is_some_and(|at| !at.is_null()) || is_dna_op(op)
}

/// True when `place_sounds` asks to transfer accents and dropouts from `SoundDna`.
pub(crate) fn is_dna_op(op: &Value) -> bool {
    op.get("from").and_then(Value::as_str).is_some_and(|from| {
        let lower = from.trim().to_ascii_lowercase();
        lower == "dna" || lower.starts_with("yt:") || lower.starts_with("file:")
    })
}

// ------------------------------------------------------------------------- the library

/// Search words of each measured effect kind.
fn kind_terms(kind: &str) -> &'static str {
    match kind {
        "whoosh" => "whoosh swoosh swish transition",
        "impact" => "impact boom hit bass",
        "hit" => "hit punch snap",
        "click" => "click shutter snap",
        "glitch" => "glitch stutter digital",
        "riser" => "riser rise build swell transition",
        "tone" => "tone pitched",
        "voice" => "voice vocal",
        _ => "",
    }
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// A word without its plural or simple ending ("whooshes" finds whoosh).
fn stem(word: &str) -> String {
    for start in 0..word.len() {
        if word.is_char_boundary(start) && ["es", "s", "ing", "ed"].contains(&&word[start..]) {
            let cut = &word[..start];
            return if cut.is_empty() { word } else { cut }.to_string();
        }
    }
    word.to_string()
}

/// The first four bytes of the text's SHA-256: this project's own order of ties.
fn order_hash(text: &str) -> u32 {
    let digest = Sha256::digest(text.as_bytes());
    u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]])
}

fn heard_of(sound: &SoundEffectEntry) -> Option<HeardRecord> {
    sound
        .heard
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok())
}

fn fx_kind(sound: &SoundEffectEntry) -> Option<&str> {
    sound.fx.as_ref()?.get("kind")?.as_str()
}

/// The built-in library's sound effects, read once per call.
struct Library {
    catalog: SoundLibraryCatalog,
}

/// How an offer is asked for (`offerSounds` options).
struct Offer<'a> {
    seed: &'a str,
    skip: &'a HashSet<String>,
    low: bool,
    count: usize,
    max_seconds: f64,
    edit: &'a [&'a str],
    themes: Option<&'a [String]>,
}

impl Library {
    fn load(svc: &AgentService) -> Option<Library> {
        crate::sound_library::load_catalog(svc).map(|catalog| Library { catalog })
    }

    fn find(&self, id: &str) -> Option<&SoundEffectEntry> {
        self.catalog.sounds.iter().find(|s| s.id == id)
    }

    /// Effects whose words match, best first (`searchSounds`); `None` without words.
    fn search(&self, text: &str, max_seconds: f64) -> Option<Vec<&SoundEffectEntry>> {
        let asked: Vec<String> = words(text).iter().map(|w| stem(w)).collect();
        if asked.is_empty() {
            return None;
        }
        let mut scored: Vec<(&SoundEffectEntry, usize)> = self
            .catalog
            .sounds
            .iter()
            .filter(|s| s.seconds <= max_seconds)
            .map(|s| {
                let heard = heard_of(s).unwrap_or_default();
                let own: HashSet<String> = words(&format!(
                    "{} {} {} {}",
                    s.id, s.words, heard.words, heard.family
                ))
                .iter()
                .map(|w| stem(w))
                .collect();
                (s, asked.iter().filter(|w| own.contains(*w)).count())
            })
            .filter(|(_, score)| *score > 0)
            .collect();
        scored.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.seconds.total_cmp(&b.0.seconds)));
        Some(scored.into_iter().map(|(s, _)| s).collect())
    }

    /// The sounds offered for `text` (`offerSounds`).
    fn offer(&self, text: &str, ask: &Offer<'_>) -> Vec<&SoundEffectEntry> {
        let tie = |s: &SoundEffectEntry| order_hash(&format!("{}:{}", ask.seed, s.id));
        if !ask.edit.is_empty() {
            let rank = |s: &SoundEffectEntry| {
                fx_kind(s)
                    .and_then(|k| ask.edit.iter().position(|e| *e == k))
                    .unwrap_or(usize::MAX)
            };
            let agrees = |s: &SoundEffectEntry| {
                let terms = words(kind_terms(fx_kind(s).unwrap_or_default()));
                words(&s.words).iter().any(|w| terms.contains(w))
            };
            let mut found: Vec<&SoundEffectEntry> = self
                .catalog
                .sounds
                .iter()
                .filter(|s| {
                    fx_kind(s).is_some_and(|k| ask.edit.contains(&k))
                        && !PASS_EXCLUDED.contains(&s.source.as_str())
                        && !heard_of(s)
                            .is_some_and(|h| THEMED_FAMILIES.contains(&h.family.as_str()))
                        && s.seconds <= ask.max_seconds
                        && !ask.skip.contains(&s.id)
                        && agrees(s)
                })
                .collect();
            found.sort_by(|a, b| rank(a).cmp(&rank(b)).then(tie(a).cmp(&tie(b))));
            found.truncate(ask.count);
            return found;
        }
        let Some(found) = self.search(text, ask.max_seconds) else {
            return Vec::new();
        };
        let asked: Vec<String> = words(text).iter().map(|w| stem(w)).collect();
        let score = |s: &SoundEffectEntry| {
            let own: Vec<String> = words(&format!("{} {}", s.id, s.words))
                .iter()
                .map(|w| stem(w))
                .collect();
            asked.iter().filter(|w| own.contains(w)).count()
        };
        let is_low = |s: &SoundEffectEntry| {
            words(&format!("{} {}", s.id, s.words))
                .iter()
                .any(|w| LOW_WORDS.contains(&w.as_str()))
        };
        let themed = |s: &SoundEffectEntry| {
            let family = family_of_sound(&s.id, &s.words, heard_of(s).as_ref());
            ask.themes.is_some_and(|themes| {
                THEMED_FAMILIES.contains(&family.as_str()) && !themes.contains(&family)
            })
        };
        let mut kept: Vec<&SoundEffectEntry> = found
            .into_iter()
            .filter(|s| !ask.skip.contains(&s.id) && (ask.low || !is_low(s)) && !themed(s))
            .collect();
        kept.sort_by(|a, b| score(b).cmp(&score(a)).then(tie(a).cmp(&tie(b))));
        kept.truncate(ask.count);
        kept
    }

    /// Up to `count` effects closest to some words: those with a word of it, else one of each
    /// near kind.
    fn nearest_sounds(&self, text: &str, count: usize) -> Vec<&SoundEffectEntry> {
        let mut found = self.search(text, 3.0).unwrap_or_default();
        if found.is_empty() {
            found = self
                .nearest_kinds(text, count)
                .iter()
                .filter_map(|kind| self.search(kind, 3.0)?.first().copied())
                .collect();
        }
        found.truncate(count);
        found
    }

    /// The library's kinds closest to some words (`nearestKinds`).
    fn nearest_kinds(&self, text: &str, count: usize) -> Vec<String> {
        let asked: Vec<String> = words(text)
            .into_iter()
            .filter(|w| w.len() >= 3)
            .map(|w| stem(&w))
            .collect();
        let mut kinds: Vec<String> = Vec::new();
        for sound in &self.catalog.sounds {
            let kind = match sound.id.rsplit_once('-') {
                Some((head, tail))
                    if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    head.to_string()
                }
                _ => sound.id.clone(),
            };
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        let share = |kind: &str| {
            kind.split('-')
                .flat_map(|part| {
                    asked.iter().map(move |word| {
                        if part.len() >= 3
                            && (part.starts_with(word.as_str()) || word.starts_with(part))
                        {
                            return 10;
                        }
                        let n = part
                            .bytes()
                            .zip(word.bytes())
                            .take_while(|(a, b)| a == b)
                            .count();
                        if n >= 3 { n } else { 0 }
                    })
                })
                .max()
                .unwrap_or(0)
        };
        let mut near: Vec<(String, usize)> = kinds
            .into_iter()
            .map(|k| {
                let s = share(&k);
                (k, s)
            })
            .filter(|(_, s)| *s > 0)
            .collect();
        near.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let near: Vec<String> = if near.is_empty() {
            ["swish", "click", "impact"].map(String::from).to_vec()
        } else {
            near.into_iter().map(|(k, _)| k).collect()
        };
        near.into_iter().take(count).collect()
    }
}

// ------------------------------------------------------------------------- media records

fn record_src(record: &MediaRecord) -> String {
    record
        .src
        .clone()
        .unwrap_or_else(|| format!("/api/media/{}", record.id))
}

fn credit_id(record: &MediaRecord) -> String {
    record
        .extra
        .get("credit")
        .and_then(|c| c.get("id"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn record_duration(record: &MediaRecord) -> Option<f64> {
    record.extra.get("duration").and_then(Value::as_f64)
}

fn media_id(src: &str) -> Option<String> {
    parse_media_source(src).map(|s| s.id)
}

/// A short sound the project holds whose name or credit has the words (`heldSoundFor`).
fn held_sound_for<'a>(
    text: &str,
    media: &'a [MediaRecord],
    skip: &HashSet<String>,
    all: bool,
) -> Option<&'a MediaRecord> {
    let asked: Vec<String> = words(text)
        .into_iter()
        .filter(|w| w.len() >= 3 && !HELD_SKIP.contains(&w.as_str()))
        .map(|w| stem(&w))
        .collect();
    if asked.is_empty() {
        return None;
    }
    let mut best: Option<(&MediaRecord, usize)> = None;
    for item in media {
        let kind = item
            .mime
            .clone()
            .or_else(|| {
                item.extra
                    .get("type")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        if !kind.starts_with("audio") || skip.contains(&item.id) {
            continue;
        }
        let credit = credit_id(item);
        if record_duration(item).is_some_and(|d| d > 10.0)
            || credit.starts_with("sfx:")
            || credit.starts_with("music:")
        {
            continue;
        }
        let field = |key: &str| {
            item.extra
                .get("credit")
                .and_then(|c| c.get(key))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let tags = match item.extra.get("tags") {
            Some(Value::Array(list)) => list
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
            Some(Value::String(text)) => text.clone(),
            _ => String::new(),
        };
        let have: HashSet<String> = words(&format!(
            "{} {} {} {} {}",
            item.name.clone().unwrap_or_default(),
            field("title"),
            credit,
            field("line"),
            tags
        ))
        .iter()
        .map(|w| stem(w))
        .collect();
        let score = asked.iter().filter(|w| have.contains(*w)).count();
        if score > 0 && (!all || score == asked.len()) && best.is_none_or(|(_, b)| score > b) {
            best = Some((item, score));
        }
    }
    best.map(|(item, _)| item)
}

/// The built-in effects for some search words, best match first, and whether any has one of the
/// words (else the nearest ones).
pub(crate) fn library_sounds(
    catalog: SoundLibraryCatalog,
    search: &str,
) -> (Vec<SoundEffectEntry>, bool) {
    let library = Library { catalog };
    match library.search(search, 60.0) {
        None => (library.catalog.sounds, true),
        Some(found) if found.is_empty() => {
            let near = library.nearest_sounds(search, 5);
            (near.into_iter().cloned().collect(), false)
        }
        Some(found) => (found.into_iter().cloned().collect(), true),
    }
}

/// A sound place_sounds could not find: where it goes, what was asked and the refusal on its own.
struct Missing {
    at: f64,
    asked: String,
    text: String,
}

/// The receipt's words for the sounds left out: the nearest ones there are, and the call that
/// places only those.
fn left_out_text(library: Option<&Library>, scene: &str, missing: &[Missing]) -> String {
    let mut said = Vec::new();
    let mut again = Vec::new();
    for miss in missing {
        let near = library.map_or(Vec::new(), |lib| lib.nearest_sounds(&miss.asked, 3));
        let names: Vec<String> = near
            .iter()
            .map(|s| crate::library_sounds::sound_line(s))
            .collect();
        said.push(format!(
            "{} at {} (nearest: {})",
            json!(miss.asked),
            round2(miss.at),
            names.join("; ")
        ));
        if let Some(first) = near.first() {
            again.push(format!(
                "{{at:{}, sound:\"sfx:{}\"}}",
                round2(miss.at),
                first.id
            ));
        }
    }
    let find = missing
        .first()
        .map(|m| {
            format!(
                " A real recording: library {{topic:\"inspire\", search:{}, kind:\"sounds\"}}.",
                json!(m.asked)
            )
        })
        .unwrap_or_default();
    format!(
        "not placed, no such sound: {}. Place only these: edit {{ops:[{{op:\"place_sounds\", scene:\"{scene}\", at:[{}]}}]}}.{find}",
        said.join(", "),
        again.join(", ")
    )
}

/// The not_found answer (`missingSoundText`): nearest library kinds, then the sound finders filled
/// in with the same words (Openverse too when sound search is on in Settings).
fn missing_sound_text(words: &str, nearest: &[String], search_on: bool) -> String {
    let asked = json!(words).to_string();
    let near = match nearest.first() {
        Some(first) => format!(
            " Nearest library kinds: {} (library {{topic:\"sounds\", search:{}}}).",
            nearest.join(", "),
            json!(first)
        ),
        None => String::new(),
    };
    let openverse = if search_on {
        format!(" or library {{topic:\"sounds\", name:\"openverse\", search:{asked}}}")
    } else {
        String::new()
    };
    format!(
        "place_sounds: no library sound for {asked}.{near} To find one: library {{topic:\"inspire\", search:{asked}, kind:\"sounds\"}}{openverse}, then project {{action:\"import\", file:\"<its id>\"}} and place_sounds {{at, sound:\"<its name>\"}}. Or write it as code: make_sound {{name, code, at, dur}} (library {{topic:\"guide\", name:\"sound-code\"}})."
    )
}

// ------------------------------------------------------------------------- the scene

fn fps_of(doc: &Document) -> f64 {
    doc.fps.map_or(30.0, |r| r.as_f64())
}

/// The scene's visible actions (`sceneSoundActions`): kino's moves from the scene's timeline
/// model, and its clips' impacts and light from their saved measurements only.
pub(crate) fn scene_sound_actions(
    svc: &AgentService,
    doc: &Document,
    scene: &Scene,
) -> Vec<VisibleAction> {
    let media = crate::stage_media::StageMedia::new(svc.media());
    let mut fonts = kino_text::FontRegistry::with_bundled();
    media.register_fonts(&mut fonts, doc);
    let options = kino_quality::check_view::CheckViewOptions {
        fonts: Some(&fonts),
        fps: None,
        reuse: true,
    };
    let found: HashMap<String, Vec<TechniqueUse>> =
        kino_quality::check_view::create_check_view(doc, &scene.id, &options)
            .map(|view| {
                kino_quality::techniques::techniques_used(&view)
                    .into_iter()
                    .map(|(tag, uses)| {
                        let uses = uses
                            .into_iter()
                            .map(|u| TechniqueUse {
                                at: u.at,
                                item_id: u.item_id,
                            })
                            .collect();
                        (tag, uses)
                    })
                    .collect()
            })
            .unwrap_or_default();
    let events = saved_clip_events(svc, doc, scene);
    let cues = doc.cues.clone().unwrap_or_default();
    visible_actions(&found, &events, &cues, fps_of(doc), MAX_ACTIONS).all
}

/// The scene's clips' impacts and light in scene time, from their saved measurements only (up to
/// 12 clips; `savedClipEvents`).
fn saved_clip_events(svc: &AgentService, doc: &Document, scene: &Scene) -> Vec<ClipActionEvent> {
    let mut events = Vec::new();
    for layer in scene
        .layers
        .iter()
        .filter(|l| l.layer_type == LayerType::Video && !l.src.is_empty())
        .take(12)
    {
        let Some(id) = media_id(&layer.src) else {
            continue;
        };
        let file = svc.media().media_path(&id);
        let suffix = format!(".footage-v{}", crate::footage_measure::FOOTAGE_VERSION);
        let saved: Option<Value> = std::fs::read(format!("{}{suffix}", file.display()))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let Some(list) = saved
            .as_ref()
            .and_then(|s| s.get("events"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for event in list {
            let kind = event["kind"].as_str().unwrap_or_default();
            if kind != "impact" && kind != "light" {
                continue;
            }
            let Some(t) = event["t"].as_f64() else {
                continue;
            };
            let Ok(placed) = kino_audio_plan::footage_cue_time(doc, &layer.id, t) else {
                continue;
            };
            if !placed.shown || placed.layer_id != layer.id {
                continue;
            }
            let from = event["from"]
                .as_f64()
                .and_then(|f| kino_audio_plan::footage_cue_time(doc, &layer.id, f).ok())
                .map(|p| p.time);
            events.push(ClipActionEvent {
                kind: kind.to_string(),
                at: placed.time,
                from,
                layer: Some(layer.id.clone()),
            });
        }
    }
    events
}

// ------------------------------------------------------------------------- measuring a sound

/// The file's loudness every 0.1 s with `pad` seconds of silence after it (`measureLoudnessCurve`
/// with pad): every 400 ms window that holds a short hit is read. Not kept.
fn padded_curve(file: &Path, pad: f64) -> Result<Value, String> {
    let mut sound = kino_audio::decode_media_sound(file, 48_000)
        .map_err(|error| format!("kino could not decode the sound: {error}"))?
        .ok_or_else(|| "The file has no sound.".to_string())?;
    let extra = (pad * f64::from(sound.sample_rate)).round() as usize;
    sound.left.extend(std::iter::repeat_n(0.0, extra));
    sound.right.extend(std::iter::repeat_n(0.0, extra));
    let report = kino_audio::analyze_loudness(&sound).map_err(|e| e.to_string())?;
    let points: Vec<Option<f64>> = report.curve.iter().map(|p| p.momentary_lufs).collect();
    Ok(crate::speech_measure::loudness_json(&points))
}

/// The curve of one effect: padded for one of 3 s or less (or of unknown length), else the kept
/// curve; the kept curve when the padded one fails.
fn effect_curve(file: &Path, duration: Option<f64>) -> Option<Value> {
    let padded = if duration.is_some_and(|d| d > 3.0) {
        Err("long".to_string())
    } else {
        padded_curve(file, EFFECT_PAD)
    };
    padded
        .or_else(|_| crate::speech_measure::loudness_curve(file))
        .ok()
        .map(|c| json!({ "step": c["step"], "momentary": c["momentary"] }))
}

type Brightness = Arc<CentroidTrack>;

/// The song's brightness every 0.1 s (`songBrightnessOf`), one decode a file, kept by its size
/// and modified time; at most SONG_BRIGHTNESS_LIMIT files, the oldest goes first.
static SONG_BRIGHTNESS: LazyLock<Mutex<Vec<(String, Brightness)>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

fn song_brightness_of(file: &Path) -> Option<Brightness> {
    let meta = std::fs::metadata(file).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    let key = format!("{}:{}:{modified}", file.display(), meta.len());
    if let Some((_, track)) = SONG_BRIGHTNESS
        .lock()
        .ok()?
        .iter()
        .find(|(seen, _)| *seen == key)
    {
        return Some(Arc::clone(track));
    }
    let samples = crate::audio_measure::decode_mono_at(file, ANALYSIS_RATE).ok()?;
    let track = Arc::new(centroid_track(&samples, f64::from(ANALYSIS_RATE), 0.1, 0.5));
    let mut kept = SONG_BRIGHTNESS.lock().ok()?;
    if kept.len() >= SONG_BRIGHTNESS_LIMIT {
        kept.remove(0);
    }
    kept.push((key, Arc::clone(&track)));
    Some(track)
}

// ------------------------------------------------------------------------- the call

/// One entry of `at`, as the original reads it.
struct Entry {
    at: Value,
    kind: Option<String>,
    sound: Option<String>,
    what: Option<String>,
    under: Option<f64>,
}

fn entry_of(value: &Value) -> Entry {
    match value.as_object() {
        Some(obj) => Entry {
            at: obj.get("at").cloned().unwrap_or(Value::Null),
            kind: obj.get("kind").and_then(Value::as_str).map(str::to_string),
            sound: obj.get("sound").filter(|v| !v.is_null()).map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            }),
            what: obj.get("what").filter(|v| !v.is_null()).map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            }),
            under: obj.get("under").and_then(Value::as_f64),
        },
        None => Entry {
            at: value.clone(),
            kind: None,
            sound: None,
            what: None,
            under: None,
        },
    }
}

/// How one sound entry is asked for (`soundOf` options).
struct Ask<'a> {
    at: f64,
    kind: Option<&'a str>,
    action: Option<&'a VisibleAction>,
    what: Option<&'a str>,
    under: Option<f64>,
    swell: bool,
}

/// The call's state: what is measured once per call and the library read once.
struct Run<'a> {
    svc: &'a AgentService,
    doc: &'a Document,
    scene: &'a Scene,
    brief: Option<&'a Value>,
    media: Vec<MediaRecord>,
    library: Option<Option<Library>>,
    measured: HashMap<String, (Option<Value>, Option<Value>)>,
    themes_called: Option<ThemesResult>,
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

impl<'a> Run<'a> {
    fn library(&mut self) -> Option<&Library> {
        if self.library.is_none() {
            self.library = Some(Library::load(self.svc));
        }
        self.library.as_ref().and_then(Option::as_ref)
    }

    /// A library sound's media record (`librarySoundMedia`): the one already imported (same
    /// credit id), else imported now and kept in the call's media.
    async fn library_media(&mut self, id: &str) -> Result<MediaRecord, String> {
        self.library();
        let catalog = self
            .library
            .as_ref()
            .and_then(Option::as_ref)
            .map(|library| &library.catalog);
        crate::sound_library::library_sound_media(self.svc, catalog, id, &mut self.media).await
    }

    /// Words in the brief or the song's name that call for a game, sci-fi or cartoon sound; the
    /// brief's never line refuses a family (`themesAskedFor`).
    fn themes_asked(&mut self) -> ThemesResult {
        if let Some(called) = &self.themes_called {
            return called.clone();
        }
        let lines = |value: &Value| -> Vec<String> {
            let list = match value {
                Value::Array(items) => items.clone(),
                other => vec![other.clone()],
            };
            list.iter()
                .filter_map(|entry| match entry {
                    Value::String(s) => Some(s.clone()),
                    other => other
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                })
                .filter(|s| !s.is_empty())
                .collect()
        };
        let fields = self
            .brief
            .and_then(|b| b.get("fields"))
            .and_then(Value::as_object);
        let mut said: Vec<String> = Vec::new();
        let mut never: Vec<String> = Vec::new();
        for (name, value) in fields.into_iter().flatten() {
            if name == "never" {
                never.extend(lines(value));
            } else {
                said.extend(lines(value));
            }
        }
        for layer in &self.scene.layers {
            if layer.layer_type == LayerType::Audio && !layer.id.starts_with("sfx-") {
                let file = layer.src.rsplit('/').next().unwrap_or_default();
                said.push(format!("{} {file}", layer.name));
            }
        }
        let called = themes_called_for(&said.join("\n"), &never.join("\n"));
        self.themes_called = Some(called.clone());
        called
    }

    /// The families this entry may offer (`themesFor`).
    fn themes_for(&mut self, what: Option<&str>) -> Vec<String> {
        let called = self.themes_asked();
        let named = themes_called_for(what.unwrap_or_default(), "").asked;
        let mut out: Vec<String> = Vec::new();
        for family in called.asked.iter().chain(named.iter()) {
            if !out.contains(family) && !called.refused.contains(family) {
                out.push(family.clone());
            }
        }
        out
    }

    /// The library sounds offered for one action kind, skipping files the scene plays (`offersFor`).
    fn offers_for(&mut self, kind: &str, count: usize) -> Vec<SoundEffectEntry> {
        let played: HashSet<String> = self
            .scene
            .layers
            .iter()
            .filter_map(|l| media_id(&l.src))
            .collect();
        let skip: HashSet<String> = self
            .media
            .iter()
            .filter(|item| played.contains(&item.id))
            .filter_map(|item| credit_id(item).strip_prefix("sfx:").map(str::to_string))
            .collect();
        let seed = self.doc.id.clone();
        let text = kind_words(kind).unwrap_or(kind).to_string();
        let ask = Offer {
            seed: &seed,
            skip: &skip,
            low: kind == "impact",
            count,
            max_seconds: if kind == "whip" { WHIP_SECONDS } else { 3.0 },
            edit: edit_kinds_for(kind),
            themes: None,
        };
        self.library()
            .map(|lib| lib.offer(&text, &ask).into_iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Each action's offers: the nth action of a kind starts n places along (`offersForActions`).
    fn offers_for_actions(
        &mut self,
        actions: &[VisibleAction],
    ) -> HashMap<String, Vec<SoundEffectEntry>> {
        let mut pools: HashMap<String, Vec<SoundEffectEntry>> = HashMap::new();
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut offers = HashMap::new();
        for action in actions {
            if !pools.contains_key(&action.kind) {
                let pool = self.offers_for(&action.kind, 6);
                pools.insert(action.kind.clone(), pool);
            }
            let pool = &pools[&action.kind];
            let n = seen.entry(action.kind.clone()).or_insert(0);
            let mut picked: Vec<SoundEffectEntry> = Vec::new();
            if !pool.is_empty() {
                for step in 0..3 {
                    let sound = &pool[(*n + step) % pool.len()];
                    if !picked.iter().any(|p| p.id == sound.id) {
                        picked.push(sound.clone());
                    }
                }
            }
            *n += 1;
            offers.insert(action.id.clone(), picked);
        }
        offers
    }

    /// One sound entry for the engine: the file's transient, its loudness and its kind's louder
    /// pool (`soundOf`).
    async fn sound_of(&mut self, file: &MediaRecord, ask: Ask<'_>) -> Value {
        let src = record_src(file);
        let duration = record_duration(file);
        if !self.measured.contains_key(&src) {
            let peaks = crate::audio_peaks::sound_peaks(self.svc, &src)
                .await
                .and_then(|p| serde_json::to_value(p.to_plan_peaks()).ok());
            let on_disk: Option<PathBuf> =
                media_id(&src).map(|id| self.svc.media().media_path(&id));
            let curve = match on_disk.filter(|f| f.is_file()) {
                Some(path) => tokio::task::spawn_blocking(move || effect_curve(&path, duration))
                    .await
                    .ok()
                    .flatten(),
                None => None,
            };
            self.measured.insert(src.clone(), (peaks, curve));
        }
        let (peaks, curve) = self.measured[&src].clone();
        let library_id = credit_id(file)
            .strip_prefix("sfx:")
            .map(str::to_string)
            .unwrap_or_else(|| credit_id(file));
        let kind_text = ask
            .what
            .map(str::to_string)
            .or_else(|| ask.kind.and_then(kind_words).map(str::to_string));
        let edit: &[&str] = if ask.what.is_none() {
            ask.kind.map(edit_kinds_for).unwrap_or_default()
        } else {
            &[]
        };
        let themes = self.themes_for(ask.what);
        let seed = self.doc.id.clone();
        let skip = HashSet::new();
        let pool: Vec<Value> = match &kind_text {
            Some(text) => {
                let offer = Offer {
                    seed: &seed,
                    skip: &skip,
                    low: ask.kind == Some("impact") || ask.what.is_some(),
                    count: 40,
                    max_seconds: 3.0,
                    edit,
                    themes: Some(&themes),
                };
                self.library()
                    .map(|lib| {
                        lib.offer(text, &offer)
                            .into_iter()
                            .filter(|s| library_id.is_empty() || s.id != library_id)
                            .filter_map(|s| {
                                let level = catalog_level(Some(s.lufs), Some(s.peak))?;
                                let family = heard_of(s).map(|h| h.family);
                                Some(json!({ "id": s.id, "level": level, "family": family }))
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }
            None => Vec::new(),
        };
        let listed = if library_id.is_empty() {
            None
        } else {
            self.library()
                .and_then(|lib| lib.find(&library_id))
                .cloned()
        };
        let level = listed
            .as_ref()
            .and_then(|s| catalog_level(Some(s.lufs), Some(s.peak)));
        // What it sounds like: the catalog's stored record, else a short file of the person's heard
        // now (sound_heard.rs: facts and CLAP labels, kept by the file's size and modified time).
        let mut heard = listed.as_ref().and_then(|s| s.heard.clone());
        if heard.is_none() && duration.is_some_and(|d| d <= crate::sound_heard::HEARD_MAX_SECONDS) {
            let on_disk = media_id(&src).map(|id| self.svc.media().media_path(&id));
            if let Some(path) = on_disk.filter(|f| f.is_file()) {
                heard = crate::sound_heard::heard_file(&self.svc.config().data_dir, &path).await;
            }
        }
        let heard_family = heard
            .as_ref()
            .and_then(|h| h.get("family"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let theme_asked = match heard_family {
            Some(family) if THEMED_FAMILIES.contains(&family.as_str()) => {
                self.themes_asked().asked.contains(&family)
            }
            _ => false,
        };
        let mut sound = Map::new();
        sound.insert("at".into(), json!(ask.at));
        sound.insert("kind".into(), json!(ask.kind.unwrap_or("hit")));
        if let Some(action) = ask.action {
            sound.insert("action".into(), json!(action.id));
            sound.insert("tags".into(), json!(action.tags));
        }
        sound.insert("src".into(), json!(src));
        if let Some(name) = &file.name {
            sound.insert("name".into(), json!(name));
        }
        if let Some(d) = duration {
            sound.insert("duration".into(), json!(d));
        }
        if let Some(p) = peaks {
            sound.insert("peaks".into(), p);
        }
        if let Some(c) = curve {
            sound.insert("curve".into(), c);
        }
        if let Some(s) = &listed {
            sound.insert("peak".into(), json!(s.peak));
        }
        if let Some(h) = heard {
            sound.insert("heard".into(), h);
        }
        if theme_asked {
            sound.insert("themeAsked".into(), json!(true));
        }
        if let Some(l) = level {
            sound.insert("level".into(), json!(l));
        }
        if !pool.is_empty() {
            sound.insert("pool".into(), Value::Array(pool));
        }
        if let Some(u) = ask.under.filter(|u| u.is_finite()) {
            sound.insert("under".into(), json!(u));
        }
        if ask.swell {
            sound.insert("swell".into(), json!(true));
        }
        Value::Object(sound)
    }

    /// The scene's beds: audio and video layers playing 3 s or more, not a voice, not an effect;
    /// the first song among them gives the pass's swells.
    fn beds(&self) -> (Vec<String>, Option<String>) {
        let mut beds = Vec::new();
        let mut song: Option<String> = None;
        for layer in &self.scene.layers {
            if layer.src.is_empty()
                || !matches!(layer.layer_type, LayerType::Audio | LayerType::Video)
                || layer.id.starts_with("sfx-")
                || layer.volume <= 0.0
            {
                continue;
            }
            let Some(range) = media_playback_range(layer, self.scene.duration) else {
                continue;
            };
            if range.duration < 3.0 {
                continue;
            }
            let Some(file) = library_file(self.svc, layer) else {
                continue;
            };
            let music = crate::timeline_ops::music_beats(&file).is_some();
            if !music
                && crate::transcripts::saved(&file, self.doc, self.brief, &layer.src, false)
                    .is_some()
            {
                continue;
            }
            if music && layer.layer_type == LayerType::Audio && song.is_none() {
                song = Some(layer.id.clone());
            }
            beds.push(layer.id.clone());
        }
        if song.is_none() {
            song = beds
                .iter()
                .find(|id| {
                    self.scene
                        .layers
                        .iter()
                        .any(|l| l.id == **id && l.layer_type == LayerType::Audio)
                })
                .cloned();
        }
        (beds, song)
    }
}

fn layer_of<'s>(scene: &'s Scene, id: &str) -> Option<&'s Layer> {
    scene.layers.iter().find(|l| l.id == id)
}

/// The op with `sounds`, `beds`, `levels` and the pass resolved from `at` (`runPlaceSounds`).
pub(crate) async fn resolve(
    svc: &AgentService,
    doc: &Document,
    op: &Map<String, Value>,
    brief: Option<&Value>,
) -> Result<Value, String> {
    let scene_id = op
        .get("sceneId")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            doc.scenes
                .iter()
                .find(|s| !s.is_component)
                .map(|s| s.id.clone())
        })
        .unwrap_or_default();
    let Some(scene) = doc.scenes.iter().find(|s| s.id == scene_id) else {
        return Err(format!("Scene {scene_id} was not found."));
    };
    let at = op.get("at").cloned().unwrap_or(Value::Null);
    let everything = at.as_str() == Some("all");
    let entries: Vec<Entry> = if everything {
        Vec::new()
    } else {
        match &at {
            Value::Array(list) => list.iter().map(entry_of).collect(),
            other => vec![entry_of(other)],
        }
    };
    let needs_actions = everything || entries.iter().any(|e| e.at.is_string());
    let all = if needs_actions {
        scene_sound_actions(svc, doc, scene)
    } else {
        Vec::new()
    };
    let mut run = Run {
        svc,
        doc,
        scene,
        brief,
        media: svc.media().read_all_records().unwrap_or_default(),
        library: None,
        measured: HashMap::new(),
        themes_called: None,
    };
    let offered = if needs_actions {
        run.offers_for_actions(&all)
    } else {
        HashMap::new()
    };
    let op_under = op.get("under").and_then(Value::as_f64);
    let mut sounds: Vec<Value> = Vec::new();
    let (beds, song) = run.beds();
    // The song's brightness at a scene time, for the pass's picks: none without a song, with a
    // speed change, or when it cannot be decoded.
    let mut brightness: Option<(Brightness, f64, f64)> = None;
    if everything
        && let Some(song_layer) = song.as_deref().and_then(|id| layer_of(scene, id))
        && let Some(range) = media_playback_range(song_layer, scene.duration)
        && !range.remapped
        && let Some(file) = library_file(svc, song_layer)
    {
        let track = tokio::task::spawn_blocking(move || song_brightness_of(&file))
            .await
            .ok()
            .flatten();
        brightness = track.map(|t| (t, range.offset, range.start));
    }
    let pass = if everything {
        Some(
            Box::pin(sound_pass(
                &mut run,
                &all,
                &offered,
                op,
                &mut sounds,
                brightness.as_ref(),
            ))
            .await?,
        )
    } else {
        None
    };
    let mut taken: HashSet<String> = HashSet::new();
    let mut missing: Vec<Missing> = Vec::new();
    for entry in &entries {
        let mut at_value = entry.at.clone();
        let mut kind = entry.kind.clone();
        let mut action: Option<&VisibleAction> = None;
        if let Some(asked) = entry.at.as_str() {
            let wanted = asked.trim().to_lowercase();
            let Some(found) = all.iter().find(|a| a.id == wanted) else {
                let listed = if all.is_empty() {
                    String::new()
                } else {
                    format!(
                        " ({}: {})",
                        all.len(),
                        all.iter()
                            .take(6)
                            .map(|a| format!("{} {}", a.id, a.at))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                return Err(format!(
                    "place_sounds: no action \"{asked}\" in {}{listed}. library {{topic:\"sounds\", actions:true}} lists them; a time in seconds places one anywhere.",
                    if scene.name.is_empty() {
                        &scene.id
                    } else {
                        &scene.name
                    }
                ));
            };
            at_value = json!(found.at);
            kind = kind.or_else(|| Some(found.kind.clone()));
            action = Some(found);
        }
        let Some(at) = at_value.as_f64().filter(|v| v.is_finite()) else {
            return Err(
                "place_sounds at lists action ids (\"a2\"), seconds, or {at, sound?, what?}."
                    .to_string(),
            );
        };
        let file: MediaRecord;
        if let Some(wanted) = &entry.sound {
            let wanted = wanted.trim();
            let found = if is_library_id(wanted) {
                run.library_media(wanted).await
            } else {
                run.media
                    .iter()
                    .find(|item| {
                        item.id == wanted
                            || item.src.as_deref() == Some(wanted)
                            || item.name.as_deref() == Some(wanted)
                    })
                    .or_else(|| {
                        let id = media_id(wanted)?;
                        run.media.iter().find(|item| item.id == id)
                    })
                    .cloned()
                    .ok_or_else(|| {
                        format!(
                            "place_sounds: no sound \"{wanted}\" in the media library. sfx:<id> (library sounds) or an imported file's name."
                        )
                    })
            };
            file = match found {
                Ok(found) => found,
                Err(text) => {
                    let asked = wanted.trim_start_matches("sfx:").to_string();
                    missing.push(Missing { at, asked, text });
                    continue;
                }
            };
        } else {
            let Some(words_asked) = entry
                .what
                .clone()
                .or_else(|| kind.as_deref().and_then(kind_words).map(str::to_string))
            else {
                return Err(format!(
                    "place_sounds at {at}: say what the sound is ({{at:{at}, what:\"whoosh\"}}) or give sound (sfx:<id> or a file)."
                ));
            };
            // The person's own import whose name or credit has every word comes before the library.
            let played: HashSet<String> = scene
                .layers
                .iter()
                .filter(|l| !l.id.starts_with("sfx-"))
                .filter_map(|l| media_id(&l.src))
                .collect();
            let held = entry
                .what
                .as_ref()
                .and_then(|_| held_sound_for(&words_asked, &run.media, &played, true))
                .cloned();
            let pool: Vec<SoundEffectEntry> = if held.is_some() {
                Vec::new()
            } else if let Some(what) = &entry.what {
                let themes = run.themes_for(Some(what));
                let seed = doc.id.clone();
                let skip = HashSet::new();
                let ask = Offer {
                    seed: &seed,
                    skip: &skip,
                    low: true,
                    count: 6,
                    max_seconds: 3.0,
                    edit: &[],
                    themes: Some(&themes),
                };
                run.library()
                    .map(|lib| lib.offer(what, &ask).into_iter().cloned().collect())
                    .unwrap_or_default()
            } else {
                let kind_now = kind.clone().unwrap_or_default();
                let mut pool = action
                    .and_then(|a| offered.get(&a.id))
                    .cloned()
                    .unwrap_or_default();
                pool.extend(run.offers_for(&kind_now, 6));
                pool
            };
            let pick = pool
                .iter()
                .find(|s| !taken.contains(&s.id))
                .or(pool.first());
            file = if let Some(pick) = pick {
                taken.insert(pick.id.clone());
                run.library_media(&format!("sfx:{}", pick.id)).await?
            } else if let Some(held) = held {
                held
            } else {
                // Not in the library: a held sound with some of the words, else the finder call.
                match held_sound_for(&words_asked, &run.media, &played, false) {
                    Some(found) => found.clone(),
                    None => {
                        let nearest = run
                            .library()
                            .map(|lib| lib.nearest_kinds(&words_asked, 3))
                            .unwrap_or_default();
                        let search_on = crate::sound_search::search_on(run.svc);
                        missing.push(Missing {
                            at,
                            text: missing_sound_text(&words_asked, &nearest, search_on),
                            asked: words_asked,
                        });
                        continue;
                    }
                }
            };
            if kind.is_none() {
                kind = entry
                    .what
                    .as_deref()
                    .unwrap_or(&words_asked)
                    .split_whitespace()
                    .next()
                    .map(str::to_string);
            }
        }
        let ask = Ask {
            at,
            kind: kind.as_deref(),
            action,
            what: entry.what.as_deref(),
            under: entry.under,
            swell: false,
        };
        sounds.push(run.sound_of(&file, ask).await);
    }
    if sounds.is_empty()
        && let [first, rest @ ..] = missing.as_slice()
    {
        return Err(if rest.is_empty() {
            first.text.clone()
        } else {
            left_out_text(run.library(), &scene.id, &missing)
        });
    }
    let levels = crate::speech_measure::levels_of(svc, doc, &beds).await;
    let mut resolved = Map::new();
    if !missing.is_empty() {
        let text = left_out_text(run.library(), &scene.id, &missing);
        resolved.insert(LEFT_OUT.into(), json!(text));
    }
    resolved.insert("type".into(), json!("place_sounds"));
    resolved.insert("sceneId".into(), json!(scene.id));
    resolved.insert("sounds".into(), Value::Array(sounds));
    resolved.insert("beds".into(), json!(beds));
    resolved.insert("levels".into(), levels);
    if let Some(u) = op_under.filter(|u| u.is_finite()) {
        resolved.insert("under".into(), json!(u));
    }
    if let Some(pass) = pass {
        resolved.insert("pass".into(), pass);
        resolved.insert(
            "pump".into(),
            json!(op.get("pump") != Some(&Value::Bool(false))),
        );
        if let Some(song) = &song {
            resolved.insert("song".into(), json!(song));
        }
        // The song pass after the effects, on by default: song:false stops it.
        if op.get("song") != Some(&Value::Bool(false)) {
            let actions: Vec<Value> = all
                .iter()
                .map(|a| json!({ "at": a.at, "kind": a.kind }))
                .collect();
            resolved.insert(
                "songMoves".into(),
                json!({ "actions": actions, "fps": fps_of(doc) }),
            );
        }
    }
    Ok(Value::Object(resolved))
}

/// place_sounds at:"all" (`soundPass`): every visible action without an effect near it, its
/// transient on the song's hit within 3 frames; each hit's sound picked by brightness from the
/// action's offers and its kind's pool, fewest uses first, never twice in a row.
async fn sound_pass(
    run: &mut Run<'_>,
    actions: &[VisibleAction],
    offered: &HashMap<String, Vec<SoundEffectEntry>>,
    op: &Map<String, Value>,
    sounds: &mut Vec<Value>,
    brightness: Option<&(Brightness, f64, f64)>,
) -> Result<Value, String> {
    let scene = run.scene;
    let doc = run.doc;
    // The transients of the effects already there: a reversed swell's is its end.
    let mut existing: Vec<(String, f64)> = Vec::new();
    for layer in scene.layers.iter().filter(|l| {
        l.layer_type == LayerType::Audio && l.id.starts_with("sfx-") && !l.src.is_empty()
    }) {
        if layer.media_reverse == Some(true) {
            existing.push((layer.id.clone(), layer.media_start + layer.media_duration));
            continue;
        }
        let peaks = crate::audio_peaks::sound_peaks(run.svc, &layer.src)
            .await
            .map(|p| p.to_plan_peaks());
        existing.push((
            layer.id.clone(),
            layer.media_start + transient_of(peaks.as_ref()) - layer.media_offset,
        ));
    }
    let effects: Vec<f64> = existing.iter().map(|(_, t)| *t).collect();
    let cues = doc.cues.clone().unwrap_or_default();
    let plan = plan_sound_pass(
        actions,
        &cues,
        fps_of(doc),
        scene.duration,
        &effects,
        doc.rhythm.as_ref(),
    );
    let mut pools: HashMap<String, Vec<SoundEffectEntry>> = HashMap::new();
    let mut uses: HashMap<String, usize> = HashMap::new();
    let mut unsounded: Vec<Value> = Vec::new();
    let mut previous: Option<String> = None;
    let mut synced = 0usize;
    let swell_on = op.get("swell") != Some(&Value::Bool(false));
    for entry in &plan.place {
        let action = &entry.action;
        if !pools.contains_key(&action.kind) {
            let pool = run.offers_for(&action.kind, PASS_POOL);
            pools.insert(action.kind.clone(), pool);
        }
        let mut candidates: Vec<SoundEffectEntry> = Vec::new();
        for sound in offered
            .get(&action.id)
            .into_iter()
            .flatten()
            .chain(pools[&action.kind].iter())
        {
            match candidates.iter_mut().find(|c| c.id == sound.id) {
                Some(seen) => *seen = sound.clone(),
                None => candidates.push(sound.clone()),
            }
        }
        let hits: Vec<HitCandidate> = candidates
            .iter()
            .map(|s| HitCandidate {
                id: s.id.clone(),
                centroid: s
                    .fx
                    .as_ref()
                    .and_then(|fx| fx.get("centroid"))
                    .and_then(Value::as_f64),
            })
            .collect();
        let near = if MATCH_BRIGHTNESS.contains(&action.kind.as_str()) {
            brightness.map_or(0, |(track, offset, start)| {
                centroid_at(Some(track), offset + (entry.at - start))
            })
        } else {
            0
        };
        let Some(pick) = pick_for_hit(
            &hits,
            f64::from(near),
            &uses,
            previous.as_deref(),
            PASS_REPEATS,
        ) else {
            let mut miss = json!({ "action": action.id, "kind": action.kind });
            if candidates.is_empty() {
                miss["none"] = json!(true);
            }
            unsounded.push(miss);
            continue;
        };
        let pick = pick.id.clone();
        *uses.entry(pick.clone()).or_insert(0) += 1;
        previous = Some(pick.clone());
        let file = run.library_media(&format!("sfx:{pick}")).await?;
        let ask = Ask {
            at: entry.at,
            kind: Some(&action.kind),
            action: Some(action),
            what: None,
            under: op.get("under").and_then(Value::as_f64),
            swell: entry.swell && swell_on,
        };
        sounds.push(run.sound_of(&file, ask).await);
        if entry.cue.is_some() {
            synced += 1;
        }
    }
    let off: Vec<Value> = plan
        .off
        .iter()
        .map(|o| json!({ "action": o.action.id, "at": o.action.at, "nearest": o.nearest }))
        .collect();
    let covered: Vec<Value> = plan
        .covered
        .iter()
        .map(|action| {
            let layer = existing
                .iter()
                .find(|(_, t)| (t - action.at).abs() <= 0.15 + 1e-9)
                .map_or("a sound on the same hit".to_string(), |(id, _)| id.clone());
            json!({ "action": action.id, "layer": layer })
        })
        .collect();
    let mut pass =
        json!({ "off": off, "unsounded": unsounded, "synced": synced, "covered": covered });
    if !plan.off.is_empty() {
        let first = plan
            .off
            .iter()
            .map(|o| o.action.at)
            .fold(f64::INFINITY, f64::min);
        let last = plan
            .off
            .iter()
            .map(|o| o.action.at)
            .fold(f64::NEG_INFINITY, f64::max);
        pass["retime"] = json!(format!(
            "edit {{ops:[{{op:\"retime\", scene:\"{}\", snap:\"song\", from:{}, to:{}}}]}}",
            scene.id,
            round2((first - 0.1).max(0.0)),
            round2(scene.duration.min(last + 0.1))
        ));
    }
    Ok(pass)
}

// ------------------------------------------------------------------------- DNA SFX transfer

/// Where a candidate sound is. Only one in the media library has an address a layer can play, so
/// the others are imported first (`import_dna_sfx_targets`); neither is ever written on a layer.
#[derive(Debug, Clone, PartialEq)]
enum SoundAt {
    /// In the media library: its address.
    Media(String),
    /// Found online, its preview kept; the candidate's id names it.
    Found,
    /// In the built-in library; the candidate's id (`sfx:<id>`) names it.
    Library,
}

#[derive(Debug, Clone)]
struct DnaSfxCandidate {
    id: String,
    at: SoundAt,
    name: String,
    words_text: String,
    duration_s: f64,
    peak_offset_s: f64,
    onsets: u32,
    clap_vec: Option<Vec<f32>>,
}

fn decode_media_clap_vec(record: &MediaRecord) -> Option<Vec<f32>> {
    // Support either raw float arrays (`clapVec`) or encoded `{model, vector}` (`embedding`).
    if let Some(arr) = record
        .extra
        .get("clapVec")
        .or_else(|| record.extra.get("clap_vec"))
        .and_then(Value::as_array)
    {
        let vec: Vec<f32> = arr
            .iter()
            .filter_map(Value::as_f64)
            .map(|v| v as f32)
            .collect();
        if !vec.is_empty() {
            return Some(vec);
        }
    }
    let emb = record
        .extra
        .get("embedding")
        .or_else(|| record.extra.get("heard").and_then(|h| h.get("embedding")))?;
    let encoded = emb.get("vector")?.as_str()?;
    kino_ml::embeddings::decode_vector(encoded).ok()
}

fn collect_editorial_dna_candidates(
    svc: &AgentService,
    media: &[MediaRecord],
) -> Vec<DnaSfxCandidate> {
    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();
    // Found sounds kino has measured: one already imported is listed once, in step 2, with its
    // measures and its CLAP vector.
    let data_dir = &svc.config().data_dir;
    let mut found = crate::sound_rank::list_inspired_sound_entries(data_dir);
    found.retain(|(record, _)| record.sound.is_some());

    // 1. Project media library short audio SFX (excluding music beds and Kenney game packs).
    for item in media {
        let kind = item
            .mime
            .clone()
            .or_else(|| {
                item.extra
                    .get("type")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_default();
        if !kind.starts_with("audio") {
            continue;
        }
        let dur = record_duration(item).unwrap_or(0.6);
        let credit = credit_id(item);
        if dur > 6.0
            || credit.starts_with("music:")
            || found.iter().any(|(record, _)| record.id == credit)
        {
            continue;
        }
        let source = item
            .extra
            .get("source")
            .and_then(Value::as_str)
            .or_else(|| {
                item.extra
                    .get("credit")
                    .and_then(|c| c.get("source"))
                    .and_then(Value::as_str)
            });
        let family = item
            .extra
            .get("heard")
            .and_then(|h| h.get("family"))
            .and_then(Value::as_str);
        if !is_editorial_sfx_allowed(&item.id, source, family, None, &[])
            || !is_editorial_sfx_allowed(&credit, source, family, None, &[])
            || is_game_pack_sfx_id(item.name.as_deref().unwrap_or(""))
        {
            continue;
        }
        let tags = item
            .extra
            .get("tags")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let name = item.name.clone().unwrap_or_else(|| item.id.clone());
        let peak_offset_s = item
            .extra
            .get("peakAt")
            .and_then(Value::as_f64)
            .unwrap_or(0.04)
            .clamp(0.0, dur.max(0.05));
        let onsets = item
            .extra
            .get("onsets")
            .and_then(Value::as_u64)
            .unwrap_or(1) as u32;
        // A built-in sound already imported is not listed again in step 3.
        seen_ids.insert(credit);
        if seen_ids.insert(item.id.clone()) {
            out.push(DnaSfxCandidate {
                id: item.id.clone(),
                at: SoundAt::Media(record_src(item)),
                name: name.clone(),
                words_text: format!("{} {} {}", item.id, name, tags),
                duration_s: dur.clamp(0.15, 4.0),
                peak_offset_s,
                onsets: onsets.max(1),
                clap_vec: decode_media_clap_vec(item),
            });
        }
    }

    // 2. Cached `inspire kind:"sounds"` records with 512-d CLAP vectors.
    for (sound_ref, vec) in found {
        if is_game_pack_sfx_id(&sound_ref.id) || is_game_pack_sfx_id(&sound_ref.title) {
            continue;
        }
        let dur = sound_ref
            .sound
            .as_ref()
            .map(|s| s.length)
            .unwrap_or(sound_ref.duration)
            .clamp(0.18, 4.0);
        let peak_offset_s = sound_ref.sound.as_ref().map_or(0.04, |s| s.peak_at);
        let onsets = sound_ref.sound.as_ref().map_or(1, |s| s.onsets.max(1));
        let at = match crate::sound_library::held_found_sound(media, &sound_ref.id) {
            Some(held) => SoundAt::Media(record_src(held)),
            None if crate::inspire_sounds::preview_file(data_dir, &sound_ref.id).is_some() => {
                SoundAt::Found
            }
            None => continue,
        };
        if seen_ids.insert(sound_ref.id.clone()) {
            out.push(DnaSfxCandidate {
                id: sound_ref.id.clone(),
                at,
                name: sound_ref.title.clone(),
                words_text: format!("{} {} {}", sound_ref.id, sound_ref.title, sound_ref.channel),
                duration_s: dur,
                peak_offset_s,
                onsets,
                clap_vec: vec,
            });
        }
    }

    // 3. Built-in SoundLibraryCatalog entries, strictly excluding Kenney game packs.
    if let Some(lib) = Library::load(svc) {
        for s in &lib.catalog.sounds {
            let heard = heard_of(s);
            let family = heard.as_ref().map(|h| h.family.as_str());
            if is_game_pack_sfx_source(&s.source)
                || is_game_pack_sfx_id(&s.id)
                || !is_editorial_sfx_allowed(&s.id, Some(&s.source), family, None, &[])
                || s.seconds > 4.0
            {
                continue;
            }
            let key = format!("sfx:{}", s.id);
            if seen_ids.insert(key.clone()) {
                out.push(DnaSfxCandidate {
                    id: key,
                    at: SoundAt::Library,
                    name: s.id.clone(),
                    words_text: format!(
                        "{} {} {}",
                        s.id,
                        s.words,
                        heard.as_ref().map_or("", |h| h.words.as_str())
                    ),
                    duration_s: s.seconds.clamp(0.18, 4.0),
                    peak_offset_s: 0.04,
                    onsets: 1,
                    clap_vec: None,
                });
            }
        }
    }

    out
}

fn keyword_match_score(label: &str, candidate_words: &str) -> usize {
    let want: Vec<String> = words(label).into_iter().map(|w| stem(&w)).collect();
    if want.is_empty() {
        return 0;
    }
    let have: HashSet<String> = words(candidate_words)
        .into_iter()
        .map(|w| stem(&w))
        .collect();
    want.iter().filter(|w| have.contains(*w)).count()
}

fn is_heavy_impact_label(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    ["impact", "sub", "boom", "riser", "drop", "swell", "hit"]
        .iter()
        .any(|kw| lower.contains(kw))
}

/// One accent's chosen sound, with the riser and low body of a heavy hit.
struct DnaPick {
    accent: kino_schema::AccentDna,
    sound: DnaSfxCandidate,
    riser: Option<DnaSfxCandidate>,
    sub: Option<DnaSfxCandidate>,
}

/// A sound in the media library: its address and name.
struct Playable {
    src: String,
    name: String,
}

/// The picks as targets, each sound at its media address; one without an address is left out.
fn playable_targets(
    picks: Vec<DnaPick>,
    playable: &HashMap<String, Playable>,
) -> Vec<kino_blocks::ResolvedSfxTarget> {
    let extra = |sound: Option<DnaSfxCandidate>| {
        sound.and_then(|sound| Some(playable.get(&sound.id)?.src.clone()))
    };
    picks
        .into_iter()
        .filter_map(|pick| {
            let sound = playable.get(&pick.sound.id)?;
            Some(kino_blocks::ResolvedSfxTarget {
                label: pick.accent.label,
                src: sound.src.clone(),
                name: sound.name.clone(),
                duration_s: pick.sound.duration_s,
                peak_offset_s: pick.sound.peak_offset_s,
                offset_from_cut_s: pick.accent.offset_from_cut_s,
                rel_db: pick.accent.rel_db,
                riser_src: extra(pick.riser),
                sub_src: extra(pick.sub),
            })
        })
        .collect()
}

/// CLAP-matched non-game editorial SFX targets for `sound_dna.accents`. The choice is among every
/// sound kino knows, and a pick that is not in the media library yet is left out: choosing among
/// the media library alone would put its least bad clip, a voice line, on every cut.
/// `import_dna_sfx_targets` imports such a pick instead.
pub(crate) fn resolve_dna_sfx_targets(
    svc: &AgentService,
    sound_dna: &kino_schema::SoundDna,
    media: &[MediaRecord],
) -> Vec<kino_blocks::ResolvedSfxTarget> {
    let candidates = collect_editorial_dna_candidates(svc, media);
    let playable = candidates.iter().filter_map(held).collect();
    playable_targets(pick_dna_sounds(svc, sound_dna, &candidates), &playable)
}

fn held(sound: &DnaSfxCandidate) -> Option<(String, Playable)> {
    let SoundAt::Media(src) = &sound.at else {
        return None;
    };
    let (src, name) = (src.clone(), sound.name.clone());
    Some((sound.id.clone(), Playable { src, name }))
}

/// The same targets, with each pick that is found online or built in imported into the media
/// library first. Also returns why a pick could not come in.
pub(crate) async fn import_dna_sfx_targets(
    svc: &AgentService,
    sound_dna: &kino_schema::SoundDna,
    media: &mut Vec<MediaRecord>,
) -> (Vec<kino_blocks::ResolvedSfxTarget>, Vec<String>) {
    let candidates = collect_editorial_dna_candidates(svc, media);
    let picks = pick_dna_sounds(svc, sound_dna, &candidates);
    let catalog = Library::load(svc).map(|library| library.catalog);
    let mut playable: HashMap<String, Playable> = candidates.iter().filter_map(held).collect();
    let mut problems = Vec::new();
    let mut wanted: Vec<DnaSfxCandidate> = Vec::new();
    for pick in &picks {
        for sound in std::iter::once(&pick.sound)
            .chain(&pick.riser)
            .chain(&pick.sub)
        {
            if !playable.contains_key(&sound.id) && !wanted.iter().any(|w| w.id == sound.id) {
                wanted.push(sound.clone());
            }
        }
    }
    for sound in wanted {
        let record = match &sound.at {
            SoundAt::Media(_) => continue,
            SoundAt::Found => crate::sound_library::found_sound_media(svc, &sound.id, media).await,
            SoundAt::Library => {
                let catalog = catalog.as_ref();
                crate::sound_library::library_sound_media(svc, catalog, &sound.id, media).await
            }
        };
        match record {
            Ok(record) => {
                let src = record_src(&record);
                let name = record.name.unwrap_or_else(|| sound.name.clone());
                playable.insert(sound.id.clone(), Playable { src, name });
            }
            Err(problem) => problems.push(format!("{}: {problem}", sound.name)),
        }
    }
    (playable_targets(picks, &playable), problems)
}

/// The candidate that fits each accent best. An accent that no candidate fits has no pick.
fn pick_dna_sounds(
    svc: &AgentService,
    sound_dna: &kino_schema::SoundDna,
    candidates: &[DnaSfxCandidate],
) -> Vec<DnaPick> {
    if candidates.is_empty() {
        return Vec::new();
    }
    let taste = crate::sound_rank::read_taste(&svc.config().data_dir);
    let mut accents = sound_dna.accents.clone();
    if accents.is_empty() {
        accents.push(kino_schema::AccentDna {
            offset_from_cut_s: 0.0,
            dur_s: 0.4,
            rel_db: -4.0,
            label: if sound_dna.bpm >= 120.0 {
                "impact whoosh".to_string()
            } else {
                "foley click".to_string()
            },
            clap_vec: Vec::new(),
        });
    }

    let entries: Vec<crate::sound_rank::Entry> = candidates
        .iter()
        .map(|c| crate::sound_rank::Entry {
            id: c.id.clone(),
            vector: c.clap_vec.clone(),
            seconds: c.duration_s,
            onsets: c.onsets,
        })
        .collect();

    // Find optional riser / sub companion sources for multi-layer impact hits.
    let riser_cand = candidates
        .iter()
        .find(|c| keyword_match_score("riser swell", &c.words_text) > 0);
    let sub_cand = candidates
        .iter()
        .find(|c| keyword_match_score("sub bass low boom", &c.words_text) > 0);

    let mut picks = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();

    for accent in &accents {
        let mut chosen: Option<&DnaSfxCandidate> = None;

        // 1. Primary path: 512-d CLAP prototype cosine ranking against candidates with CLAP vectors.
        if !accent.clap_vec.is_empty() && entries.iter().any(|e| e.vector.is_some()) {
            let ranked = crate::sound_rank::rank_sounds_by_clap_vector(
                &entries,
                &accent.clap_vec,
                &taste,
                &accent.label,
            );
            chosen = ranked
                .iter()
                .find(|r| !used_ids.contains(&r.id))
                .or_else(|| ranked.first())
                .and_then(|r| candidates.iter().find(|c| c.id == r.id));
        }

        // 2. Fallback: editorial keyword match against non-game local/library pool.
        if chosen.is_none() {
            let mut scored: Vec<(&DnaSfxCandidate, usize)> = candidates
                .iter()
                .map(|c| (c, keyword_match_score(&accent.label, &c.words_text)))
                .filter(|(_, score)| *score > 0)
                .collect();
            scored.sort_by(|a, b| {
                used_ids
                    .contains(&a.0.id)
                    .cmp(&used_ids.contains(&b.0.id))
                    .then(b.1.cmp(&a.1))
                    .then(a.0.id.cmp(&b.0.id))
            });
            chosen = scored.first().map(|(c, _)| *c);
        }

        if let Some(pick) = chosen {
            used_ids.insert(pick.id.clone());
            let heavy = is_heavy_impact_label(&accent.label);
            let beside = |other: Option<&DnaSfxCandidate>| {
                other.filter(|c| heavy && c.id != pick.id).cloned()
            };
            picks.push(DnaPick {
                accent: accent.clone(),
                sound: pick.clone(),
                riser: beside(riser_cand),
                sub: beside(sub_cand),
            });
        }
    }

    picks
}

/// Extract visual cut/transition timestamps in a scene for `place_sounds {from:"dna"}`.
fn scene_cut_times(scene: &Scene) -> Vec<f64> {
    let mut cuts: Vec<f64> = Vec::new();
    for layer in &scene.layers {
        if layer.layer_type != LayerType::Video || !shown_with_groups(&scene.layers, layer) {
            continue;
        }
        let start = layer
            .animations
            .iter()
            .find_map(|a| match a {
                kino_schema::Animation::Show(s) => Some(s.start),
                _ => None,
            })
            .unwrap_or(layer.media_start);
        if start > 0.12
            && start < scene.duration - 0.15
            && !cuts.iter().any(|&c| (c - start).abs() < 0.12)
        {
            cuts.push(round2(start));
        }
    }
    cuts.sort_by(f64::total_cmp);
    cuts
}

/// Apply `place_sounds {from:"dna", ref?, scene?}` directly onto `doc`, placing CLAP-matched
/// multi-layer `Align::Land` editorial SFX hits at learned cut/transition offsets and applying
/// learned music dropouts/swells (strictly excluding Kenney game-pack defaults).
pub(crate) async fn apply_from_dna(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
    state: &kino_store::AgentState,
    active_dna: Option<&kino_schema::DirectionDna>,
) -> Result<crate::reach_ops::Reached, String> {
    let (mut dna, source_label) =
        crate::footage_compose::resolve_direction_dna(svc, state, op, active_dna)?;
    // Reload full RefDna from dna_cache when sound_ref is known so 512-d CLAP prototype vectors
    // stripped by compact_for_state() are available for CLAP ranking.
    if dna.sound.accents.iter().all(|a| a.clap_vec.is_empty())
        && let Some(sound_ref) = dna.sound_ref.as_deref()
        && let Some(full_ref) = crate::footage_compose::load_cached_ref_dna(svc, sound_ref)
    {
        dna.sound = full_ref.sound;
    }

    let scene_id = op
        .get("sceneId")
        .or_else(|| op.get("scene"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            doc.scenes
                .iter()
                .find(|s| !s.is_component)
                .map(|s| s.id.clone())
        })
        .ok_or_else(|| "place_sounds {from:\"dna\"}: project has no scene.".to_string())?;
    let si = doc
        .scenes
        .iter()
        .position(|s| s.id == scene_id)
        .ok_or_else(|| format!("place_sounds {{from:\"dna\"}}: no scene \"{scene_id}\"."))?;

    let mut media = svc.media().read_all_records().unwrap_or_default();
    let (targets, problems) = import_dna_sfx_targets(svc, &dna.sound, &mut media).await;
    if targets.is_empty() {
        let mut refusal = "place_sounds {from:\"dna\"}: no non-game editorial SFX candidates found in project media, inspire sounds, or sound library."
            .to_string();
        if let Some(problem) = problems.first() {
            refusal.push_str(&format!(" The best match could not come in: {problem}"));
        } else if !dna.sound.accents.is_empty() {
            let labels: Vec<&str> = (dna.sound.accents.iter().map(|a| a.label.as_str())).collect();
            refusal.push_str(&format!(" None fits \"{}\".", labels.join("\", \"")));
        }
        return Err(refusal);
    }

    let mut next = doc.clone();
    let fps = fps_of(doc);
    let scene = &mut next.scenes[si];
    let scene_dur = scene.duration;

    // Detect dense tracks (fast DnB/EDM/rock or wall-of-sound loudness) and switch to sparse,
    // attenuated song-led accents so SFX never fight the drums/bass.
    let music_maps = crate::music_maps::music_maps_for(svc, scene);
    let music_lufs: Vec<f64> = scene
        .layers
        .iter()
        .filter(|l| l.layer_type == LayerType::Audio && !l.id.starts_with("sfx-"))
        .filter_map(|l| {
            let file = crate::audio_measure::library_file(svc, l)?;
            let raw = std::fs::read_to_string(format!("{}.lufs", file.display())).ok()?;
            let val: Value = serde_json::from_str(&raw).ok()?;
            if let Some(i) = val
                .get("integrated")
                .or_else(|| val.get("integratedLufs"))
                .and_then(Value::as_f64)
            {
                return Some(i);
            }
            let curve = val.get("lufs")?.as_array()?;
            let loud: Vec<f64> = curve
                .iter()
                .filter_map(Value::as_f64)
                .filter(|v| v.is_finite() && *v > -50.0)
                .collect();
            (!loud.is_empty()).then(|| loud.iter().sum::<f64>() / loud.len() as f64)
        })
        .collect();
    let dense_track = detect_dense_track(&music_maps, &music_lufs);

    // Replace previous DNA SFX layers idempotently.
    scene.layers.retain(|l| !l.id.starts_with("sfx-dna-"));

    let mut cuts = scene_cut_times(scene);
    if cuts.is_empty() && scene_dur > 1.5 {
        cuts.push(round2(scene_dur * 0.35));
        if scene_dur > 4.0 {
            cuts.push(round2(scene_dur * 0.70));
        }
    }
    let selected_cuts: Vec<f64> = if dense_track && cuts.len() > 4 {
        (0..4).map(|i| cuts[(i * (cuts.len() - 1)) / 3]).collect()
    } else {
        cuts.iter().copied().take(MAX_ACTIONS).collect()
    };
    let dense_gain = if dense_track { 0.63 } else { 1.0 };

    let mut placed_names: Vec<String> = Vec::new();
    let mut total_layers = 0usize;
    for (idx, cut_at) in selected_cuts.into_iter().enumerate() {
        let target = &targets[idx % targets.len()];
        let land_at = (cut_at + f64::from(target.offset_from_cut_s))
            .clamp(0.05, (scene_dur - 0.12).max(0.06));
        let base_vol =
            (0.85 * 10_f64.powf(f64::from(target.rel_db.clamp(-18.0, 3.0)) / 20.0) * dense_gain)
                .clamp(0.14, 0.95);
        let spec = SfxChoreographySpec {
            id_prefix: format!("sfx-dna-{}", idx + 1),
            land_at,
            fps,
            transient_src: target.src.clone(),
            transient_peak_offset_s: target.peak_offset_s,
            transient_duration_s: target.duration_s.clamp(0.18, 1.6),
            riser_src: target.riser_src.clone(),
            riser_duration_s: 0.42,
            riser_reverse: false,
            sub_body_src: target.sub_src.clone(),
            sub_duration_s: 0.60,
            reverb_tail: None,
            room_tone_src: None,
            room_tone_span: None,
            room_tone_volume: 0.08,
            base_volume: round2(base_vol),
        };
        if let Ok(built) = build_layered_sfx_hit(&spec, scene_dur) {
            total_layers += built.layers.len();
            scene.layers.extend(built.layers);
            if !placed_names.contains(&target.name) {
                placed_names.push(target.name.clone());
            }
        }
    }

    // Apply learned pre-drop music dropout/swell when SoundDna requests it.
    let mut dropout_applied = false;
    if dna.sound.dropout_before_drop > 0.05
        && let Some(music_layer) = scene.layers.iter_mut().find(|l| {
            l.layer_type == LayerType::Audio && !l.id.starts_with("sfx-") && l.volume > 0.0
        })
    {
        let already = music_layer
            .animations
            .iter()
            .any(|a| a.id().ends_with(".dropout"));
        let drop_at = cuts
            .iter()
            .copied()
            .find(|&t| t >= scene_dur * 0.25)
            .unwrap_or(scene_dur * 0.5);
        let dip_len = f64::from(dna.sound.dropout_before_drop).clamp(0.2, 0.75);
        let dip_start = (drop_at - dip_len).max(0.1);
        let vocal_in_dropout = dense_track
            && music_maps.get(&music_layer.src).is_some_and(|map| {
                if !map.vocals_measured {
                    return false;
                }
                let song_dip = music_layer.media_offset + (dip_start - music_layer.media_start);
                let song_end = song_dip + dip_len;
                map.voice
                    .iter()
                    .any(|&[from, to]| song_end > from + 0.2 && song_dip < to - 0.2)
            });
        if !already && !vocal_in_dropout {
            let base_vol = music_layer.volume;
            if let Ok(dip_anim) = serde_json::from_value::<kino_schema::Animation>(json!({
                "id": format!("{}.dropout", music_layer.id),
                "name": "DNA pre-drop dropout",
                "kind": "custom",
                "start": round2(dip_start),
                "duration": round2(dip_len * 0.65),
                "easing": [0.4, 0.0, 0.2, 1.0],
                "from": { "volume": base_vol },
                "to": { "volume": round2((base_vol * 0.18).max(0.08)) },
            })) {
                music_layer.animations.push(dip_anim);
                dropout_applied = true;
            }
            if let Ok(swell_anim) = serde_json::from_value::<kino_schema::Animation>(json!({
                "id": format!("{}.swell", music_layer.id),
                "name": "DNA drop swell",
                "kind": "custom",
                "start": round2(dip_start + dip_len * 0.65),
                "duration": round2(dip_len * 0.35 + 0.12),
                "easing": [0.22, 1.0, 0.36, 1.0],
                "from": { "volume": round2((base_vol * 0.18).max(0.08)) },
                "to": { "volume": round2((base_vol * 1.08).min(0.95)) },
            })) {
                music_layer.animations.push(swell_anim);
            }
        }
    }

    let note = format!(
        "place_sounds from {source_label}: placed {total_layers} Align::Land SFX layer(s) ({}){}{}",
        placed_names.join(", "),
        if dense_track {
            "; song-led dense-track mix (sparse accents, -4 dB)"
        } else {
            ""
        },
        if dropout_applied {
            "; applied pre-drop music dropout/swell"
        } else {
            ""
        }
    );
    let mut notes = vec![note];
    if !problems.is_empty() {
        notes.push(format!("not placed: {}", problems.join("; ")));
    }
    Ok(crate::reach_ops::Reached {
        document: next,
        notes,
    })
}

/// True when the scene's music track is dense enough that heavy SFX layering fights the mix
/// (fast BPM >= 145 such as DnB/hard EDM/fast rock, mean energy >= 72, or loudness >= -11.5 LUFS).
pub(crate) fn detect_dense_track(
    maps: &HashMap<String, std::sync::Arc<kino_audio_plan::MusicMap>>,
    measured_lufs: &[f64],
) -> bool {
    if measured_lufs.iter().any(|&l| l.is_finite() && l >= -11.5) {
        return true;
    }
    maps.values().any(|map| {
        let fast = map.bpm.is_finite() && map.bpm >= 145.0;
        let loud = !map.energy.is_empty()
            && (map.energy.iter().map(|&e| e as f64).sum::<f64>() / map.energy.len() as f64)
                >= 72.0;
        fast || loud
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_words_stem_and_hash_as_the_original() {
        assert_eq!(stem("whooshes"), "whoosh");
        assert_eq!(stem("clicks"), "click");
        assert_eq!(stem("s"), "s");
        assert_eq!(words("Laser-Zap 2!"), vec!["laser", "zap", "2"]);
        // createHash("sha256").update("a").digest().readUInt32BE(0)
        assert_eq!(order_hash("a"), 0xca97_8112);
        assert!(is_library_id("sfx:whoosh-1") && !is_library_id("sfx:Whoosh"));
    }

    fn sound(id: &str, words: &str, source: &str, fx: Value, heard: Value) -> SoundEffectEntry {
        serde_json::from_value(
            json!({ "id": id, "words": words, "seconds": 0.8, "lufs": -14,
            "peak": -1, "source": source, "fx": fx, "heard": heard }),
        )
        .expect("sound")
    }

    #[test]
    fn library_offers_follow_kind_words_themes_and_packs() {
        let mut catalog: SoundLibraryCatalog = serde_json::from_value(json!({})).expect("catalog");
        catalog.sounds = vec![
            sound(
                "whoosh-1",
                "whoosh air",
                "kit",
                json!({ "kind": "whoosh" }),
                Value::Null,
            ),
            sound(
                "whoosh-2",
                "whoosh fast",
                "kenney-scifi",
                json!({ "kind": "whoosh" }),
                Value::Null,
            ),
            sound(
                "typing-1",
                "typing keys",
                "kit",
                json!({ "kind": "whoosh" }),
                Value::Null,
            ),
            sound(
                "laser-1",
                "laser zap",
                "kit",
                Value::Null,
                json!({ "words": "laser", "family": "sci-fi" }),
            ),
            sound("boom-low-1", "boom low", "kit", Value::Null, Value::Null),
        ];
        let library = Library { catalog };
        let skip = HashSet::new();
        let ask = |edit, themes, low| Offer {
            seed: "p",
            skip: &skip,
            low,
            count: 6,
            max_seconds: 3.0,
            edit,
            themes,
        };
        let ids =
            |found: Vec<&SoundEffectEntry>| found.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        // A move offers measured sounds of its kind whose words agree, never a game pack's.
        assert_eq!(
            ids(library.offer("whoosh", &ask(&["whoosh"], None, false))),
            ["whoosh-1"]
        );
        // A themed sound only when the brief or the words ask for its family; a low one only for impacts.
        let none: Vec<String> = Vec::new();
        let scifi = vec!["sci-fi".to_string()];
        assert!(
            library
                .offer("laser zap", &ask(&[], Some(&none), true))
                .is_empty()
        );
        assert_eq!(
            ids(library.offer("laser zap", &ask(&[], Some(&scifi), true))),
            ["laser-1"]
        );
        assert!(library.offer("boom", &ask(&[], None, false)).is_empty());
        assert_eq!(
            ids(library.offer("booms", &ask(&[], None, true))),
            ["boom-low-1"]
        );
        // Words no sound has: the nearest kinds, else the everyday ones.
        assert_eq!(library.nearest_kinds("lasers", 3), ["laser"]);
        assert_eq!(
            missing_sound_text("zzqx", &library.nearest_kinds("zzqx", 3), false),
            "place_sounds: no library sound for \"zzqx\". Nearest library kinds: swish, click, impact (library {topic:\"sounds\", search:\"swish\"}). To find one: library {topic:\"inspire\", search:\"zzqx\", kind:\"sounds\"}, then project {action:\"import\", file:\"<its id>\"} and place_sounds {at, sound:\"<its name>\"}. Or write it as code: make_sound {name, code, at, dur} (library {topic:\"guide\", name:\"sound-code\"})."
        );
        // Sound search on in Settings: Openverse is the other finder.
        assert!(
            missing_sound_text("zzqx", &[], true).contains(" To find one: library {topic:\"inspire\", search:\"zzqx\", kind:\"sounds\"} or library {topic:\"sounds\", name:\"openverse\", search:\"zzqx\"}, then ")
        );
    }

    #[tokio::test]
    async fn dna_sounds_found_online_are_imported_so_the_mixer_can_play_them() {
        let dir = std::env::temp_dir().join(format!("kino-dna-found-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(kino_store::Store::open(&dir).expect("store"));
        let mut config = crate::ServiceConfig::new(&dir);
        config.no_outside = true;
        let svc = AgentService::new(store, config).expect("service");
        let kept = dir.join("inspire").join("sounds");
        std::fs::create_dir_all(&kept).expect("folder");
        for (video, title, pitch) in [
            ("zorble00001", "Zorble knock", 0.06),
            ("zorble00002", "Zorble riser swell", 0.09),
            ("zorble00003", "Zorble sub bass low boom", 0.02),
        ] {
            let record = json!({ "id": format!("yt:{video}"), "title": title, "channel": "Foley Pro",
                "duration": 2.0, "url": "", "state": "measured", "sound": { "peaks": [], "peakAt": 0.2,
                "start": 0.3, "end": 0.8, "length": 0.5, "onsets": 1 } });
            std::fs::write(kept.join(format!("{video}.json")), record.to_string()).expect("record");
            let tone: Vec<u8> = (0..22_050)
                .flat_map(|n| (((f64::from(n) * pitch).sin() * 8000.0) as i16).to_le_bytes())
                .collect();
            let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
            wav.extend([44_100u32.to_le_bytes(), 88_200u32.to_le_bytes()].concat());
            wav.extend(b"\x02\0\x10\0data");
            wav.extend((tone.len() as u32).to_le_bytes());
            wav.extend(&tone);
            std::fs::write(kept.join(format!("{video}.m4a")), wav).expect("preview");
        }
        let mut doc = kino_schema::create_document();
        doc.scenes[0].layers.clear();
        doc.scenes[0].duration = 6.0;
        let op = json!({ "op": "place_sounds", "from": "dna", "dna": { "pacingRef": "yt:ref",
            "sound": { "bpm": 100.0, "accents": [{ "label": "zorble knock impact" }] } } });
        let state = kino_store::AgentState::default();
        for round in 0..2 {
            let placed = apply_from_dna(&svc, &doc, &op, &state, None).await;
            let layers = placed.expect("placed").document.scenes[0].layers.clone();
            let media = svc.media().read_all_records().expect("records");
            let ids: HashSet<String> = media.iter().map(credit_id).collect();
            assert_eq!((ids.len(), media.len()), (3, 3), "round {round}: {ids:?}");
            // The hit, its riser and its low body.
            assert!(layers.len() >= 3, "{layers:?}");
            for layer in &layers {
                let file = library_file(&svc, layer);
                assert!(file.is_some_and(|f| f.is_file()), "no file: {}", layer.src);
            }
        }
        // The preview is already trimmed, so its loudest moment is not moved by the cut start.
        let media = svc.media().read_all_records().expect("records");
        let accent = kino_schema::AccentDna {
            label: "zorble knock".into(),
            ..Default::default()
        };
        let dna = kino_schema::SoundDna {
            accents: vec![accent],
            ..Default::default()
        };
        let targets = resolve_dna_sfx_targets(&svc, &dna, &media);
        assert_eq!(targets[0].peak_offset_s, 0.2);
        // What is not in the media library yet has no address a layer could hold.
        assert!(resolve_dna_sfx_targets(&svc, &dna, &[]).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn dna_sounds_never_use_an_unrelated_clip_from_the_media_library() {
        let dir = std::env::temp_dir().join(format!("kino-dna-voice-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(kino_store::Store::open(&dir).expect("store"));
        let svc = AgentService::new(store, crate::ServiceConfig::new(&dir)).expect("service");
        let clip = |id: &str, name: &str| -> MediaRecord {
            serde_json::from_value(json!({ "id": id, "name": name, "mime": "audio/wav",
                "src": format!("/api/media/{id}"), "duration": 3.0 }))
            .expect("record")
        };
        let chosen = |label: &str, media: &[MediaRecord]| -> Vec<String> {
            let accent = kino_schema::AccentDna {
                label: label.into(),
                ..Default::default()
            };
            let dna = kino_schema::SoundDna {
                accents: vec![accent],
                ..Default::default()
            };
            let targets = resolve_dna_sfx_targets(&svc, &dna, media);
            targets.into_iter().map(|target| target.name).collect()
        };
        let shutter = "analog camera shutter click";
        let voice = clip("0a.wav", "Narration take 2");
        // No shared word: not chosen, whether a built-in sound fits (shutter) or none does (zorble).
        for label in [shutter, "zorble wobble"] {
            assert!(chosen(label, std::slice::from_ref(&voice)).is_empty());
        }
        // One shared word does not beat the built-in shutter, which is not imported yet.
        assert!(chosen(shutter, &[clip("0b.wav", "Click here to join")]).is_empty());
        // A clip that fits best is chosen.
        let own = clip("0c.wav", "Old analog camera shutter click");
        assert_eq!(chosen(shutter, &[voice, own.clone()]), [own.name.unwrap()]);
        // Placing them says which words nothing fits.
        let doc = kino_schema::create_document();
        let op = json!({ "op": "place_sounds", "from": "dna", "dna": { "pacingRef": "yt:ref",
            "sound": { "bpm": 100.0, "accents": [{ "label": "zorble wobble" }] } } });
        let state = kino_store::AgentState::default();
        let refused = match apply_from_dna(&svc, &doc, &op, &state, None).await {
            Ok(placed) => panic!("placed: {:?}", placed.notes),
            Err(refused) => refused,
        };
        assert!(
            refused.ends_with(" None fits \"zorble wobble\"."),
            "{refused}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_dense_track_flags_fast_or_loud_tracks_and_skips_calm_ones() {
        let calm_map = kino_audio_plan::MusicMap {
            name: "calm".into(),
            bpm: 96.0,
            bar: 2.5,
            lines: Vec::new(),
            energy: vec![40, 48, 52],
            key: None,
            voice: Vec::new(),
            vocals_measured: false,
            phrase: kino_audio_plan::music::PhraseGrid { four: 0, eight: 0 },
            sections: Vec::new(),
            chroma: None,
            seconds: 120.0,
        };
        let fast_map = kino_audio_plan::MusicMap {
            bpm: 170.0,
            ..calm_map.clone()
        };
        let loud_map = kino_audio_plan::MusicMap {
            energy: vec![75, 80, 74],
            ..calm_map.clone()
        };
        let mut maps = HashMap::new();
        maps.insert("m".to_string(), std::sync::Arc::new(calm_map));
        assert!(!detect_dense_track(&maps, &[-15.2]));
        assert!(detect_dense_track(&maps, &[-10.9]));
        maps.insert("m".to_string(), std::sync::Arc::new(fast_map));
        assert!(detect_dense_track(&maps, &[-15.2]));
        maps.insert("m".to_string(), std::sync::Arc::new(loud_map));
        assert!(detect_dense_track(&maps, &[-15.2]));
    }
}
