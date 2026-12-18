//! The facts the `check` rules need besides the document itself: how big each media file is,
//! where its shots cut, what the brief asks for, which fonts the brand uses, what other projects
//! looked like (house memory).
//!
//! [`gather`] reads them once per call from what the native app already stores (media records,
//! the agent state, the document, house memory). It never runs a new analysis and never writes.
//! The project's saved references count when their record was measured (a scanned file), as the
//! original counts only fingerprinted ones; their labeled moments (`library inspire seen`) feed
//! the type rules. A fact the native app does not store (spoken words, people, song bands,
//! burned-in text) is left out, so the rules that need it stay quiet instead of guessing.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use kino_quality::{
    AskItem, CheckContext, ClipLineSpec, DeckSpec, HouseMemoryEntry, HouseMoment, LengthSpec,
    MediaHolds, MediaSize, ReferenceFingerprint, ReferenceHeard, ReferenceSpec, SeenRefMoment,
    SourceShotSpan, StyleContext, TECHNIQUES,
};
use kino_render_gpu::shot_detect::{DetectedShot, HoldPattern};
use kino_schema::{BoardShot, Document, LayerType, Scene};
use kino_store::{AgentState, HouseMemoryRecord, parse_media_source};
use kino_text::FontRegistry;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::brief::{BriefState, load_brief};
use crate::stage_media::StageMedia;

/// Brief fields the person's own words are checked against (`request_unmet`).
const ASKED_FIELDS: [&str; 4] = ["message", "look_sound", "key_moment", "never"];
/// Words that turn a font mention into a refusal ("no Space Mono").
const NEGATIONS: [&str; 9] = [
    "no", "not", "never", "avoid", "avoids", "don't", "doesn't", "without", "nothing",
];
/// reference_range speaks with two references with a look (`referenceRange`): below that the
/// clips' lines are not read.
const RANGE_REFS: usize = 2;

/// Everything gathered for one check call. Cloneable and cheap to compare: [`CheckFacts::fingerprint`]
/// keys the cached data check, so a changed brief, note or media record never serves an old answer.
#[derive(Default, Serialize)]
pub struct CheckFacts {
    /// The scene that is the video: the longest shown scene (not a component, not a variant copy).
    pub video_scene: Option<String>,
    /// Another scene whose made share is measured (check {scene} on a scene that is not the
    /// video); the video scene's always is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub made_scene: Option<String>,
    pub brand_fonts: Vec<String>,
    pub style: Option<StyleContext>,
    pub asks: Vec<AskItem>,
    pub notes_text: Vec<String>,
    pub length: Option<LengthSpec>,
    pub deck: Option<DeckSpec>,
    pub board: Vec<BoardShot>,
    pub plays_on_by_you: bool,
    pub media_sizes: BTreeMap<String, MediaSize>,
    pub media_names: BTreeMap<String, String>,
    pub media_holds: BTreeMap<String, MediaHolds>,
    pub source_shots: BTreeMap<String, Vec<SourceShotSpan>>,
    /// The project's saved references that were measured, in save order (`savedRefIds`).
    pub saved_ref_ids: Vec<String>,
    /// The saved references with moments the agent labeled (`seenRefs`: `library inspire seen`).
    pub seen_refs: Vec<ReferenceSpec>,
    /// The measured saved references, for reference_range (`rangeRefs`): the look kept on each
    /// record and the voice its sound measure heard.
    pub range_refs: Vec<ReferenceSpec>,
    /// The whole lines the video scene's clips say (`sceneLines`), named in reference_range's fix.
    /// Read only when reference_range can speak (two references with a look).
    pub clip_lines: Vec<ClipLineSpec>,
    /// Other projects' house memory. Not serialized: only its stamps count in the fingerprint.
    #[serde(skip)]
    pub house: Vec<HouseMemoryRecord>,
    /// What each scene's heard layers say and how loud they are (heard_speech.rs): filled by the
    /// check call only. Not serialized: its stamp counts in the fingerprint.
    #[serde(skip)]
    pub speech: BTreeMap<String, Vec<kino_quality::SpeechEntry>>,
    /// Draws script layers where nothing else moves (script_frames.rs), for `held_static`.
    #[serde(skip)]
    pub(crate) script_pictures: Option<std::sync::Arc<crate::script_frames::CheckScriptPictures>>,
    /// Reads flow on frames kino draws for reference_drift's motion rows: only when a saved
    /// reference has its motion measured.
    #[serde(skip)]
    pub(crate) flow_reader: Option<std::sync::Arc<crate::ref_text::HelperFlow>>,
}

