//! The facts the `check` rules need besides the document itself: how big each media file is,
//! where its shots cut, what the brief asks for, which fonts the brand uses, what other projects
//! looked like (house memory).
//!
//! [`gather`] reads them once per call from what the native app already stores (media records,
//! the agent state, the document, house memory, kept audio/transcript sidecars). It never runs a
//! new analysis and never writes. The project's saved references count when their record was
//! measured (a scanned file), as the original counts only fingerprinted ones; their labeled
//! moments (`library inspire seen`) feed the type rules. A fact with no saved sidecar or media
//! record (for instance a clip not yet transcribed or scanned for people) is left out, so the
//! rules that need it stay quiet instead of guessing.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use kino_quality::{
    AskItem, BurnedTextData, BurnedWordFrame, BurnedWordLine, CheckContext, ClipDamage,
    ClipLineSpec, DeckSpec, HouseMemoryEntry, HouseMoment, LengthSpec, MediaHolds, MediaSize,
    ReferenceFingerprint, ReferenceHeard, ReferenceSpec, SavedLineSpec, SeenRefMoment,
    SongBandHits, SoundFile, SourceShotSpan, StyleContext, TECHNIQUES,
};
use kino_render_gpu::shot_detect::{DetectedShot, HoldPattern};
use kino_schema::{BoardShot, Document, LayerType, Scene};
use kino_store::{AgentState, HouseMemoryRecord, parse_media_source};
use kino_text::FontRegistry;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::brief::{BriefState, load_brief};
use crate::ref_purpose::{Purpose, has_footage};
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

