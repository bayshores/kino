//! `kino-agent`: core agent service dispatching the ten kino verbs (`status`, `edit`, `check`,
//! `inspect`, `look`, `render`, `notes`, `library`, `project`, `history`) over `kino-store` and
//! the engine/render crates.

#![recursion_limit = "256"]

mod ahead;
pub mod approval_mode;
pub mod approvals;
pub mod attention;
mod audio_measure;
pub mod audio_peaks;
pub mod background;
mod bare_gaps;
mod bend_op;
pub mod blocks_bridge;
pub mod board;
mod board_ask;
mod board_beats;
mod board_look;
pub mod board_op;
mod board_pace;
mod borrow_rhythm;
pub mod brief;
pub mod brief_save;
mod call_target;
mod camera_op;
mod camera_track;
pub mod chat;
pub mod check;
pub mod check_facts;
mod clean_background;
mod clip_reading;
mod clip_sounds;
mod color_match;
mod commons;
pub mod connections;
mod controls;
mod core_model;
pub mod crew;
mod critique;
mod cut_list;
mod cutout_clear;
mod cutout_drawn;
mod cutout_follow;
mod cutout_matte;
mod cutout_mend;
mod cutout_op;
mod cutout_outline;
mod cutout_pick;
mod deck_notes;
mod deck_variant;
mod depth_file;
mod depth_op;
mod direction_lock;
mod doc_ops;
mod drawn_edges;
mod drawn_film;
mod drawn_finder;
mod drawn_footage;
mod drawn_shapes;
pub mod edit;
mod explore;
mod explore_grow;
mod face_at_call;
mod face_place;
mod file_cache;
mod film_first;
mod film_words;
mod final_gates;
mod final_judge;
mod final_tries;
mod font_catalog;
mod font_help;
mod font_like;
mod fontsource;
mod footage_compose;
mod footage_events;
mod footage_finder;
mod footage_measure;
mod footage_needs;
mod footage_scans;
mod footage_shots;
mod footage_spoken;
mod footage_take;
mod footage_words;
mod found_sheet;
pub mod frame_op;
mod frame_shot_op;
mod glyph_fallback;
mod heard_speech;
mod heroes;
pub mod history;
mod idea_sheet;
mod import_jobs;
pub mod inspect;
mod inspect_lists;
mod inspect_stored;
pub mod inspire;
mod inspire_sounds;
mod inspire_verbs;
mod kept_pictures;
pub mod kit_ops;
mod layer_span;
mod layer_words;
pub mod layout_ops;
pub mod library;
mod library_media;
mod library_sounds;
pub mod line_art;
mod line_peak;
mod lines_heard;
mod lip_look;
mod lip_sync_op;
mod local_models;
pub mod look;
mod look_frames;
mod look_plan;
pub mod loudness;
mod lyrics_lookup;
pub mod manage;
pub mod manage_exports;
pub mod manage_files;
mod mask_parts;
mod match_cut_op;
mod match_cuts;
pub mod media_import;
mod mesh_files;
mod mix_peaks;
mod mix_readout;
mod mix_store;
pub mod model_files;
mod model_finder;
mod model_pack;
mod model_sources;
pub mod mods;
mod moment;
mod motion_trace;
mod mouth_curve;
mod move_cutout;
mod move_picks;
mod music_maps;
pub mod needs;
pub mod nobody;
pub mod note;
pub mod notes;
mod numbers;
mod op_fields;
mod op_list;
mod open_films;
mod order;
mod origin;
mod picture_pace;
pub mod pieces;
mod place_sounds;
pub mod plain_rules;
mod pose_op;
mod pose_rig;
mod pose_shape;
mod program_models;
pub mod program_music;
mod program_prints;
pub mod project;
pub mod provider_models;
pub mod providers;
pub mod publish;
pub mod reach_ops;
pub mod reactions;
pub mod ready;
mod record_ask;
pub mod recorder;
pub mod recording_data;
pub mod ref_dna;
mod ref_fetch;
mod ref_fit;
mod ref_heard;
mod ref_names;
mod ref_purpose;
mod ref_replay;
mod ref_said;
mod ref_text;
pub mod references;
pub mod refs;
pub mod refusal;
pub mod render;
pub mod render_checks;
mod render_jobs;
mod returns;
mod review;
mod scene_cues;
mod scene_ops;
mod scout;
mod script_frames;
mod seen_names;
pub mod service;
pub mod setup;
mod shoot;
mod shoot_actions;
mod shoot_app;
mod shoot_end;
mod shoot_op;
mod shoot_place;
mod shoot_press;
pub mod shoot_screen;
mod shoot_store;
mod shoot_take;
mod shot_fix_ops;
pub mod signal;
mod skeleton;
mod snap;
pub mod song_parts;
mod sound_code;
mod sound_heard;
mod sound_library;
mod sound_map;
mod sound_rank;
mod sound_search;
mod sound_sheet;
mod soundtrack_finder;
mod speech_measure;
mod spot_again;
mod spot_follow;
mod stabilize_op;
pub mod stage_media;
mod stage_op;
pub mod status;
mod stop_answer;
mod stop_ask;
mod stop_lines;
mod stop_record;
mod stop_wait;
pub mod stops;
mod style_spec;
pub mod subject_op;
mod surface_track;
pub mod swarm;
mod taste_file;
#[cfg(test)]
mod test_support;
mod text_wrap;
pub mod timeline_edit;
mod timeline_ops;
mod times;
pub mod tool_target;
pub mod trace_op;
mod track_op;
mod transcripts;
pub mod translate;
mod treatments;
pub mod tries;
pub mod try_clips;
pub mod types;
mod versus_pairs;
mod viewer;
mod voice_cache;
pub mod voice_lane;
mod voice_op;
mod waiver_ops;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use chrono::Utc;
use kino_quality::{CheckContext, CheckOptions, CheckReport, check_scene};
use kino_schema::{Document, Scene};
use kino_store::{
    AgentStateStore, CurrentProjectStore, DashboardStateStore, HouseMemory, MediaLibrary,
    PieceStore, ShareStore, Store, TasteLog,
};
use serde_json::Value;
use tokio::sync::{Mutex, RwLock, broadcast};