impl CheckFacts {
    /// A number that changes whenever a fact does (house memory counts by project, revision and save time).
    pub fn fingerprint(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        serde_json::to_vec(self)
            .unwrap_or_default()
            .hash(&mut hasher);
        for record in &self.house {
            (
                &record.project_id,
                record.rev,
                &record.saved_at,
                record.sig_version,
            )
                .hash(&mut hasher);
        }
        crate::heard_speech::stamp(&self.speech, &mut hasher);
        hasher.finish()
    }

    /// Whether a script layer's drawing did not finish in this call: the answer is not kept.
    pub fn drawing_unfinished(&self) -> bool {
        self.script_pictures
            .as_ref()
            .is_some_and(|pictures| pictures.unfinished())
    }

    /// Measure the video again after the document changed (an auto-fix can retime a scene).
    pub fn remeasure_video(&mut self, doc: &Document) {
        let video = video_scene(doc);
        self.video_scene = video.map(|scene| scene.id.clone());
        if let (Some(length), Some(scene)) = (self.length.as_mut(), video) {
            length.video = scene.duration;
        }
    }

    /// Copy the facts into a check context for one scene. The length, the deck, the asks and the
    /// story spine belong to the video scene only (a component or variant scene has other layers).
    pub fn apply(&self, ctx: &mut CheckContext<'_>, scene_id: &str) {
        let is_video = self.video_scene.as_deref() == Some(scene_id);
        ctx.measure_made = is_video || self.made_scene.as_deref() == Some(scene_id);
        ctx.brand_fonts = self.brand_fonts.clone();
        ctx.style = self.style.clone().map(|mut style| {
            if !is_video {
                style.spine.clear();
                style.idea = None;
                style.signatures.clear();
                style.signature_ranges.clear();
            }
            style
        });
        // One context serves every scene in turn, so a scene that is not the video clears these.
        ctx.asks = if is_video {
            self.asks.clone()
        } else {
            Vec::new()
        };
        ctx.length = self.length.clone().filter(|_| is_video);
        ctx.deck = self.deck.clone().filter(|_| is_video);
        ctx.notes_text = self.notes_text.clone();
        ctx.board = self.board.clone();
        ctx.plays_on_by_you = self.plays_on_by_you;
        ctx.media_sizes = self.media_sizes.clone().into_iter().collect();
        ctx.media_names = self.media_names.clone().into_iter().collect();
        ctx.media_holds = self.media_holds.clone().into_iter().collect();
        ctx.source_shots = self.source_shots.clone().into_iter().collect();
        ctx.house = self.house.iter().filter_map(house_entry).collect();
        ctx.saved_ref_ids = self.saved_ref_ids.clone();
        ctx.saved_ref_count = self.saved_ref_ids.len();
        ctx.seen_refs = self.seen_refs.clone();
        ctx.range_refs = self.range_refs.clone();
        // The same saved references for reference_drift (the original's `references: refs`): it
        // holds the scene's text on screen to their text share, a pixel rule.
        ctx.references = self.range_refs.clone();
        ctx.clip_lines = if is_video {
            self.clip_lines.clone()
        } else {
            Vec::new()
        };
        ctx.speech = self.speech.get(scene_id).cloned().unwrap_or_default();
    }

    /// The script layer drawer for a context that lives as long as these facts.
    pub fn script_pictures(&self) -> Option<&dyn kino_quality::script_motion::ScriptPictures> {
        self.script_pictures
            .as_deref()
            .map(|pictures| pictures as &dyn kino_quality::script_motion::ScriptPictures)
    }

    /// The flow reader for a context that lives as long as these facts.
    pub fn flow_reader(&self) -> Option<&dyn kino_quality::flow::FlowReader> {
        self.flow_reader
            .as_deref()
            .map(|reader| reader as &dyn kino_quality::flow::FlowReader)
    }
}

/// The saved deck as deck_unused reads it; a made card carries its line, so the fix says what it
/// is.
pub(crate) fn deck_spec(deck: &Value) -> Option<DeckSpec> {
    let mut deck = serde_json::from_value::<DeckSpec>(deck.clone()).ok()?;
    for card in &mut deck.cards {
        card.line = crate::deck_notes::made_line(&card.tag).map(str::to_string);
    }
    Some(deck)
}