/// Plain scalar similarity summary computed in Layer 4 (`kino-agent`) against the last 15-20
/// `HouseMemory` projects using live SigLIP cosine similarity and 6-axis DNA distance.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HouseSimilarityFacts {
    pub compared_projects: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_visual_cosine: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closest_visual_project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_dna_distance: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closest_dna_project: Option<String>,
    pub visual_sameness_high: bool,
    pub dna_cluster_close: bool,
}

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
    pub cutouts: BTreeMap<String, String>,
    pub media_holds: BTreeMap<String, MediaHolds>,
    /// The file seconds at which each clip's own light or red turns often.
    pub clip_flicker: BTreeMap<String, Vec<f64>>,
    pub media_damage: BTreeMap<String, ClipDamage>,
    pub burned_text: BTreeMap<String, BurnedTextData>,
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
    /// The GPU programs recent videos used (program_prints.rs). Not serialized: it follows from the
    /// document and `house`, which count already.
    #[serde(skip)]
    pub seen_programs: Vec<kino_quality::SeenProgram>,
    /// What each scene's heard layers say and how loud they are (heard_speech.rs): filled by the
    /// check call only. Not serialized: its stamp counts in the fingerprint.
    #[serde(skip)]
    pub speech: BTreeMap<String, Vec<kino_quality::SpeechEntry>>,
    /// The clips an older kino imported, so nobody knows yet where they flash (`library_media::scanned_facts`).
    #[serde(skip)]
    pub old_clips: Vec<kino_store::MediaRecord>,
    /// Saved band onset hits (`<file>.bands`) per scene and music layer id (`music_follow`).
    #[serde(skip)]
    pub song_bands: BTreeMap<String, BTreeMap<String, SongBandHits>>,
    /// Saved spoken lines per scene for all enabled clips (heard or muted, `speech_unplayed`).
    #[serde(skip)]
    pub saved_lines: BTreeMap<String, Vec<SavedLineSpec>>,
    /// Draws script layers where nothing else moves (script_frames.rs), for `held_static`.
    #[serde(skip)]
    pub(crate) script_pictures: Option<std::sync::Arc<crate::script_frames::CheckScriptPictures>>,
    /// Reads flow on frames kino draws for reference_drift's motion rows: only when a saved
    /// reference has its motion measured.
    #[serde(skip)]
    pub(crate) flow_reader: Option<std::sync::Arc<crate::ref_text::HelperFlow>>,
    /// The measured songs the scenes play, by `src` (`song_join_defect`, `mid_vocal_chop`).
    pub music_maps: BTreeMap<String, kino_audio_plan::MusicMap>,
    /// Where each sound file came from, by `src` (`uncredited_synth_sfx`).
    pub sound_files: BTreeMap<String, SoundFile>,
    /// Live scalar visual-sameness (SigLIP cosine) and 6-axis DNA distance against recent house projects.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub house_similarity: Option<HouseSimilarityFacts>,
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
        crate::heard_speech::stamp_bands(&self.song_bands, &mut hasher);
        for (scene, lines) in &self.saved_lines {
            scene.hash(&mut hasher);
            for line in lines {
                (
                    &line.layer_id,
                    &line.text,
                    line.from.to_bits(),
                    line.to.to_bits(),
                    line.slowed,
                    line.partial,
                )
                    .hash(&mut hasher);
            }
        }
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
        ctx.cutouts = self.cutouts.clone().into_iter().collect();
        ctx.media_holds = self.media_holds.clone().into_iter().collect();
        ctx.clip_flicker = self.clip_flicker.clone().into_iter().collect();
        ctx.media_damage = self.media_damage.clone().into_iter().collect();
        ctx.burned_text = self.burned_text.clone().into_iter().collect();
        ctx.source_shots = self.source_shots.clone().into_iter().collect();
        ctx.house = crate::direction_lock::sort_house_newest_first(&self.house)
            .into_iter()
            .take(crate::render::RECENT_HOUSE_RECALL_WINDOW)
            .filter_map(house_entry)
            .collect();
        ctx.seen_programs = self
            .seen_programs
            .iter()
            .filter(|seen| seen.scene_id == scene_id)
            .cloned()
            .collect();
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
        ctx.song_bands = self
            .song_bands
            .get(scene_id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        ctx.music_maps = self.music_maps.clone().into_iter().collect();
        ctx.sound_files = self.sound_files.clone().into_iter().collect();
        ctx.saved_lines = self.saved_lines.get(scene_id).cloned().unwrap_or_default();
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
/// `state`, the board, and the other projects' house memory (with live SigLIP + 6-axis recall).
pub fn gather(
    svc: &AgentService,
    project_id: &str,
    doc: &Document,
    state: &AgentState,
    fonts: Option<&FontRegistry>,
) -> CheckFacts {
    gather_inner(svc, project_id, doc, state, fonts, true)
}

/// Lightweight read for `status` hot path: identical to [`gather`] except it NEVER reads
/// `HouseMemory`, keeping `status` strictly O(1) independent of rendered project history.
pub fn gather_light(
    svc: &AgentService,
    project_id: &str,
    doc: &Document,
    state: &AgentState,
    fonts: Option<&FontRegistry>,
) -> CheckFacts {
    gather_inner(svc, project_id, doc, state, fonts, false)
}

fn gather_inner(
    svc: &AgentService,
    project_id: &str,
    doc: &Document,
    state: &AgentState,
    fonts: Option<&FontRegistry>,
    include_house: bool,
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
    // loudness curves, band hits and song shapes only (never measuring), so status, look and
    // review judge the sound rules as check does.
    let scenes: Vec<&Scene> = doc.scenes.iter().collect();
    facts.speech = crate::heard_speech::scene_speech(svc, doc, state.brief.as_ref(), &scenes);
    facts.song_bands = crate::heard_speech::scene_song_bands(svc, &scenes, &facts.speech);
    facts.music_maps = music_maps(svc, &scenes);
    let codes = crate::refs::assign_codes(&state.codes, doc, &BTreeMap::new());
    facts.saved_lines = all_saved_lines(svc, doc, state.brief.as_ref(), &scenes, &codes);
    // One small record file per saved reference; an unmeasured one (a link this app did not
    // download, a file that did not scan) is not counted.
    let data_dir = &svc.config().data_dir;
    let saved = crate::references::saved_refs(state);
    facts.seen_refs = seen_refs(&saved);
    let footage = has_footage(doc);
    for id in saved.saved {
        let Some(record) =
            crate::references::read_record(data_dir, &id).filter(|record| record.duration > 0.0)
        else {
            continue;
        };
        let purpose = Purpose::saved(state, &id, footage);
        facts.range_refs.push(purpose.only(range_ref(&id, record)));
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
        facts.clip_lines = scene_lines(svc, doc, state.brief.as_ref(), scene, &codes);
    }
    if include_house {
        facts.house = svc.house().others(project_id, Some(&doc.name));
        facts.seen_programs = crate::program_prints::seen_programs(doc, &facts.house, None);
        if !facts.house.is_empty()
            && let Some(scene_id) = facts
                .video_scene
                .as_deref()
                .or_else(|| doc.scenes.first().map(|s| s.id.as_str()))
        {
            let cached = latest_cached_perception(data_dir, project_id, scene_id);
            let rev = cached.as_ref().map_or(0, |c| c.rev);
            let mean_vec = cached.and_then(|c| c.mean_vector_b64);
            let probe =
                crate::render::build_probe_house_record(doc, scene_id, rev, Some(state), mean_vec);
            let scalars = crate::render::compute_house_recall_scalars(
                &probe,
                &facts.house,
                crate::render::RECENT_HOUSE_RECALL_WINDOW,
            );
            if scalars.compared_projects > 0 {
                facts.house_similarity = Some(HouseSimilarityFacts {
                    compared_projects: scalars.compared_projects,
                    max_visual_cosine: scalars.max_visual_cosine,
                    closest_visual_project: scalars.closest_visual_project,
                    min_dna_distance: scalars.min_dna_distance,
                    closest_dna_project: scalars.closest_dna_project,
                    visual_sameness_high: scalars.max_visual_cosine.is_some_and(|c| c >= 0.85),
                    dna_cluster_close: scalars.min_dna_distance.is_some_and(|d| d <= 0.18),
                });
            }
        }
    }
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

/// Saved references with labeled moments, in save order (including unmeasured ones with `seen` labels).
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

/// The whole lines the scene's clips say, in scene seconds:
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

/// Saved spoken lines for every enabled video/audio layer in `scenes` (heard or muted, for
/// `speech_unplayed`). Reads each unique media file's saved transcript at most once; never
/// transcribes.
fn all_saved_lines(
    svc: &AgentService,
    doc: &Document,
    brief: Option<&Value>,
    scenes: &[&Scene],
    codes: &kino_store::AgentCodes,
) -> BTreeMap<String, Vec<SavedLineSpec>> {
    use kino_anim::playback::{
        is_remapped, media_playback_range, media_scene_time, media_sound_time,
    };
    let mut by_src: HashMap<&str, Vec<kino_audio_plan::speech::ClipLine>> = HashMap::new();
    let mut out = BTreeMap::new();
    for scene in scenes {
        let mut found = Vec::new();
        for layer in &scene.layers {
            let sound = matches!(layer.layer_type, LayerType::Video | LayerType::Audio);
            if !sound || layer.src.is_empty() || !kino_audio_plan::common::layer_enabled(layer) {
                continue;
            }
            let lines = by_src
                .entry(layer.src.as_str())
                .or_insert_with(|| crate::deck_notes::saved_lines_of(svc, doc, brief, &layer.src));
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
            for line in lines.iter() {
                let whole = line.start >= plays.0 - 1e-6 && line.end <= plays.1 + 1e-6;
                let clip_start = line.start.max(plays.0);
                let clip_end = line.end.min(plays.1);
                let part = !whole && (clip_end - clip_start) >= 0.3;
                if !whole && !part {
                    continue;
                }
                let (Some(a), Some(b)) = (if whole {
                    (at(line.start, f64::floor), at(line.end, f64::ceil))
                } else {
                    (at(clip_start, f64::ceil), at(clip_end, f64::floor))
                }) else {
                    continue;
                };
                found.push(SavedLineSpec {
                    layer_id: layer.id.clone(),
                    layer: name.clone(),
                    text: line.text.clone(),
                    from: a.min(b),
                    to: a.max(b),
                    slowed,
                    partial: part,
                });
            }
        }
        if !found.is_empty() {
            found.sort_by(|a, b| a.from.total_cmp(&b.from));
            out.insert(scene.id.clone(), found);
        }
    }
    out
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

/// The songs `scenes` play that are measured already, by `src`; never decodes.
pub(crate) fn music_maps(
    svc: &AgentService,
    scenes: &[&Scene],
) -> BTreeMap<String, kino_audio_plan::MusicMap> {
    (scenes.iter())
        .flat_map(|scene| crate::music_maps::music_maps_for(svc, scene))
        .map(|(src, map)| (src, (*map).clone()))
        .collect()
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
            if layer.layer_type == LayerType::Audio {
                let extra = &record.extra;
                let path = extra.get("originalPath").or_else(|| extra.get("path"));
                let file = SoundFile {
                    credited: extra.contains_key("credit") || extra.contains_key("source"),
                    path: path.and_then(Value::as_str).unwrap_or_default().to_string(),
                };
                facts.sound_files.insert(src.clone(), file);
            }
            // Of the files kino makes from another one, only a cut-out is see-through.
            let see_through = matches!(record.mime.as_deref(), Some("video/webm" | "image/png"));
            if let Some(from) = (record.extra.get(crate::media_import::MADE_FROM))
                .and_then(Value::as_str)
                .filter(|_| see_through)
            {
                facts
                    .cutouts
                    .insert(src.clone(), format!("/api/media/{from}"));
            }
            let is_video = layer.layer_type == LayerType::Video;
            let is_screenshot =
                is_video && record.extra.get("recording").is_some_and(Value::is_object);
            let number = |key: &str| record.extra.get(key).and_then(Value::as_f64);
            if let (Some(width), Some(height)) = (number("width"), number("height"))
                && width > 0.0
                && height > 0.0
            {
                facts.media_sizes.insert(
                    src.clone(),
                    MediaSize {
                        width,
                        height,
                        is_screenshot,
                    },
                );
            }
            if is_video && crate::library_media::needs_scan(record) {
                facts.old_clips.push(record.clone());
            }
            if is_video {
                add_footage_facts(
                    &src,
                    &record.extra,
                    is_screenshot,
                    record.name.as_deref(),
                    facts,
                );
            }
        }
    }
}

/// True when a file name identifies a screen recording.
fn is_screen_name(name: Option<&str>) -> bool {
    let Some(name) = name else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    if lower.contains("screen")
        || lower.contains("recording")
        || lower.contains("capture")
        || lower.contains("screencast")
    {
        return true;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == "rec")
}

/// True for a word that looks like real text rather than footage stroke texture.
fn word_shaped(word: &str) -> bool {
    let core = word.trim_matches(|c: char| !c.is_alphanumeric());
    if core.is_empty() {
        return false;
    }
    let has_letter = core.chars().any(char::is_alphabetic);
    let has_digit = core.chars().any(char::is_numeric);
    if !has_letter && has_digit {
        let valid_num = core
            .chars()
            .all(|c| c.is_numeric() || matches!(c, '.' | ',' | ':' | '/' | '\'' | '"' | '-'));
        if !valid_num {
            return false;
        }
        let digits = core.chars().filter(|c| c.is_numeric()).count();
        let non_stroke = core
            .chars()
            .any(|c| matches!(c, '0' | '2' | '3' | '5' | '6' | '8' | '9'));
        return digits >= 2 && non_stroke;
    }
    let joined_ok = core
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '\'' | '\u{2019}' | '-'));
    if !joined_ok {
        return false;
    }
    let letters: Vec<char> = core.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() < 3 {
        return false;
    }
    let all_latin = letters
        .iter()
        .all(|c| c.is_ascii_alphabetic() || matches!(*c as u32, 0x00C0..=0x024F));
    let has_vowel = core.chars().any(|c| {
        matches!(
            c.to_ascii_lowercase(),
            'a' | 'e'
                | 'i'
                | 'o'
                | 'u'
                | 'à'
                | 'á'
                | 'â'
                | 'ã'
                | 'ä'
                | 'å'
                | 'æ'
                | 'è'
                | 'é'
                | 'ê'
                | 'ë'
                | 'ì'
                | 'í'
                | 'î'
                | 'ï'
                | 'ò'
                | 'ó'
                | 'ô'
                | 'õ'
                | 'ö'
                | 'ø'
                | 'ù'
                | 'ú'
                | 'û'
                | 'ü'
        )
    });
    if all_latin && !has_vowel {
        return false;
    }
    let thin = core
        .chars()
        .filter(|c| matches!(c, 'I' | 'l' | '1' | '|' | '!' | 'i' | 'j' | 'J'))
        .count();
    thin * 2 <= core.chars().count()
}