pub use shoot_screen::{ShootButton, ShootClip, ShootHand, ShootNow, ShootScreen, ShootWish};
pub use types::{AgentError, CallerContext, ServiceConfig, ToolResponse, ToolVerb};

/// Default window (ms) during which a dashboard read counts as an active viewer.
pub const APP_SEEN_MS: i64 = 15_000;

/// The stack each async worker that runs agent calls gets (the app, the CLI and the server):
/// an edit that composes footage and runs check's fixes goes deeper than the 2 MiB default in
/// a debug build. Only touched pages use memory, so the size costs nothing until it is needed.
pub const WORKER_STACK: usize = 16 << 20;

/// Broadcast channel capacity for live activity and dashboard events.
const EVENT_CHANNEL_CAPACITY: usize = 256;

/// Bounded entry limit for the revision-keyed data-only quality check cache.
const MAX_CHECK_CACHE_ENTRIES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CheckCacheKey {
    project_id: String,
    revision: u64,
    scene_id: String,
    sample_fps_bits: u64,
    /// [`check_facts::CheckFacts::fingerprint`]: the brief, notes and media records can change
    /// without a new revision.
    facts: u64,
    /// A full check's report (every rule, rendered frames), kept by `check` for the final gate.
    pixels: bool,
}

#[derive(Default)]
struct BoundedCheckCache {
    entries: HashMap<CheckCacheKey, CheckReport>,
    order: VecDeque<CheckCacheKey>,
}

impl BoundedCheckCache {
    fn get(&self, key: &CheckCacheKey) -> Option<CheckReport> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: CheckCacheKey, report: CheckReport) {
        if let std::collections::hash_map::Entry::Occupied(mut existing) =
            self.entries.entry(key.clone())
        {
            existing.insert(report);
            return;
        }
        while self.entries.len() >= MAX_CHECK_CACHE_ENTRIES {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, report);
    }
}

/// Shared runtime service backing the HTTP API, MCP server, and CLI.
#[derive(Clone)]
pub struct AgentService {
    store: Arc<Store>,
    config: ServiceConfig,
    agent_state: Arc<AgentStateStore>,
    dashboard_state: Arc<DashboardStateStore>,
    current_project: Arc<CurrentProjectStore>,
    media: Arc<MediaLibrary>,
    shares: Arc<ShareStore>,
    pieces: Arc<PieceStore>,
    house: Arc<HouseMemory>,
    taste_log: Arc<TasteLog>,
    crew: Arc<crew::CrewRegistry>,
    chat: Arc<chat::ChatManager>,
    swarm: Arc<swarm::SwarmManager>,
    ready_probe: Arc<ready::ReadyProbe>,
    event_tx: broadcast::Sender<Value>,
    app_streams: Arc<AtomicUsize>,
    app_seen_ms: Arc<AtomicI64>,
    refused_edits: Arc<Mutex<()>>,
    render_jobs: Arc<RwLock<HashMap<String, Value>>>,
    check_cache: Arc<StdMutex<BoundedCheckCache>>,
    /// check's bare background and bare strip lines, kept by (project, revision, scene), at most
    /// [`MAX_BARE_LINES_ENTRIES`], oldest dropped first.
    bare_lines: Arc<StdMutex<VecDeque<BareLinesEntry>>>,
    /// The fonts every edit starts from (kino's bundled faces, the kept catalog faces and the
    /// media library's fonts), one entry, kept by [`BaseFontsKey`].
    base_fonts: Arc<StdMutex<Option<(BaseFontsKey, kino_text::FontRegistry)>>>,
    recorder: Arc<recorder::Recorder>,
    shoots: Arc<shoot::Shoots>,
    /// Set on the copy a dry run works with (`for_dry_run`): sounds are noted here, not imported.
    would_import: Option<Arc<sound_library::WouldImport>>,
}

/// One scene's kept bare lines: (project id, revision, scene id, lines).
type BareLinesEntry = (String, u64, String, Vec<String>);

/// A file's size and modified time, or None when it cannot be read.
type FileStamp = Option<(u64, Option<std::time::SystemTime>)>;

/// What the base fonts were built from: the faces folder's and the media folder's modified times,
/// and each library font file's stamp.
#[derive(Clone, PartialEq)]
struct BaseFontsKey {
    folders: (FileStamp, FileStamp),
    library: Vec<(std::path::PathBuf, FileStamp)>,
}

fn file_stamp(path: &std::path::Path) -> FileStamp {
    std::fs::metadata(path)
        .ok()
        .map(|meta| (meta.len(), meta.modified().ok()))
}
const MAX_BARE_LINES_ENTRIES: usize = 32;