/// Read the facts for `doc` once: each media record the document names, the brief and notes in
/// `state`, the board, and the other projects' house memory.
pub fn gather(
    svc: &AgentService,
    project_id: &str,
    doc: &Document,
    state: &AgentState,
    fonts: Option<&FontRegistry>,
) -> CheckFacts {
    let brief = load_brief(state);
    let video = video_scene(doc);
    let mut facts = CheckFacts {
        video_scene: video.map(|scene| scene.id.clone()),
        brand_fonts: brand_fonts_of(svc, doc, &brief, fonts),
        style: brief.style.as_ref().and_then(style_context),
        plays_on_by_you: brief.fields.get("plays_on").is_some_and(|f| f.by == "you"),
        board: doc
            .board
            .as_ref()
            .map(|board| board.shots.clone())
            .unwrap_or_default(),
        // A made card carries its line, so deck_unused's fix says what it is.
        deck: state.deck.as_ref().and_then(deck_spec),
        ..CheckFacts::default()
    };
    let (asks, notes) = asked_items(&brief, state);
    facts.asks = asks;
    facts.notes_text = notes;
    facts.length = brief
        .length
        .as_ref()
        .zip(video)
        .map(|(length, scene)| LengthSpec {
            seconds: length.seconds,
            tolerance: length.effective_tolerance(),
            video: scene.duration,
        });
    add_media_facts(svc, doc, &mut facts);
    // What each scene's heard layers say and how loud they are, from kept transcripts, peaks,
    // loudness curves and song shapes only (never measuring), so status, look and review judge
    // the sound rules as check does.
    let scenes: Vec<&Scene> = doc.scenes.iter().collect();
    facts.speech = crate::heard_speech::scene_speech(svc, doc, state.brief.as_ref(), &scenes);
    // One small record file per saved reference; an unmeasured one (a link this app did not
    // download, a file that did not scan) is not counted.
    let data_dir = &svc.config().data_dir;
    let saved = crate::references::saved_refs(state);
    facts.seen_refs = seen_refs(&saved);
    for id in saved.saved {
        let Some(record) =
            crate::references::read_record(data_dir, &id).filter(|record| record.duration > 0.0)
        else {
            continue;
        };
        facts.range_refs.push(range_ref(&id, record));
        facts.saved_ref_ids.push(id);
    }
    // Measures on the render run only when a saved reference has its motion measured.
    let moved = facts.range_refs.iter().any(|r| {
        r.fingerprint
            .as_ref()
            .is_some_and(|f| f.still_share.is_some() || f.camera_moving.is_some())
    });
    if moved {
        facts.flow_reader = crate::ref_text::text_helper(svc.config().repo_root.clone())
            .ok()
            .map(|helper| std::sync::Arc::new(crate::ref_text::HelperFlow { helper }));
    }
    let looked = facts
        .range_refs
        .iter()
        .filter(|r| {
            r.fingerprint
                .as_ref()
                .is_some_and(|f| f.brightness.is_some())
        })
        .count();
    if looked >= RANGE_REFS
        && let Some(scene) = video
    {
        let codes = crate::refs::assign_codes(&state.codes, doc, &BTreeMap::new());
        facts.clip_lines = scene_lines(svc, doc, state.brief.as_ref(), scene, &codes);
    }
    facts.house = svc.house().others(project_id, Some(&doc.name));
    let scripts = doc
        .scenes
        .iter()
        .flat_map(|scene| &scene.layers)
        .any(|layer| layer.layer_type == LayerType::Script);
    if scripts {
        facts.script_pictures = Some(std::sync::Arc::new(
            crate::script_frames::CheckScriptPictures::new(std::sync::Arc::clone(svc.media())),
        ));
    }
    facts
}

/// The saved references with labeled moments, in save order, as the original's
/// `savedFingerprints({labeled})` lists an unmeasured one: its id and its `seen` labels.
fn seen_refs(saved: &crate::references::SavedRefs) -> Vec<ReferenceSpec> {
    saved
        .saved
        .iter()
        .filter_map(|id| {
            let labels = saved.seen.get(id).filter(|labels| !labels.is_empty())?;
            let seen = labels
                .iter()
                .map(|label| SeenRefMoment {
                    at: label.at,
                    kinds: label.kinds.clone(),
                    label: None,
                    words: Some(label.words.clone()),
                })
                .collect();
            Some(ReferenceSpec {
                id: id.clone(),
                seen,
                ..ReferenceSpec::default()
            })
        })
        .collect()
}