/// True when a burned-in subtitle line reads as words.
fn reads_as_words(text: &str) -> bool {
    text.split_whitespace().any(word_shaped)
}

fn parse_box4(value: &Value) -> Option<[f64; 4]> {
    let arr = value.as_array()?;
    if arr.len() != 4 {
        return None;
    }
    let mut out = [0.0; 4];
    for (slot, item) in out.iter_mut().zip(arr) {
        let v = item.as_f64()?;
        if !v.is_finite() {
            return None;
        }
        *slot = v;
    }
    Some(out)
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

/// The shots, holds, clip damage and burned-in text/marks kept on a video's media record.
fn add_footage_facts(
    src: &str,
    extra: &BTreeMap<String, Value>,
    is_screenshot: bool,
    name: Option<&str>,
    facts: &mut CheckFacts,
) {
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
    if let Some(flicker) = extra
        .get("flicker")
        .and_then(|v| serde_json::from_value::<Vec<f64>>(v.clone()).ok())
        .filter(|seconds| !seconds.is_empty())
    {
        facts.clip_flicker.insert(src.to_string(), flicker);
    }
    if let Some(damage) = extra
        .get("damage")
        .and_then(|v| serde_json::from_value::<ClipDamage>(v.clone()).ok())
        .filter(|d| d.errors > 0)
    {
        facts.media_damage.insert(src.to_string(), damage);
    }
    let is_screen = is_screenshot || is_screen_name(name);
    let mut bt = BurnedTextData::default();
    if !is_screen {
        if let Some(marks) = extra
            .get("footage")
            .and_then(|f| f.get("marks"))
            .and_then(Value::as_array)
        {
            for mark in marks {
                if let Some(b) = mark.get("box").and_then(parse_box4)
                    && !bt.marks.contains(&b)
                {
                    bt.marks.push(b);
                }
            }
        }
        if let Some(burned) = extra.get("burnedText") {
            if let Some(marks) = burned.get("marks").and_then(Value::as_array) {
                for mark in marks {
                    let b = mark
                        .get("box")
                        .and_then(parse_box4)
                        .or_else(|| parse_box4(mark));
                    if let Some(b) = b
                        && !bt.marks.contains(&b)
                    {
                        bt.marks.push(b);
                    }
                }
            }
            if let Some(subs) = burned.get("subtitles").and_then(Value::as_array) {
                let step = burned
                    .get("step")
                    .and_then(Value::as_f64)
                    .filter(|s| s.is_finite() && *s > 0.0)
                    .unwrap_or(0.0);
                let reach = (step / 2.0).max(0.125);
                let mut ranges: Vec<[f64; 2]> = Vec::new();
                for sub in subs {
                    if let Some(words) = sub.get("words").and_then(Value::as_str)
                        && !reads_as_words(words)
                    {
                        continue;
                    }
                    let (Some(from), Some(to)) = (
                        sub.get("from")
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite()),
                        sub.get("to")
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite()),
                    ) else {
                        continue;
                    };
                    let span = [round3((from - reach).max(0.0)), round3(to + reach)];
                    if let Some(last) = ranges.last_mut()
                        && span[0] <= last[1]
                    {
                        last[1] = last[1].max(span[1]);
                    } else {
                        ranges.push(span);
                    }
                }
                bt.subtitle_ranges.extend(ranges);
            }
            if let Some(raw_ranges) = burned
                .get("subtitleRanges")
                .or_else(|| burned.get("subtitle_ranges"))
                .and_then(Value::as_array)
            {
                for pair in raw_ranges {
                    if let Some(arr) = pair.as_array()
                        && arr.len() == 2
                        && let (Some(a), Some(b)) = (arr[0].as_f64(), arr[1].as_f64())
                        && a.is_finite()
                        && b.is_finite()
                    {
                        bt.subtitle_ranges.push([a, b]);
                    }
                }
            }
        }
    }
    if let Some(burned) = extra.get("burnedText")
        && let Some(frames) = burned.get("words").and_then(Value::as_array)
    {
        bt.step = burned
            .get("step")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(0.25);
        let mut parsed_frames = Vec::with_capacity(frames.len());
        let mut has_any_lines = false;
        for frame in frames {
            let Some(t) = frame
                .get("t")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
            else {
                continue;
            };
            let mut parsed_lines = Vec::new();
            if let Some(lines) = frame.get("lines").and_then(Value::as_array) {
                for line in lines {
                    let Some(arr) = line.as_array() else {
                        continue;
                    };
                    let shaped = arr.get(5).and_then(Value::as_u64).unwrap_or(1);
                    if shaped == 0 && !is_screen {
                        continue;
                    }
                    let (Some(across), Some(down), Some(tall), Some(words)) = (
                        arr.first()
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite()),
                        arr.get(1).and_then(Value::as_f64).filter(|v| v.is_finite()),
                        arr.get(2)
                            .and_then(Value::as_f64)
                            .filter(|v| v.is_finite() && *v >= 0.0),
                        arr.get(3).and_then(Value::as_u64).filter(|&v| v > 0),
                    ) else {
                        continue;
                    };
                    let key = arr.get(4).and_then(Value::as_str).unwrap_or("").to_string();
                    let tick = arr
                        .get(6)
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    parsed_lines.push(BurnedWordLine {
                        across,
                        down,
                        tall,
                        words: words as usize,
                        key,
                        tick,
                    });
                }
            }
            if !parsed_lines.is_empty() {
                has_any_lines = true;
            }
            parsed_frames.push(BurnedWordFrame {
                t,
                lines: parsed_lines,
            });
        }
        if has_any_lines {
            parsed_frames.sort_by(|a, b| a.t.total_cmp(&b.t));
            bt.word_frames = parsed_frames;
        }
    }
    if !bt.marks.is_empty()
        || !bt.subtitle_ranges.is_empty()
        || !bt.word_frames.is_empty()
        || !bt.word_counts.is_empty()
    {
        facts.burned_text.insert(src.to_string(), bt);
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
        .filter_map(crate::note::Note::read)
        .filter(|note| note.is_from_person() && !note.is_dropped())
        .map(|note| note.text)
        .filter(|text| !text.trim().is_empty())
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

/// The style spec in the brief, made into what the style rules read.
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

// ---------------------------------------------------------------------------
// Tier-3 local perception runner + bounded (project_id, rev, scene_id) cache
// ---------------------------------------------------------------------------

const MAX_PERCEPTION_CACHE: usize = 32;
const PERCEPTION_DISK_MAX_FILES: usize = 32;
const PERCEPTION_DISK_MAX_BYTES: u64 = 4 * 1024 * 1024;
const PERCEPTION_MAX_LONG_EDGE: u32 = 640;
const PERCEPTION_VISUAL_VEC_MAX_CHARS: usize = 4096;

/// Cached Tier-3 local perception result for one `(project_id, rev, scene_id)`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CachedPerception {
    pub project_id: String,
    pub rev: u64,
    pub scene_id: String,
    pub facts: kino_quality::types::PerceptionFacts,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_vector_b64: Option<String>,
}