impl AgentService {
    /// Construct an `AgentService` around an already-opened [`Store`] and [`ServiceConfig`].
    pub fn new(store: Arc<Store>, config: ServiceConfig) -> Result<Self, AgentError> {
        let data_dir = &config.data_dir;
        kino_ml::onnx::use_data_dir(data_dir);
        let agent_dir = data_dir.join("agent");
        let media_dir = data_dir.join("media");
        let pieces_dir = data_dir.join("pieces");
        let house_dir = data_dir.join("house");
        let taste_dir = data_dir.join("taste");

        let agent_state = Arc::new(AgentStateStore::new(data_dir));
        let dashboard_state = Arc::new(DashboardStateStore::open(&agent_dir)?);
        let current_project = Arc::new(CurrentProjectStore::new(&agent_dir));
        let media = Arc::new(MediaLibrary::open(&media_dir)?);
        let shares = Arc::new(ShareStore::open(data_dir)?);
        let pieces = Arc::new(PieceStore::new(pieces_dir, media_dir));
        let house = Arc::new(HouseMemory::new(house_dir));
        let taste_log = Arc::new(TasteLog::new(taste_dir));
        let crew_reg = Arc::new(crew::CrewRegistry::open(&agent_dir));
        let chat_mgr = Arc::new(chat::ChatManager::new(data_dir));
        let swarm_mgr = Arc::new(swarm::SwarmManager::new(data_dir.clone()));
        let ready_probe = Arc::new(ready::ReadyProbe::new(
            data_dir.clone(),
            config.repo_root.clone(),
        ));
        let (event_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);

        Ok(Self {
            store,
            config,
            agent_state,
            dashboard_state,
            current_project,
            media,
            shares,
            pieces,
            house,
            taste_log,
            crew: crew_reg,
            chat: chat_mgr,
            swarm: swarm_mgr,
            ready_probe,
            event_tx,
            app_streams: Arc::new(AtomicUsize::new(0)),
            app_seen_ms: Arc::new(AtomicI64::new(i64::MIN)),
            refused_edits: Arc::new(Mutex::new(())),
            render_jobs: Arc::new(RwLock::new(HashMap::new())),
            check_cache: Arc::new(StdMutex::new(BoundedCheckCache::default())),
            bare_lines: Arc::new(StdMutex::new(VecDeque::new())),
            base_fonts: Arc::new(StdMutex::new(None)),
            recorder: Arc::new(recorder::Recorder::default()),
            shoots: Arc::new(shoot::Shoots::default()),
            would_import: None,
        })
    }

    /// This service for a dry run: the same project and files, but it notes the sounds an edit
    /// would import instead of importing them.
    pub(crate) fn for_dry_run(&self) -> Self {
        Self {
            would_import: Some(Arc::default()),
            ..self.clone()
        }
    }

    pub(crate) fn is_dry_run(&self) -> bool {
        self.would_import.is_some()
    }

    /// Open a workspace store at `config.data_dir` and build an `AgentService`.
    pub fn open(config: ServiceConfig) -> Result<Self, AgentError> {
        let store = Arc::new(Store::open(&config.data_dir)?);
        Self::new(store, config)
    }

    /// Access the underlying persisted project store.
    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    /// The screen recorder (`project {action:"record"}`): one recording at a time.
    pub fn recorder(&self) -> &Arc<recorder::Recorder> {
        &self.recorder
    }

    /// Filming web pages and Mac apps (`project {action:"record"}`, step shoot): one shoot at a time.
    pub(crate) fn shoots(&self) -> &shoot::Shoots {
        &self.shoots
    }

    /// Tells which port of this Mac kino's own server listens on, so that no shoot opens it.
    pub fn served_at(&self, port: u16) {
        self.shoots.own_port.store(port, Ordering::Relaxed);
    }

    /// Access the immutable service configuration.
    pub fn config(&self) -> &ServiceConfig {
        &self.config
    }

    /// Access the per-project agent state and event log store.
    pub fn agent_state(&self) -> &Arc<AgentStateStore> {
        &self.agent_state
    }

    /// Access the persisted dashboard settings, holds, and approval queue.
    pub fn dashboard_state(&self) -> &Arc<DashboardStateStore> {
        &self.dashboard_state
    }

    /// Access the open/current project pointer store.
    pub fn current_project(&self) -> &Arc<CurrentProjectStore> {
        &self.current_project
    }

    /// Access the workspace media library.
    pub fn media(&self) -> &Arc<MediaLibrary> {
        &self.media
    }

    /// Access the share link store.
    pub fn shares(&self) -> &Arc<ShareStore> {
        &self.shares
    }

    /// Access the workspace piece archive store.
    pub fn pieces(&self) -> &Arc<PieceStore> {
        &self.pieces
    }

    /// Permanently deletes a trashed project: revokes
    /// its share links, forgets its agent state, and deletes the media files and sidecars no other
    /// project or saved piece still uses. Returns the deleted id and the media ids removed.
    pub async fn delete_project_forever(
        &self,
        id: &str,
    ) -> Result<(String, Vec<String>), AgentError> {
        let record = self
            .store
            .get_project_readonly(id)
            .await?
            .ok_or_else(|| AgentError::NotFound(format!("Project \"{id}\" not found.")))?;
        let removed = kino_store::media::document_media_ids(&record.document);
        let mut kept = self.store.project_media_references().await?;
        kept.retain(|project| project.id != id);
        kept.extend(self.pieces.media_references().unwrap_or_default());
        let gone = self.store.delete_project_forever(id).await?;
        for grant in self.shares.list(&gone).await.unwrap_or_default() {
            if grant.revoked_at.is_none() {
                let _ = self.shares.revoke(&gone, &grant.id).await;
            }
        }
        let _ = self.agent_state.remove(&gone).await;
        self.current_project.clear_if(&gone)?;
        let released = self
            .media
            .release_project_media(&gone, &removed, &kept)
            .await?;
        Ok((gone, released.deleted_media_ids))
    }

    /// The fonts an edit starts from (`loadFonts`): kino's bundled faces, every face of kino's
    /// font catalog kept in `<data>/fonts/faces` and every font file of the media library. Built
    /// once and handed out as copies that share the parsed faces; built again only when the faces
    /// folder, the media folder or a library font file changes (one entry).
    pub(crate) fn base_fonts(&self) -> kino_text::FontRegistry {
        let data_dir = &self.config.data_dir;
        let folders = (
            file_stamp(&font_catalog::faces_dir(data_dir)),
            file_stamp(self.media.media_root()),
        );
        let mut old = None;
        if let Ok(mut kept) = self.base_fonts.lock()
            && let Some((key, fonts)) = kept.take()
        {
            let same = key.folders == folders
                && key
                    .library
                    .iter()
                    .all(|(path, stamp)| file_stamp(path) == *stamp);
            if same {
                let copy = fonts.clone();
                *kept = Some((key, fonts));
                return copy;
            }
            old = Some(fonts);
        }
        kino_store::global_perf_counters().inc_font_registries_built();
        let mut fonts = old.map_or_else(kino_text::FontRegistry::with_bundled, |old| {
            old.bundled_keeping_cache()
        });
        font_catalog::register_all_kept(&mut fonts, data_dir);
        let library = stage_media::StageMedia::new(self.media())
            .register_library_fonts(&mut fonts)
            .into_iter()
            .map(|path| {
                let stamp = file_stamp(&path);
                (path, stamp)
            })
            .collect();
        if let Ok(mut kept) = self.base_fonts.lock() {
            *kept = Some((BaseFontsKey { folders, library }, fonts.clone()));
        }
        fonts
    }