/// A measured saved reference as reference_range reads it (`savedFingerprints`): the look kept on
/// its record and what its sound measure heard, or `heardPending` while a full check's sound
/// measure of it waits in the queue (ref_heard.rs). Read only; a record without a look stays
/// without one (match_references measures it).
fn range_ref(id: &str, record: crate::references::RefRecord) -> ReferenceSpec {
    let heard = record
        .heard
        .and_then(|heard| serde_json::from_value::<ReferenceHeard>(heard).ok());
    // The text Vision read on it (`fingerprint.text`): entrances per 10 s over its measured
    // seconds (`referenceRanges` text10), the share of samples with text and with a text card.
    let print = record.fingerprint.as_ref();
    let text = print.and_then(|print| print.text.as_ref());
    ReferenceSpec {
        id: id.to_string(),
        fingerprint: record.look.map(|look| ReferenceFingerprint {
            brightness: Some(look.brightness),
            dark_share: look.dark_share,
            contrast: look.contrast,
            text_entrances_per_10s: print
                .and_then(crate::ref_text::RefFingerprint::entrances_per_10s),
            text_share: text.map(|text| text.share),
            text_on_plain: text.map(|text| text.on_plain),
            // The craft rows reference_drift reads (compareFingerprints bigText and words): big
            // type's share, and its entrances: all of them (every kind added) and word by word.
            big_share: text.map(|text| text.big_share),
            entrances: text.map(|text| {
                let counts = &text.counts;
                kino_quality::TextEntrances {
                    total: counts.whole
                        + counts.words
                        + counts.letters
                        + counts.slides
                        + counts.grows,
                    words: counts.words,
                }
            }),
            // The motion rows (compareFingerprints textOnly, still, camera, cutsInMotion, hold):
            // text alone on a plain frame, then the flow measures; cuts in motion from 3 cuts.
            only_share: text.map(|text| text.only_share),
            still_share: print.and_then(|p| p.motion.map(|m| m.still_share)),
            longest_still: print.and_then(|p| p.motion.map(|m| m.longest_still.seconds)),
            camera_moving: print.and_then(|p| p.camera.map(|c| c.moving)),
            cuts_in_motion: print
                .and_then(|p| p.handoff)
                .filter(|h| h.cuts >= 3)
                .map(|h| h.in_motion as f64 / h.cuts as f64),
            ..ReferenceFingerprint::default()
        }),
        heard_pending: heard.is_none() && crate::ref_heard::is_pending(id),
        heard,
        ..ReferenceSpec::default()
    }
}

/// The whole lines the scene's clips say, in scene seconds (service-look-clips.mjs sceneLines):
/// each enabled video or audio layer's saved transcript lines it plays from start to end, at the
/// times the scene plays them (a slowed or sped layer through its time map), earliest first.
fn scene_lines(
    svc: &AgentService,
    doc: &Document,
    brief: Option<&Value>,
    scene: &Scene,
    codes: &kino_store::AgentCodes,
) -> Vec<ClipLineSpec> {
    heard_scene_lines(svc, doc, brief, scene, codes)
        .into_iter()
        .map(|(line, _)| line)
        .collect()
}

/// scene_lines, each with whether it is heard: its layer's volume is above 0 or an animation
/// turns the volume (sceneLines' heard).
pub(crate) fn heard_scene_lines(
    svc: &AgentService,
    doc: &Document,
    brief: Option<&Value>,
    scene: &Scene,
    codes: &kino_store::AgentCodes,
) -> Vec<(ClipLineSpec, bool)> {
    use kino_anim::playback::{
        is_remapped, media_playback_range, media_scene_time, media_sound_time,
    };
    let mut found = Vec::new();
    for layer in &scene.layers {
        let sound = matches!(layer.layer_type, LayerType::Video | LayerType::Audio);
        if !sound || layer.src.is_empty() || !kino_audio_plan::common::layer_enabled(layer) {
            continue;
        }
        let lines = crate::deck_notes::saved_lines_of(svc, doc, brief, &layer.src);
        if lines.is_empty() {
            continue;
        }
        let Some(range) = media_playback_range(layer, scene.duration) else {
            continue;
        };
        let slowed = is_remapped(layer);
        let ends = if slowed {
            (range.offset, media_sound_time(layer, range.end))
        } else {
            (range.offset, range.offset + range.duration)
        };
        let plays = (ends.0.min(ends.1), ends.0.max(ends.1));
        let at = |file: f64, step: fn(f64) -> f64| -> Option<f64> {
            let scene_time = if slowed {
                media_scene_time(layer, file)?
            } else {
                range.start + file - range.offset
            };
            let time = step(scene_time * 100.0) / 100.0;
            time.is_finite().then_some(time)
        };
        let name = crate::refs::ref_name(&layer.id, codes);
        let heard = layer.volume > 0.0
            || layer.animations.iter().any(|animation| match animation {
                kino_schema::Animation::In(a)
                | kino_schema::Animation::Out(a)
                | kino_schema::Animation::Custom(a) => a.to.contains_key("volume"),
                kino_schema::Animation::Effect(a) => a.to.contains_key("volume"),
                _ => false,
            });
        for line in lines {
            if line.start < plays.0 - 1e-6 || line.end > plays.1 + 1e-6 {
                continue;
            }
            let (Some(a), Some(b)) = (at(line.start, f64::floor), at(line.end, f64::ceil)) else {
                continue;
            };
            found.push((
                ClipLineSpec {
                    layer: name.clone(),
                    text: line.text,
                    from: a.min(b),
                    to: a.max(b),
                    slowed,
                },
                heard,
            ));
        }
    }
    found.sort_by(|a, b| a.0.from.total_cmp(&b.0.from));
    found
}