type PerceptionKey = (String, u64, String);

fn perception_lru() -> &'static std::sync::Mutex<lru::LruCache<PerceptionKey, CachedPerception>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<lru::LruCache<PerceptionKey, CachedPerception>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        std::sync::Mutex::new(lru::LruCache::new(
            std::num::NonZeroUsize::new(MAX_PERCEPTION_CACHE).expect("non-zero"),
        ))
    })
}

fn perception_job_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

fn perception_dir(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("cache").join("perception")
}

fn perception_file_name(project_id: &str, rev: u64, scene_id: &str) -> String {
    let clean = |s: &str| {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>()
    };
    let mut hasher = DefaultHasher::new();
    (project_id, rev, scene_id).hash(&mut hasher);
    let h = hasher.finish();
    format!(
        "{}-r{rev}-{}-{h:016x}.json",
        clean(project_id),
        clean(scene_id)
    )
}

fn prune_perception_disk(dir: &std::path::Path, keep_path: &std::path::Path) {
    prune_perception_disk_with_limits(
        dir,
        keep_path,
        PERCEPTION_DISK_MAX_FILES,
        PERCEPTION_DISK_MAX_BYTES,
    );
}

fn prune_perception_disk_with_limits(
    dir: &std::path::Path,
    keep_path: &std::path::Path,
    max_files: usize,
    max_bytes: u64,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::path::PathBuf, u64, std::time::SystemTime)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(meta) = entry.metadata()
            && meta.is_file()
        {
            files.push((
                path,
                meta.len(),
                meta.modified().unwrap_or(std::time::UNIX_EPOCH),
            ));
        }
    }
    files.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
    let mut total_bytes: u64 = files.iter().map(|(_, len, _)| *len).sum();
    let mut remaining = files.len();
    for (path, len, _) in files {
        if remaining <= max_files && total_bytes <= max_bytes {
            break;
        }
        if path == keep_path {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            total_bytes = total_bytes.saturating_sub(len);
            remaining = remaining.saturating_sub(1);
        }
    }
}

pub(crate) fn store_cached_perception(data_dir: &std::path::Path, mut entry: CachedPerception) {
    if entry
        .mean_vector_b64
        .as_deref()
        .is_some_and(|v| v.len() > PERCEPTION_VISUAL_VEC_MAX_CHARS)
    {
        entry.mean_vector_b64 = None;
        entry.facts.mean_vector_present = false;
    }
    let key = (entry.project_id.clone(), entry.rev, entry.scene_id.clone());
    let dir = perception_dir(data_dir);
    if let Ok(bytes) = serde_json::to_vec(&entry) {
        let target = dir.join(perception_file_name(
            &entry.project_id,
            entry.rev,
            &entry.scene_id,
        ));
        let mode = kino_store::atomic::FILE_MODE;
        if kino_store::atomic::write_atomic_fast(&target, &bytes, mode).is_ok() {
            prune_perception_disk(&dir, &target);
        }
    }
    if let Ok(mut cache) = perception_lru().lock() {
        cache.put(key, entry);
    }
}