    /// Run a deterministic data-only scene quality check cached by `(project_id, revision,
    /// scene_id, sample_fps, facts fingerprint)`. At most 64 entries, oldest dropped first.
    /// check's bare background and bare strip lines for `scene` at `revision`, measured once per
    /// revision (the codes they name are the revision's).
    pub(crate) fn bare_lines(
        &self,
        project_id: &str,
        revision: u64,
        scene: &Scene,
        codes: &kino_store::AgentCodes,
    ) -> Vec<String> {
        let same = |(project, rev, scene_id, _): &BareLinesEntry| {
            project == project_id && *rev == revision && *scene_id == scene.id
        };
        if let Ok(kept) = self.bare_lines.lock()
            && let Some((.., lines)) = kept.iter().find(|entry| same(entry))
        {
            return lines.clone();
        }
        // A video's or image's brightness beside a gap is read from one small frame of its file,
        // through one media source made only when a line names such a shot.
        let media: std::cell::OnceCell<stage_media::StageMedia> = std::cell::OnceCell::new();
        let measure = |layer: &kino_schema::Layer, time: f64| {
            let media = media.get_or_init(|| stage_media::StageMedia::new(self.media()));
            bare_gaps::shot_brightness(media, self.media(), scene, layer, time)
        };
        let mut lines = bare_gaps::bare_gap_lines(scene, codes, &measure);
        lines.extend(bare_gaps::bare_strip_lines(scene, codes));
        if let Ok(mut kept) = self.bare_lines.lock() {
            kept.retain(|entry| !same(entry));
            while kept.len() >= MAX_BARE_LINES_ENTRIES {
                kept.pop_front();
            }
            kept.push_back((
                project_id.to_string(),
                revision,
                scene.id.clone(),
                lines.clone(),
            ));
        }
        lines
    }

    pub(crate) fn cached_data_check(
        &self,
        project_id: &str,
        revision: u64,
        doc: &Document,
        scene: &Scene,
        sample_fps: Option<f64>,
        facts: &check_facts::CheckFacts,
    ) -> Result<CheckReport, AgentError> {
        let key = CheckCacheKey {
            project_id: project_id.to_string(),
            revision,
            scene_id: scene.id.clone(),
            sample_fps_bits: sample_fps.unwrap_or(-1.0).to_bits(),
            facts: facts.fingerprint(),
            pixels: false,
        };
        if let Ok(guard) = self.check_cache.lock()
            && let Some(hit) = guard.get(&key)
        {
            return Ok(hit);
        }
        let mut fonts = kino_text::FontRegistry::with_bundled();
        stage_media::StageMedia::new(self.media()).register_fonts(&mut fonts, doc);
        let mut ctx = CheckContext {
            fonts: Some(&fonts),
            output_fps: doc.fps.map(|f| f.as_f64()).unwrap_or(30.0),
            real_edit: doc.scenes.iter().any(|s| !s.layers.is_empty()),
            ..CheckContext::default()
        };
        facts.apply(&mut ctx, &scene.id);
        // The made cards and moves the scene holds: deck_unused and the made line count them as used.
        if let Some(deck) = ctx.deck.as_mut() {
            deck.moves_used = crate::board_pace::edit_uses(Some(scene), None);
        }
        ctx.script_pictures = facts.script_pictures();
        ctx.flow_reader = facts.flow_reader();
        let opts = CheckOptions {
            codes: None,
            pixels: false,
            sample_fps,
            reuse_still: true,
        };
        let report = check_scene(doc, scene, &opts, &ctx)
            .map_err(|e| AgentError::Internal(format!("Quality check failed: {e}")))?;
        // A script layer whose drawing did not finish was judged still: the next check draws again.
        if !facts.drawing_unfinished()
            && let Ok(mut guard) = self.check_cache.lock()
        {
            guard.insert(key, report.clone());
        }
        Ok(report)
    }

    /// A full check's report of one scene (every rule, with the pixel rules on rendered frames)
    /// that `check` kept for this revision, or `None`. The final-render gate reads it, as the
    /// original's gate reads the full check kept by quality.check. Same cache and limit as above.
    pub(crate) fn cached_full_check(
        &self,
        project_id: &str,
        revision: u64,
        doc: &Document,
        scene_id: &str,
        sample_fps: Option<f64>,
        facts: &check_facts::CheckFacts,
    ) -> Option<CheckReport> {
        let key = CheckCacheKey {
            project_id: project_id.to_string(),
            revision,
            scene_id: scene_id.to_string(),
            sample_fps_bits: sample_fps.unwrap_or(-1.0).to_bits(),
            facts: facts.fingerprint(),
            pixels: true,
        };
        if let Some(kept) = self.check_cache.lock().ok()?.get(&key) {
            return Some(kept);
        }
        // An earlier call of the command line, which is a process of its own.
        let kept = self.report_file(&key).load(doc)?;
        self.check_cache.lock().ok()?.insert(key, kept.clone());
        Some(kept)
    }

    /// Where the last full check of the key's scene is kept (`cache/checks`).
    fn report_file(&self, key: &CheckCacheKey) -> kept_pictures::ReportFile {
        let scene = (
            key.project_id.as_str(),
            key.scene_id.as_str(),
            key.sample_fps_bits,
        );
        kept_pictures::ReportFile::new(self.media(), scene, key)
    }