/// The longest shown scene: not a component, not a copy of another scene for another format.
pub fn video_scene(doc: &Document) -> Option<&Scene> {
    doc.scenes
        .iter()
        .filter(|scene| {
            !scene.is_component
                && !scene
                    .variant
                    .as_ref()
                    .is_some_and(|variant| variant.of != scene.id)
        })
        .fold(None, |longest: Option<&Scene>, scene| match longest {
            Some(best) if best.duration >= scene.duration => Some(best),
            _ => Some(scene),
        })
}

/// Sizes, names, shots and holds of the media the document draws. Each record is read once.
fn add_media_facts(svc: &AgentService, doc: &Document, facts: &mut CheckFacts) {
    let mut records: HashMap<String, Option<kino_store::MediaRecord>> = HashMap::new();
    let mut seen_src: HashSet<&str> = HashSet::new();
    for scene in &doc.scenes {
        for layer in &scene.layers {
            let is_media = matches!(
                layer.layer_type,
                LayerType::Image | LayerType::Video | LayerType::Audio
            );
            if !is_media || layer.src.is_empty() || !seen_src.insert(layer.src.as_str()) {
                continue;
            }
            let Some(parsed) = parse_media_source(&layer.src) else {
                continue;
            };
            let record = records
                .entry(parsed.id.clone())
                .or_insert_with(|| svc.media().read_record(&parsed.id).ok().flatten());
            let Some(record) = record else {
                continue;
            };
            let src = layer.src.clone();
            if let Some(name) = &record.name {
                facts.media_names.insert(src.clone(), name.clone());
            }
            let number = |key: &str| record.extra.get(key).and_then(Value::as_f64);
            if let (Some(width), Some(height)) = (number("width"), number("height"))
                && width > 0.0
                && height > 0.0
            {
                let is_video = layer.layer_type == LayerType::Video;
                let is_screenshot =
                    is_video && record.extra.get("recording").is_some_and(Value::is_object);
                facts.media_sizes.insert(
                    src.clone(),
                    MediaSize {
                        width,
                        height,
                        is_screenshot,
                    },
                );
            }
            if layer.layer_type == LayerType::Video {
                add_footage_facts(&src, &record.extra, facts);
            }
        }
    }
}

/// The shots and the held-frame pattern the importer measured for a video (kept in its record).
fn add_footage_facts(src: &str, extra: &BTreeMap<String, Value>, facts: &mut CheckFacts) {
    if let Some(shots) = extra
        .get("shots")
        .and_then(|v| serde_json::from_value::<Vec<DetectedShot>>(v.clone()).ok())
        && !shots.is_empty()
    {
        facts.source_shots.insert(
            src.to_string(),
            shots
                .iter()
                .map(|shot| SourceShotSpan {
                    start: shot.start,
                    end: shot.end,
                    edge_flash: false,
                })
                .collect(),
        );
    }
    if let Some(holds) = extra.get("holds") {
        let fps = holds.get("fps").and_then(Value::as_f64);
        if let (Some(fps), Ok(pattern)) =
            (fps, serde_json::from_value::<HoldPattern>(holds.clone()))
        {
            facts.media_holds.insert(
                src.to_string(),
                MediaHolds {
                    frames: pattern.frames as u32,
                    fps,
                    repeated: pattern.repeated,
                },
            );
        }
    }
}