/// Look up cached Tier-3 perception facts for `(project_id, rev, scene_id)` without running inference.
pub(crate) fn cached_perception(
    data_dir: &std::path::Path,
    project_id: &str,
    rev: u64,
    scene_id: &str,
) -> Option<CachedPerception> {
    let key = (project_id.to_string(), rev, scene_id.to_string());
    if let Ok(mut cache) = perception_lru().lock()
        && let Some(hit) = cache.get(&key)
    {
        return Some(hit.clone());
    }
    let path = perception_dir(data_dir).join(perception_file_name(project_id, rev, scene_id));
    let raw = std::fs::read(&path).ok()?;
    let parsed: CachedPerception = serde_json::from_slice(&raw).ok()?;
    if parsed.project_id != project_id || parsed.rev != rev || parsed.scene_id != scene_id {
        return None;
    }
    if let Ok(mut cache) = perception_lru().lock() {
        cache.put(key, parsed.clone());
    }
    Some(parsed)
}

/// Find the highest-revision cached perception entry for `(project_id, scene_id)` without running
/// new inference. Checks the in-memory LRU first, then falls back to the bounded disk directory.
pub(crate) fn latest_cached_perception(
    data_dir: &std::path::Path,
    project_id: &str,
    scene_id: &str,
) -> Option<CachedPerception> {
    if let Ok(cache) = perception_lru().lock() {
        let mut best: Option<&CachedPerception> = None;
        for ((pid, rev, sid), entry) in cache.iter() {
            if pid == project_id && sid == scene_id && best.is_none_or(|prev| *rev > prev.rev) {
                best = Some(entry);
            }
        }
        if let Some(hit) = best {
            return Some(hit.clone());
        }
    }
    let dir = perception_dir(data_dir);
    let entries = std::fs::read_dir(&dir).ok()?;
    let mut best: Option<CachedPerception> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = std::fs::read(&path) else {
            continue;
        };
        let Ok(parsed) = serde_json::from_slice::<CachedPerception>(&raw) else {
            continue;
        };
        if parsed.project_id == project_id
            && parsed.scene_id == scene_id
            && best.as_ref().is_none_or(|prev| parsed.rev > prev.rev)
        {
            best = Some(parsed);
        }
    }
    best
}

fn expected_layers_at(
    view: &kino_quality::CheckView,
    scene: &Scene,
    t: f64,
) -> (
    bool,
    Vec<kino_quality::types::ExpectedTextLayer>,
    Vec<kino_quality::types::ExpectedOverlayLayer>,
) {
    let vw = view.width.max(1.0);
    let vh = view.height.max(1.0);
    let frame_idx = (t * view.fps).round().max(0.0) as usize;
    let mut expected_text = Vec::new();
    let mut expected_overlays = Vec::new();
    let mut any_visible = false;

    for item in &view.items {
        let len = item.samples.opacity.len();
        if len == 0 {
            continue;
        }
        let idx = frame_idx.min(len - 1);
        let opacity = item.samples.opacity[idx];
        if opacity < 0.5 {
            continue;
        }
        let x0 = (item.samples.x0[idx] as f64 / vw).clamp(0.0, 1.0);
        let y0 = (item.samples.y0[idx] as f64 / vh).clamp(0.0, 1.0);
        let x1 = (item.samples.x1[idx] as f64 / vw).clamp(0.0, 1.0);
        let y1 = (item.samples.y1[idx] as f64 / vh).clamp(0.0, 1.0);
        let w = (x1 - x0).max(0.0);
        let h = (y1 - y0).max(0.0);
        if w <= 0.005 || h <= 0.005 {
            continue;
        }
        let bx = [x0, y0, w, h];
        let is_bg = item.scene_background
            || item.role.as_deref() == Some("background")
            || scene
                .layers
                .iter()
                .find(|l| l.id == item.id)
                .is_some_and(|l| l.role == Some(kino_schema::LayerRole::Background));
        if is_bg {
            continue;
        }
        any_visible = true;
        if item.kind == LayerType::Text {
            let text = item
                .text
                .clone()
                .or_else(|| {
                    scene
                        .layers
                        .iter()
                        .find(|l| l.id == item.id)
                        .map(|l| l.text.clone())
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_default();
            if !text.trim().is_empty() {
                expected_text.push(kino_quality::types::ExpectedTextLayer {
                    layer_id: item.id.clone(),
                    name: (!item.name.is_empty()).then(|| item.name.clone()),
                    text,
                    bx,
                });
            }
            expected_overlays.push(kino_quality::types::ExpectedOverlayLayer {
                layer_id: item.id.clone(),
                name: (!item.name.is_empty()).then(|| item.name.clone()),
                bx,
            });
        } else if matches!(item.kind.as_str(), "shape" | "badge" | "svg") {
            expected_overlays.push(kino_quality::types::ExpectedOverlayLayer {
                layer_id: item.id.clone(),
                name: (!item.name.is_empty()).then(|| item.name.clone()),
                bx,
            });
        }
    }

    (any_visible, expected_text, expected_overlays)
}

fn rgba_to_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut bgra = Vec::with_capacity(rgba.len());
    for px in rgba.as_chunks::<4>().0 {
        bgra.push(px[2]);
        bgra.push(px[1]);
        bgra.push(px[0]);
        bgra.push(px[3]);
    }
    bgra
}

fn parse_vision_boxes(val: Option<&Value>) -> Vec<[f64; 4]> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let a = item.as_array()?;
            Some([
                a.first()?.as_f64()?,
                a.get(1)?.as_f64()?,
                a.get(2)?.as_f64()?,
                a.get(3)?.as_f64()?,
            ])
        })
        .collect()
}

fn parse_vision_ocr(val: Option<&Value>) -> Vec<kino_quality::types::OcrBox> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let text = item.get("s")?.as_str()?.to_string();
            let bx_arr = item.get("box")?.as_array()?;
            let bx = [
                bx_arr.first()?.as_f64()?,
                bx_arr.get(1)?.as_f64()?,
                bx_arr.get(2)?.as_f64()?,
                bx_arr.get(3)?.as_f64()?,
            ];
            let confidence = item.get("c").and_then(Value::as_f64).unwrap_or(0.0);
            Some(kino_quality::types::OcrBox {
                text,
                bx,
                confidence,
            })
        })
        .collect()
}

const VISION_CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Run local Apple Vision (`kino-measure`) on checkpoint RGBA frames (1 job at a time).
/// Returns `None` cleanly if `KINO_MEASURE_HELPER=none`, non-macOS, binary unavailable, or timeout.
fn run_vision_on_frames(
    frames: &[kino_quality::pixels::RgbaFrame],
    width: u32,
    height: u32,
    repo_root: Option<std::path::PathBuf>,
) -> Option<Vec<kino_platform::helpers::MeasureFrameAnswer>> {
    let env_val = std::env::var("KINO_MEASURE_HELPER").ok();
    run_vision_on_frames_with_env(frames, width, height, repo_root, env_val.as_deref())
}