    /// The newest full check kept for this revision and scene, whatever facts it was checked
    /// with: look versus reads it as kept (the original reads the saved check), with no font
    /// registry and no facts gathering of its own.
    pub(crate) fn kept_full_check(
        &self,
        project_id: &str,
        revision: u64,
        scene_id: &str,
    ) -> Option<CheckReport> {
        let guard = self.check_cache.lock().ok()?;
        let whole = (-1.0f64).to_bits();
        guard
            .order
            .iter()
            .rev()
            .find(|key| {
                key.pixels
                    && key.revision == revision
                    && key.sample_fps_bits == whole
                    && key.project_id == project_id
                    && key.scene_id == scene_id
            })
            .and_then(|key| guard.get(key))
    }

    /// The newest full check kept for this scene, of whatever revision.
    pub(crate) fn last_full_check(&self, project_id: &str, scene_id: &str) -> Option<CheckReport> {
        let guard = self.check_cache.lock().ok()?;
        let last =
            guard.order.iter().rev().find(|key| {
                key.pixels && key.project_id == project_id && key.scene_id == scene_id
            })?;
        guard.get(last)
    }

    /// Keeps a full check's report for [`Self::cached_full_check`].
    pub(crate) fn keep_full_check(
        &self,
        project_id: &str,
        revision: u64,
        doc: &Document,
        sample_fps: Option<f64>,
        facts: &check_facts::CheckFacts,
        report: &CheckReport,
    ) {
        let key = CheckCacheKey {
            project_id: project_id.to_string(),
            revision,
            scene_id: report.scene_id.clone(),
            sample_fps_bits: sample_fps.unwrap_or(-1.0).to_bits(),
            facts: facts.fingerprint(),
            pixels: true,
        };
        if facts.drawing_unfinished() {
            return;
        }
        self.report_file(&key).keep(doc, report);
        if let Ok(mut guard) = self.check_cache.lock() {
            guard.insert(key, report.clone());
        }
    }

    /// Access the cross-project house memory store.
    pub fn house(&self) -> &Arc<HouseMemory> {
        &self.house
    }

    /// Access the append-only taste choice log.
    pub fn taste_log(&self) -> &Arc<TasteLog> {
        &self.taste_log
    }

    /// Access the multi-agent crew registry, presence tracker, and lock manager.
    pub fn crew(&self) -> &Arc<crew::CrewRegistry> {
        &self.crew
    }

    /// Access the per-project chat thread manager.
    pub fn chat(&self) -> &Arc<chat::ChatManager> {
        &self.chat
    }

    /// Access the per-project multi-agent swarm manager.
    pub fn swarm(&self) -> &swarm::SwarmManager {
        &self.swarm
    }

    /// Access the cached environment readiness prober.
    pub fn ready_probe(&self) -> &Arc<ready::ReadyProbe> {
        &self.ready_probe
    }

    /// Subscribe to live activity events emitted by verb calls.
    pub fn subscribe_events(&self) -> broadcast::Receiver<Value> {
        self.event_tx.subscribe()
    }

    /// Broadcast an event to active dashboard/SSE subscribers.
    pub fn emit_event(&self, event: Value) {
        let _ = self.event_tx.send(event);
    }

    /// Held while the file of refused edits (`edit { retry }`) is rewritten.
    pub fn refused_edits(&self) -> &Arc<Mutex<()>> {
        &self.refused_edits
    }

    /// Access the runtime registry of active and recent render jobs.
    pub fn render_jobs(&self) -> &Arc<RwLock<HashMap<String, Value>>> {
        &self.render_jobs
    }

    /// Record a dashboard read or stream open/close (`+1` open, `-1` close, `0` ping).
    pub fn app_seen(&self, stream_delta: isize) {
        if stream_delta > 0 {
            self.app_streams
                .fetch_add(stream_delta as usize, Ordering::Relaxed);
        } else if stream_delta < 0 {
            let sub = stream_delta.unsigned_abs();
            let _ = self
                .app_streams
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                    Some(cur.saturating_sub(sub))
                });
        }
        self.app_seen_ms
            .store(Utc::now().timestamp_millis(), Ordering::Relaxed);
    }

    /// Return whether a dashboard client is currently connected or was seen within `window_ms`.
    pub fn app_seen_within_ms(&self, window_ms: i64) -> bool {
        if self.app_streams.load(Ordering::Relaxed) > 0 {
            return true;
        }
        let seen = self.app_seen_ms.load(Ordering::Relaxed);
        if seen == i64::MIN {
            return false;
        }
        Utc::now().timestamp_millis().saturating_sub(seen) <= window_ms
    }

    /// Dispatch one agent verb call against the workspace store and engine services.
    pub async fn call(
        &self,
        verb: ToolVerb,
        input: Value,
        caller: CallerContext,
    ) -> Result<ToolResponse, AgentError> {
        service::dispatch(self, verb, input, caller).await
    }
}

#[cfg(test)]
mod tests {
    pub(crate) use crate::test_support::{TempWorkspace, create_sample_project};
    use crate::{CallerContext, ToolVerb, recording_data};
    use serde_json::{Value, json};
    use std::path::PathBuf;