/// What the person asked for in their own words: the brief lines they said (by "you") and their
/// notes that are still open. Returns the brief asks and the note texts.
fn asked_items(brief: &BriefState, state: &AgentState) -> (Vec<AskItem>, Vec<String>) {
    let asks = ASKED_FIELDS
        .iter()
        .filter_map(|name| {
            let line = brief.fields.get(*name)?;
            if line.by != "you" {
                return None;
            }
            let text = line
                .quote
                .clone()
                .filter(|q| !q.is_empty())
                .unwrap_or_else(|| line.text.clone());
            Some(AskItem {
                field: (*name).to_string(),
                text,
                by: Some("you".to_string()),
            })
        })
        .collect();
    let notes = state
        .notes
        .iter()
        .filter(|note| note.get("from").and_then(Value::as_str) == Some("you"))
        .filter(|note| {
            !matches!(
                note.get("status").and_then(Value::as_str),
                Some("dismissed" | "rejected" | "deleted")
            )
        })
        .filter_map(|note| note.get("text").and_then(Value::as_str))
        .filter(|text| !text.trim().is_empty())
        .map(str::to_string)
        .collect();
    (asks, notes)
}

/// Every brand font family, then the loaded families the brief names (not after a "no").
fn brand_fonts_of(
    svc: &AgentService,
    doc: &Document,
    brief: &BriefState,
    fonts: Option<&FontRegistry>,
) -> Vec<String> {
    let mut families: Vec<String> = doc
        .brands
        .iter()
        .flatten()
        .flat_map(|brand| brand.fonts.iter().flatten())
        .map(|font| font.family.clone())
        .collect();
    let said = brief
        .fields
        .iter()
        .filter(|(name, _)| name.as_str() != "never")
        .map(|(_, line)| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if !said.trim().is_empty() {
        let own;
        let fonts = match fonts {
            Some(fonts) => fonts,
            None => {
                let mut registry = FontRegistry::with_bundled();
                StageMedia::new(svc.media()).register_fonts(&mut registry, doc);
                own = registry;
                &own
            }
        };
        let mut loaded: Vec<String> = fonts.entries().into_iter().map(|e| e.family).collect();
        loaded.sort_by_key(|family| std::cmp::Reverse(family.len()));
        loaded.dedup();
        families.extend(loaded.into_iter().filter(|f| names_family(&said, f)));
    }
    let mut seen = HashSet::new();
    families.retain(|family| seen.insert(family.to_lowercase()));
    families
}

/// True when `text` names `family` somewhere that does not follow a no, not, never or avoid in
/// its clause ("use Anton, not Mono" names Anton).
fn names_family(text: &str, family: &str) -> bool {
    let lower = text.to_lowercase();
    let family = family.to_lowercase();
    if family.is_empty() {
        return false;
    }
    let mut from = 0;
    while let Some(found) = lower[from..].find(&family) {
        let start = from + found;
        let end = start + family.len();
        from = end.max(start + 1);
        let before_ok = lower[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_lowercase());
        let after_ok = lower[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_lowercase());
        if !(before_ok && after_ok) {
            continue;
        }
        let clause = lower[..start]
            .rsplit(['.', '!', '?', ';', ',', '\n'])
            .next()
            .unwrap_or("");
        let negated = clause
            .split(|c: char| !(c.is_alphanumeric() || c == '\''))
            .any(|word| NEGATIONS.contains(&word));
        if !negated {
            return true;
        }
    }
    false
}

/// The style spec in the brief, made into what the style rules read (`engine/styleSpec.js`).
pub fn style_context(spec: &Value) -> Option<StyleContext> {
    let spec = spec.as_object()?;
    let strings = |key: &str| -> Vec<String> {
        spec.get(key)
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    let unique = |list: Vec<String>| -> Vec<String> {
        let mut seen = HashSet::new();
        list.into_iter()
            .filter(|s| seen.insert(s.clone()))
            .collect()
    };
    let moves: Vec<String> = spec
        .get("moves")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|m| m.get("tag").and_then(Value::as_str))
                .filter(|tag| !tag.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let wants = unique([strings("wants"), moves.clone()].concat());
    let avoids = unique(strings("avoids"));
    let by = spec.get("by").and_then(Value::as_str);
    let quote = spec
        .get("quote")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|q| !q.is_empty());
    let yours = by == Some("you") && quote.is_some();
    let source_of = |field: &str| -> String {
        spec.get("sources")
            .and_then(|s| s.get(field))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or(by)
            .unwrap_or("guessed")
            .to_string()
    };
    let theirs = |field: &str| yours && source_of(field) == "you";

    let lines: Vec<&Value> = spec
        .get("lines")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter(|line| line_has_reference(line))
                .collect()
        })
        .unwrap_or_default();
    let mut from_references: HashSet<String> = HashSet::new();
    for line in &lines {
        if let Some(tags) = line.get("tags").and_then(Value::as_array) {
            from_references.extend(tags.iter().filter_map(Value::as_str).map(str::to_string));
        }
        let text = line.get("text").and_then(Value::as_str).unwrap_or("");
        from_references.extend(tags_in(text));
    }
    let spec_wants = strings("wants");
    let backed: Vec<String> = wants
        .iter()
        .filter(|tag| {
            (theirs("wants") && spec_wants.contains(tag))
                || (theirs("moves") && moves.contains(tag))
                || from_references.contains(*tag)
        })
        .cloned()
        .collect();
    let guessed: Vec<String> = wants
        .iter()
        .filter(|t| !backed.contains(t))
        .cloned()
        .collect();

    let fonts_object = spec.get("fonts").filter(|f| f.is_object());
    let text_of = |key: &str| {
        spec.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let list_of = |key: &str| -> Value {
        spec.get(key)
            .filter(|v| v.is_array())
            .cloned()
            .unwrap_or_else(|| json!([]))
    };
    let mut out = Map::new();
    out.insert("wants".into(), json!(wants));
    out.insert("backed".into(), json!(backed));
    out.insert("guessed".into(), json!(guessed));
    out.insert("avoids".into(), json!(avoids));
    out.insert("avoidsByYou".into(), json!(theirs("avoids")));
    out.insert(
        "avoidsQuote".into(),
        if theirs("avoids") {
            json!(quote)
        } else {
            Value::Null
        },
    );
    out.insert("moves".into(), json!(moves));
    out.insert(
        "fonts".into(),
        fonts_object.cloned().unwrap_or_else(|| json!({})),
    );
    out.insert(
        "fontsBacked".into(),
        json!(theirs("fonts") && fonts_object.is_some()),
    );
    out.insert("referenceLines".into(), json!(lines));
    out.insert("type".into(), json!(text_of("type")));
    out.insert(
        "quote".into(),
        if yours { json!(quote) } else { Value::Null },
    );
    out.insert("idea".into(), json!(text_of("idea")));
    out.insert("spine".into(), list_of("spine"));
    out.insert("signatures".into(), list_of("signatures"));
    out.insert("signatureRanges".into(), json!(signature_ranges(spec)));
    out.insert(
        "moments".into(),
        json!(
            spec.get("moments")
                .and_then(Value::as_array)
                .map(|list| list
                    .iter()
                    .filter(|m| m
                        .get("tag")
                        .and_then(Value::as_str)
                        .is_some_and(|t| !t.is_empty()))
                    .collect::<Vec<_>>())
                .unwrap_or_default()
        ),
    );
    out.insert("rejected".into(), json!(strings("rejected")));
    out.insert(
        "accent".into(),
        spec.get("accent")
            .filter(|a| a.is_object())
            .cloned()
            .unwrap_or(Value::Null),
    );
    out.insert(
        "logo".into(),
        spec.get("logo")
            .filter(|a| a.is_object())
            .cloned()
            .unwrap_or(Value::Null),
    );
    serde_json::from_value(Value::Object(out)).ok()
}