fn run_vision_on_frames_with_env(
    frames: &[kino_quality::pixels::RgbaFrame],
    width: u32,
    height: u32,
    repo_root: Option<std::path::PathBuf>,
    measure_helper_env: Option<&str>,
) -> Option<Vec<kino_platform::helpers::MeasureFrameAnswer>> {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};

    if measure_helper_env.is_some_and(|v| v.trim().eq_ignore_ascii_case("none")) {
        return None;
    }
    if frames.is_empty() {
        return None;
    }
    let helper = crate::ref_text::text_helper(repo_root).ok()?;
    let mut child = Command::new(&helper)
        .args([
            "--width",
            &width.to_string(),
            "--height",
            &height.to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let jobs = kino_platform::helpers::MeasureJobs::TEXT
        | kino_platform::helpers::MeasureJobs::SALIENCY
        | kino_platform::helpers::MeasureJobs::FACES;
    if let Some(mut stdin) = child.stdin.take() {
        for frame in frames {
            let bgra = rgba_to_bgra(&frame.pixels);
            if stdin.write_all(&jobs.to_le_bytes()).is_err() || stdin.write_all(&bgra).is_err() {
                break;
            }
        }
    }
    let stdout = child.stdout.take();
    let reader_handle = std::thread::spawn(move || {
        let mut answers = Vec::new();
        if let Some(stdout) = stdout {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Ok(ans) =
                    serde_json::from_str::<kino_platform::helpers::MeasureFrameAnswer>(line.trim())
                {
                    answers.push(ans);
                }
            }
        }
        answers
    });
    let deadline = std::time::Instant::now() + VISION_CHECK_TIMEOUT;
    let status = loop {
        match child.try_wait().ok()? {
            Some(status) => break status,
            None if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader_handle.join();
                return None;
            }
            None => std::thread::sleep(std::time::Duration::from_millis(25)),
        }
    };
    let answers = reader_handle.join().ok()?;
    status.success().then_some(answers)
}