    #[cfg(unix)]
    #[tokio::test]
    async fn record_keeps_the_video_with_its_pointer_and_clicks() {
        // Compacting keeps kinds of keys, never text; drags, marks and the frame.
        let meta = json!({ "frame": { "width": 800, "height": 600 }, "duration": 2.0, "scale": 2 });
        let events = [
            json!({ "t": 0.1, "type": "move", "x": 10, "y": 10 }),
            json!({ "t": 0.5, "type": "down", "x": 100, "y": 100, "source": "agent" }),
            json!({ "t": 0.6, "type": "move", "x": 140, "y": 100 }),
            json!({ "t": 0.7, "type": "up", "x": 140, "y": 100 }),
            json!({ "t": 0.8, "type": "key", "key": "h" }),
            json!({ "t": 0.9, "type": "key", "key": "s", "mods": ["cmd"], "shortcut": true }),
            json!({ "t": 1.0, "type": "mark", "label": "open Export" }),
            json!({ "t": 9.0, "type": "mark", "label": "too late" }),
        ];
        let compact = recording_data::compact_recording(&meta, &events);
        assert_eq!(compact["frame"], json!([800.0, 600.0]));
        assert_eq!(
            compact["clicks"][0],
            json!([0.5, 100.0, 100.0, "left", "agent"])
        );
        assert_eq!(compact["drags"], json!([[0.5, 0.7]]));
        assert_eq!(
            compact["keys"],
            json!([[0.8, "letter", 0], [0.9, "cmd+s", 1]])
        );
        assert_eq!(compact["marks"], json!([[1.0, "open Export"]]));
        kino_schema::recording::validate_recording_value(&compact, "recording").expect("valid");

        let ws = TempWorkspace::new("record");
        let svc = ws.service();
        let caller = CallerContext::for_channel("test");
        let pid = create_sample_project(&svc, "Recorded").await;
        let record = |options: Value| {
            let svc = &svc;
            let caller = caller.clone();
            async move {
                svc.call(
                    ToolVerb::Project,
                    json!({ "action": "record", "options": options }),
                    caller,
                )
                .await
            }
        };
        let idle = record(json!({ "step": "status" })).await.expect("status");
        assert_eq!(idle.text, "nothing is recording");
        assert!(
            record(json!({ "step": "mark", "label": "x" }))
                .await
                .is_err()
        );
        let Some(clip) = gray_clip(&ws.dir) else {
            return;
        };
        // The stand-in's start writes a finished folder.
        let mut events_text = String::new();
        for event in &events {
            events_text.push_str(&format!("{event}\n"));
        }
        std::fs::write(ws.dir.join("events.jsonl"), events_text).expect("events");
        let watches = ws.dir.join("watches.jsonl");
        let helper = stand_in_recorder(
            &ws.dir,
            &format!(
                r#"mkdir -p "$folder"; cp '{clip}' "$folder/screen.mp4"; cp '{events}' "$folder/events.jsonl"
      echo '{meta}' > "$folder/recording.json""#,
                clip = clip.display(),
                events = ws.dir.join("events.jsonl").display(),
                meta = json!({ "state": "stopped", "stopped": "agent", "frame": { "width": 800, "height": 600 }, "duration": 2.0 }),
            ),
        );
        svc.recorder().use_helper(&helper);
        // The live picture asked for beforehand comes on with the recording. This stand-in has no
        // picture to show, and the recording starts all the same.
        svc.recorder().watch(true).await.expect("kept for later");
        assert!(!watches.exists(), "no helper is asked before a recording");
        let started = record(json!({ "step": "start", "name": "Export flow" }))
            .await
            .expect("start");
        assert!(
            started.text.contains("the Notes window"),
            "{}",
            started.text
        );
        assert!(
            record(json!({ "step": "start" })).await.is_err(),
            "one at a time"
        );
        assert!(svc.recorder().live_frame().is_none());
        let asked = || -> Vec<bool> {
            let lines = std::fs::read_to_string(&watches).expect("asked");
            lines.lines().map(|l| l.contains(r#""on":true"#)).collect()
        };
        assert_eq!(asked(), [true, false]);
        let mark = record(json!({ "step": "mark", "label": "open Export" }))
            .await
            .expect("mark");
        assert!(mark.text.contains("at 1 s"), "{}", mark.text);
        let done = record(json!({ "step": "stop" })).await.expect("stop");
        assert_eq!(done.data["clicks"], json!(1), "{}", done.text);
        // Off reaches the helper with nothing recording too, so no live picture is left on.
        svc.recorder().watch(false).await.expect("off");
        assert_eq!(asked(), [true, false, false]);
        let src = done.data["src"].as_str().expect("src").to_string();
        assert!(
            !svc.config()
                .data_dir
                .join("recordings")
                .read_dir()
                .expect("dir")
                .any(|_| true)
        );
        // A video layer that plays it carries the pointer and clicks.
        let added = svc
            .call(
                ToolVerb::Edit,
                json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "video", "name": "Screen",
                    "properties": { "src": src, "width": 800, "height": 600 } }] }),
                caller.clone(),
            )
            .await
            .expect("add video");
        assert!(added.ok, "{}", added.text);
        let document = svc
            .store()
            .get_project(&pid)
            .await
            .expect("read")
            .expect("project")
            .document;
        let layer = document.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == "Screen")
            .expect("layer");
        assert_eq!(
            serde_json::to_value(layer).expect("layer json")["recording"]["clicks"][0][3],
            json!("left")
        );
    }

    /// One second of gray video. None without FFmpeg, which keeping a recording needs and the agent
    /// CI job does not install.
    pub(crate) fn gray_clip(dir: &std::path::Path) -> Option<PathBuf> {
        let clip = dir.join("clip.mp4");
        let color = ["-f", "lavfi", "-i", "color=c=gray:s=160x120:d=1"];
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error"])
            .args(color)
            .args(["-pix_fmt", "yuv420p"])
            .arg(&clip)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("skipping the keep half: no ffmpeg on PATH");
            return None;
        }
        Some(clip)
    }

    /// A stand-in kino-recorder: two apps and one display to film, and `on_start` (shell lines,
    /// with the recording's `$folder`) runs at each start. A test can write recorder-hook.sh, which sees each `$line` first
    /// and answers it itself with `continue`. Every start is kept in starts.log, and the
    /// pointer and marks it is told in the recording's events.
    pub(crate) fn stand_in_recorder(dir: &std::path::Path, on_start: &str) -> std::path::PathBuf {
        let notes = r#"{\"id\":7,\"app\":\"Notes\",\"bundleId\":\"com.apple.Notes\",\"width\":800,\"height\":600}"#;
        let palette = r#"{\"id\":8,\"app\":\"Notes\",\"bundleId\":\"com.apple.Notes\",\"width\":90,\"height\":60}"#;
        let mail = r#"{\"id\":9,\"app\":\"Mail\",\"bundleId\":\"com.apple.mail\",\"width\":900,\"height\":600}"#;
        // Like a window past the first 60: only a call that names it lists it.
        let hidden = r#"{\"id\":12,\"app\":\"Maps\",\"bundleId\":\"com.apple.Maps\",\"width\":800,\"height\":600}"#;
        let helper = dir.join("kino-recorder.sh");
        std::fs::write(
            &helper,
            format!(
                r#"#!/bin/sh
echo '{{"event":"ready"}}'
while IFS= read -r line; do
  id=$(echo "$line" | sed 's/^{{"id":\([0-9]*\).*/\1/')
  if [ -f '{hook}' ]; then . '{hook}'; fi
  case "$line" in
    *'"method":"permissions"'*) echo "{{\"id\":$id,\"result\":{{\"screen\":true,\"accessibility\":true,\"inputMonitoring\":true}}}}" ;;
    *'"method":"windows"'*'"app":"Notes"'*) echo "{{\"id\":$id,\"result\":{{\"windows\":[{palette},{notes}]}}}}" ;;
    *'"method":"windows"'*'"window":12'*) echo "{{\"id\":$id,\"result\":{{\"windows\":[{hidden}]}}}}" ;;
    *'"method":"windows"'*) echo "{{\"id\":$id,\"result\":{{\"windows\":[{mail},{notes}]}}}}" ;;
    *'"method":"displays"'*) echo "{{\"id\":$id,\"result\":{{\"displays\":[{{\"id\":1,\"main\":true,\"width\":1000,\"height\":800}}]}}}}" ;;
    *'"method":"start"'*)
      echo "$line" >> '{starts}'
      folder=$(echo "$line" | sed 's/.*"folder":"\([^"]*\)".*/\1/')
      {on_start}
      echo "{{\"id\":$id,\"result\":{{\"target\":{{\"kind\":\"window\",\"app\":\"Notes\"}}}}}}" ;;
    *'"method":"watch"'*) echo "$line" >> '{watches}'; echo "{{\"id\":$id,\"result\":{{\"on\":true,\"shm\":\"/kino-none\",\"bytes\":1}}}}" ;;
    *'"method":"pointer"'*)
      echo "$line" | sed 's/.*"events":\[\(.*\)\].*/\1/' >> "$folder/events.jsonl"
      echo "{{\"id\":$id,\"result\":{{}}}}" ;;
    *'"method":"status"'*) echo "{{\"id\":$id,\"result\":{{\"state\":\"recording\",\"seconds\":1.5}}}}" ;;
    *'"method":"pause"'*) exit 0 ;;
    *'"method":"mark"'*)
      label=$(echo "$line" | sed 's/.*"label":"\([^"]*\)".*/\1/')
      if [ -d "$folder" ]; then echo "{{\"type\":\"mark\",\"t\":0.4,\"label\":\"$label\"}}" >> "$folder/events.jsonl"; fi
      echo "{{\"id\":$id,\"result\":{{\"label\":\"open Export\",\"t\":1.0}}}}" ;;
    *'"method":"stop"'*) echo "{{\"id\":$id,\"result\":{{\"state\":\"stopped\",\"stopped\":\"agent\"}}}}" ;;
  esac