/// A line that points at a moment of a saved reference: it has a `ref` and a finite `at`.
fn line_has_reference(line: &Value) -> bool {
    line.get("ref")
        .and_then(Value::as_str)
        .is_some_and(|r| !r.is_empty())
        && line
            .get("at")
            .and_then(Value::as_f64)
            .is_some_and(f64::is_finite)
}

/// The technique tags a line of text names.
fn tags_in(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let in_word = |c: char| c.is_ascii_lowercase() || c == '-';
    TECHNIQUES
        .iter()
        .filter(|technique| {
            lower.match_indices(technique.tag).any(|(start, found)| {
                let before = lower[..start].chars().next_back();
                let after = lower[start + found.len()..].chars().next();
                !before.is_some_and(in_word) && !after.is_some_and(in_word)
            })
        })
        .map(|technique| technique.tag.to_string())
        .collect()
}

/// One range per spine beat with role "signature", and one per `signatures[].at`, no duplicates.
fn signature_ranges(spec: &Map<String, Value>) -> Vec<Value> {
    let range_of = |pair: Option<&Value>| -> Option<(f64, f64)> {
        let pair = pair?.as_array()?;
        let [from, to] = pair.as_slice() else {
            return None;
        };
        let (from, to) = (from.as_f64()?, to.as_f64()?);
        (from.is_finite() && to.is_finite() && to > from).then_some((from, to))
    };
    let signatures: Vec<&Value> = spec
        .get("signatures")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter(|s| s.is_object()).collect())
        .unwrap_or_default();
    let mut ranges: Vec<(f64, f64, Option<Value>)> = Vec::new();
    let mut add = |from: f64, to: f64, signature: Option<Value>| {
        if !ranges.iter().any(|(f, t, _)| *f == from && *t == to) {
            ranges.push((from, to, signature));
        }
    };
    if let Some(spine) = spec.get("spine").and_then(Value::as_array) {
        for (index, beat) in spine.iter().enumerate() {
            if beat.get("role").and_then(Value::as_str) != Some("signature") {
                continue;
            }
            let from = beat.get("from").and_then(Value::as_f64);
            let to = beat.get("to").and_then(Value::as_f64);
            if let (Some(from), Some(to)) = (from, to)
                && from.is_finite()
                && to.is_finite()
                && to > from
            {
                let signature = signatures
                    .iter()
                    .find(|s| s.get("beat").and_then(Value::as_u64) == Some(index as u64))
                    .map(|s| (*s).clone());
                add(from, to, signature);
            }
        }
    }
    for signature in &signatures {
        if let Some((from, to)) = range_of(signature.get("at")) {
            add(from, to, Some((*signature).clone()));
        }
    }
    ranges
        .into_iter()
        .map(|(from, to, signature)| json!({ "from": from, "to": to, "signature": signature }))
        .collect()
}