/// Run Tier-3 local perception on a small set of rendered keyframe checkpoints for one scene
/// revision, serialized 1 job at a time and cached in bounded memory + disk LRU.
/// Intended ONLY for pre-final `check {deep:true}` and `render {quality:"final"}`.
pub(crate) fn measure_and_cache_perception(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: &Document,
    scene: &Scene,
    fonts: &FontRegistry,
    media: &std::sync::Arc<StageMedia>,
) -> Option<CachedPerception> {
    let data_dir = svc.config().data_dir.clone();
    if let Some(hit) = cached_perception(&data_dir, project_id, rev, &scene.id) {
        return Some(hit);
    }
    let _serial = perception_job_lock().lock().ok()?;
    if let Some(hit) = cached_perception(&data_dir, project_id, rev, &scene.id) {
        return Some(hit);
    }

    let view = kino_quality::create_check_view(
        doc,
        &scene.id,
        &kino_quality::CheckViewOptions {
            fps: None,
            reuse: true,
            fonts: Some(fonts),
        },
    )
    .ok()?;
    let times = kino_quality::rules::perception::checkpoints(scene.duration);
    let (w, h, _) = kino_render_gpu::look::tile_size(
        scene.width.max(2.0),
        scene.height.max(2.0),
        PERCEPTION_MAX_LONG_EDGE,
    );

    let rendered: Option<Vec<(f64, kino_quality::pixels::RgbaFrame)>> =
        crate::shot_fix_ops::on_big_stack(|| {
            use kino_quality::FrameProvider;
            let compositor = media.compositor(doc).ok()?;
            let provider =
                kino_render_gpu::GpuFrameProvider::with_compositor(doc.clone(), compositor)
                    .with_external(std::sync::Arc::clone(media) as _);
            let mut out = Vec::with_capacity(times.len());
            for &t in &times {
                if let Ok(frame) = provider.render_rgba(&scene.id, t, w, h) {
                    out.push((t, frame));
                }
            }
            (!out.is_empty()).then_some(out)
        });
    let rendered = rendered?;
    let expected_len = (w as usize) * (h as usize) * 4;
    let raw_frames: Vec<kino_quality::pixels::RgbaFrame> =
        rendered.iter().map(|(_, f)| f.clone()).collect();

    let vision_answers = run_vision_on_frames(&raw_frames, w, h, svc.config().repo_root.clone());
    let vision_ran = vision_answers.is_some();

    let mut siglip_ran = false;
    let mut mean_vector_b64: Option<String> = None;
    let mut siglip_ok: Vec<bool> = vec![false; rendered.len()];
    if let Some(paths) = kino_ml::SiglipModelPaths::discover_local() {
        let imgs: Vec<image::DynamicImage> = raw_frames
            .iter()
            .filter_map(|f| {
                image::RgbaImage::from_raw(f.width, f.height, f.pixels.clone())
                    .map(image::DynamicImage::ImageRgba8)
            })
            .collect();
        if imgs.len() == raw_frames.len() {
            let mut embedder =
                kino_ml::SiglipEmbedder::new(kino_ml::OnnxRuntimeManager::new(), paths);
            if embedder.is_vision_ready()
                && let Ok(vecs) = embedder.embed_images(&imgs)
            {
                siglip_ran = true;
                for (i, v) in vecs.iter().enumerate() {
                    siglip_ok[i] =
                        v.len() == kino_ml::SIGLIP_DIM && v.iter().all(|x| x.is_finite());
                }
                let refs: Vec<&[f32]> = vecs
                    .iter()
                    .filter(|v| v.len() == kino_ml::SIGLIP_DIM && v.iter().all(|x| x.is_finite()))
                    .map(Vec::as_slice)
                    .collect();
                if let Some(mean) = kino_ml::mean_vector(&refs) {
                    let encoded = kino_ml::encode_vector(&mean);
                    if encoded.len() <= PERCEPTION_VISUAL_VEC_MAX_CHARS {
                        mean_vector_b64 = Some(encoded);
                    }
                }
            }
        }
    }

    let mut frames = Vec::with_capacity(rendered.len());
    for (idx, (t, frame)) in rendered.iter().enumerate() {
        let corrupt = frame.pixels.len() < expected_len;
        let (luma_mean, luma_spread) = if corrupt {
            (0.0, 0.0)
        } else {
            let mean_255 = kino_quality::pixels::brightness(frame, None);
            (
                mean_255 / 255.0,
                kino_quality::pixels::luma_spread(frame, None, mean_255) / 255.0,
            )
        };
        let (expected_content, expected_text, expected_overlays) =
            expected_layers_at(&view, scene, *t);
        let blank_or_flat = corrupt || luma_spread < kino_quality::rules::perception::FLAT_SPREAD;
        let ans = vision_answers
            .as_ref()
            .and_then(|list| list.iter().find(|a| a.i == idx));
        frames.push(kino_quality::types::FramePerception {
            time: *t,
            width: frame.width,
            height: frame.height,
            luma_mean,
            luma_spread,
            blank_or_flat,
            corrupt,
            expected_content,
            ocr_boxes: parse_vision_ocr(ans.and_then(|a| a.text.as_ref())),
            saliency_boxes: parse_vision_boxes(ans.and_then(|a| a.saliency.as_ref())),
            face_boxes: parse_vision_boxes(ans.and_then(|a| a.faces.as_ref())),
            expected_text,
            expected_overlays,
            siglip_embedding_ok: siglip_ok[idx],
        });
    }

    let entry = CachedPerception {
        project_id: project_id.to_string(),
        rev,
        scene_id: scene.id.clone(),
        facts: kino_quality::types::PerceptionFacts {
            frames,
            vision_ran,
            siglip_ran,
            mean_vector_present: mean_vector_b64.is_some(),
        },
        mean_vector_b64,
    };
    store_cached_perception(&data_dir, entry.clone());
    Some(entry)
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

    #[test]
    fn burned_text_reader_filters_texture_noise_and_screen_recordings() {
        assert!(!reads_as_words("Iill 11111 lll"));
        assert!(reads_as_words("Hello world"));
        assert!(reads_as_words("10:42"));
        assert!(is_screen_name(Some("demo-screen-capture.mp4")));
        assert!(!is_screen_name(Some("interview-camera-a.mp4")));

        let mut extra = BTreeMap::new();
        extra.insert(
            "footage".to_string(),
            json!({ "marks": [{ "where": "top-left", "box": [0.02, 0.02, 0.14, 0.06] }] }),
        );
        extra.insert(
            "burnedText".to_string(),
            json!({
                "version": 5,
                "step": 0.25,
                "read": 4,
                "marks": [{ "where": "top-right", "box": [0.82, 0.03, 0.15, 0.06], "words": "Site", "frames": 4 }],
                "subtitles": [
                    { "from": 1.0, "to": 1.5, "words": "11111 Iill", "box": [0.4, 0.85, 0.2, 0.05] },
                    { "from": 2.0, "to": 3.0, "words": "Wait for me", "box": [0.35, 0.85, 0.3, 0.06] }
                ],
                "words": [
                    { "t": 1.0, "lines": [[0.5, 0.5, 0.04, 8, "abc", 1, "tk1"], [0.5, 0.6, 0.04, 5, "def", 0]] }
                ]
            }),
        );
        extra.insert(
            "damage".to_string(),
            json!({ "errors": 2, "first": "Invalid NAL", "spans": [{ "start": 3.0, "end": 4.0 }] }),
        );

        let mut camera = CheckFacts::default();
        add_footage_facts(
            "/api/media/cam.mp4",
            &extra,
            false,
            Some("cam.mp4"),
            &mut camera,
        );
        let bt = camera
            .burned_text
            .get("/api/media/cam.mp4")
            .expect("burned");
        assert_eq!(bt.marks.len(), 2);
        assert_eq!(bt.subtitle_ranges, vec![[1.875, 3.125]]);
        assert_eq!(bt.step, 0.25);
        assert_eq!(bt.word_frames.len(), 1);
        assert_eq!(bt.word_frames[0].lines.len(), 1);
        assert_eq!(bt.word_frames[0].lines[0].words, 8);
        assert_eq!(bt.word_frames[0].lines[0].key, "abc");
        assert_eq!(bt.word_frames[0].lines[0].tick.as_deref(), Some("tk1"));
        assert_eq!(
            camera
                .media_damage
                .get("/api/media/cam.mp4")
                .map(|d| d.errors),
            Some(2)
        );

        // Screen recordings keep word_frames (including unshaped UI lines) but no marks/subtitles.
        let mut screen = CheckFacts::default();
        add_footage_facts(
            "/api/media/rec.mp4",
            &extra,
            true,
            Some("screen-recording.mp4"),
            &mut screen,
        );
        let sbt = screen
            .burned_text
            .get("/api/media/rec.mp4")
            .expect("screen burned");
        assert!(sbt.marks.is_empty());
        assert!(sbt.subtitle_ranges.is_empty());
        assert_eq!(sbt.word_frames.len(), 1);
        let total_screen_words: usize = sbt.word_frames[0].lines.iter().map(|l| l.words).sum();
        assert_eq!(total_screen_words, 13);
    }

    #[test]
    fn perception_cache_hits_and_evicts_oldest_disk_entries() {
        let dir = std::env::temp_dir().join(format!("kino-percept-{}", uuid::Uuid::new_v4()));
        let sample = |proj: &str, rev: u64, scene: &str| CachedPerception {
            project_id: proj.to_string(),
            rev,
            scene_id: scene.to_string(),
            facts: kino_quality::types::PerceptionFacts {
                frames: Vec::new(),
                vision_ran: false,
                siglip_ran: false,
                mean_vector_present: false,
            },
            mean_vector_b64: None,
        };
        // Punctuation-distinct IDs must produce distinct disk filenames.
        assert_ne!(
            perception_file_name("a/b", 1, "s1"),
            perception_file_name("a:b", 1, "s1")
        );

        store_cached_perception(&dir, sample("p-hit", 3, "s1"));
        let hit = cached_perception(&dir, "p-hit", 3, "s1").expect("cache hit");
        assert_eq!(hit.rev, 3);
        assert!(cached_perception(&dir, "p-hit", 4, "s1").is_none());

        // Write more than PERCEPTION_DISK_MAX_FILES with small spacing so mtime ordering is exact.
        let p_dir = perception_dir(&dir);
        let p_hit_file = p_dir.join(perception_file_name("p-hit", 3, "s1"));
        let mut first_files = Vec::new();
        for i in 0..(PERCEPTION_DISK_MAX_FILES + 4) {
            let pid = format!("p-{i:03}");
            store_cached_perception(&dir, sample(&pid, 1, "s1"));
            let path = p_dir.join(perception_file_name(&pid, 1, "s1"));
            if i < 3 {
                first_files.push(path);
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let disk_count = std::fs::read_dir(&p_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("json"))
            .count();
        assert_eq!(disk_count, PERCEPTION_DISK_MAX_FILES);
        assert!(
            !p_hit_file.exists(),
            "oldest file p-hit should have been evicted from disk"
        );
        for old in &first_files {
            assert!(
                !old.exists(),
                "oldest entry {} should be evicted",
                old.display()
            );
        }
        let newest = p_dir.join(perception_file_name(
            &format!("p-{:03}", PERCEPTION_DISK_MAX_FILES + 3),
            1,
            "s1",
        ));
        assert!(newest.exists(), "newest entry should remain on disk");

        // Byte-cap pruning check via prune_perception_disk_with_limits.
        let keep_big = p_dir.join("keep.json");
        std::fs::write(&keep_big, vec![b'x'; 256]).unwrap();
        let old_big = p_dir.join("old-big.json");
        std::fs::write(&old_big, vec![b'y'; 512]).unwrap();
        prune_perception_disk_with_limits(&p_dir, &keep_big, 100, 300);
        let remaining_bytes: u64 = std::fs::read_dir(&p_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("json"))
            .filter_map(|e| e.metadata().ok().map(|m| m.len()))
            .sum();
        assert!(
            remaining_bytes <= 300,
            "expected <= 300 bytes after byte-cap prune, got {remaining_bytes}"
        );
        assert!(keep_big.exists(), "keep_path must survive byte-cap pruning");

        // Oversized visual vector is stripped cleanly so cache cannot bloat.
        let mut big = sample("p-big", 1, "s1");
        big.mean_vector_b64 = Some("a".repeat(PERCEPTION_VISUAL_VEC_MAX_CHARS + 64));
        big.facts.mean_vector_present = true;
        store_cached_perception(&dir, big);
        let stored_big = cached_perception(&dir, "p-big", 1, "s1").expect("stored");
        assert!(stored_big.mean_vector_b64.is_none());
        assert!(!stored_big.facts.mean_vector_present);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_vision_on_frames_skips_gracefully_when_disabled() {
        let dummy = kino_quality::pixels::RgbaFrame {
            width: 8,
            height: 8,
            pixels: vec![128u8; 8 * 8 * 4],
            cover: None,
            script_issues: Vec::new(),
        };
        assert!(run_vision_on_frames_with_env(&[dummy], 8, 8, None, Some("none")).is_none());
    }

    #[test]
    fn expected_layers_ignores_solid_background_and_low_opacity_fades() {
        let mut doc = kino_schema::create_document();
        let mut scene = kino_schema::create_scene_with_id("s1");
        scene.width = 1280.0;
        scene.height = 720.0;
        scene.duration = 4.0;
        let mut bg = kino_schema::create_layer_with_id(LayerType::Rectangle, "L1");
        bg.name = "BG".to_string();
        bg.x = 0.0;
        bg.y = 0.0;
        bg.width = 1280.0;
        bg.height = 720.0;
        bg.role = Some(kino_schema::LayerRole::Background);
        scene.layers.push(bg);
        let mut title = kino_schema::create_layer_with_id(LayerType::Text, "L2");
        title.name = "Title".to_string();
        title.x = 100.0;
        title.y = 100.0;
        title.width = 400.0;
        title.height = 80.0;
        title.text = "Hello".to_string();
        title.opacity = 0.2;
        scene.layers.push(title);
        doc.scenes = vec![scene.clone()];
        let view = kino_quality::create_check_view(
            &doc,
            "s1",
            &kino_quality::CheckViewOptions {
                fps: None,
                reuse: true,
                fonts: None,
            },
        )
        .expect("view");
        let (any_visible, texts, overlays) = expected_layers_at(&view, &scene, 1.0);
        assert!(
            !any_visible,
            "background-only + low-opacity fade must not trigger expected_content"
        );
        assert!(texts.is_empty());
        assert!(overlays.is_empty());
    }

    /// The check compares the video with what the person wrote in the app, never with an agent's
    /// own note, whatever name that agent signs with.
    #[tokio::test]
    async fn a_note_from_the_app_is_an_ask_and_an_agents_note_is_not() {
        let dir = std::env::temp_dir().join(format!("kino-asked-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(crate::ServiceConfig::new(&dir)).expect("open svc");
        for (channel, text) in [("desktop", "Bigger logo"), ("mcp", "Try a warmer grade")] {
            let note = serde_json::json!({ "project": "p1", "action": "add", "author": "You", "text": text });
            svc.call(
                crate::types::ToolVerb::Notes,
                note,
                crate::types::CallerContext::for_channel(channel),
            )
            .await
            .expect("note");
        }
        let state = svc.agent_state().read("p1").await.expect("state");
        let (_, notes) = asked_items(&BriefState::default(), &state);
        assert_eq!(notes, ["Bigger logo"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gather_wires_live_siglip_recall_while_gather_light_skips_house_memory() {
        let dir = std::env::temp_dir().join(format!("kino-cf-recall-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(crate::ServiceConfig::new(&dir)).expect("open svc");

        let mut doc = kino_schema::create_document();
        doc.id = "proj-cur".to_string();
        doc.name = "Current SaaS".to_string();
        let mut scene = kino_schema::create_scene_with_id("s1");
        scene.duration = 8.0;
        scene.background = kino_schema::Paint::solid("#0A0A0C");
        let mut title = kino_schema::create_layer_with_id(LayerType::Text, "L1");
        title.font_family = "Sporting Grotesque".to_string();
        title.font_size = 72.0;
        title.text = "Ship Faster".to_string();
        scene.layers.push(title);
        doc.scenes = vec![scene];

        let vec_same = kino_ml::l2_normalize(&[1.0_f32, 0.5, 0.25, 0.125, 0.5, 0.5, 0.25, 0.75]);
        let enc_same = kino_ml::encode_vector(&vec_same);
        store_cached_perception(
            &dir,
            CachedPerception {
                project_id: doc.id.clone(),
                rev: 3,
                scene_id: "s1".to_string(),
                facts: kino_quality::types::PerceptionFacts {
                    frames: Vec::new(),
                    vision_ran: false,
                    siglip_ran: true,
                    mean_vector_present: true,
                },
                mean_vector_b64: Some(enc_same.clone()),
            },
        );

        let mut prev_doc = doc.clone();
        prev_doc.id = "proj-prev".to_string();
        prev_doc.name = "Previous SaaS".to_string();
        let prev_rec =
            crate::render::build_probe_house_record(&prev_doc, "s1", 1, None, Some(enc_same));
        svc.house().record(prev_rec).expect("record prev house");

        let state = AgentState::default();
        // gather_light must NEVER read HouseMemory (status hot path).
        let light = gather_light(&svc, &doc.id, &doc, &state, None);
        assert!(light.house.is_empty());
        assert!(light.house_similarity.is_none());

        // Full gather computes live SigLIP visual sameness + 6-axis DNA distance.
        let full = gather(&svc, &doc.id, &doc, &state, None);
        assert_eq!(full.house.len(), 1);
        let sim = full
            .house_similarity
            .as_ref()
            .expect("house_similarity populated");
        assert_eq!(sim.compared_projects, 1);
        assert!(
            sim.max_visual_cosine.is_some_and(|c| c > 0.99),
            "expected identical SigLIP cosine > 0.99, got {:?}",
            sim.max_visual_cosine
        );
        assert!(sim.visual_sameness_high);
        assert_eq!(sim.closest_visual_project.as_deref(), Some("Previous SaaS"));
        assert!(sim.min_dna_distance.is_some_and(|d| d < 0.05));
        assert!(sim.dna_cluster_close);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