done
"#,
                starts = dir.join("starts.log").display(),
                watches = dir.join("watches.jsonl").display(),
                hook = dir.join("recorder-hook.sh").display(),
            ),
        )
        .expect("helper");
        std::fs::set_permissions(&helper, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .expect("chmod");
        helper
    }

    /// A recorder that quits in the middle of a recording does not block the next one.
    #[tokio::test]
    async fn a_recorder_that_quit_leaves_room_for_the_next_recording() {
        let ws = TempWorkspace::new("record-quit");
        let svc = ws.service();
        let recorder = svc.recorder();
        recorder.use_helper(stand_in_recorder(&ws.dir, ":"));
        let start = json!({ "step": "start" });
        let step = |options: Value| {
            let svc = &svc;
            async move { recorder.step(svc, &options, None, true).await }
        };
        step(start.clone()).await.expect("start");
        // A plain no leaves the recording running.
        let hook = ws.dir.join("recorder-hook.sh");
        let no = r#"case "$line" in *'"method":"mark"'*)
            echo "{\"id\":$id,\"error\":{\"message\":\"It is paused.\"}}"; continue ;; esac"#;
        std::fs::write(&hook, no).expect("hook");
        let mark = json!({ "step": "mark", "label": "open Export" });
        assert!(step(mark).await.is_err());
        assert!(recorder.snapshot().active);
        // The stand-in quits at pause.
        assert!(step(json!({ "step": "pause" })).await.is_err());
        assert!(!recorder.snapshot().active);
        step(start).await.expect("the next recording");
    }

    /// An agent's recording waits for the person, once for each app of a video. Allow tells the
    /// agent, which then starts; another target asks again, Never refuses and ends the yes, and
    /// the person never asks.
    #[tokio::test]
    async fn an_agent_asks_before_it_records() {
        let ws = TempWorkspace::new("record-ask");
        let svc = ws.service();
        svc.recorder().use_helper(stand_in_recorder(&ws.dir, ":"));
        let starts = || {
            let log = std::fs::read_to_string(ws.dir.join("starts.log")).unwrap_or_default();
            log.lines().map(str::to_string).collect::<Vec<_>>()
        };
        let send = |channel: &str, project: Option<&str>, options: Value| {
            let input = json!({ "action": "record", "project": project, "options": options });
            let (svc, caller) = (&svc, CallerContext::for_channel(channel));
            async move { svc.call(ToolVerb::Project, input, caller).await }
        };
        let notes = json!({ "step": "start", "target": { "app": "Notes" } });

        // A question shows beside its video: with no video the agent is told to open one.
        let refused = send("mcp", None, notes.clone())
            .await
            .expect_err("no video");
        assert!(
            refused.to_string().contains("no video is open"),
            "{refused}"
        );

        let pid = create_sample_project(&svc, "Filmed").await;
        let pid = Some(pid.as_str());
        let answer = |action: &str, id: &Value| {
            let input = json!({ "action": action, "project": pid, "id": id });
            let (svc, person) = (&svc, CallerContext::for_channel("desktop"));
            async move {
                svc.call(ToolVerb::Notes, input, person)
                    .await
                    .expect("answer")
            }
        };
        // Looking is free; the start asks, and nothing records yet.
        let windows = json!({ "step": "windows" });
        assert!(send("mcp", pid, windows).await.expect("windows").ok);
        let asked = send("mcp", pid, notes.clone()).await.expect("ask");
        assert_eq!(asked.data["status"], "awaiting_approval", "{}", asked.text);
        assert_eq!(asked.data["summary"], "recording the Notes window");
        assert!(starts().is_empty() && !svc.recorder().snapshot().active);

        // A start that differs only in length or in how it names the app is the same question.
        for twin in [
            json!({ "step": "start", "target": { "app": "Notes" }, "maxSeconds": 60 }),
            json!({ "step": "start", "target": { "window": 7, "app": null } }),
        ] {
            let same = send("mcp", pid, twin).await.expect("same question");
            assert_eq!(same.data["id"], asked.data["id"], "{}", same.text);
        }
        assert_eq!(svc.dashboard_state().pending_count(), 1);

        // Allow records nothing by itself: the agent reads it in its inbox and starts when ready,
        // on the app's largest window.
        answer("approve", &asked.data["id"]).await;
        assert!(starts().is_empty() && !svc.recorder().snapshot().active);
        let started = send("mcp", pid, notes.clone()).await.expect("start");
        assert!(
            (started.text).contains("[inbox] Q1 allowed: nothing records yet.")
                && started.text.contains("recording rec-")
                && started.text.contains("the Notes window"),
            "{}",
            started.text
        );
        assert!(svc.recorder().snapshot().active);
        assert!(
            starts().len() == 1 && starts()[0].contains(r#""window":7"#),
            "{:?}",
            starts()
        );
        let mark = json!({ "step": "mark", "label": "open Export" });
        send("mcp", pid, mark).await.expect("mark");
        let twice = send("mcp", pid, notes.clone())
            .await
            .expect_err("one at a time");
        assert!(twice.to_string().contains("already running"), "{twice}");
        let stop = || send("mcp", pid, json!({ "step": "stop" }));
        stop().await.expect("stop");

        // The same app again, now by its window: no second question.
        let window = json!({ "step": "start", "target": { "window": 7 } });
        let again = send("mcp", pid, window).await.expect("again");
        assert!(again.text.starts_with("recording rec-"), "{}", again.text);
        stop().await.expect("stop");

        // More than was allowed asks again: another app, the whole screen, the microphone. The
        // question names what is really filmed: an area as large as the screen is the whole
        // screen, and a field that is null asks for nothing.
        let area = |width: u32, height: u32| {
            let area = json!({ "x": 0, "y": 0, "width": width, "height": height });
            json!({ "step": "start", "target": { "area": area } })
        };
        let screen = |filmed: &str| json!({ "filmed": filmed, "screen": "only", "mic": false, "sound": false });
        for (options, facts) in [
            (area(99999, 99999), screen("display")),
            (area(1000, 780), screen("display")),
            (area(500, 400), screen("area")),
            (
                json!({ "step": "start", "target": { "display": 1, "app": null } }),
                screen("display"),
            ),
            (
                json!({ "step": "start", "target": { "window": 12 } }),
                json!({ "filmed": "window", "appName": "Maps", "mic": false, "sound": false }),
            ),
            (
                json!({ "step": "start", "target": { "app": "Notes" }, "mic": true }),
                json!({ "filmed": "window", "appName": "Notes", "mic": true, "sound": false }),
            ),
            (
                json!({ "step": "start", "target": { "window": 9 } }),
                json!({ "filmed": "window", "appName": "Mail", "mic": false, "sound": false }),
            ),
            (
                json!({ "step": "start", "audio": true }),
                json!({ "filmed": "display", "screen": "only", "mic": false, "sound": true }),
            ),
        ] {
            let asked = send("cli", pid, options).await.expect("ask");
            assert_eq!(asked.data["status"], "awaiting_approval", "{}", asked.text);
            let id = &asked.data["id"];
            let saved = svc.dashboard_state().get_approval(id.as_str().expect("id"));
            assert_eq!(saved.expect("saved").spec, Some(facts));
            answer("reject", id).await;
            let told = send("cli", pid, json!({ "step": "status" }))
                .await
                .expect("told");
            assert!(told.text.contains("denied: recording"), "{}", told.text);
        }
        for target in [
            json!({ "window": 70 }),
            json!({ "app": "" }),
            json!({ "area": { "x": 2000, "y": 0, "width": 100, "height": 100 } }),
        ] {
            let start = json!({ "step": "start", "target": target });
            assert!(send("mcp", pid, start).await.is_err(), "nothing to film");
        }
        assert_eq!(starts().len(), 2);

        // Never wins over the yes from before. The person's own recording asks nothing.
        let mut never = svc.dashboard_state().settings();
        (never.approvals).insert("film-app".into(), kino_schema::ApprovalPolicy::Deny);
        svc.dashboard_state()
            .replace_settings(never)
            .await
            .expect("never");
        let refused = send("mcp", pid, notes.clone()).await.expect("refused");
        assert_eq!(
            refused.error_code.as_deref(),
            Some("denied"),
            "{}",
            refused.text
        );
        let own = send("desktop", pid, notes).await.expect("the person's own");
        assert!(own.text.starts_with("recording rec-"), "{}", own.text);
        assert_eq!(starts().len(), 3);
        stop().await.expect("stop");
    }
}