/// A stored house memory record as the check rules read it (a record that does not parse is skipped).
fn house_entry(record: &HouseMemoryRecord) -> Option<HouseMemoryEntry> {
    let moments: Vec<HouseMoment> = record
        .moments
        .iter()
        .filter_map(|m| serde_json::from_value(m.clone()).ok())
        .collect();
    Some(HouseMemoryEntry {
        project_id: record.project_id.clone(),
        name: record.name.clone(),
        rev: u32::try_from(record.rev).unwrap_or(u32::MAX),
        saved_at: Some(record.saved_at.clone()),
        sig_version: record.sig_version,
        struct_version: record.struct_version.unwrap_or(0),
        type_version: record.type_version.unwrap_or(0),
        moments,
        structure: record
            .structure
            .as_ref()
            .and_then(|v| serde_json::from_value(v.clone()).ok()),
        r#type: record
            .type_sig
            .as_ref()
            .and_then(|v| serde_json::from_value(v.clone()).ok()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_brief_length_belongs_to_the_video_scene_only() {
        let facts = CheckFacts {
            video_scene: Some("main".to_string()),
            length: Some(LengthSpec {
                seconds: 10.0,
                tolerance: 1.0,
                video: 4.0,
            }),
            ..CheckFacts::default()
        };
        let mut ctx = CheckContext::default();
        facts.apply(&mut ctx, "main");
        assert!(ctx.length.is_some());
        facts.apply(&mut ctx, "badge");
        assert!(ctx.length.is_none());
    }

    #[test]
    fn a_font_after_a_no_is_not_named() {
        assert!(names_family("captions in Anton, not Mono", "Anton"));
        assert!(!names_family("no Space Mono please", "Space Mono"));
        assert!(!names_family("use Mono", "Anton"));
        assert!(!names_family("Antonio is fine", "Anton"));
    }

    #[test]
    fn a_style_spec_becomes_backed_and_guessed_wants() {
        let spec = json!({
            "by": "you",
            "quote": "fast and punchy",
            "sources": { "wants": "you", "moves": "guessed", "avoids": "guessed" },
            "wants": ["hard-cut"],
            "moves": [{ "tag": "whip-pan", "where": "intro" }],
            "avoids": ["glow", "glow"],
            "spine": [{ "role": "signature", "from": 1.0, "to": 2.0 }],
            "signatures": [{ "what": "logo", "at": [3.0, 4.0] }],
        });
        let style = style_context(&spec).expect("style");
        assert_eq!(style.wants, vec!["hard-cut", "whip-pan"]);
        assert_eq!(style.backed, vec!["hard-cut"]);
        assert_eq!(style.guessed, vec!["whip-pan"]);
        assert_eq!(style.avoids, vec!["glow"]);
        assert!(!style.avoids_by_you);
        assert_eq!(style.quote.as_deref(), Some("fast and punchy"));
        assert_eq!(style.signature_ranges.len(), 2);
    }
}
